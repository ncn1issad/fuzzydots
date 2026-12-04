# Catppuccin

The Catppuccin theme pairs a Lua Hyprland config with a styled Waybar, Fuzzel
launcher, Dunst notifications, Kitty terminal, and Hyprlock screen. Choose
Latte, Frappé, Macchiato, or Mocha, then one of the fourteen official accents.
Kitty, btop, and Hyprlock load the upstream palette for the selected base.
Fuzzel and wlogout also use the selected accent's upstream theme, including
wlogout's icons. Fuzzydots supplies the app settings, lock screen layout and
media controls, and logout actions.
[Catppuccin](https://catppuccin.com/)

Install it from the Fuzzydots checkout using the project quick start.
[Fuzzydots quick start](../../README.md#quick-start)

In the Fuzzydots UWSM session, Dolphin, Easy Effects 8, and other apps
that use KDE's color-scheme manager default to your selected Catppuccin
base and accent. Sign out and back in once after installing this setting.
A color scheme explicitly selected in KDE's user settings or in an app
takes precedence.

## Optional integrations

Set optional services in a profile-specific UWSM environment file. For an
installer-managed override, create `local/uwsm/env-fuzzydots.d/90-local`
and select it with `--override uwsm/env-fuzzydots.d/90-local`. You can also
create `uwsm/env-fuzzydots.d/90-local` directly in the profile's config root.
Add the exports for the integrations you want and start a new Fuzzydots session.

### Lock and idle

Install Hyprlock and Hypridle. To start the idle listeners in this profile,
add the following line to its UWSM environment file.

```sh
export FUZZYDOTS_HYPRIDLE=1
```

The installed `fuzzyland/config.toml` has independent `[idle.on_battery]` and
`[idle.plugged_in]` settings. Set a flag to `false` to skip that action in
the selected power state.

| Flag | When it runs |
| --- | --- |
| `dim` | 2½ minutes idle |
| `lock` | 5 minutes idle |
| `display_off` | 5½ minutes idle |
| `suspend` | 30 minutes idle |
| `lid_lock` | When the lid closes |
| `lid_suspend` | When the lid closes |

The theme enables all six flags in both profiles. With
`[idle] manage_lid = true`, the Fuzzyland daemon handles lid close from these
settings, including when docked. Set `manage_lid = false` to use logind's lid
policy. Hypridle still locks before system sleep.

Keep custom settings in your `local/fuzzyland/config.toml` override and
restart `fuzzydots-fuzzyland.service` after applying it so lid close uses the new
settings. Hypridle checks the current power source at each idle timeout.
Restart `fuzzydots-hypridle.service` after updating its listener configuration.

Waybar toggles the idle lock held by Fuzzyland. Catppuccin sets
`inhibit_lid_close = true` in the `[idle_inhibitor]` section, so the
lock also pauses lid-close actions while active. For idle-only behavior, use
an override at `local/fuzzyland/config.toml` with `inhibit_lid_close = false`
in that section, install it, and restart `fuzzydots-fuzzyland.service`.

Hyprlock can display the current wallpaper and MPRIS media controls. Install
Noto Sans Symbols 2 for the lock screen's media icons.

### Clipboard and screenshots

Install `wl-clipboard` and `cliphist` for clipboard history and `grim` and
`slurp` for screenshot capture. The theme enables Fuzzyland's clipboard watcher.
If your session already starts a `wl-paste --watch cliphist store` process,
remove that autostart entry and stop the process to avoid recording entries
twice. [Fuzzyland clipboard configuration](https://github.com/ncn1issad/fuzzyland#configuration)

### Wallpaper rotation

Place `awww` and `awww-daemon` in `~/.local/bin/`. The Fuzzydots session
starts the renderer when installed. Build and install `fuzzywalls` in
`~/.local/bin/`. Add `export FUZZYDOTS_WALLPAPERS=1` to the profile's UWSM
environment file to enable the desktop right-click menu and rotate the
wallpaper every 15 minutes. All bases share this library by default.
[Fuzzywalls build and configuration](../../fuzzywalls/README.md)
[Catppuccin Mocha wallpaper collection](https://github.com/orangci/walls-catppuccin-mocha)

```sh
git clone https://github.com/orangci/walls-catppuccin-mocha \
  "$HOME/Pictures/Wallpapers/Catppuccin Mocha"
```

Right-click an empty part of the desktop to skip the current wallpaper or
confirm its removal. Set `wallpapers_dir` in a private
`local/fuzzywalls/config.toml` override to use a different library. Set
`greeter_cache` in that override if this profile should publish wallpapers
to a shared SDDM greeter cache. Set `fallback` to an image to use when the
renderer has no active wallpaper.

### Audio, network, and power

- Fuzzyland's audio controls use PulseAudio or PipeWire with PulseAudio
  compatibility. The optional EasyEffects unit uses PipeWire and
  WirePlumber. Set `export FUZZYDOTS_EASYEFFECTS=1` in the profile's UWSM
  environment file to start EasyEffects there.
- The Wi-Fi and Bluetooth menus use NetworkManager and BlueZ. The Fuzzydots
  session skips the NetworkManager applet's XDG autostart entry.
- Waybar shows one network indicator with zero or one Wi-Fi adapter, preferring
  Ethernet when connected. With two or more Wi-Fi adapters, it shows two Wi-Fi
  slots and a separate Ethernet icon when wired networking is active.
- Fuzzyland uses UPower for battery status and the Power Profiles D-Bus
  service for power profiles. External monitor brightness requires DDC/CI
  support and access to the `/dev/i2c-*` devices.
  [Fuzzyland backends](https://github.com/ncn1issad/fuzzyland#subsystems--native-backends)

## Migrate an existing install

If you already have a `~/.config/hypr/local.lua`, copy it to
`local/hypr/local.lua` in the Fuzzydots checkout before installing. Select
it using `./install --theme catppuccin --override hypr/local.lua`.

Before rerunning the installer, disable the old graphical-session units
you enabled for Fuzzydots. For example, disable the old Fuzzyland unit with
this command.

```sh
systemctl --user disable fuzzyland.service
```

Do the same for any of `fuzzywalls.service`, `catppuccin-wallpaper.timer`,
`easyeffects.service`, `hypridle.service`, `waybar.service`, or `dunst.service`
that you enabled for this setup. Remove any duplicate launches from your
local Hyprland overrides or legacy autostart files. Restore desired optional
services through the profile's UWSM environment file, then sign out and
start `fuzzydots-session`. Keep the old checkout while you still need any
installer backups that link into it.

If you remove the shared wlogout layout while moving Fuzzydots to another
profile, check the logout action used by your other sessions. The packaged
layout may use `loginctl terminate-user`, which ends every login for your
account. For Hyprland under UWSM, use `uwsm stop` to return to the greeter.

## Keybinds

| Bind | Action |
| --- | --- |
| `Super + Return` | Terminal (`kitty`) |
| `Super + D` | App launcher (`fuzzel`) |
| `Super + E` | File manager (`dolphin`) |
| `Super + Q` | Close window |
| `Super + V` | Toggle floating |
| `Super + Shift + V` | Clipboard history (`fuzzyland clipboard` / `cliphist`, also in Waybar center pill — `Shift+Del` delete, `Ctrl+Shift+Del` clear) |
| `Super + Arrows` | Focus window (`+ Shift` to move) |
| `Super + 1–0` / `PgUp` `PgDn` | Switch workspace (`+ Shift` to move window) |
| `Super + S` | Toggle scratchpad (`+ Shift` to send window) |
| `Print` | Screenshot region to clipboard (`+ Super` for `fuzzyland screenshot menu`) |
| `Super + L` | Lock screen (`hyprlock` via `loginctl lock-session`) |
| `Super + M` | Exit session |
