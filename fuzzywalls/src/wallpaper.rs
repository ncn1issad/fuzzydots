use crate::awww::{self, OutputState, DEFAULT_QUERY_ATTEMPTS, DEFAULT_QUERY_DELAY};
use crate::config::{runtime_dir, Config};
use anyhow::{anyhow, Context, Result};
use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;

pub const SUPPORTED_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "webp", "gif"];
pub const DEFAULT_SYNC_ATTEMPTS: usize = 10;
pub const DEFAULT_SYNC_DELAY: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy)]
pub struct RetryPolicy {
    pub query_attempts: usize,
    pub query_delay: Duration,
    pub sync_attempts: usize,
    pub sync_delay: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            query_attempts: DEFAULT_QUERY_ATTEMPTS,
            query_delay: DEFAULT_QUERY_DELAY,
            sync_attempts: DEFAULT_SYNC_ATTEMPTS,
            sync_delay: DEFAULT_SYNC_DELAY,
        }
    }
}

/// Serializes wallpaper mutations across tasks in this process and across
/// concurrent CLI / daemon processes via an advisory `flock` lock file.
pub struct WallpaperService {
    in_process_lock: Mutex<()>,
    retry_policy: RetryPolicy,
    lock_path_override: Option<PathBuf>,
}

impl WallpaperService {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            in_process_lock: Mutex::new(()),
            retry_policy: RetryPolicy::default(),
            lock_path_override: None,
        })
    }

    pub fn with_options(retry_policy: RetryPolicy, lock_path: Option<PathBuf>) -> Arc<Self> {
        Arc::new(Self {
            in_process_lock: Mutex::new(()),
            retry_policy,
            lock_path_override: lock_path,
        })
    }

    async fn acquire_mutation_guard(&self) -> Result<MutationGuard<'_>> {
        let _mem_guard = self.in_process_lock.lock().await;
        let lock_path = self
            .lock_path_override
            .clone()
            .unwrap_or_else(mutation_lock_path);
        let file = tokio::task::spawn_blocking(move || acquire_flock(&lock_path))
            .await
            .context("Failed to join mutation lock worker")??;
        Ok(MutationGuard {
            _mem_guard,
            _file: file,
        })
    }

    /// Returns the active readable wallpaper, or the configured fallback path.
    /// Does not block on the mutation lock or wait 30s for `awww`.
    pub async fn current(&self, cfg: &Config) -> Result<PathBuf> {
        if let Ok(states) = awww::query_once(&cfg.awww_bin).await {
            if let Some(active) = awww::first_readable_wallpaper(&states) {
                return Ok(active);
            }
        }
        if let Some(ref fallback) = cfg.fallback {
            return Ok(fallback.clone());
        }
        Err(anyhow!("No active wallpaper found."))
    }

    /// Validates that the currently displayed wallpaper can be safely removed
    /// without deleting anything. Used by the interactive menu before showing
    /// the permanent-deletion confirmation dialog.
    pub async fn inspect_current_removable(&self, cfg: &Config) -> Result<PathBuf> {
        let states = awww::query_once(&cfg.awww_bin)
            .await
            .context("Could not determine the active wallpaper.")?;
        let active = awww::first_readable_wallpaper(&states)
            .ok_or_else(|| anyhow!("Could not determine the active wallpaper."))?;
        validate_removable_target(&cfg.wallpapers_dir, &active)
    }

    pub async fn rotate(&self, cfg: &Config) -> Result<PathBuf> {
        let _guard = self.acquire_mutation_guard().await?;
        let states = awww::wait_for_query(
            &cfg.awww_bin,
            self.retry_policy.query_attempts,
            self.retry_policy.query_delay,
        )
        .await?;
        rotate_with_states(cfg, &states, None).await
    }

    pub async fn publish_current(&self, cfg: &Config) -> Result<()> {
        let _guard = self.acquire_mutation_guard().await?;
        let states = awww::wait_for_query(
            &cfg.awww_bin,
            self.retry_policy.query_attempts,
            self.retry_policy.query_delay,
        )
        .await?;
        let wallpaper = awww::first_readable_wallpaper(&states)
            .ok_or_else(|| anyhow!("No active wallpaper found."))?;
        publish_wallpaper(cfg, &wallpaper)
    }

    pub async fn sync_output(&self, cfg: &Config, output_name: &str) -> Result<()> {
        let output_name = output_name.trim();
        if output_name.is_empty() {
            return Err(anyhow!("Missing output name."));
        }
        let _guard = self.acquire_mutation_guard().await?;
        let mut states = awww::wait_for_query(
            &cfg.awww_bin,
            self.retry_policy.query_attempts,
            self.retry_policy.query_delay,
        )
        .await?;

        let attempts = self.retry_policy.sync_attempts.max(1);
        for attempt in 0..attempts {
            if attempt > 0 {
                states = awww::query_once(&cfg.awww_bin).await?;
            }
            if let Some(wallpaper) = find_sync_source_wallpaper(&states, output_name) {
                awww::set_image_for_output_immediate(&cfg.awww_bin, output_name, &wallpaper)
                    .await?;
                return Ok(());
            }
            if attempt + 1 < attempts {
                tokio::time::sleep(self.retry_policy.sync_delay).await;
            }
        }
        Ok(())
    }

    pub async fn remove(&self, cfg: &Config, target: &Path) -> Result<PathBuf> {
        let _guard = self.acquire_mutation_guard().await?;
        let states = awww::wait_for_query(
            &cfg.awww_bin,
            self.retry_policy.query_attempts,
            self.retry_policy.query_delay,
        )
        .await?;
        remove_with_states(cfg, &states, target).await
    }

    pub async fn remove_current(&self, cfg: &Config) -> Result<PathBuf> {
        let _guard = self.acquire_mutation_guard().await?;
        let states = awww::wait_for_query(
            &cfg.awww_bin,
            self.retry_policy.query_attempts,
            self.retry_policy.query_delay,
        )
        .await?;
        let wallpaper = awww::first_readable_wallpaper(&states)
            .ok_or_else(|| anyhow!("No active wallpaper found."))?;
        remove_with_states(cfg, &states, &wallpaper).await
    }
}

