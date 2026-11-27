use crate::config::Config;
use crate::hyprland;
use crate::notify::{Notification, Notifier, Urgency};
use crate::wallpaper::WallpaperService;
use crate::wayland::{DesktopClick, BTN_RIGHT};
use anyhow::{Context, Result};
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tracing::{debug, warn};

pub const EDGE_PADDING: i32 = 10;
pub const EST_MENU_WIDTH: i32 = 298;
pub const EST_MENU_HEIGHT: i32 = 72;
pub const POPUP_NAMESPACE: &str = "fuzzywalls-popup";
pub const DIALOG_NAMESPACE: &str = "fuzzywalls-dialog";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MenuMargins {
    pub x: u32,
    pub y: u32,
}

/// Computes Fuzzel `--anchor=top-left` margins relative to the usable area
/// (excluding compositor reserved zones such as panels/bars), clamped within
/// monitor bounds with `EDGE_PADDING`.
pub fn compute_menu_margins(
    click_x: i32,
    click_y: i32,
    monitor_width: i32,
    monitor_height: i32,
    reserved: [i32; 4],
) -> MenuMargins {
    let [res_left, res_top, res_right, res_bottom] = reserved;
    let usable_w = (monitor_width - res_left - res_right).max(1);
    let usable_h = (monitor_height - res_top - res_bottom).max(1);

    let rel_x = click_x - res_left;
    let rel_y = click_y - res_top;

    let max_x = (usable_w - EST_MENU_WIDTH - EDGE_PADDING).max(EDGE_PADDING);
    let max_y = (usable_h - EST_MENU_HEIGHT - EDGE_PADDING).max(EDGE_PADDING);

    let margin_x = rel_x.clamp(EDGE_PADDING, max_x);
    let margin_y = rel_y.clamp(EDGE_PADDING, max_y);

    MenuMargins {
        x: margin_x.max(0) as u32,
        y: margin_y.max(0) as u32,
    }
}

pub fn build_context_menu_args(margins: MenuMargins, output: Option<&str>) -> Vec<String> {
    let mut args = vec![
        "--dmenu".to_string(),
        "--index".to_string(),
        "--hide-prompt".to_string(),
        "--minimal-lines".to_string(),
        "--lines=2".to_string(),
        "--width=25".to_string(),
        "--layer=overlay".to_string(),
        format!("--namespace={POPUP_NAMESPACE}"),
        "--anchor=top-left".to_string(),
        format!("--x-margin={}", margins.x),
        format!("--y-margin={}", margins.y),
    ];
    if let Some(output) = output.filter(|o| !o.is_empty()) {
        args.push(format!("--output={output}"));
    }
    args
}

pub fn build_confirm_delete_args(filename: &str, output: Option<&str>) -> Vec<String> {
    let safe_name = sanitize_display_name(filename);
    let mut args = vec![
        "--dmenu".to_string(),
        "--index".to_string(),
        "--hide-prompt".to_string(),
        "--minimal-lines".to_string(),
        "--lines=2".to_string(),
        "--width=36".to_string(),
        "--layer=overlay".to_string(),
        format!("--namespace={DIALOG_NAMESPACE}"),
        "--anchor=center".to_string(),
        "--select-index=1".to_string(),
        format!("--mesg=Delete {safe_name} from rotation?"),
        "--mesg-mode=wrap".to_string(),
    ];
    if let Some(output) = output.filter(|o| !o.is_empty()) {
        args.push(format!("--output={output}"));
    }
    args
}

