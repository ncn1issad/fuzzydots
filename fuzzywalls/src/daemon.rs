use crate::config::{runtime_dir, Config, EnvOverrides};
use crate::ipc::{socket_path, write_response, IpcRequest, IpcResponse};
use crate::menu::MenuController;
use crate::notify::Notifier;
use crate::wallpaper::WallpaperService;
use crate::wayland;
use anyhow::{anyhow, Context, Result};
use std::fs::{File, OpenOptions};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{mpsc, watch};
use tracing::{debug, error, info, warn};

pub struct DaemonState {
    pub config: Arc<Config>,
    pub wallpapers: Arc<WallpaperService>,
    pub menu: Arc<MenuController>,
    pub notifier: Arc<Notifier>,
}

impl DaemonState {
    pub fn new(config: Config, wallpapers: Arc<WallpaperService>) -> Arc<Self> {
        Arc::new(Self {
            config: Arc::new(config),
            wallpapers,
            menu: MenuController::new(),
            notifier: Arc::new(Notifier::new()),
        })
    }

    fn effective_config(
        &self,
        explicit: Option<Config>,
        overrides: Option<EnvOverrides>,
    ) -> Config {
        if let Some(cfg) = explicit {
            return cfg;
        }
        match overrides {
            Some(ref ov) if !ov.is_empty() => self.config.with_overrides(ov),
            _ => (*self.config).clone(),
        }
    }
}

pub struct DaemonLockGuard {
    _lock_file: File,
    pid_file: PathBuf,
    pid: u32,
}

impl Drop for DaemonLockGuard {
    fn drop(&mut self) {
        if let Ok(raw) = std::fs::read_to_string(&self.pid_file) {
            if raw.trim() == self.pid.to_string() {
                let _ = std::fs::remove_file(&self.pid_file);
            }
        }
    }
}

pub fn acquire_daemon_lock(replace: bool) -> Result<DaemonLockGuard> {
    acquire_daemon_lock_at(&runtime_dir(), replace)
}

pub fn acquire_daemon_lock_at(dir: &Path, replace: bool) -> Result<DaemonLockGuard> {
    std::fs::create_dir_all(dir)
        .with_context(|| format!("Failed to create runtime dir {}", dir.display()))?;
    let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));

    let pid_file = dir.join("daemon.pid");
    let my_pid = std::process::id();

    if replace {
        if let Ok(raw) = std::fs::read_to_string(&pid_file) {
            if let Ok(old_pid) = raw.trim().parse::<u32>() {
                if old_pid != my_pid && is_fuzzywalls_pid(old_pid) {
                    let _ = unsafe { libc::kill(old_pid as libc::pid_t, libc::SIGTERM) };
                }
            }
        }
    }

    let lock_file_path = dir.join("daemon.lock");
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&lock_file_path)
        .with_context(|| format!("Failed to open lock file {}", lock_file_path.display()))?;

    let attempts = if replace { 60 } else { 1 };
    let mut acquired = false;
    for attempt in 0..attempts {
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc == 0 {
            acquired = true;
            break;
        }
        let err = std::io::Error::last_os_error();
        if err.kind() != std::io::ErrorKind::WouldBlock {
            return Err(anyhow!(
                "Failed to lock {}: {err}",
                lock_file_path.display()
            ));
        }
        if attempt + 1 < attempts {
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    if !acquired {
        return Err(anyhow!(
            "Another fuzzywalls daemon instance is already running."
        ));
    }

    let _ = std::fs::write(&pid_file, format!("{my_pid}\n"));

    Ok(DaemonLockGuard {
        _lock_file: file,
        pid_file,
        pid: my_pid,
    })
}

fn is_fuzzywalls_pid(pid: u32) -> bool {
    let path = format!("/proc/{pid}/cmdline");
    let Ok(bytes) = std::fs::read(path) else {
        return false;
    };
    let mut args = bytes.split(|&byte| byte == 0);
    let executable = args.next().and_then(|arg| std::str::from_utf8(arg).ok());
    executable.and_then(|path| Path::new(path).file_name()) == Some("fuzzywalls".as_ref())
        && args.next() == Some(b"daemon".as_slice())
}

pub async fn run_daemon(config: Config, replace: bool) -> Result<()> {
    let _lock = acquire_daemon_lock(replace)?;

    // Ensure Wayland display is resolvable before binding IPC socket so a
    // misconfigured session fails fast instead of advertising a broken daemon.
    let wayland_socket = wayland::resolve_wayland_socket()?;

    let sock_path = socket_path();
    if sock_path.exists() {
        let _ = std::fs::remove_file(&sock_path);
    }

    let listener = UnixListener::bind(&sock_path)
        .with_context(|| format!("Failed to bind IPC socket {}", sock_path.display()))?;
    let _ = std::fs::set_permissions(&sock_path, std::fs::Permissions::from_mode(0o600));

    let state = DaemonState::new(config, WallpaperService::new());
    let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let mut sigint = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (click_tx, mut click_rx) = mpsc::unbounded_channel();

    let mut catcher_task = tokio::spawn(wayland::run_catcher_on_socket(
        wayland_socket,
        click_tx,
        shutdown_rx,
    ));

    info!("fuzzywalls daemon listening on {}", sock_path.display());

    let mut exit_result: Result<()> = Ok(());
    let mut catcher_completed = false;

    loop {
        tokio::select! {
            accept_res = listener.accept() => {
                match accept_res {
                    Ok((stream, _)) => {
                        let client_state = Arc::clone(&state);
                        tokio::spawn(async move {
                            if let Err(err) = handle_client(stream, client_state).await {
                                debug!("IPC client ended: {err}");
                            }
                        });
                    }
                    Err(err) => {
                        error!("Failed to accept IPC client: {err}");
                    }
                }
            }
            Some(click) = click_rx.recv() => {
                state.menu.handle_desktop_click(
                    click,
                    Arc::clone(&state.config),
                    Arc::clone(&state.wallpapers),
                    Arc::clone(&state.notifier),
                );
            }
            catcher_res = &mut catcher_task => {
                catcher_completed = true;
                match catcher_res {
                    Ok(Ok(())) => {
                        info!("Wayland catcher ended cleanly; shutting down daemon");
                    }
                    Ok(Err(err)) => {
                        warn!("Wayland catcher exited with error: {err:#}");
                        exit_result = Err(err);
                    }
                    Err(err) => {
                        warn!("Wayland catcher task panicked: {err}");
                        exit_result = Err(anyhow!("Wayland catcher task failed: {err}"));
                    }
                }
                break;
            }
            _ = sigterm.recv() => {
                info!("Received SIGTERM; shutting down fuzzywalls daemon");
                break;
            }
            _ = sigint.recv() => {
                info!("Received SIGINT; shutting down fuzzywalls daemon");
                break;
            }
        }
    }

    let _ = shutdown_tx.send(true);
    state.menu.dismiss_active();
    let _ = std::fs::remove_file(&sock_path);
    if !catcher_completed {
        let _ = catcher_task.await;
    }
    exit_result
}

/// Runs an IPC-only server loop on an already-bound listener until `shutdown`
/// fires. Useful for deterministic headless integration testing of IPC routing.
pub async fn serve_ipc_listener(
    listener: UnixListener,
    state: Arc<DaemonState>,
    mut shutdown: watch::Receiver<bool>,
) -> Result<()> {
    loop {
        if *shutdown.borrow() {
            break;
        }
        tokio::select! {
            accept_res = listener.accept() => {
                match accept_res {
                    Ok((stream, _)) => {
                        let client_state = Arc::clone(&state);
                        tokio::spawn(async move {
                            let _ = handle_client(stream, client_state).await;
                        });
                    }
                    Err(err) => return Err(err.into()),
                }
            }
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break;
                }
            }
        }
    }
    Ok(())
}

