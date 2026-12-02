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
Install Git, Python 3.10 or newer, Waybar, Fuzzel, Dunst, and Kitty. The
default file-manager shortcut opens Dolphin. JetBrains Mono and a Nerd Font
such as JetBrainsMono Nerd Font supply the theme's typography and bar icons.
The commands below use a systemd user session and the default `~/.config`
path expected by the theme.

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

Run `./install` from the Fuzzydots root. Choose a base, then an accent and
any private overrides. Review the changes and confirm before applying them.

```sh
./install
```

From a terminal in your graphical session, reload the user units, enable
Fuzzyland, and reload Hyprland.

```sh
systemctl --user daemon-reload
systemctl --user enable --now fuzzyland.service
hyprctl reload
```

Restart Waybar and Dunst if they're already running. If your session
doesn't start them, add them to your session startup.
For lock and idle handling, clipboard history, screenshots, and wallpaper
rotation, follow the [Catppuccin setup guide](themes/catppuccin/README.md#optional-integrations).

## Customize your setup

Put machine-specific config files under `local/` using paths relative to
`~/.config/`. Git ignores this directory, so you can keep it in a separate
private checkout or use it as a regular directory. Start with the example
below to set monitor layouts, scaling, or input options. Hyprland loads
the installed `~/.config/hypr/local.lua` after the shared config.

```sh
mkdir -p local/hypr
cp -n themes/catppuccin/config/hypr/local.example.lua local/hypr/local.lua
./install --theme catppuccin --base mocha --accent lavender --override hypr/local.lua
```

Edit your override in `local/`. Run `./install` to select overrides
interactively, or repeat `--override PATH` for each file you want. When you
use `--theme`, pass the overrides you want to keep on each run.

## What the installer changes

- Config files link into `~/.config/` and scripts link into `~/.local/bin/`.
  The installer honors `$XDG_CONFIG_HOME` for config links, while some desktop
  components use paths under `~/.config/` directly.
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
settings under `local/` before installing and check that your enabled user
units resolve to the new files before retiring the old checkout.
[Migration notes](themes/catppuccin/README.md#migrate-from-hypr-mocha-dots)

## Update

From your Fuzzydots checkout, run the following commands.

```sh
git pull --ff-only
git submodule update --init --recursive
```

Rerun the installer with your chosen overrides to pick up any added or
removed config files. If the pinned Fuzzyland revision changed, rebuild it
using the steps above and run `systemctl --user restart fuzzyland.service`.
Reload the user units if an update changes a service or timer.
