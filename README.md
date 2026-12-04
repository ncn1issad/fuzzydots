# Fuzzydots

Fuzzydots is a themed Hyprland desktop configuration with an installer for
linking dotfiles into your home directory. The included **Catppuccin** theme
styles Hyprland, Waybar, Fuzzel, Dunst, Kitty, and Hyprlock. Choose any of the
four Catppuccin bases and fourteen accents. The default is Mocha with Lavender.
[Explore the Catppuccin theme](themes/catppuccin/README.md)

The desktop uses Fuzzyland, a Rust daemon and CLI, for interactive menus,
live battery and brightness widgets, audio and media keys, clipboard history,
and screenshots. Fuzzydots pins the backend as a Git submodule so you can
build the revision paired with these configs. [Fuzzyland](https://github.com/ncn1issad/fuzzyland)

## Quick start

Start with a Linux desktop running Hyprland 0.57 or newer with Lua config support.
Install Git, Python 3.10 or newer, UWSM, Waybar, Fuzzel, Dunst with its
`dunst.service` user unit, and Kitty. The default file-manager shortcut
opens Dolphin. JetBrains Mono and a Nerd Font
such as JetBrainsMono Nerd Font supply the theme's typography and bar icons.
The session launcher uses the systemd user manager available in a normal login.

### 1. Clone and preview

Choose a permanent location for the checkout. The installed symlinks point
into it.

```sh
git clone --recurse-submodules https://github.com/ncn1issad/fuzzydots.git
cd fuzzydots
./install --theme catppuccin --base mocha --accent lavender --dry-run
```

### 2. Build Fuzzyland

Install Rust with Cargo, `pkg-config`, and the libpulse development files
before building. The configs expect the binary at `~/.local/bin/fuzzyland`.
See the upstream guide for runtime tools and integrations.
[Fuzzyland build guide](https://github.com/ncn1issad/fuzzyland#build--install)

```sh
(
  cd fuzzyland || exit 1
  cargo build --release &&
    install -Dm755 target/release/fuzzyland "$HOME/.local/bin/fuzzyland"
)
```

### 3. Install and activate

If you previously enabled desktop services for Fuzzydots, follow the
[migration steps](themes/catppuccin/README.md#migrate-an-existing-install).
Run `./install` from the Fuzzydots root. Choose a base, then an accent and
any private overrides. Review the changes and confirm before applying them.
To keep an existing desktop setup alongside Fuzzydots, use a
[separate profile](#use-another-profile).

```sh
./install
```

Sign out of your graphical session, log in on a TTY, and start Fuzzydots.

```sh
exec "$HOME/.local/bin/fuzzydots-session"
```

UWSM loads `uwsm/env-fuzzydots` and starts Hyprland. The Fuzzydots session
target starts Waybar, Dunst, and Fuzzyland when installed and stops them at
logout. `Super + M` ends the session. A display manager that supports custom
sessions can use the installed `fuzzydots-session` launcher as its command.
For lock and idle handling, clipboard history, screenshots, and wallpaper
rotation, follow the [Catppuccin setup guide](themes/catppuccin/README.md#optional-integrations).

## Use another profile

Set `FUZZYDOTS_CONFIG_HOME` to keep Fuzzydots' desktop configs, theme, and UWSM
services separate from `~/.config` while desktop apps keep using your regular
XDG config, data, cache, and state directories (including browser profiles and
app data).

```sh
export FUZZYDOTS_CONFIG_HOME="$HOME/.config/fuzzydots-profile"
./install --theme catppuccin --base mocha --accent lavender
```

After signing out, export `FUZZYDOTS_CONFIG_HOME` in the TTY (or in a custom
session wrapper) and run `exec "$HOME/.local/bin/fuzzydots-session"`. Omit
`FUZZYDOTS_CONFIG_HOME` to return to the default profile. Inside an active
Fuzzydots session, `./install` also honors `FUZZYDOTS_CONFIG_HOME` so updates
target the active Fuzzydots profile instead of `~/.config`.

When switching an existing isolated profile to `FUZZYDOTS_CONFIG_HOME`, keep
its previous `XDG_STATE_HOME` when running the installer so it can update the
links it already owns. The session itself can use your regular app state.

If you want a fully isolated experiment with separate configuration, clipboard
history, app data, and state while sharing the installed executables, leave
`FUZZYDOTS_CONFIG_HOME` unset and set the same XDG paths when installing and
starting the profile:

```sh
export XDG_CONFIG_HOME="$HOME/.config/fuzzydots-experiment"
export XDG_CACHE_HOME="$HOME/.cache/fuzzydots-experiment"
export XDG_DATA_HOME="$HOME/.local/share/fuzzydots-experiment"
export XDG_STATE_HOME="$HOME/.local/state/fuzzydots-experiment"
./install --theme catppuccin --base latte --accent mauve
```

After signing out, export those paths in the TTY and run
`exec "$HOME/.local/bin/fuzzydots-session"`. Keep `XDG_RUNTIME_DIR` at its
login-provided value. The systemd user manager, D-Bus, and runtime sockets are
shared per Linux account, so switch profiles by logging out between sessions.
Separate Linux accounts provide isolation for concurrent sessions.

## Customize your setup

Put machine-specific config files under `local/` using paths relative to
the selected config root. Git ignores this directory, so you can keep it in
a separate private checkout or use it as a regular directory. Start with the example
below to set monitor layouts, scaling, or input options. Hyprland loads
the profile's `hypr/local.lua` after the shared config.

```sh
mkdir -p local/hypr
cp -n themes/catppuccin/config/hypr/local.example.lua local/hypr/local.lua
./install --theme catppuccin --base mocha --accent lavender --override hypr/local.lua
```

Edit your override in `local/`. Run `./install` to select overrides
interactively, or repeat `--override PATH` for each file you want. When you
use `--theme`, pass the overrides you want to keep on each run.

## What the installer changes

- Config files link into `$FUZZYDOTS_CONFIG_HOME` (falling back to
  `$XDG_CONFIG_HOME`, default `~/.config`) and scripts link into `~/.local/bin/`.
- The session launcher registers the selected profile's units in the systemd
  user runtime directory. UWSM activates them through the Fuzzydots session
  target.
- The installer renders shared palette-dependent files under `$XDG_STATE_HOME`
  or `~/.local/state/`, then links to them. Kitty, btop, Fuzzel, Hyprlock, and
  wlogout use theme files from pinned Catppuccin submodules.
- Existing files and symlinks that conflict with the install are renamed
  alongside their original paths with a `.fuzzydots-backup-…` suffix. If a
  backup is a symlink, keep its original target available to use it for
  recovery.
- The installer tracks the links it creates so you can rerun it after an
  update or change your selection. Use `--dry-run` to see the plan first.

If you're migrating from `hypr-mocha-dots`, save your machine-specific
settings under `local/` before installing.
[Migration notes](themes/catppuccin/README.md#migrate-an-existing-install)

## Update

From your Fuzzydots checkout, run the following commands.

```sh
git pull --ff-only
git submodule update --init --recursive
```

Rerun the installer with your chosen overrides to pick up any added or
removed config files. If the pinned Fuzzyland revision changed, rebuild it
using the steps above. Start a new Fuzzydots session to pick up changes to
its environment, services, and timers. To reload just the Fuzzyland daemon
from an active Fuzzydots session, run `systemctl --user restart fuzzydots-fuzzyland.service`.