struct MutationGuard<'a> {
    _mem_guard: tokio::sync::MutexGuard<'a, ()>,
    _file: File,
}

pub fn mutation_lock_path() -> PathBuf {
    runtime_dir().join("mutation.lock")
}

fn acquire_flock(path: &Path) -> Result<File> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("Failed to create runtime directory {}", parent.display()))?;
        let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
    }
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(path)
        .with_context(|| format!("Failed to open lock file {}", path.display()))?;

    loop {
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) };
        if rc == 0 {
            return Ok(file);
        }
        let err = std::io::Error::last_os_error();
        if err.kind() == std::io::ErrorKind::Interrupted {
            continue;
        }
        return Err(err).with_context(|| format!("Failed to lock {}", path.display()));
    }
}

pub fn is_supported_image_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| {
            SUPPORTED_EXTENSIONS
                .iter()
                .any(|allowed| ext.eq_ignore_ascii_case(allowed))
        })
        .unwrap_or(false)
}

/// Recursively lists all regular supported image files under `root`.
/// Does not follow symlinks inside `root` (matching `find "$root" -type f`).
pub fn list_images(root: &Path) -> Result<Vec<PathBuf>> {
    let root_real = fs::canonicalize(root)
        .with_context(|| format!("Wallpapers folder not found: {}", root.display()))?;
    if !root_real.is_dir() {
        return Err(anyhow!(
            "Wallpapers path is not a directory: {}",
            root.display()
        ));
    }
    let mut images = Vec::new();
    collect_images_recursive(&root_real, &mut images)?;
    images.sort();
    Ok(images)
}

fn collect_images_recursive(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    let entries =
        fs::read_dir(dir).with_context(|| format!("Failed to read directory {}", dir.display()))?;
    for entry in entries {
        let entry = entry.with_context(|| format!("Failed to read entry in {}", dir.display()))?;
        let ft = entry
            .file_type()
            .with_context(|| format!("Failed to inspect {}", entry.path().display()))?;
        if ft.is_symlink() {
            continue;
        }
        let path = entry.path();
        if ft.is_dir() {
            collect_images_recursive(&path, out)?;
        } else if ft.is_file() && is_supported_image_extension(&path) {
            out.push(path);
        }
    }
    Ok(())
}

