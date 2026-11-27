use fuzzywalls::config::Config;
use fuzzywalls::daemon::{acquire_daemon_lock_at, serve_ipc_listener, DaemonState};
use fuzzywalls::ipc::{try_send_request_to, IpcRequest};
use fuzzywalls::wallpaper::{RetryPolicy, WallpaperService};
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use tokio::net::UnixListener;
use tokio::sync::watch;

fn fast_retry() -> RetryPolicy {
    RetryPolicy {
        query_attempts: 2,
        query_delay: Duration::from_millis(10),
        sync_attempts: 2,
        sync_delay: Duration::from_millis(10),
    }
}

/// Creates a fake `awww` executable script backed by a state file and call log.
fn create_fake_awww(dir: &Path, state_file: &Path, log_file: &Path) -> PathBuf {
    let script_path = dir.join("fake-awww");
    let script = format!(
        r#"#!/usr/bin/env bash
set -euo pipefail
state_file="{state}"
log_file="{log}"
echo "$*" >> "$log_file"

cmd="${{1:-}}"
shift || true

if [[ "$cmd" == "query" ]]; then
    if [[ -f "$state_file" ]]; then
        cat "$state_file"
        exit 0
    fi
    echo "daemon not running" >&2
    exit 1
fi

if [[ "$cmd" == "img" ]]; then
    output=""
    while [[ $# -gt 0 ]]; do
        case "$1" in
            --outputs=*)
                output="${{1#--outputs=}}"
                shift
                ;;
            --outputs)
                output="$2"
                shift 2
                ;;
            --transition-type=*|--transition-type)
                if [[ "$1" == "--transition-type" ]]; then
                    shift 2
                else
                    shift
                fi
                ;;
            --)
                shift
                break
                ;;
            *)
                break
                ;;
        esac
    done
    img="${{1:?missing image}}"
    if [[ -n "$output" ]]; then
        tmp="${{state_file}}.tmp"
        grep -v ": $output: " "$state_file" > "$tmp" || true
        echo ": $output: 1920x1080, scale: 1, currently displaying: image: $img" >> "$tmp"
        mv "$tmp" "$state_file"
    else
        echo ": DP-1: 2560x1440, scale: 1, currently displaying: image: $img" > "$state_file"
    fi
    exit 0
fi

echo "unknown command: $cmd" >&2
exit 1
"#,
        state = state_file.display(),
        log = log_file.display(),
    );
    fs::write(&script_path, script).unwrap();
    fs::set_permissions(&script_path, fs::Permissions::from_mode(0o755)).unwrap();
    script_path
}

fn fuzzywalls_bin() -> &'static str {
    env!("CARGO_BIN_EXE_fuzzywalls")
}

