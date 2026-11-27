use anyhow::{anyhow, Context, Result};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

pub const DEFAULT_QUERY_ATTEMPTS: usize = 30;
pub const DEFAULT_QUERY_DELAY: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputState {
    pub output: String,
    pub wallpaper: Option<PathBuf>,
}

/// Parses `awww query` stdout into per-output states.
///
/// Supported formats:
/// - `: DP-1: 2560x1440, scale: 1, currently displaying: image: /path/to/wall.png`
/// - `namespace: eDP-1: 1920x1080, scale: 1.5, currently displaying: animation: /path/to/wall.gif`
/// - `DP-1: 1920x1080, scale: 1, currently displaying: color: 1e1e2e`
pub fn parse_query_output(raw: &str) -> Vec<OutputState> {
    let mut states = Vec::new();
    for line in raw.lines() {
        let line = line.trim_end_matches('\r');
        if line.trim().is_empty() {
            continue;
        }
        let output = parse_output_name(line).unwrap_or_default();
        let wallpaper = parse_displayed_path(line);
        if !output.is_empty() || wallpaper.is_some() {
            states.push(OutputState { output, wallpaper });
        }
    }
    states
}

fn parse_output_name(line: &str) -> Option<String> {
    let head = line
        .split_once(", currently displaying:")
        .or_else(|| line.split_once("currently displaying:"))
        .map(|(h, _)| h)
        .unwrap_or(line);
    let head = head.split_once(',').map(|(h, _)| h).unwrap_or(head);

    let parts: Vec<&str> = head.split(": ").collect();
    if parts.len() >= 3 {
        let name = parts[1].trim();
        if !name.is_empty() {
            return Some(name.to_string());
        }
    } else if parts.len() == 2 {
        let name = parts[0].trim();
        if !name.is_empty() {
            return Some(name.to_string());
        }
    }
    None
}

pub fn parse_displayed_path(line: &str) -> Option<PathBuf> {
    for marker in [
        "currently displaying: image: ",
        "currently displaying: animation: ",
    ] {
        if let Some((_, rest)) = line.split_once(marker) {
            if !rest.is_empty() {
                return Some(PathBuf::from(rest));
            }
        }
    }
    None
}

pub fn first_readable_wallpaper(states: &[OutputState]) -> Option<PathBuf> {
    for state in states {
        if let Some(ref path) = state.wallpaper {
            if is_readable_file(path) {
                return Some(path.clone());
            }
        }
    }
    None
}

pub fn is_readable_file(path: &Path) -> bool {
    std::fs::File::open(path).is_ok()
}

pub async fn query_once(awww_bin: &Path) -> Result<Vec<OutputState>> {
    let output = Command::new(awww_bin)
        .arg("query")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .await
        .with_context(|| format!("Failed to invoke '{}'", awww_bin.display()))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        if stderr.is_empty() {
            return Err(anyhow!(
                "{} query exited with status {}",
                awww_bin.display(),
                output.status
            ));
        }
        return Err(anyhow!("{} query failed: {stderr}", awww_bin.display()));
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    Ok(parse_query_output(&stdout))
}

pub async fn wait_for_query(
    awww_bin: &Path,
    attempts: usize,
    delay: Duration,
) -> Result<Vec<OutputState>> {
    let tries = attempts.max(1);
    for attempt in 0..tries {
        if let Ok(states) = query_once(awww_bin).await {
            if !states.is_empty() {
                return Ok(states);
            }
        }
        if attempt + 1 < tries {
            tokio::time::sleep(delay).await;
        }
    }
    Err(anyhow!("awww is unavailable in this Wayland session."))
}

pub async fn set_image(awww_bin: &Path, wallpaper: &Path) -> Result<()> {
    let output = Command::new(awww_bin)
        .arg("img")
        .arg("--")
        .arg(wallpaper)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .await
        .with_context(|| format!("Failed to invoke '{}'", awww_bin.display()))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let detail = if stderr.is_empty() {
            format!("exit status {}", output.status)
        } else {
            stderr
        };
        return Err(anyhow!(
            "{} img failed for {}: {detail}",
            awww_bin.display(),
            wallpaper.display()
        ));
    }
    Ok(())
}

pub async fn set_image_for_output_immediate(
    awww_bin: &Path,
    output_name: &str,
    wallpaper: &Path,
) -> Result<()> {
    let output = Command::new(awww_bin)
        .arg("img")
        .arg(format!("--outputs={output_name}"))
        .arg("--transition-type=none")
        .arg("--")
        .arg(wallpaper)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .await
        .with_context(|| format!("Failed to invoke '{}'", awww_bin.display()))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let detail = if stderr.is_empty() {
            format!("exit status {}", output.status)
        } else {
            stderr
        };
        return Err(anyhow!(
            "{} img failed for output {output_name} ({}): {detail}",
            awww_bin.display(),
            wallpaper.display()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_standard_and_namespaced_awww_query_lines() {
        let raw = "\
: DP-1: 2560x1440, scale: 1, currently displaying: image: /home/user/Pictures/Catppuccin Mocha/foo: bar.png
custom: eDP-1: 1920x1080, scale: 1.5, currently displaying: animation: /home/user/Walls/loop.gif
: HDMI-A-1: 1920x1080, scale: 1, currently displaying: color: 1e1e2e
";
        let states = parse_query_output(raw);
        assert_eq!(states.len(), 3);
        assert_eq!(states[0].output, "DP-1");
        assert_eq!(
            states[0].wallpaper,
            Some(PathBuf::from(
                "/home/user/Pictures/Catppuccin Mocha/foo: bar.png"
            ))
        );
        assert_eq!(states[1].output, "eDP-1");
        assert_eq!(
            states[1].wallpaper,
            Some(PathBuf::from("/home/user/Walls/loop.gif"))
        );
        assert_eq!(states[2].output, "HDMI-A-1");
        assert_eq!(states[2].wallpaper, None);
    }

    #[test]
    fn parses_legacy_unprefixed_output_line() {
        let raw = "DP-2: 3840x2160, scale: 2, currently displaying: image: /walls/a.webp\n";
        let states = parse_query_output(raw);
        assert_eq!(states.len(), 1);
        assert_eq!(states[0].output, "DP-2");
        assert_eq!(states[0].wallpaper, Some(PathBuf::from("/walls/a.webp")));
    }
}