fn sanitize_display_name(raw: &str) -> String {
    raw.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

#[derive(Debug, Default)]
struct ActiveProcess {
    generation: u64,
    pid: Option<u32>,
}

/// Coordinates active Fuzzel menus so only one menu/dialog can be open at a time.
pub struct MenuController {
    fuzzel_bin: String,
    next_gen: AtomicU64,
    active: Mutex<Option<ActiveProcess>>,
}

impl MenuController {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            fuzzel_bin: "fuzzel".to_string(),
            next_gen: AtomicU64::new(1),
            active: Mutex::new(None),
        })
    }

    pub fn with_fuzzel_bin(fuzzel_bin: impl Into<String>) -> Arc<Self> {
        Arc::new(Self {
            fuzzel_bin: fuzzel_bin.into(),
            next_gen: AtomicU64::new(1),
            active: Mutex::new(None),
        })
    }

    /// Terminates any currently active Fuzzel popup/dialog and invalidates its session.
    /// Returns `true` if a live menu process was terminated.
    pub fn dismiss_active(&self) -> bool {
        let prev = {
            let mut guard = self.active.lock().unwrap_or_else(|e| e.into_inner());
            guard.take()
        };
        if let Some(ActiveProcess { pid: Some(pid), .. }) = prev {
            return terminate_expected_pid(pid, &self.fuzzel_bin);
        }
        false
    }

    fn start_session(&self) -> u64 {
        let generation = self.next_gen.fetch_add(1, Ordering::SeqCst);
        let prev = {
            let mut guard = self.active.lock().unwrap_or_else(|e| e.into_inner());
            guard.replace(ActiveProcess {
                generation,
                pid: None,
            })
        };
        if let Some(ActiveProcess { pid: Some(pid), .. }) = prev {
            let _ = terminate_expected_pid(pid, &self.fuzzel_bin);
        }
        generation
    }

    fn is_current(&self, generation: u64) -> bool {
        let guard = self.active.lock().unwrap_or_else(|e| e.into_inner());
        matches!(&*guard, Some(active) if active.generation == generation)
    }

    fn register_pid(&self, generation: u64, pid: u32) -> bool {
        let mut guard = self.active.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(active) = guard.as_mut() {
            if active.generation == generation {
                active.pid = Some(pid);
                return true;
            }
        }
        false
    }

    fn clear_pid(&self, generation: u64, pid: u32) {
        let mut guard = self.active.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(active) = guard.as_mut() {
            if active.generation == generation && active.pid == Some(pid) {
                active.pid = None;
            }
        }
    }

    fn finish_session(&self, generation: u64) {
        let mut guard = self.active.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(&*guard, Some(active) if active.generation == generation) {
            *guard = None;
        }
    }

    async fn run_fuzzel_index(
        &self,
        generation: u64,
        args: &[String],
        lines: &[&str],
    ) -> Result<Option<usize>> {
        if !self.is_current(generation) {
            return Ok(None);
        }

        let mut child = Command::new(&self.fuzzel_bin)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("Failed to launch '{}'", self.fuzzel_bin))?;

        let pid = child.id();
        if let Some(pid) = pid {
            if !self.register_pid(generation, pid) {
                let _ = child.kill().await;
                let _ = child.wait().await;
                return Ok(None);
            }
        }

        if let Some(mut stdin) = child.stdin.take() {
            let input = lines.join("\n");
            let _ = stdin.write_all(input.as_bytes()).await;
            let _ = stdin.shutdown().await;
        }

        let output = child.wait_with_output().await?;
        if let Some(pid) = pid {
            self.clear_pid(generation, pid);
        }

        if !self.is_current(generation) || !output.status.success() {
            return Ok(None);
        }

        let stdout = String::from_utf8_lossy(&output.stdout);
        match stdout.trim().parse::<usize>() {
            Ok(idx) => Ok(Some(idx)),
            Err(_) => Ok(None),
        }
    }

    /// Handles a desktop click from the Wayland BOTTOM-layer catcher.
    ///
    /// Any click dismisses an open menu; right-click opens the cursor-local
    /// Fuzzel context menu without overlapping previous menus.
    pub fn handle_desktop_click(
        self: &Arc<Self>,
        click: DesktopClick,
        config: Arc<Config>,
        wallpapers: Arc<WallpaperService>,
        notifier: Arc<Notifier>,
    ) {
        if click.button != BTN_RIGHT {
            let dismissed = self.dismiss_active();
            debug!(
                button = click.button,
                dismissed, "Non-right desktop click handled"
            );
            return;
        }

        let generation = self.start_session();
        let controller = Arc::clone(self);

        tokio::spawn(async move {
            controller
                .run_context_menu_flow(generation, click, config, wallpapers, notifier)
                .await;
            controller.finish_session(generation);
        });
    }

    async fn run_context_menu_flow(
        &self,
        generation: u64,
        click: DesktopClick,
        config: Arc<Config>,
        wallpapers: Arc<WallpaperService>,
        notifier: Arc<Notifier>,
    ) {
        let hypr_geom = hyprland::resolve_monitor_geometry(click.output_name.as_deref()).await;

        let (output, mon_w, mon_h, reserved) = match hypr_geom {
            Some(geom) => {
                let w = if geom.logical_width > 0 {
                    geom.logical_width
                } else {
                    click.surface_width as i32
                };
                let h = if geom.logical_height > 0 {
                    geom.logical_height
                } else {
                    click.surface_height as i32
                };
                (Some(geom.name), w, h, geom.reserved)
            }
            None => (
                click.output_name.clone(),
                click.surface_width as i32,
                click.surface_height as i32,
                [0, 0, 0, 0],
            ),
        };

        let margins = compute_menu_margins(click.x, click.y, mon_w, mon_h, reserved);
        let menu_args = build_context_menu_args(margins, output.as_deref());

        let choice = match self
            .run_fuzzel_index(
                generation,
                &menu_args,
                &["󰒭  Skip wallpaper", "󰆴  Remove from rotation"],
            )
            .await
        {
            Ok(choice) => choice,
            Err(err) => {
                warn!("Context menu failed: {err:#}");
                notifier
                    .send_best_effort(
                        &Notification::new("Could not open wallpaper menu")
                            .body(err.to_string())
                            .urgency(Urgency::Critical)
                            .icon("dialog-error"),
                    )
                    .await;
                return;
            }
        };

        match choice {
            Some(0) => {
                if let Err(err) = wallpapers.rotate(&config).await {
                    notifier
                        .send_best_effort(
                            &Notification::new("Could not skip wallpaper")
                                .body(err.to_string())
                                .urgency(Urgency::Critical)
                                .icon("dialog-error"),
                        )
                        .await;
                }
            }
            Some(1) => {
                let target = match wallpapers.inspect_current_removable(&config).await {
                    Ok(path) => path,
                    Err(err) => {
                        notifier
                            .send_best_effort(
                                &Notification::new("Cannot remove wallpaper")
                                    .body(err.to_string())
                                    .urgency(Urgency::Normal)
                                    .icon("dialog-warning"),
                            )
                            .await;
                        return;
                    }
                };

                let filename = target
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| target.display().to_string());
                let confirm_args = build_confirm_delete_args(&filename, output.as_deref());

                let confirm = match self
                    .run_fuzzel_index(
                        generation,
                        &confirm_args,
                        &["󰆴  Yes, delete wallpaper", "󰅖  Cancel"],
                    )
                    .await
                {
                    Ok(choice) => choice,
                    Err(err) => {
                        warn!("Confirmation dialog failed: {err:#}");
                        notifier
                            .send_best_effort(
                                &Notification::new("Could not confirm deletion")
                                    .body(err.to_string())
                                    .urgency(Urgency::Critical)
                                    .icon("dialog-error"),
                            )
                            .await;
                        return;
                    }
                };

                if confirm == Some(0) {
                    delete_with_feedback(&config, &wallpapers, &notifier, &target).await;
                }
            }
            _ => {}
        }
    }
}

