use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

pub const DEFAULT_WALLPAPERS_DIR: &str = "~/Pictures/Wallpapers";

/// Flat configuration loaded from `$XDG_CONFIG_HOME/fuzzywalls/config.toml`.
///
/// All keys are optional and support leading `~` / `~/` expansion.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FileConfig {
    pub wallpapers_dir: Option<String>,
    pub awww_bin: Option<String>,
    pub greeter_cache: Option<String>,
    pub fallback: Option<String>,
}

/// Environment overrides supported for compatibility with the legacy scripts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvOverrides {
    pub wallpapers_dir: Option<String>,
    pub awww_bin: Option<String>,
    pub greeter_cache: Option<String>,
}

impl EnvOverrides {
    pub fn from_env() -> Self {
        Self {
            wallpapers_dir: non_empty_env("WALLPAPERS_DIR"),
            awww_bin: non_empty_env("AWWW_BIN"),
            greeter_cache: non_empty_env("GREETER_CACHE"),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.wallpapers_dir.is_none() && self.awww_bin.is_none() && self.greeter_cache.is_none()
    }
}

/// Fully resolved runtime configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    pub wallpapers_dir: PathBuf,
    pub awww_bin: PathBuf,
    pub greeter_cache: Option<PathBuf>,
    pub fallback: Option<PathBuf>,
}

impl Config {
    pub fn config_path() -> PathBuf {
        if let Some(xdg) = non_empty_env_os("XDG_CONFIG_HOME") {
            return PathBuf::from(xdg).join("fuzzywalls").join("config.toml");
        }
        dirs::config_dir()
            .unwrap_or_else(|| {
                home_dir()
                    .unwrap_or_else(|| PathBuf::from("/tmp"))
                    .join(".config")
            })
            .join("fuzzywalls")
            .join("config.toml")
    }

    pub fn load() -> Result<Self> {
        let path = Self::config_path();
        let file_cfg = load_file_config(&path)?;
        let env_overrides = EnvOverrides::from_env();
        Ok(Self::resolve(&file_cfg, &env_overrides))
    }

    pub fn load_from(path: &Path, env_overrides: &EnvOverrides) -> Result<Self> {
        let file_cfg = load_file_config(path)?;
        Ok(Self::resolve(&file_cfg, env_overrides))
    }

    pub fn resolve(file_cfg: &FileConfig, env_overrides: &EnvOverrides) -> Self {
        let wallpapers_raw = env_overrides
            .wallpapers_dir
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                file_cfg
                    .wallpapers_dir
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
            })
            .unwrap_or(DEFAULT_WALLPAPERS_DIR);

        let awww_bin = env_overrides
            .awww_bin
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                file_cfg
                    .awww_bin
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
            })
            .map(expand_tilde)
            .unwrap_or_else(default_awww_bin);

        let greeter_cache = env_overrides
            .greeter_cache
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                file_cfg
                    .greeter_cache
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
            })
            .map(expand_tilde);

        let fallback = file_cfg
            .fallback
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(expand_tilde);

        Self {
            wallpapers_dir: expand_tilde(wallpapers_raw),
            awww_bin,
            greeter_cache,
            fallback,
        }
    }

    pub fn with_overrides(&self, overrides: &EnvOverrides) -> Self {
        let mut cfg = self.clone();
        if let Some(ref val) = overrides.wallpapers_dir {
            if !val.trim().is_empty() {
                cfg.wallpapers_dir = expand_tilde(val.trim());
            }
        }
        if let Some(ref val) = overrides.awww_bin {
            if !val.trim().is_empty() {
                cfg.awww_bin = expand_tilde(val.trim());
            }
        }
        if let Some(ref val) = overrides.greeter_cache {
            if !val.trim().is_empty() {
                cfg.greeter_cache = Some(expand_tilde(val.trim()));
            }
        }
        cfg
    }
}

pub fn load_file_config(path: &Path) -> Result<FileConfig> {
    match std::fs::read_to_string(path) {
        Ok(raw) => toml::from_str::<FileConfig>(&raw)
            .with_context(|| format!("Failed to parse configuration file {}", path.display())),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(FileConfig::default()),
        Err(err) => Err(err)
            .with_context(|| format!("Failed to read configuration file {}", path.display())),
    }
}

pub fn runtime_dir() -> PathBuf {
    if let Some(base) = non_empty_env_os("XDG_RUNTIME_DIR") {
        return PathBuf::from(base).join("fuzzywalls");
    }
    let uid = unsafe { libc::geteuid() };
    std::env::temp_dir().join(format!("fuzzywalls-{uid}"))
}

pub fn home_dir() -> Option<PathBuf> {
    if let Some(home) = non_empty_env_os("HOME") {
        return Some(PathBuf::from(home));
    }
    dirs::home_dir()
}

