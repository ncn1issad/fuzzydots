# Catppuccin

The Catppuccin theme pairs a Lua Hyprland config with a styled Waybar, Fuzzel
launcher, Dunst notifications, Kitty terminal, and Hyprlock screen. Choose
Latte, Frappé, Macchiato, or Mocha, then one of the fourteen official accents.
Kitty and btop link to upstream themes for the selected base and follow its
published colors.
[Catppuccin](https://catppuccin.com/)

Install it from the Fuzzydots checkout using the project quick start.
[Fuzzydots quick start](../../README.md#quick-start)

## Optional integrations

### Lock and idle

Install Hyprlock and Hypridle. Once your Wayland session is running, enable
the packaged Hypridle user service.

```sh
systemctl --user enable --now hypridle.service
```

Waybar toggles the idle lock held by Fuzzyland. Catppuccin sets
`inhibit_lid_close = true` in the `[idle_inhibitor]` section, so the
lock also pauses lid-close suspend while active. For idle-only behavior, use
an override at `local/fuzzyland/config.toml` with `inhibit_lid_close = false`
in that section, install it, and restart `fuzzyland.service`.

Hyprlock can display the current wallpaper and MPRIS media controls. Install
Noto Sans Symbols 2 for the lock screen's media icons.

### Clipboard and screenshots

Install `wl-clipboard` and `cliphist` for clipboard history and `grim` and
`slurp` for screenshot capture. The theme enables Fuzzyland's clipboard watcher.
If your session already starts a `wl-paste --watch cliphist store` process,
remove that autostart entry and stop the process to avoid recording entries
twice. [Fuzzyland clipboard configuration](https://github.com/ncn1issad/fuzzyland#configuration)

### Wallpaper rotation

Place `awww` and `awww-daemon` in `~/.local/bin/`. Hyprland starts the renderer
on session startup. Build and install `fuzzywalls`, then enable the user
daemon for the desktop right-click menu. The timer picks a new image every
15 minutes. All bases share the wallpaper library in the example below.
[Fuzzywalls build and configuration](../../fuzzywalls/README.md)
[Catppuccin Mocha wallpaper collection](https://github.com/orangci/walls-catppuccin-mocha)

```sh
git clone https://github.com/orangci/walls-catppuccin-mocha \
  "$HOME/Pictures/Wallpapers/Catppuccin Mocha"
systemctl --user daemon-reload
systemctl --user enable --now fuzzywalls.service
systemctl --user enable --now catppuccin-wallpaper.timer
```

Right-click an empty part of the desktop to skip the current wallpaper or
confirm its removal. Set `wallpapers_dir` in a private
`local/fuzzywalls/config.toml` override to use a different library.

### Audio, network, and power

- Fuzzyland's audio controls use PulseAudio or PipeWire with PulseAudio
  compatibility. The optional EasyEffects unit uses PipeWire and
  WirePlumber.
- The Wi-Fi and Bluetooth menus use NetworkManager and BlueZ. Install the
  NetworkManager applet if you want to use the included autostart entry.
- Fuzzyland uses UPower for battery status and the Power Profiles D-Bus
  service for power profiles. External monitor brightness requires DDC/CI
  support and access to the `/dev/i2c-*` devices.
  [Fuzzyland backends](https://github.com/ncn1issad/fuzzyland#subsystems--native-backends)

## Migrate from hypr-mocha-dots

If you already have a `~/.config/hypr/local.lua`, copy it to
`local/hypr/local.lua` in the Fuzzydots checkout before installing. Select
it using `./install --theme catppuccin --override hypr/local.lua`.

If you enabled Fuzzyland or EasyEffects from the old checkout, inspect the
symlinks under `~/.config/systemd/user/graphical-session.target.wants/`.
For each existing link that points into the old checkout, repoint it to the
matching unit in the parent directory after installing Fuzzydots. For
example, for Fuzzyland run the following commands.

```sh
ln -sfn ../fuzzyland.service \
  "$HOME/.config/systemd/user/graphical-session.target.wants/fuzzyland.service"
systemctl --user daemon-reload
```

Keep the old checkout until your desktop and user units resolve through
the new config paths. Installer backups that are symlinks still need their
original targets if you plan to use them for recovery.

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