pub fn choose_next_wallpaper(images: &[PathBuf], states: &[OutputState]) -> Result<PathBuf> {
    if images.is_empty() {
        return Err(anyhow!("No wallpapers available."));
    }

    let mut displayed_exact: HashSet<PathBuf> = HashSet::new();
    let mut displayed_real: HashSet<PathBuf> = HashSet::new();
    for state in states {
        if let Some(ref p) = state.wallpaper {
            displayed_exact.insert(p.clone());
            if let Ok(real) = fs::canonicalize(p) {
                displayed_real.insert(real);
            }
        }
    }

    let choices: Vec<&PathBuf> = images
        .iter()
        .filter(|img| !displayed_exact.contains(*img) && !displayed_real.contains(*img))
        .collect();

    let pool: &[&PathBuf] = if choices.is_empty() {
        // Fallback when all images in library are already displayed.
        let idx = fastrand::usize(..images.len());
        return Ok(images[idx].clone());
    } else {
        &choices
    };

    let idx = fastrand::usize(..pool.len());
    Ok(pool[idx].clone())
}

pub fn find_sync_source_wallpaper(states: &[OutputState], target_output: &str) -> Option<PathBuf> {
    let has_target = states.iter().any(|s| s.output == target_output);
    if !has_target {
        return None;
    }
    for state in states {
        if state.output == target_output {
            continue;
        }
        if let Some(ref wallpaper) = state.wallpaper {
            if wallpaper.is_file() {
                return Some(wallpaper.clone());
            }
        }
    }
    None
}

pub fn validate_removable_target(wallpapers_dir: &Path, target: &Path) -> Result<PathBuf> {
    let wallpapers_real = fs::canonicalize(wallpapers_dir)
        .map_err(|_| anyhow!("Wallpapers folder not found: {}", wallpapers_dir.display()))?;
    if !wallpapers_real.is_dir() {
        return Err(anyhow!(
            "Wallpapers folder not found: {}",
            wallpapers_dir.display()
        ));
    }

    let sym_meta =
        fs::symlink_metadata(target).map_err(|_| anyhow!("Wallpaper file no longer exists."))?;
    if sym_meta.file_type().is_symlink() || !sym_meta.file_type().is_file() {
        return Err(anyhow!(
            "Refusing to remove non-regular file: {}",
            target.display()
        ));
    }

    let target_real =
        fs::canonicalize(target).map_err(|_| anyhow!("Wallpaper file no longer exists."))?;
    if !target_real.is_file()
        || !target_real.starts_with(&wallpapers_real)
        || target_real == wallpapers_real
    {
        return Err(anyhow!(
            "Refusing to remove file outside {}.",
            wallpapers_dir.display()
        ));
    }

    if !is_supported_image_extension(&target_real) {
        return Err(anyhow!(
            "Refusing to remove unsupported file type: {}",
            target_real.display()
        ));
    }

    let images = list_images(&wallpapers_real)?;
    if !images.iter().any(|img| img == &target_real) {
        return Err(anyhow!(
            "Refusing to remove file outside {}.",
            wallpapers_dir.display()
        ));
    }
    if images.len() <= 1 {
        return Err(anyhow!("Cannot remove the last remaining wallpaper."));
    }

    Ok(target_real)
}

/// Optional atomic SDDM greeter-cache publish.
///
/// No-ops cleanly if `greeter_cache` is unconfigured, the cache directory does
/// not exist, or `image` is outside `wallpapers_dir`.
pub fn publish_wallpaper(cfg: &Config, image: &Path) -> Result<()> {
    let Some(ref cache_dir) = cfg.greeter_cache else {
        return Ok(());
    };
    if !cache_dir.is_dir() {
        return Ok(());
    }

    let Ok(wallpapers_real) = fs::canonicalize(&cfg.wallpapers_dir) else {
        return Ok(());
    };
    let Ok(image_real) = fs::canonicalize(image) else {
        return Ok(());
    };
    if !image_real.is_file() || !image_real.starts_with(&wallpapers_real) {
        return Ok(());
    }

    let (tmp_path, mut tmp_file) = create_unique_temp_file(cache_dir)?;
    let write_res: Result<()> = (|| {
        let mut src = File::open(&image_real)
            .with_context(|| format!("Failed to open wallpaper {}", image_real.display()))?;
        std::io::copy(&mut src, &mut tmp_file).with_context(|| {
            format!(
                "Failed to copy {} to {}",
                image_real.display(),
                tmp_path.display()
            )
        })?;
        tmp_file.flush()?;
        drop(tmp_file);

        fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o640))
            .with_context(|| format!("Failed to chmod {}", tmp_path.display()))?;
        let dest = cache_dir.join("current");
        fs::rename(&tmp_path, &dest)
            .with_context(|| format!("Failed to publish wallpaper to {}", dest.display()))?;
        Ok(())
    })();

    if write_res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    write_res
}

