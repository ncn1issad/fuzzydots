# Fuzzydots

Fuzzyland lives in `fuzzyland/` as a Git submodule. Shared themes live in
`themes/`, and the optional private checkout at `local/` contains per-machine
config files relative to `~/.config/`.

## Install a theme

On Linux with Python 3.10 or newer, run `./install` to choose a theme and select
individual private override files. `local/hypr/local.lua`, for example, installs
as `~/.config/hypr/local.lua` and is loaded by Mocha's Hyprland config.

```sh
./install --theme mocha --dry-run
./install --theme mocha --override hypr/local.lua
```

The installer previews changes before applying them. It links config files into
`~/.config/` (or `$XDG_CONFIG_HOME`) and scripts into `~/.local/bin/`. It saves
conflicting files and directory links next to their original paths with a
`.fuzzydots-backup-…` suffix. A replaced directory link's old contents are still
available through that backup. Rerun the installer to switch themes or override
selections. Keep the checkout in place so the installed links continue to work.

Mocha's runtime config expects the default `~/.config/` location. Run
`git submodule update --init` to fetch Fuzzyland. For the backend binary,
desktop dependencies, and service activation, see the
[Fuzzyland build instructions](fuzzyland/README.md#build--install) and
[Mocha setup guide](themes/mocha/README.md#quick-setup).
