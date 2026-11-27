use anyhow::Result;
use clap::{Parser, Subcommand};
use fuzzywalls::config::{Config, EnvOverrides};
use fuzzywalls::daemon;
use fuzzywalls::ipc::{try_send_request, IpcRequest};
use fuzzywalls::wallpaper::WallpaperService;
use std::path::PathBuf;
use std::process::ExitCode;
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(
    name = "fuzzywalls",
    version,
    about = "Theme-agnostic wallpaper daemon, Wayland desktop context menu, and CLI for awww and Fuzzel"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Run the single-instance user session daemon and desktop right-click catcher
    Daemon {
        /// Replace an already running fuzzywalls daemon instance
        #[arg(long)]
        replace: bool,
    },
    /// Print the active wallpaper path, or the optional configured fallback path
    Current,
    /// Rotate to a random wallpaper from the library (excluding currently displayed where possible)
    Rotate,
    /// Synchronize a newly connected output to an existing output's displayed wallpaper
    SyncOutput {
        /// Wayland output name (e.g. DP-1, HDMI-A-1)
        output: String,
    },
    /// Atomically publish the currently displayed wallpaper to the optional greeter cache
    PublishCurrent,
    /// Safely delete a regular supported image from the wallpaper library (rotating if displayed)
    Remove {
        /// Path to the wallpaper image inside the library
        path: PathBuf,
    },
    /// Safely delete the currently displayed wallpaper from the library and rotate
    RemoveCurrent,
}

fn init_tracing(is_daemon: bool) {
    let default_level = if is_daemon { "info" } else { "warn" };
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default_level));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .with_writer(std::io::stderr)
        .try_init();
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let is_daemon = matches!(cli.command, Command::Daemon { .. });
    init_tracing(is_daemon);

    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("Failed to start async runtime: {err}");
            return ExitCode::FAILURE;
        }
    };

    match rt.block_on(run(cli)) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("{err:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run(cli: Cli) -> Result<ExitCode> {
    let config = Config::load()?;

    if let Command::Daemon { replace } = cli.command {
        daemon::run_daemon(config, replace).await?;
        return Ok(ExitCode::SUCCESS);
    }

    let env_overrides = EnvOverrides::from_env();
    let has_custom_config_home = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .is_some();

    let req = command_to_ipc(
        &cli.command,
        &config,
        &env_overrides,
        has_custom_config_home,
    );
    if let Some(code) = try_send_request(&req).await? {
        return Ok(if code == 0 {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(code as u8)
        });
    }

    // Transparent standalone fallback before the daemon has started.
    let service = WallpaperService::new();
    run_standalone(&service, &config, cli.command).await?;
    Ok(ExitCode::SUCCESS)
}

fn command_to_ipc(
    cmd: &Command,
    resolved_cfg: &Config,
    env_overrides: &EnvOverrides,
    pass_full_config: bool,
) -> IpcRequest {
    let config = pass_full_config.then(|| resolved_cfg.clone());
    let overrides = (!pass_full_config && !env_overrides.is_empty()).then(|| env_overrides.clone());

    match cmd {
        Command::Daemon { .. } => IpcRequest::Ping,
        Command::Current => IpcRequest::Current {
            config: Some(resolved_cfg.clone()),
        },
        Command::Rotate => IpcRequest::Rotate { overrides, config },
        Command::SyncOutput { output } => IpcRequest::SyncOutput {
            output: output.clone(),
            overrides,
            config,
        },
        Command::PublishCurrent => IpcRequest::PublishCurrent { overrides, config },
        Command::Remove { path } => IpcRequest::Remove {
            path: path.clone(),
            overrides,
            config,
        },
        Command::RemoveCurrent => IpcRequest::RemoveCurrent { overrides, config },
    }
}

async fn run_standalone(service: &WallpaperService, config: &Config, cmd: Command) -> Result<()> {
    match cmd {
        Command::Daemon { .. } => unreachable!(),
        Command::Current => {
            let path = service.current(config).await?;
            println!("{}", path.display());
        }
        Command::Rotate => {
            let _ = service.rotate(config).await?;
        }
        Command::SyncOutput { output } => {
            service.sync_output(config, &output).await?;
        }
        Command::PublishCurrent => {
            service.publish_current(config).await?;
        }
        Command::Remove { path } => {
            let removed = service.remove(config, &path).await?;
            println!("{}", removed.display());
        }
        Command::RemoveCurrent => {
            let removed = service.remove_current(config).await?;
            println!("{}", removed.display());
        }
    }
    Ok(())
}