fn create_unique_temp_file(dir: &Path) -> Result<(PathBuf, File)> {
    let pid = std::process::id();
    for _ in 0..32 {
        let suffix: u64 = fastrand::u64(..);
        let candidate = dir.join(format!(".current.{pid}.{suffix:016x}"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((candidate, file)),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(err).with_context(|| {
                    format!("Failed to create temporary file in {}", dir.display())
                });
            }
        }
    }
    Err(anyhow!(
        "Could not allocate unique temporary file in {}",
        dir.display()
    ))
}

async fn rotate_with_states(
    cfg: &Config,
    states: &[OutputState],
    omit: Option<&Path>,
) -> Result<PathBuf> {
    let mut images = list_images(&cfg.wallpapers_dir)?;
    if let Some(path) = omit {
        images.retain(|image| image != path);
    }
    if images.is_empty() {
        return Err(anyhow!(
            "No images found in {}.",
            cfg.wallpapers_dir.display()
        ));
    }
    let next = choose_next_wallpaper(&images, states)?;
    awww::set_image(&cfg.awww_bin, &next).await?;
    publish_wallpaper(cfg, &next)?;
    Ok(next)
}

async fn remove_with_states(
    cfg: &Config,
    states: &[OutputState],
    target: &Path,
) -> Result<PathBuf> {
    let target_real = validate_removable_target(&cfg.wallpapers_dir, target)?;

    let is_displayed = states.iter().any(|state| {
        let Some(ref active) = state.wallpaper else {
            return false;
        };
        if active == target || active == &target_real {
            return true;
        }
        fs::canonicalize(active)
            .map(|real| real == target_real)
            .unwrap_or(false)
    });

    if is_displayed {
        rotate_with_states(cfg, states, Some(&target_real)).await?;
    }
    fs::remove_file(&target_real)
        .with_context(|| format!("Failed to remove {}", target_real.display()))?;

    Ok(target_real)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn lists_supported_images_recursively_and_skips_symlinks_and_non_images() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("walls");
        let sub = root.join("nested");
        let outside = tmp.path().join("outside");
        fs::create_dir_all(&sub).unwrap();
        fs::create_dir_all(&outside).unwrap();

        fs::write(root.join("a.png"), b"png").unwrap();
        fs::write(root.join("b.JPG"), b"jpg").unwrap();
        fs::write(sub.join("c.webp"), b"webp").unwrap();
        fs::write(sub.join("d.gif"), b"gif").unwrap();
        fs::write(sub.join("e.jpeg"), b"jpeg").unwrap();
        fs::write(root.join("notes.txt"), b"txt").unwrap();
        fs::write(outside.join("secret.png"), b"png").unwrap();
        symlink(outside.join("secret.png"), root.join("link.png")).unwrap();
        symlink(&outside, root.join("linkdir")).unwrap();

        let images = list_images(&root).unwrap();
        let names: Vec<String> = images
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names.len(), 5);
        assert!(names.contains(&"a.png".to_string()));
        assert!(names.contains(&"b.JPG".to_string()));
        assert!(names.contains(&"c.webp".to_string()));
        assert!(names.contains(&"d.gif".to_string()));
        assert!(names.contains(&"e.jpeg".to_string()));
        assert!(!names.contains(&"notes.txt".to_string()));
        assert!(!names.contains(&"link.png".to_string()));
        assert!(!names.contains(&"secret.png".to_string()));
    }

    #[test]
    fn choose_next_wallpaper_excludes_displayed_when_alternatives_exist() {
        let images = vec![PathBuf::from("/walls/1.png"), PathBuf::from("/walls/2.png")];
        let states = vec![OutputState {
            output: "DP-1".to_string(),
            wallpaper: Some(PathBuf::from("/walls/1.png")),
        }];
        for _ in 0..20 {
            let picked = choose_next_wallpaper(&images, &states).unwrap();
            assert_eq!(picked, PathBuf::from("/walls/2.png"));
        }
    }

    #[test]
    fn choose_next_wallpaper_falls_back_when_all_images_are_displayed() {
        let images = vec![PathBuf::from("/walls/only.png")];
        let states = vec![OutputState {
            output: "DP-1".to_string(),
            wallpaper: Some(PathBuf::from("/walls/only.png")),
        }];
        let picked = choose_next_wallpaper(&images, &states).unwrap();
        assert_eq!(picked, PathBuf::from("/walls/only.png"));
    }

    #[test]
    fn validate_removable_enforces_library_regular_type_and_last_image_guards() {
        let tmp = tempfile::tempdir().unwrap();
        let walls = tmp.path().join("walls");
        let outside = tmp.path().join("outside");
        fs::create_dir_all(&walls).unwrap();
        fs::create_dir_all(&outside).unwrap();

        let one = walls.join("one.png");
        let note = walls.join("readme.txt");
        let ext_img = outside.join("ext.png");
        fs::write(&one, b"1").unwrap();
        fs::write(&note, b"hi").unwrap();
        fs::write(&ext_img, b"ext").unwrap();
        symlink(&one, walls.join("link.png")).unwrap();

        // Last image guard
        let err = validate_removable_target(&walls, &one).unwrap_err();
        assert!(err.to_string().contains("last remaining wallpaper"));

        // Add second image
        let two = walls.join("two.jpg");
        fs::write(&two, b"2").unwrap();

        // Valid regular image inside library
        assert_eq!(
            validate_removable_target(&walls, &one).unwrap(),
            fs::canonicalize(&one).unwrap()
        );

        // Reject unsupported file type
        let err = validate_removable_target(&walls, &note).unwrap_err();
        assert!(err.to_string().contains("unsupported"));

        // Reject symlink
        let err = validate_removable_target(&walls, &walls.join("link.png")).unwrap_err();
        assert!(err.to_string().contains("non-regular"));

        // Reject outside library
        let err = validate_removable_target(&walls, &ext_img).unwrap_err();
        assert!(err.to_string().contains("outside"));
    }

    #[test]
    fn publish_wallpaper_writes_atomically_with_0640_permissions() {
        let tmp = tempfile::tempdir().unwrap();
        let walls = tmp.path().join("walls");
        let cache = tmp.path().join("cache");
        let outside = tmp.path().join("outside");
        fs::create_dir_all(&walls).unwrap();
        fs::create_dir_all(&cache).unwrap();
        fs::create_dir_all(&outside).unwrap();

        let img = walls.join("bg.png");
        fs::write(&img, b"image-bytes").unwrap();
        let ext = outside.join("ext.png");
        fs::write(&ext, b"outside-bytes").unwrap();

        let cfg = Config {
            wallpapers_dir: walls,
            awww_bin: PathBuf::from("awww"),
            greeter_cache: Some(cache.clone()),
            fallback: None,
        };

        // Outside library is silently skipped
        publish_wallpaper(&cfg, &ext).unwrap();
        assert!(!cache.join("current").exists());

        // Inside library publishes atomically with 0640
        publish_wallpaper(&cfg, &img).unwrap();
        let current = cache.join("current");
        assert_eq!(fs::read(&current).unwrap(), b"image-bytes");
        let mode = fs::metadata(&current).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o640);
    }

    #[test]
    fn find_sync_source_selects_other_output_with_existing_file() {
        let tmp = tempfile::tempdir().unwrap();
        let wall = tmp.path().join("a.png");
        fs::write(&wall, b"img").unwrap();

        let states = vec![
            OutputState {
                output: "HDMI-A-1".to_string(),
                wallpaper: None,
            },
            OutputState {
                output: "DP-1".to_string(),
                wallpaper: Some(wall.clone()),
            },
        ];

        assert_eq!(find_sync_source_wallpaper(&states, "HDMI-A-1"), Some(wall));
        assert_eq!(find_sync_source_wallpaper(&states, "DP-1"), None);
        assert_eq!(find_sync_source_wallpaper(&states, "UNKNOWN"), None);
    }
}
