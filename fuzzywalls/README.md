# `fuzzywalls`

A fast, theme-agnostic, single-binary **Rust** wallpaper daemon, Wayland desktop context menu, and CLI for **`awww`** and **Fuzzel**.

Fuzzywalls runs wallpaper rotation and the desktop menu in one native binary.

## Features

- **Single binary (`fuzzywalls`)** — runs as a single-instance user session daemon (`fuzzywalls daemon`) and thin CLI subcommands.
- **Daemon IPC + standalone fallback** — CLI subcommands communicate with `$XDG_RUNTIME_DIR/fuzzywalls/daemon.sock` (newline-delimited JSON). If the daemon is not running yet, every CLI subcommand transparently falls back to direct execution.
- **Serialized mutations** — both daemon and standalone CLI invocations coordinate through an in-process async mutex and a cross-process advisory lock (`$XDG_RUNTIME_DIR/fuzzywalls/mutation.lock`).
- **Native Wayland BOTTOM-layer click catchers** — speaks Wayland wire protocol directly (`wl_compositor`, `wl_shm`, `zwlr_layer_shell_v1`, `wp_viewporter`, `wp_cursor_shape_manager_v1`, `wl_seat`, `wl_output`) to maintain transparent, full-output BOTTOM-layer surfaces with live monitor hotplug. Ordinary windows sit above the BOTTOM layer and never lose clicks.
- **Cursor-local Fuzzel context menu + safe delete confirmation** — right-clicking empty desktop space opens a cursor-local Fuzzel menu (`Skip wallpaper`, `Remove from rotation`), using Hyprland IPC reserved zones when available. Deleting requires an explicit centered confirmation dialog defaulting to `Cancel`, prevents overlapping menus, and sends desktop notifications (`org.freedesktop.Notifications` via D-Bus with `notify-send` fallback).
- **Safe wallpaper management** — recursive discovery of supported regular images (`.png`, `.jpg`, `.jpeg`, `.webp`, `.gif`), random selection excluding currently displayed wallpapers where possible, strict safe removal (regular supported image inside the library + last-image guard), output sync, and optional atomic SDDM greeter-cache publishing (`0640`).

## Build & Install

### Prerequisites

- Rust toolchain (`rustc` / `cargo`)
- Runtime tools: `awww` (wallpaper renderer), `fuzzel` (desktop context menu), optional `notify-send` fallback

### Compile

```bash
cd fuzzywalls
cargo build --release
install -Dm755 target/release/fuzzywalls "$HOME/.local/bin/fuzzywalls"
```

The compiled binary is written to `target/release/fuzzywalls`.

### Testing

```bash
cd fuzzywalls
cargo test
```

## CLI Reference

```text
fuzzywalls
├── daemon [--replace]       Run the single-instance user daemon and desktop right-click catcher
├── current                  Print the active wallpaper path, or the optional configured fallback
├── rotate                   Rotate to a random wallpaper (excluding currently displayed if possible)
├── sync-output <OUTPUT>     Sync a newly connected output to another output's active wallpaper
├── publish-current          Atomically publish the active wallpaper to the optional greeter cache
├── remove <PATH>            Safely delete a regular supported image from the library (rotates if displayed)
└── remove-current           Safely delete the currently displayed wallpaper and rotate
```

## Configuration

`fuzzywalls` works out of the box with theme-neutral defaults. Create `$XDG_CONFIG_HOME/fuzzywalls/config.toml` (defaults to `~/.config/fuzzywalls/config.toml`) with flat optional keys (all expand leading `~` / `~/`):

```toml
# Directory scanned recursively for .png, .jpg, .jpeg, .webp, .gif
wallpapers_dir = "~/Pictures/Wallpapers"

# Path or binary name for awww (default: "awww" on PATH, falling back to "~/.local/bin/awww")
awww_bin = "awww"

# Optional SDDM greeter cache directory; if unset or missing, publishing is skipped.
# When set and present, active library wallpapers are atomically copied to <dir>/current (mode 0640).
# greeter_cache = "/var/cache/sddm-desktop-wallpaper"

# Optional fallback path printed by `fuzzywalls current` when no active wallpaper is reported.
# fallback = "/usr/share/backgrounds/default.png"
```

### Environment Overrides

For compatibility with existing setups, non-empty environment variables override `config.toml`:

- `WALLPAPERS_DIR` — overrides `wallpapers_dir`
- `AWWW_BIN` — overrides `awww_bin`
- `GREETER_CACHE` — overrides `greeter_cache`

## Layer Namespaces & Compositor Rules

`fuzzywalls` uses the following `zwlr_layer_shell_v1` namespaces:

- `fuzzywalls` — per-output transparent `BOTTOM`-layer desktop click catcher
- `fuzzywalls-popup` — cursor-local Fuzzel desktop context menu (`OVERLAY` layer)
- `fuzzywalls-dialog` — centered Fuzzel delete confirmation dialog (`OVERLAY` layer)

In Hyprland, disable layer animations for `^fuzzywalls(-popup|-dialog)?$` to keep the cursor-local popup snappy.

The desktop menu and confirmation dialog inherit your Fuzzel theme.
