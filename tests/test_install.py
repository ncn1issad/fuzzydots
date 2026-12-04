import contextlib
from importlib.machinery import SourceFileLoader
from importlib.util import module_from_spec, spec_from_loader
import io
import json
import os
from pathlib import Path
import stat
import subprocess
import sys
import tempfile
import unittest
from unittest import mock


REPO_ROOT = Path(__file__).resolve().parent.parent
INSTALL_PATH = REPO_ROOT / "install"


def load_install_module():
    loader = SourceFileLoader("fuzzydots_install", str(INSTALL_PATH))
    spec = spec_from_loader(loader.name, loader)
    module = module_from_spec(spec)
    sys.modules[loader.name] = module
    loader.exec_module(module)
    return module


INSTALL = load_install_module()


def make_palette_data():
    return {
        "default_base": "mocha",
        "default_accent": "lavender",
        "accents": ["mauve", "lavender"],
        "bases": {
            "latte": {
                "mauve": "#8839ef",
                "lavender": "#7287fd",
                "base": "#eff1f5",
                "text": "#4c4f69",
            },
            "mocha": {
                "mauve": "#cba6f7",
                "lavender": "#b4befe",
                "base": "#1e1e2e",
                "text": "#cdd6f4",
            },
        },
        "upstream": {
            "btop/themes/catppuccin.theme": "vendor/btop/themes/catppuccin_@{flavor}.theme",
            "fuzzel/catppuccin.ini": "vendor/fuzzel/themes/catppuccin-@{flavor}/@{accent_name}.ini",
            "kitty/current-theme.conf": "vendor/kitty/themes/@{flavor}.conf",
        },
    }


def write_text(path: Path, text: str, mode: int | None = None):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")
    if mode is not None:
        path.chmod(mode)


def create_synthetic_checkout(
    root: Path,
    *,
    include_catppuccin: bool = True,
    include_mocha: bool = True,
    include_other: bool = False,
    include_vendor_files: bool = True,
    include_local: bool = False,
):
    if include_catppuccin:
        cat = root / "themes" / "catppuccin"
        write_text(cat / "palette.json", json.dumps(make_palette_data(), indent=2) + "\n")
        write_text(
            cat / "config" / "waybar" / "palette.css.template",
            "/* @{flavor} */\n"
            "@define-color accent @{accent};\n"
            "@define-color base @{base};\n"
            "/* hex=@{accent_hex} rgb=@{accent_rgb} base_hex=@{base_hex} base_rgb=@{base_rgb} */\n",
        )
        write_text(cat / "config" / "waybar" / "style.css", "@import 'palette.css';\n")
        write_text(
            cat / "config" / "fuzzel" / "fuzzel.ini.template",
            "[main]\ninclude=@{config_dir}/fuzzel/catppuccin.ini\nwidth=31\n",
        )
        write_text(cat / "bin" / "helper-script", "#!/bin/sh\necho hi\n", mode=0o755)
        if include_vendor_files:
            for flavor in ("latte", "mocha"):
                write_text(
                    cat / "vendor" / "btop" / "themes" / f"catppuccin_{flavor}.theme",
                    f"# btop {flavor}\n",
                )
                write_text(
                    cat / "vendor" / "kitty" / "themes" / f"{flavor}.conf",
                    f"# kitty {flavor}\n",
                )
                for accent in ("lavender", "mauve"):
                    write_text(
                        cat / "vendor" / "fuzzel" / "themes" / f"catppuccin-{flavor}" / f"{accent}.ini",
                        f"# fuzzel {flavor}/{accent}\n",
                    )

    if include_mocha:
        mocha = root / "themes" / "mocha"
        write_text(mocha / "config" / "waybar" / "style.css", "/* legacy mocha style */\n")
        write_text(mocha / "config" / "waybar" / "mocha.css", "/* legacy mocha only */\n")
        write_text(mocha / "config" / "kitty" / "current-theme.conf", "# legacy kitty mocha\n")
        write_text(mocha / "bin" / "helper-script", "#!/bin/sh\necho legacy\n", mode=0o755)

    if include_other:
        other = root / "themes" / "nord"
        write_text(other / "config" / "waybar" / "style.css", "/* nord style */\n")

    if include_local:
        write_text(root / "local" / "hypr" / "local.lua", "-- machine local\n")
        write_text(root / "local" / "waybar" / "palette.css", "/* local override palette */\n")