pub async fn handle_client(stream: UnixStream, state: Arc<DaemonState>) -> Result<()> {
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let mut line = String::new();
    let n = reader.read_line(&mut line).await?;
    if n == 0 {
        return Ok(());
    }

    let req: IpcRequest = match serde_json::from_str(line.trim_end()) {
        Ok(r) => r,
        Err(err) => {
            write_response(
                &mut write_half,
                &IpcResponse::error(format!("Invalid IPC request: {err}")),
            )
            .await?;
            return Ok(());
        }
    };

    let resp = dispatch_request(&state, req).await;
    write_response(&mut write_half, &resp).await?;
    Ok(())
}

pub async fn dispatch_request(state: &Arc<DaemonState>, req: IpcRequest) -> IpcResponse {
    match req {
        IpcRequest::Ping => IpcResponse::ok_line("pong"),
        IpcRequest::Current { config } => {
            let cfg = state.effective_config(config, None);
            match state.wallpapers.current(&cfg).await {
                Ok(path) => IpcResponse::ok_line(path.display().to_string()),
                Err(err) => IpcResponse::error(format!("{err:#}")),
            }
        }
        IpcRequest::Rotate { overrides, config } => {
            let cfg = state.effective_config(config, overrides);
            match state.wallpapers.rotate(&cfg).await {
                Ok(_) => IpcResponse::ok_empty(),
                Err(err) => IpcResponse::error(format!("{err:#}")),
            }
        }
        IpcRequest::SyncOutput {
            output,
            overrides,
            config,
        } => {
            let cfg = state.effective_config(config, overrides);
            match state.wallpapers.sync_output(&cfg, &output).await {
                Ok(()) => IpcResponse::ok_empty(),
                Err(err) => IpcResponse::error(format!("{err:#}")),
            }
        }
        IpcRequest::PublishCurrent { overrides, config } => {
            let cfg = state.effective_config(config, overrides);
            match state.wallpapers.publish_current(&cfg).await {
                Ok(()) => IpcResponse::ok_empty(),
                Err(err) => IpcResponse::error(format!("{err:#}")),
            }
        }
        IpcRequest::Remove {
            path,
            overrides,
            config,
        } => {
            let cfg = state.effective_config(config, overrides);
            match state.wallpapers.remove(&cfg, &path).await {
                Ok(removed) => IpcResponse::ok_line(removed.display().to_string()),
                Err(err) => IpcResponse::error(format!("{err:#}")),
            }
        }
        IpcRequest::RemoveCurrent { overrides, config } => {
            let cfg = state.effective_config(config, overrides);
            match state.wallpapers.remove_current(&cfg).await {
                Ok(removed) => IpcResponse::ok_line(removed.display().to_string()),
                Err(err) => IpcResponse::error(format!("{err:#}")),
            }
        }
    }
}