async fn delete_with_feedback(
    config: &Config,
    wallpapers: &WallpaperService,
    notifier: &Notifier,
    target: &Path,
) {
    let filename = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| target.display().to_string());
    match wallpapers.remove(config, target).await {
        Ok(_) => {
            notifier
                .send_best_effort(
                    &Notification::new("Wallpaper removed")
                        .body(format!("Deleted {filename} from rotation."))
                        .urgency(Urgency::Normal)
                        .icon("user-trash"),
                )
                .await;
        }
        Err(err) => {
            notifier
                .send_best_effort(
                    &Notification::new("Could not remove wallpaper")
                        .body(err.to_string())
                        .urgency(Urgency::Critical)
                        .icon("dialog-error"),
                )
                .await;
        }
    }
}

fn terminate_expected_pid(pid: u32, expected_bin: &str) -> bool {
    let expected_name = Path::new(expected_bin)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(expected_bin)
        .to_ascii_lowercase();
    let cmdline_path = format!("/proc/{pid}/cmdline");
    let Ok(bytes) = std::fs::read(cmdline_path) else {
        return false;
    };
    let lower = String::from_utf8_lossy(&bytes).to_ascii_lowercase();
    if !expected_name.is_empty() && !lower.contains(&expected_name) {
        return false;
    }
    let rc = unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
    rc == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn margins_account_for_reserved_top_bar_and_clamp_to_edges() {
        // 1920x1080 monitor with 34px top Waybar
        let m = compute_menu_margins(200, 100, 1920, 1080, [0, 34, 0, 0]);
        assert_eq!(m, MenuMargins { x: 200, y: 66 });

        // Click near bottom-right corner clamps within usable area
        let corner = compute_menu_margins(1915, 1075, 1920, 1080, [0, 34, 0, 0]);
        assert_eq!(
            corner,
            MenuMargins {
                x: (1920 - EST_MENU_WIDTH - EDGE_PADDING) as u32,
                y: (1080 - 34 - EST_MENU_HEIGHT - EDGE_PADDING) as u32,
            }
        );

        // Click inside reserved bar clamps to EDGE_PADDING
        let top = compute_menu_margins(2, 10, 1920, 1080, [0, 34, 0, 0]);
        assert_eq!(
            top,
            MenuMargins {
                x: EDGE_PADDING as u32,
                y: EDGE_PADDING as u32,
            }
        );
    }

    #[test]
    fn confirm_dialog_defaults_to_cancel_and_sanitizes_control_chars() {
        let args = build_confirm_delete_args("bad\nname\r.png", Some("DP-1"));
        assert!(args.contains(&"--select-index=1".to_string()));
        assert!(args.contains(&"--output=DP-1".to_string()));
        assert!(args.contains(&"--mesg=Delete bad name .png from rotation?".to_string()));
    }

    #[test]
    fn context_menu_args_include_cursor_local_anchor_and_namespace() {
        let args = build_context_menu_args(MenuMargins { x: 120, y: 240 }, Some("eDP-1"));
        assert!(args.contains(&"--anchor=top-left".to_string()));
        assert!(args.contains(&"--x-margin=120".to_string()));
        assert!(args.contains(&"--y-margin=240".to_string()));
        assert!(args.contains(&format!("--namespace={POPUP_NAMESPACE}")));
        assert!(args.contains(&"--output=eDP-1".to_string()));
    }
}