class InstallerTestCase(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        base = Path(self.tmp.name)
        self.checkout = base / "checkout"
        self.home = base / "home"
        self.config_dir = self.home / ".config"
        self.state_home = self.home / ".local" / "state"
        self.checkout.mkdir()
        self.home.mkdir()

    def run_main(self, argv, *, stdin_text="", env_extra=None):
        env = {
            "HOME": str(self.home),
            "XDG_CONFIG_HOME": str(self.config_dir),
            "XDG_STATE_HOME": str(self.state_home),
            "FUZZYDOTS_CONFIG_HOME": "",
        }
        if env_extra:
            env.update(env_extra)
        stdout = io.StringIO()
        stderr = io.StringIO()
        with (
            mock.patch.dict(os.environ, env, clear=False),
            mock.patch.object(sys, "stdin", io.StringIO(stdin_text)),
            contextlib.redirect_stdout(stdout),
            contextlib.redirect_stderr(stderr),
        ):
            INSTALL.main(argv, root=self.checkout)
        return stdout.getvalue(), stderr.getvalue()

    def test_dry_run_never_writes_host_state_or_checkout(self):
        create_synthetic_checkout(self.checkout, include_local=True)
        before_checkout = sorted(
            (p.relative_to(self.checkout), p.read_bytes())
            for p in self.checkout.rglob("*")
            if p.is_file()
        )

        out, _ = self.run_main(["--theme", "catppuccin", "--base", "latte", "--accent", "mauve", "--dry-run"])
        self.assertIn("Install catppuccin (latte / mauve)", out)
        self.assertIn("waybar/palette.css", out)
        self.assertIn("btop/themes/catppuccin.theme", out)
        self.assertIn("kitty/current-theme.conf", out)

        self.assertFalse(self.config_dir.exists())
        self.assertFalse(self.state_home.exists())
        self.assertFalse((self.home / ".local").exists())
        after_checkout = sorted(
            (p.relative_to(self.checkout), p.read_bytes())
            for p in self.checkout.rglob("*")
            if p.is_file()
        )
        self.assertEqual(before_checkout, after_checkout)

    def test_declined_confirmation_never_writes_state_or_host(self):
        create_synthetic_checkout(self.checkout)
        out, _ = self.run_main(["--theme", "catppuccin"], stdin_text="n\n")
        self.assertIn("Install cancelled.", out)
        self.assertFalse(self.config_dir.exists())
        self.assertFalse(self.state_home.exists())

    def test_palette_install_tokens_upstream_idempotency_and_variant_switch(self):
        create_synthetic_checkout(self.checkout)

        # Default non-interactive catppuccin -> mocha / lavender
        out, _ = self.run_main(["--theme", "catppuccin", "--yes"])
        self.assertIn("Installed catppuccin (mocha / lavender).", out)

        palette_css = self.config_dir / "waybar" / "palette.css"
        self.assertTrue(palette_css.is_symlink())
        mocha_generated = palette_css.resolve()
        self.assertTrue(mocha_generated.is_relative_to(self.state_home / "fuzzydots" / "generated"))
        self.assertEqual(stat.S_IMODE(mocha_generated.stat().st_mode), 0o444)
        self.assertEqual(
            palette_css.read_text(encoding="utf-8"),
            "/* mocha */\n"
            "@define-color accent #b4befe;\n"
            "@define-color base #1e1e2e;\n"
            "/* hex=b4befe rgb=180, 190, 254 base_hex=1e1e2e base_rgb=30, 30, 46 */\n",
        )

        # Upstream links point directly to pinned vendor files
        btop_theme = self.config_dir / "btop" / "themes" / "catppuccin.theme"
        kitty_theme = self.config_dir / "kitty" / "current-theme.conf"
        fuzzel_theme = self.config_dir / "fuzzel" / "catppuccin.ini"
        fuzzel_config = self.config_dir / "fuzzel" / "fuzzel.ini"
        self.assertIn(f"include={fuzzel_theme}\n", fuzzel_config.read_text(encoding="utf-8"))
        self.assertEqual(fuzzel_theme.read_text(encoding="utf-8"), "# fuzzel mocha/lavender\n")
        self.assertEqual(
            btop_theme.resolve(),
            (self.checkout / "themes/catppuccin/vendor/btop/themes/catppuccin_mocha.theme").resolve(),
        )
        self.assertEqual(
            kitty_theme.resolve(),
            (self.checkout / "themes/catppuccin/vendor/kitty/themes/mocha.conf").resolve(),
        )
        self.assertTrue((self.home / ".local/bin/helper-script").is_symlink())

        # Idempotent re-run
        out2, _ = self.run_main(["--theme", "catppuccin", "--yes"])
        self.assertIn("No file changes needed.", out2)

        # Switch variant to latte / mauve
        out3, _ = self.run_main(["--theme", "catppuccin", "--base", "latte", "--accent", "mauve", "--yes"])
        self.assertIn("Installed catppuccin (latte / mauve).", out3)
        latte_generated = palette_css.resolve()
        self.assertNotEqual(mocha_generated, latte_generated)
        self.assertFalse(mocha_generated.exists(), "obsolete generated file should be pruned")
        self.assertEqual(
            palette_css.read_text(encoding="utf-8"),
            "/* latte */\n"
            "@define-color accent #8839ef;\n"
            "@define-color base #eff1f5;\n"
            "/* hex=8839ef rgb=136, 57, 239 base_hex=eff1f5 base_rgb=239, 241, 245 */\n",
        )
        self.assertEqual(
            btop_theme.resolve(),
            (self.checkout / "themes/catppuccin/vendor/btop/themes/catppuccin_latte.theme").resolve(),
        )
        self.assertEqual(
            kitty_theme.resolve(),
            (self.checkout / "themes/catppuccin/vendor/kitty/themes/latte.conf").resolve(),
        )
        self.assertEqual(fuzzel_theme.read_text(encoding="utf-8"), "# fuzzel latte/mauve\n")

        # Broken/deleted generated file is restored on re-run
        latte_generated.unlink()
        out4, _ = self.run_main(["--theme", "catppuccin", "--base", "latte", "--accent", "mauve", "--yes"])
        self.assertIn("Restore generated", out4)
        self.assertTrue(latte_generated.is_file())
        self.assertIn("#8839ef", palette_css.read_text(encoding="utf-8"))

    def test_legacy_mocha_alias_and_migration_from_existing_links_json(self):
        # Step 1: Install legacy conventional mocha when catppuccin does not exist yet
        create_synthetic_checkout(self.checkout, include_catppuccin=False, include_mocha=True)
        out1, _ = self.run_main(["--theme", "mocha", "--yes"])
        self.assertIn("Installed mocha.", out1)
        legacy_only = self.config_dir / "waybar" / "mocha.css"
        self.assertTrue(legacy_only.is_symlink())
        self.assertEqual(
            (self.config_dir / "kitty" / "current-theme.conf").resolve(),
            (self.checkout / "themes/mocha/config/kitty/current-theme.conf").resolve(),
        )

        # Place an unmanaged user file at a destination catppuccin will add
        unmanaged = self.config_dir / "fuzzel" / "fuzzel.ini"
        write_text(unmanaged, "# my custom fuzzel\n")

        # Step 2: Add catppuccin palette theme and run --theme mocha (now legacy alias)
        create_synthetic_checkout(self.checkout, include_catppuccin=True, include_mocha=True)
        out2, _ = self.run_main(["--theme", "mocha", "--yes"])
        self.assertIn("Installed catppuccin (mocha / lavender).", out2)

        # Obsolete legacy link removed; unmanaged file backed up; kitty points to vendor mocha
        self.assertFalse(legacy_only.exists() or legacy_only.is_symlink())
        backups = list((self.config_dir / "fuzzel").glob("fuzzel.ini.fuzzydots-backup-*"))
        self.assertEqual(len(backups), 1)
        self.assertEqual(backups[0].read_text(encoding="utf-8"), "# my custom fuzzel\n")
        self.assertEqual(
            (self.config_dir / "kitty" / "current-theme.conf").resolve(),
            (self.checkout / "themes/catppuccin/vendor/kitty/themes/mocha.conf").resolve(),
        )

        # Step 3: Even if themes/mocha directory is deleted, --theme mocha still works as alias
        for p in sorted((self.checkout / "themes" / "mocha").rglob("*"), reverse=True):
            if p.is_file() or p.is_symlink():
                p.unlink()
            else:
                p.rmdir()
        (self.checkout / "themes" / "mocha").rmdir()
        out3, _ = self.run_main(["--theme", "mocha", "--dry-run"])
        self.assertIn("Install catppuccin (mocha / lavender)", out3)
        self.assertIn("No file changes needed.", out3)

    def test_local_overrides_win_and_disabled_override_semantics(self):
        create_synthetic_checkout(self.checkout, include_local=True)

        out1, _ = self.run_main(
            [
                "--theme",
                "catppuccin",
                "--base",
                "latte",
                "--accent",
                "mauve",
                "--override",
                "waybar/palette.css",
                "--override",
                "hypr/local.lua",
                "--yes",
            ]
        )
        self.assertIn("Installed catppuccin (latte / mauve).", out1)
        self.assertEqual(
            (self.config_dir / "waybar" / "palette.css").resolve(),
            (self.checkout / "local/waybar/palette.css").resolve(),
        )
        self.assertEqual(
            (self.config_dir / "hypr" / "local.lua").resolve(),
            (self.checkout / "local/hypr/local.lua").resolve(),
        )
        # Overridden template should NOT be materialized into generated cache
        generated_files = list((self.state_home / "fuzzydots" / "generated").rglob("palette.css"))
        self.assertEqual(generated_files, [])

        # Re-run without overrides: palette.css switches to generated theme file, local.lua is removed
        out2, _ = self.run_main(["--theme", "catppuccin", "--base", "latte", "--accent", "mauve", "--yes"])
        self.assertIn("Installed catppuccin (latte / mauve).", out2)
        self.assertTrue(
            (self.config_dir / "waybar" / "palette.css")
            .resolve()
            .is_relative_to(self.state_home / "fuzzydots" / "generated")
        )
        self.assertFalse((self.config_dir / "hypr" / "local.lua").exists())
        self.assertFalse((self.config_dir / "hypr" / "local.lua").is_symlink())

    def test_interactive_flow_hides_mocha_and_skips_theme_menu_when_single_family(self):
        create_synthetic_checkout(self.checkout, include_catppuccin=True, include_mocha=True, include_local=True)
        # Only 1 selectable family (catppuccin; mocha hidden) -> asks base, then accent, then overrides, then confirm
        out, _ = self.run_main([], stdin_text="latte\nmauve\n1\ny\n")
        self.assertNotIn("Choose a theme", out)
        self.assertIn("Base flavors", out)
        self.assertIn("Accents", out)
        self.assertIn("Private overrides", out)
        self.assertIn("Installed catppuccin (latte / mauve).", out)
        self.assertTrue((self.config_dir / "hypr" / "local.lua").is_symlink())

    def test_interactive_flow_picks_theme_when_multiple_families_exist(self):
        create_synthetic_checkout(
            self.checkout, include_catppuccin=True, include_mocha=True, include_other=True
        )
        # Selectable families: catppuccin, nord (mocha hidden)
        out, _ = self.run_main([], stdin_text="catppuccin\n\n\ny\n")
        self.assertIn("Themes", out)
        self.assertNotIn("mocha\n", out.split("Base flavors")[0])
        self.assertIn("Installed catppuccin (mocha / lavender).", out)

        # Selecting conventional theme nord skips base/accent prompts
        out2, _ = self.run_main([], stdin_text="nord\ny\n")
        self.assertIn("Themes", out2)
        self.assertNotIn("Base flavors", out2)
        self.assertNotIn("Accents", out2)
        self.assertIn("Installed nord.", out2)

    def test_conventional_theme_rejects_base_and_accent(self):
        create_synthetic_checkout(self.checkout, include_catppuccin=False, include_mocha=True)
        with self.assertRaises(SystemExit) as ctx:
            self.run_main(["--theme", "mocha", "--base", "latte"])
        self.assertEqual(ctx.exception.code, 2)

    def test_legacy_alias_rejects_conflicting_base(self):
        create_synthetic_checkout(self.checkout, include_catppuccin=True, include_mocha=True)
        with self.assertRaises(SystemExit) as ctx:
            self.run_main(["--theme", "mocha", "--base", "latte"])
        self.assertEqual(ctx.exception.code, 2)

    def test_missing_upstream_submodule_error_mentions_git_submodule_update(self):
        create_synthetic_checkout(self.checkout, include_vendor_files=False)
        with self.assertRaises(ValueError) as ctx:
            self.run_main(["--theme", "catppuccin", "--dry-run"])
        self.assertIn("git submodule update --init --recursive", str(ctx.exception))

    def test_invalid_tokens_rejected(self):
        create_synthetic_checkout(self.checkout)
        tpl = self.checkout / "themes/catppuccin/config/waybar/palette.css.template"

        for bad_content in ("color=@{unknown_color}\n", "color=@{}\n", "color=@{unclosed\n", "color=@{bad name}\n"):
            write_text(tpl, bad_content)
            with self.assertRaises(ValueError):
                self.run_main(["--theme", "catppuccin", "--dry-run"])

    def test_upstream_rejects_non_flavor_tokens_and_traversal(self):
        create_synthetic_checkout(self.checkout)
        palette_path = self.checkout / "themes/catppuccin/palette.json"

        # Non-flavor token in upstream source
        bad = make_palette_data()
        bad["upstream"]["btop/themes/catppuccin.theme"] = "vendor/btop/@{accent_hex}.theme"
        write_text(palette_path, json.dumps(bad))
        with self.assertRaises(ValueError):
            self.run_main(["--theme", "catppuccin", "--dry-run"])

        # Absolute upstream destination
        bad = make_palette_data()
        bad["upstream"]["/etc/passwd"] = "vendor/kitty/themes/@{flavor}.conf"
        write_text(palette_path, json.dumps(bad))
        with self.assertRaises(ValueError):
            self.run_main(["--theme", "catppuccin", "--dry-run"])

        # Traversal upstream source
        bad = make_palette_data()
        bad["upstream"]["kitty/current-theme.conf"] = "../mocha/config/kitty/current-theme.conf"
        write_text(palette_path, json.dumps(bad))
        with self.assertRaises(ValueError):
            self.run_main(["--theme", "catppuccin", "--dry-run"])

        # Symlink escaping theme root
        bad = make_palette_data()
        escape_target = Path(self.tmp.name) / "outside.conf"
        write_text(escape_target, "secret")
        escape_link = self.checkout / "themes/catppuccin/vendor/escape.conf"
        escape_link.symlink_to(escape_target)
        bad["upstream"]["kitty/current-theme.conf"] = "vendor/escape.conf"
        write_text(palette_path, json.dumps(bad))
        with self.assertRaises(ValueError):
            self.run_main(["--theme", "catppuccin", "--dry-run"])

    def test_collisions_between_static_template_and_upstream_rejected(self):
        create_synthetic_checkout(self.checkout)
        # Static file collides with .template destination
        write_text(self.checkout / "themes/catppuccin/config/waybar/palette.css", "conflict")
        with self.assertRaises(ValueError) as ctx:
            self.run_main(["--theme", "catppuccin", "--dry-run"])
        self.assertIn("collision", str(ctx.exception).lower())

        (self.checkout / "themes/catppuccin/config/waybar/palette.css").unlink()
        # Upstream collides with config/ file
        write_text(self.checkout / "themes/catppuccin/config/kitty/current-theme.conf", "conflict")
        with self.assertRaises(ValueError) as ctx2:
            self.run_main(["--theme", "catppuccin", "--dry-run"])
        self.assertIn("collision", str(ctx2.exception).lower())

    def test_stale_plan_detected_when_template_changes_before_confirmation(self):
        create_synthetic_checkout(self.checkout)
        tpl = self.checkout / "themes/catppuccin/config/waybar/palette.css.template"

        def mutating_input(_prompt):
            write_text(tpl, "/* mutated during prompt */ @{accent}\n")
            return "y"

        with mock.patch("builtins.input", side_effect=mutating_input):
            with self.assertRaises(ValueError) as ctx:
                self.run_main(["--theme", "catppuccin"])
        self.assertIn("plan changed", str(ctx.exception).lower())
        self.assertFalse(self.config_dir.exists())

    def test_rollback_restores_backups_and_cleans_new_generated_files_on_failure(self):
        create_synthetic_checkout(self.checkout)
        existing = self.config_dir / "waybar" / "style.css"
        write_text(existing, "/* user style */\n")

        with mock.patch.object(INSTALL, "write_state", side_effect=OSError("disk full")):
            with self.assertRaises(OSError):
                self.run_main(["--theme", "catppuccin", "--yes"])

        self.assertTrue(existing.is_file() and not existing.is_symlink())
        self.assertEqual(existing.read_text(encoding="utf-8"), "/* user style */\n")
        self.assertEqual(list((self.config_dir / "waybar").glob("*.fuzzydots-backup-*")), [])
        self.assertFalse((self.config_dir / "waybar" / "palette.css").exists())
        generated_root = self.state_home / "fuzzydots" / "generated"
        self.assertFalse(generated_root.exists())

    def test_non_utf8_template_and_palette_validation_errors(self):
        create_synthetic_checkout(self.checkout)
        bad_tpl = self.checkout / "themes/catppuccin/config/waybar/palette.css.template"
        bad_tpl.write_bytes(b"\xff\xfeinvalid")
        with self.assertRaises(ValueError) as ctx:
            self.run_main(["--theme", "catppuccin", "--dry-run"])
        self.assertIn("UTF-8", str(ctx.exception))

        # Restore valid template, test bad palette metadata
        write_text(bad_tpl, "@{accent}\n")
        palette_path = self.checkout / "themes/catppuccin/palette.json"

        bad_hex = make_palette_data()
        bad_hex["bases"]["mocha"]["lavender"] = "b4befe"
        write_text(palette_path, json.dumps(bad_hex))
        with self.assertRaises(ValueError):
            self.run_main(["--theme", "catppuccin", "--dry-run"])

        reserved_key = make_palette_data()
        reserved_key["bases"]["mocha"]["accent"] = "#ffffff"
        write_text(palette_path, json.dumps(reserved_key))
        with self.assertRaises(ValueError):
            self.run_main(["--theme", "catppuccin", "--dry-run"])

        bad_slug = make_palette_data()
        bad_slug["bases"]["../evil"] = bad_slug["bases"]["mocha"]
        write_text(palette_path, json.dumps(bad_slug))
        with self.assertRaises(ValueError):
            self.run_main(["--theme", "catppuccin", "--dry-run"])

    def test_retained_profile_generated_files_are_not_pruned(self):
        create_synthetic_checkout(self.checkout)
        # Profile 1 installs mocha/lavender
        self.run_main(["--theme", "catppuccin", "--base", "mocha", "--accent", "lavender", "--yes"])
        profile1_gen = (self.config_dir / "waybar" / "palette.css").resolve()
        self.assertTrue(profile1_gen.is_file())

        # Profile 2 (different XDG_CONFIG_HOME, shared XDG_STATE_HOME) installs latte/mauve
        config2 = self.home / ".config-alt"
        self.run_main(
            ["--theme", "catppuccin", "--base", "latte", "--accent", "mauve", "--yes"],
            env_extra={"XDG_CONFIG_HOME": str(config2)},
        )
        profile2_gen = (config2 / "waybar" / "palette.css").resolve()
        self.assertTrue(profile2_gen.is_file())
        self.assertTrue(profile1_gen.is_file(), "retained profile generated file must not be pruned")

    def test_fuzzydots_config_home_takes_precedence_over_xdg_config_home(self):
        create_synthetic_checkout(self.checkout)
        profile_dir = self.config_dir / "fuzzydots-profile"

        out, _ = self.run_main(
            ["--theme", "catppuccin", "--yes"],
            env_extra={"FUZZYDOTS_CONFIG_HOME": str(profile_dir)},
        )
        self.assertIn("Installed catppuccin (mocha / lavender).", out)
        # Regular XDG_CONFIG_HOME must remain free of installed desktop files.
        self.assertFalse((self.config_dir / "waybar").exists())
        self.assertFalse((self.config_dir / "fuzzel").exists())
        fuzzel_cfg = profile_dir / "fuzzel" / "fuzzel.ini"
        self.assertTrue(fuzzel_cfg.is_symlink())
        self.assertIn(f"include={profile_dir / 'fuzzel' / 'catppuccin.ini'}\n", fuzzel_cfg.read_text(encoding="utf-8"))

    def test_subprocess_cli_execution_with_fake_home(self):
        # Verify the real executable script runs cleanly against the real checkout on a fake HOME
        env = os.environ.copy()
        env.pop("FUZZYDOTS_CONFIG_HOME", None)
        env["HOME"] = str(self.home)
        env["XDG_CONFIG_HOME"] = str(self.config_dir)
        env["XDG_STATE_HOME"] = str(self.state_home)
        proc = subprocess.run(
            [str(INSTALL_PATH), "--theme", "mocha", "--dry-run"],
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(proc.returncode, 0, msg=proc.stderr)
        self.assertFalse(self.config_dir.exists())
        self.assertFalse(self.state_home.exists())

    def test_real_catppuccin_split_profile_launcher_and_uwsm_env(self):
        profile_dir = self.config_dir / "fuzzydots-profile"
        env = os.environ.copy()
        env["HOME"] = str(self.home)
        env["XDG_CONFIG_HOME"] = str(self.config_dir)
        env["XDG_STATE_HOME"] = str(self.state_home)
        env["FUZZYDOTS_CONFIG_HOME"] = str(profile_dir)

        proc = subprocess.run(
            [str(INSTALL_PATH), "--theme", "catppuccin", "--yes"],
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(proc.returncode, 0, msg=proc.stderr)
        self.assertFalse((self.config_dir / "hypr").exists())
        self.assertFalse((self.config_dir / "waybar").exists())
        self.assertFalse((self.config_dir / "dunst").exists())

        hyprland_lua = (profile_dir / "hypr" / "hyprland.lua").read_text(encoding="utf-8")
        self.assertIn(f"[=[{profile_dir}]=]", hyprland_lua)
        self.assertIn("/fuzzel/fuzzel.ini", hyprland_lua)
        self.assertIn("/hypr/hyprlock.conf", hyprland_lua)
        self.assertIn("XDG_CONFIG_HOME=", hyprland_lua)

        dunstrc = (profile_dir / "dunst" / "dunstrc").read_text(encoding="utf-8")
        self.assertIn(f'--config="{profile_dir}/fuzzel/fuzzel.ini"', dunstrc)

        hypridle_conf = (profile_dir / "hypr" / "hypridle.conf").read_text(encoding="utf-8")
        self.assertIn(f'hyprlock --config "{profile_dir}/hypr/hyprlock.conf"', hypridle_conf)
        self.assertIn(f'XDG_CONFIG_HOME="{profile_dir}" "$HOME/.local/bin/fuzzyland" idle dim', hypridle_conf)

        hyprlock_conf = (profile_dir / "hypr" / "hyprlock.conf").read_text(encoding="utf-8")
        self.assertIn(f'XDG_CONFIG_HOME="{profile_dir}" $HOME/.local/bin/fuzzywalls current', hyprlock_conf)

        fontconfig_file = profile_dir / "fontconfig" / "fuzzydots.conf"
        self.assertIn(f"{profile_dir}/fontconfig/conf.d", fontconfig_file.read_text(encoding="utf-8"))

        # Test fuzzydots-session launcher in split mode with stubbed uwsm/systemctl
        shim_dir = Path(self.tmp.name) / "shims"
        runtime_dir = Path(self.tmp.name) / "runtime"
        runtime_dir.mkdir()
        record_file = Path(self.tmp.name) / "uwsm-record.json"
        write_text(
            shim_dir / "uwsm",
            f"""#!/usr/bin/env python3
import json, os, sys
if sys.argv[1:3] == ["check", "is-active"]:
    sys.exit(1)
with open({str(record_file)!r}, "w", encoding="utf-8") as fh:
    json.dump({{"argv": sys.argv[1:], "env": dict(os.environ)}}, fh)
""",
            mode=0o755,
        )
        write_text(shim_dir / "systemctl", "#!/bin/sh\nexit 0\n", mode=0o755)

        launcher = self.home / ".local" / "bin" / "fuzzydots-session"
        split_env = {
            "HOME": str(self.home),
            "PATH": f"{shim_dir}:{os.environ.get('PATH', '/usr/bin:/bin')}",
            "XDG_RUNTIME_DIR": str(runtime_dir),
            "FUZZYDOTS_CONFIG_HOME": f"{profile_dir}/",
        }
        launch_res = subprocess.run([str(launcher)], env=split_env, capture_output=True, text=True, check=False)
        self.assertEqual(launch_res.returncode, 0, msg=launch_res.stderr)

        recorded = json.loads(record_file.read_text(encoding="utf-8"))
        self.assertEqual(
            recorded["argv"],
            [
                "start",
                "-U",
                "run",
                "-e",
                "-D",
                "Hyprland:Fuzzydots",
                "--",
                str(profile_dir / "fuzzydots/session/fuzzydots.desktop"),
                "--",
                "--config",
                str(profile_dir / "hypr/hyprland.lua"),
            ],
        )
        self.assertEqual(recorded["env"]["FUZZYDOTS_CONFIG_HOME"], str(profile_dir))
        self.assertEqual(recorded["env"]["FUZZYDOTS_APP_CONFIG_HOME"], str(self.config_dir))
        self.assertEqual(recorded["env"]["XDG_CONFIG_HOME"], str(profile_dir))
        self.assertNotIn("XDG_DATA_HOME", recorded["env"])
        self.assertNotIn("XDG_CACHE_HOME", recorded["env"])
        self.assertNotIn("XDG_STATE_HOME", recorded["env"])
        self.assertEqual(
            (runtime_dir / "systemd/user/dunst.service.d/60-fuzzydots.conf").resolve(),
            (profile_dir / "fuzzydots/session/dunst.conf").resolve(),
        )

        # Test UWSM prepare-env.sh if installed on this host
        prepare_env_sh = Path("/usr/lib/uwsm/prepare-env.sh")
        if prepare_env_sh.is_file():
            # Put a decoy Umbriel env-hyprland in ~/.config and a Fuzzydots override in profile
            write_text(self.config_dir / "uwsm" / "env-hyprland", "export DECOY_UMBRIEL=1\n")
            write_text(profile_dir / "uwsm" / "env-fuzzydots.d" / "90-local", "export FUZZYDOTS_HYPRIDLE=1\n")

            def run_prepare_env(login_env):
                mark = "TESTMARK12345678"
                aux = Path(self.tmp.name) / "aux_vars"
                write_text(
                    aux,
                    f"""__SELF_NAME__=uwsm
__WM_ID__=fuzzydots.desktop
__WM_ID_UNIT_STRING__=fuzzydots.desktop
__WM_BIN_ID__=start_hyprland
__WM_DESKTOP_NAMES__=Hyprland:Fuzzydots
__WM_FIRST_DESKTOP_NAME__=Hyprland
__WM_DESKTOP_NAMES_EXCLUSIVE__=true
__LOAD_PROFILE__=false
__OIFS__=" \t\n"
__RANDOM_MARK__={mark}
IN_UWSM_ENV_PRELOADER=true
""",
                )
                res = subprocess.run(
                    ["/bin/sh", str(prepare_env_sh), str(aux)],
                    env=login_env,
                    capture_output=True,
                    text=True,
                    check=False,
                )
                self.assertEqual(res.returncode, 0, msg=res.stderr)
                pos = res.stdout.find(mark)
                self.assertGreaterEqual(pos, 0, msg=res.stdout)
                parsed = {}
                for item in res.stdout[pos + len(mark) :].rstrip("\0").split("\0"):
                    if "=" in item:
                        k, v = item.split("=", 1)
                        parsed[k] = v
                return parsed

            post_split = run_prepare_env(recorded["env"])
            self.assertEqual(post_split["XDG_CONFIG_HOME"], str(self.config_dir))
            self.assertEqual(post_split["XDG_DATA_HOME"], str(self.home / ".local/share"))
            self.assertEqual(post_split["XDG_CACHE_HOME"], str(self.home / ".cache"))
            self.assertEqual(post_split["XDG_STATE_HOME"], str(self.home / ".local/state"))
            self.assertNotIn("FUZZYDOTS_APP_CONFIG_HOME", post_split)
            self.assertEqual(post_split["FUZZYDOTS_CONFIG_HOME"], str(profile_dir))
            self.assertEqual(post_split["FUZZYDOTS_UWSM"], "1")
            self.assertEqual(post_split["FUZZYDOTS_HYPRIDLE"], "1")
            self.assertNotIn("DECOY_UMBRIEL", post_split)
            self.assertEqual(post_split["KITTY_CONFIG_DIRECTORY"], str(profile_dir / "kitty"))
            self.assertEqual(post_split["FONTCONFIG_FILE"], str(fontconfig_file))
            self.assertTrue(post_split["XDG_CONFIG_DIRS"].startswith(f"{profile_dir / 'fuzzydots/kde'}:"))
            self.assertTrue(post_split["XDG_DATA_DIRS"].startswith(f"{profile_dir / 'fuzzydots/kde'}:"))

            # Verify fully isolated XDG experiment still stays isolated when FUZZYDOTS_CONFIG_HOME is unset
            iso_env = {
                "HOME": str(self.home),
                "PATH": f"{shim_dir}:{os.environ.get('PATH', '/usr/bin:/bin')}",
                "XDG_RUNTIME_DIR": str(runtime_dir),
                "XDG_CONFIG_HOME": str(profile_dir),
                "XDG_DATA_HOME": str(self.home / ".local/share/exp"),
                "XDG_CACHE_HOME": str(self.home / ".cache/exp"),
                "XDG_STATE_HOME": str(self.home / ".local/state/exp"),
            }
            iso_res = subprocess.run([str(launcher)], env=iso_env, capture_output=True, text=True, check=False)
            self.assertEqual(iso_res.returncode, 0, msg=iso_res.stderr)
            iso_recorded = json.loads(record_file.read_text(encoding="utf-8"))
            self.assertNotIn("FUZZYDOTS_APP_CONFIG_HOME", iso_recorded["env"])
            post_iso = run_prepare_env(iso_recorded["env"])
            self.assertEqual(post_iso["XDG_CONFIG_HOME"], str(profile_dir))
            self.assertEqual(post_iso["XDG_DATA_HOME"], str(self.home / ".local/share/exp"))
            self.assertEqual(post_iso["XDG_CACHE_HOME"], str(self.home / ".cache/exp"))
            self.assertEqual(post_iso["XDG_STATE_HOME"], str(self.home / ".local/state/exp"))
            self.assertEqual(post_iso["FUZZYDOTS_CONFIG_HOME"], str(profile_dir))
            self.assertNotIn("FONTCONFIG_FILE", post_iso)


if __name__ == "__main__":
    unittest.main()