pub fn expand_tilde(raw: &str) -> PathBuf {
    expand_tilde_with_home(raw, home_dir().as_deref())
}

pub fn expand_tilde_with_home(raw: &str, home: Option<&Path>) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed == "~" {
        return home
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from(trimmed));
    }
    if let Some(rest) = trimmed.strip_prefix("~/") {
        if let Some(home) = home {
            return home.join(rest);
        }
    }
    PathBuf::from(trimmed)
}

fn default_awww_bin() -> PathBuf {
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join("awww");
            if candidate.is_file() {
                return PathBuf::from("awww");
            }
        }
    }
    if let Some(home) = home_dir() {
        let local_bin = home.join(".local/bin/awww");
        if local_bin.is_file() {
            return local_bin;
        }
    }
    PathBuf::from("awww")
}

fn non_empty_env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn non_empty_env_os(name: &str) -> Option<OsString> {
    std::env::var_os(name).filter(|v| !v.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_toml_uses_theme_neutral_defaults() {
        let file_cfg: FileConfig = toml::from_str("").unwrap();
        let resolved = Config::resolve(&file_cfg, &EnvOverrides::default());
        let expected_walls = expand_tilde(DEFAULT_WALLPAPERS_DIR);
        assert_eq!(resolved.wallpapers_dir, expected_walls);
        assert!(resolved.greeter_cache.is_none());
        assert!(resolved.fallback.is_none());
    }

    #[test]
    fn flat_toml_keys_parse_and_expand_tilde() {
        let raw = r#"
wallpapers_dir = "~/Pictures/Wallpapers/Theme"
awww_bin = "~/.local/bin/awww"
greeter_cache = "~/cache/sddm"
fallback = "~/Pictures/fallback.png"
"#;
        let file_cfg: FileConfig = toml::from_str(raw).unwrap();
        let resolved = Config::resolve(&file_cfg, &EnvOverrides::default());
        let home = home_dir().unwrap();
        assert_eq!(
            resolved.wallpapers_dir,
            home.join("Pictures/Wallpapers/Theme")
        );
        assert_eq!(resolved.awww_bin, home.join(".local/bin/awww"));
        assert_eq!(resolved.greeter_cache, Some(home.join("cache/sddm")));
        assert_eq!(resolved.fallback, Some(home.join("Pictures/fallback.png")));
    }

    #[test]
    fn env_overrides_take_precedence_over_file_config() {
        let file_cfg = FileConfig {
            wallpapers_dir: Some("/from/file/walls".to_string()),
            awww_bin: Some("/from/file/awww".to_string()),
            greeter_cache: Some("/from/file/cache".to_string()),
            fallback: Some("/from/file/fallback.png".to_string()),
        };
        let env = EnvOverrides {
            wallpapers_dir: Some("/from/env/walls".to_string()),
            awww_bin: Some("/from/env/awww".to_string()),
            greeter_cache: Some("/from/env/cache".to_string()),
        };

        let resolved = Config::resolve(&file_cfg, &env);
        assert_eq!(resolved.wallpapers_dir, PathBuf::from("/from/env/walls"));
        assert_eq!(resolved.awww_bin, PathBuf::from("/from/env/awww"));
        assert_eq!(
            resolved.greeter_cache,
            Some(PathBuf::from("/from/env/cache"))
        );
        assert_eq!(
            resolved.fallback,
            Some(PathBuf::from("/from/file/fallback.png"))
        );
    }

    #[test]
    fn missing_config_file_uses_defaults() {
        let cfg = Config::load_from(
            Path::new("/nonexistent/fuzzywalls/config.toml"),
            &EnvOverrides::default(),
        )
        .unwrap();
        assert!(cfg.greeter_cache.is_none());
        assert!(cfg.fallback.is_none());
    }

    #[test]
    fn invalid_toml_returns_error() {
        let tmp = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(tmp.path(), "wallpapers_dir = [unclosed").unwrap();
        let err = load_file_config(tmp.path()).unwrap_err();
        assert!(err
            .to_string()
            .contains("Failed to parse configuration file"));
    }

    #[test]
    fn expand_tilde_handles_bare_and_nested_paths() {
        let home = Path::new("/home/alice");
        assert_eq!(
            expand_tilde_with_home("~", Some(home)),
            PathBuf::from("/home/alice")
        );
        assert_eq!(
            expand_tilde_with_home("~/Pictures/Walls", Some(home)),
            PathBuf::from("/home/alice/Pictures/Walls")
        );
        assert_eq!(
            expand_tilde_with_home("/var/cache/sddm", Some(home)),
            PathBuf::from("/var/cache/sddm")
        );
        assert_eq!(
            expand_tilde_with_home("awww", Some(home)),
            PathBuf::from("awww")
        );
    }
}