#[test]
fn cli_standalone_full_workflow_and_safety_guards() {
    let tmp = tempfile::tempdir().unwrap();
    let runtime = tmp.path().join("runtime");
    let cfg_home = tmp.path().join("config");
    let walls = tmp.path().join("wallpapers");
    let nested = walls.join("nested");
    let cache = tmp.path().join("greeter-cache");
    let outside = tmp.path().join("outside");
    fs::create_dir_all(&runtime).unwrap();
    fs::create_dir_all(cfg_home.join("fuzzywalls")).unwrap();
    fs::create_dir_all(&nested).unwrap();
    fs::create_dir_all(&cache).unwrap();
    fs::create_dir_all(&outside).unwrap();

    let w1 = fs::canonicalize(&walls).unwrap().join("one.png");
    let w2 = fs::canonicalize(&nested).unwrap().join("two.webp");
    let txt = fs::canonicalize(&walls).unwrap().join("readme.txt");
    let ext = fs::canonicalize(&outside).unwrap().join("external.png");
    let fallback = fs::canonicalize(&outside).unwrap().join("fallback.png");
    fs::write(&w1, b"wall-one").unwrap();
    fs::write(&w2, b"wall-two").unwrap();
    fs::write(&txt, b"not an image").unwrap();
    fs::write(&ext, b"outside").unwrap();
    fs::write(&fallback, b"fallback-bytes").unwrap();
    symlink(&w1, walls.join("alias.png")).unwrap();

    let state_file = tmp.path().join("awww.state");
    let log_file = tmp.path().join("awww.log");
    let fake_awww = create_fake_awww(tmp.path(), &state_file, &log_file);

    // Write flat config.toml
    fs::write(
        cfg_home.join("fuzzywalls/config.toml"),
        format!(
            "wallpapers_dir = \"{}\"\nawww_bin = \"{}\"\ngreeter_cache = \"{}\"\nfallback = \"{}\"\n",
            walls.display(),
            fake_awww.display(),
            cache.display(),
            fallback.display(),
        ),
    )
    .unwrap();

    let run_cli = |args: &[&str]| {
        Command::new(fuzzywalls_bin())
            .args(args)
            .env("XDG_RUNTIME_DIR", &runtime)
            .env("XDG_CONFIG_HOME", &cfg_home)
            .env_remove("WALLPAPERS_DIR")
            .env_remove("AWWW_BIN")
            .env_remove("GREETER_CACHE")
            .output()
            .unwrap()
    };

    // 1. `current` falls back when awww is not ready
    let out = run_cli(&["current"]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        fallback.display().to_string()
    );

    // 2. Seed awww state with w1 and verify `current` prints w1
    fs::write(
        &state_file,
        format!(
            ": DP-1: 2560x1440, scale: 1, currently displaying: image: {}\n",
            w1.display()
        ),
    )
    .unwrap();

    let out = run_cli(&["current"]);
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        w1.display().to_string()
    );

    // 3. `publish-current` publishes w1 atomically with mode 0640
    let out = run_cli(&["publish-current"]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(fs::read(cache.join("current")).unwrap(), b"wall-one");
    let mode = fs::metadata(cache.join("current"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o640);

    // 4. `rotate` switches from w1 to w2 (excluding currently displayed w1) and publishes w2
    let out = run_cli(&["rotate"]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = run_cli(&["current"]);
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        w2.display().to_string()
    );
    assert_eq!(fs::read(cache.join("current")).unwrap(), b"wall-two");

    // 5. `sync-output HDMI-A-1` copies DP-1's wallpaper to HDMI-A-1 with --transition-type=none
    fs::write(
        &state_file,
        format!(
            ": DP-1: 2560x1440, scale: 1, currently displaying: image: {}\n: HDMI-A-1: 1920x1080, scale: 1, currently displaying: color: 000000\n",
            w2.display()
        ),
    )
    .unwrap();
    let out = run_cli(&["sync-output", "HDMI-A-1"]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let log = fs::read_to_string(&log_file).unwrap();
    assert!(
        log.contains(&format!(
            "img --outputs=HDMI-A-1 --transition-type=none -- {}",
            w2.display()
        )),
        "log was:\n{log}"
    );

    // 6. Safety guards on `remove`
    assert!(!run_cli(&["remove", ext.to_str().unwrap()]).status.success());
    assert!(!run_cli(&["remove", txt.to_str().unwrap()]).status.success());
    assert!(
        !run_cli(&["remove", walls.join("alias.png").to_str().unwrap()])
            .status
            .success()
    );
    assert!(ext.exists());
    assert!(txt.exists());
    assert!(walls.join("alias.png").exists());

    // 7. `remove-current` deletes w2, rotates to w1, prints removed path
    let out = run_cli(&["remove-current"]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        w2.display().to_string()
    );
    assert!(!w2.exists());
    let out = run_cli(&["current"]);
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        w1.display().to_string()
    );
    assert_eq!(fs::read(cache.join("current")).unwrap(), b"wall-one");

    // 8. Last image guard refuses to delete w1
    let out = run_cli(&["remove-current"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("last remaining wallpaper"));
    assert!(w1.exists());
}

#[tokio::test]
async fn daemon_ipc_routes_commands_and_enforces_single_instance_lock() {
    let tmp = tempfile::tempdir().unwrap();
    let runtime = tmp.path().join("runtime");
    let walls = tmp.path().join("walls");
    let cache = tmp.path().join("cache");
    fs::create_dir_all(&runtime).unwrap();
    fs::create_dir_all(&walls).unwrap();
    fs::create_dir_all(&cache).unwrap();

    let w1 = fs::canonicalize(&walls).unwrap().join("a.png");
    let w2 = fs::canonicalize(&walls).unwrap().join("b.png");
    fs::write(&w1, b"A").unwrap();
    fs::write(&w2, b"B").unwrap();

    let state_file = tmp.path().join("awww.state");
    let log_file = tmp.path().join("awww.log");
    let fake_awww = create_fake_awww(tmp.path(), &state_file, &log_file);
    fs::write(
        &state_file,
        format!(
            ": DP-1: 2560x1440, scale: 1, currently displaying: image: {}\n",
            w1.display()
        ),
    )
    .unwrap();

    // Single-instance lock refuses a second non-replace lock
    let _guard1 = acquire_daemon_lock_at(&runtime, false).unwrap();
    let second = acquire_daemon_lock_at(&runtime, false);
    assert!(second.is_err());

    let cfg = Config {
        wallpapers_dir: walls,
        awww_bin: fake_awww,
        greeter_cache: Some(cache.clone()),
        fallback: None,
    };

    let sock_path = runtime.join("daemon.sock");
    let listener = UnixListener::bind(&sock_path).unwrap();
    let daemon_state = DaemonState::new(
        cfg.clone(),
        WallpaperService::with_options(fast_retry(), Some(runtime.join("mutation.lock"))),
    );
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let server = tokio::spawn(serve_ipc_listener(listener, daemon_state, shutdown_rx));

    // Rotate through IPC socket
    let code = try_send_request_to(
        &sock_path,
        &IpcRequest::Rotate {
            overrides: None,
            config: Some(cfg.clone()),
        },
    )
    .await
    .unwrap();
    assert_eq!(code, Some(0));
    assert_eq!(fs::read(cache.join("current")).unwrap(), b"B");

    // Current through IPC socket
    let code = try_send_request_to(
        &sock_path,
        &IpcRequest::Current {
            config: Some(cfg.clone()),
        },
    )
    .await
    .unwrap();
    assert_eq!(code, Some(0));

    // Shutdown IPC server and verify transparent standalone fallback (returns None)
    let _ = shutdown_tx.send(true);
    server.await.unwrap().unwrap();
    let _ = fs::remove_file(&sock_path);

    let fallback = try_send_request_to(&sock_path, &IpcRequest::Ping)
        .await
        .unwrap();
    assert_eq!(fallback, None);
}

#[tokio::test]
async fn fuzzel_menu_requires_explicit_confirmation_and_prevents_overlapping_menus() {
    use fuzzywalls::menu::MenuController;
    use fuzzywalls::notify::Notifier;
    use fuzzywalls::wayland::{DesktopClick, BTN_LEFT, BTN_RIGHT};
    use std::sync::Arc;

    let tmp = tempfile::tempdir().unwrap();
    let walls = tmp.path().join("walls");
    fs::create_dir_all(&walls).unwrap();
    let w1 = fs::canonicalize(&walls).unwrap().join("first.png");
    let w2 = fs::canonicalize(&walls).unwrap().join("second.png");
    fs::write(&w1, b"111").unwrap();
    fs::write(&w2, b"222").unwrap();

    let state_file = tmp.path().join("awww.state");
    let log_file = tmp.path().join("awww.log");
    let fake_awww = create_fake_awww(tmp.path(), &state_file, &log_file);
    fs::write(
        &state_file,
        format!(
            ": DP-1: 2560x1440, scale: 1, currently displaying: image: {}\n",
            w1.display()
        ),
    )
    .unwrap();

    // Fake fuzzel script that responds according to a queue file (one line per invocation),
    // or sleeps if the line is "sleep".
    let queue_file = tmp.path().join("fuzzel.queue");
    let fuzzel_log = tmp.path().join("fuzzel.log");
    let fake_fuzzel = tmp.path().join("fake-fuzzel");
    fs::write(
        &fake_fuzzel,
        format!(
            r#"#!/usr/bin/env bash
set -euo pipefail
echo "$*" >> "{log}"
cat >/dev/null
next=$(head -n 1 "{queue}" || true)
tail -n +2 "{queue}" > "{queue}.tmp" || true
mv "{queue}.tmp" "{queue}"
if [[ "$next" == "sleep" ]]; then
    trap 'echo killed >> "{log}"; exit 143' TERM
    sleep 10 &
    wait $!
    exit 0
fi
if [[ -z "$next" || "$next" == "cancel" ]]; then
    exit 1
fi
printf '%s\n' "$next"
"#,
            log = fuzzel_log.display(),
            queue = queue_file.display(),
        ),
    )
    .unwrap();
    fs::set_permissions(&fake_fuzzel, fs::Permissions::from_mode(0o755)).unwrap();

    let cfg = Arc::new(Config {
        wallpapers_dir: walls,
        awww_bin: fake_awww,
        greeter_cache: None,
        fallback: None,
    });
    let service =
        WallpaperService::with_options(fast_retry(), Some(tmp.path().join("mutation.lock")));
    let notifier = Arc::new(Notifier::new());
    let menu = MenuController::with_fuzzel_bin(fake_fuzzel.display().to_string());

    let click = DesktopClick {
        button: BTN_RIGHT,
        x: 300,
        y: 250,
        output_name: Some("DP-1".to_string()),
        surface_width: 1920,
        surface_height: 1080,
    };

    // 1. Choose "Remove from rotation" (1) then "Cancel" (1) -> file must NOT be deleted.
    fs::write(&queue_file, "1\n1\n").unwrap();
    menu.handle_desktop_click(
        click.clone(),
        Arc::clone(&cfg),
        Arc::clone(&service),
        Arc::clone(&notifier),
    );
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert!(
        w1.exists(),
        "Cancelling confirmation must not delete wallpaper"
    );

    // 2. Choose "Remove from rotation" (1) then "Yes, delete wallpaper" (0) -> w1 deleted & rotated to w2.
    fs::write(&queue_file, "1\n0\n").unwrap();
    menu.handle_desktop_click(
        click.clone(),
        Arc::clone(&cfg),
        Arc::clone(&service),
        Arc::clone(&notifier),
    );
    for _ in 0..40 {
        if !w1.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(!w1.exists(), "Confirmed deletion should remove w1");
    assert_eq!(service.current(&cfg).await.unwrap(), w2);

    // 3. Overlapping menu test: start a sleeping menu, then dismiss via left-click.
    fs::write(&queue_file, "sleep\n").unwrap();
    menu.handle_desktop_click(
        click,
        Arc::clone(&cfg),
        Arc::clone(&service),
        Arc::clone(&notifier),
    );
    tokio::time::sleep(Duration::from_millis(150)).await;
    menu.handle_desktop_click(
        DesktopClick {
            button: BTN_LEFT,
            x: 10,
            y: 10,
            output_name: Some("DP-1".to_string()),
            surface_width: 1920,
            surface_height: 1080,
        },
        Arc::clone(&cfg),
        Arc::clone(&service),
        Arc::clone(&notifier),
    );
    tokio::time::sleep(Duration::from_millis(150)).await;
    let flog = fs::read_to_string(&fuzzel_log).unwrap();
    assert!(
        flog.contains("killed"),
        "Expected active fuzzel to be terminated on dismiss; log:\n{flog}"
    );
}
