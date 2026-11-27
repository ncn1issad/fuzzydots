use anyhow::{anyhow, Context, Result};
use serde::Deserialize;
use std::path::PathBuf;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

const QUERY_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Deserialize)]
pub struct CursorPos {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct HyprMonitor {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub x: i32,
    pub y: i32,
    pub scale: f64,
    pub transform: u8,
    pub reserved: [i32; 4],
}

impl Default for HyprMonitor {
    fn default() -> Self {
        Self {
            name: String::new(),
            width: 0,
            height: 0,
            x: 0,
            y: 0,
            scale: 1.0,
            transform: 0,
            reserved: [0, 0, 0, 0],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorGeometry {
    pub name: String,
    pub logical_width: i32,
    pub logical_height: i32,
    pub reserved: [i32; 4],
}

impl HyprMonitor {
    pub fn logical_dimensions(&self) -> (f64, f64) {
        let scale = if self.scale > 0.0 { self.scale } else { 1.0 };
        let mut w = f64::from(self.width) / scale;
        let mut h = f64::from(self.height) / scale;
        if matches!(self.transform, 1 | 3 | 5 | 7) {
            std::mem::swap(&mut w, &mut h);
        }
        (w, h)
    }

    pub fn to_geometry(&self) -> MonitorGeometry {
        let (w, h) = self.logical_dimensions();
        MonitorGeometry {
            name: self.name.clone(),
            logical_width: w.round() as i32,
            logical_height: h.round() as i32,
            reserved: self.reserved,
        }
    }
}

fn hypr_socket_path() -> Option<PathBuf> {
    let sig = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok()?;
    if sig.is_empty() {
        return None;
    }
    if let Ok(runtime) = std::env::var("XDG_RUNTIME_DIR") {
        if !runtime.is_empty() {
            let p = PathBuf::from(runtime)
                .join("hypr")
                .join(&sig)
                .join(".socket.sock");
            if p.exists() {
                return Some(p);
            }
        }
    }
    let fallback = PathBuf::from("/tmp/hypr").join(&sig).join(".socket.sock");
    if fallback.exists() {
        return Some(fallback);
    }
    None
}

async fn query_raw(command: &str) -> Result<String> {
    let path = hypr_socket_path().ok_or_else(|| anyhow!("Hyprland IPC socket is not available"))?;

    tokio::time::timeout(QUERY_TIMEOUT, async move {
        let mut stream = UnixStream::connect(&path)
            .await
            .with_context(|| format!("Failed to connect to {}", path.display()))?;
        stream.write_all(command.as_bytes()).await?;
        stream.shutdown().await?;
        let mut buf = Vec::new();
        stream.read_to_end(&mut buf).await?;
        Ok(String::from_utf8_lossy(&buf).into_owned())
    })
    .await
    .map_err(|_| anyhow!("Hyprland IPC query timed out: {command}"))?
}

pub async fn monitors() -> Vec<HyprMonitor> {
    let Ok(raw) = query_raw("j/monitors").await else {
        return Vec::new();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

pub async fn cursor_pos() -> Option<CursorPos> {
    let raw = query_raw("j/cursorpos").await.ok()?;
    serde_json::from_str(&raw).ok()
}

pub fn find_monitor_at_cursor(
    pos: &CursorPos,
    monitors: &[HyprMonitor],
) -> Option<MonitorGeometry> {
    for mon in monitors {
        let (w, h) = mon.logical_dimensions();
        let mx = f64::from(mon.x);
        let my = f64::from(mon.y);
        if pos.x >= mx && pos.x < mx + w && pos.y >= my && pos.y < my + h {
            return Some(mon.to_geometry());
        }
    }
    None
}

/// Resolves monitor geometry (including exclusive reserved zones like Waybar)
/// via Hyprland IPC, preferring an exact output name match when known.
pub async fn resolve_monitor_geometry(preferred_output: Option<&str>) -> Option<MonitorGeometry> {
    let mons = monitors().await;
    if mons.is_empty() {
        return None;
    }
    if let Some(name) = preferred_output {
        if !name.is_empty() {
            if let Some(mon) = mons.iter().find(|m| m.name == name) {
                return Some(mon.to_geometry());
            }
        }
    }
    if let Some(pos) = cursor_pos().await {
        if let Some(geom) = find_monitor_at_cursor(&pos, &mons) {
            return Some(geom);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hit_tests_scaled_and_transformed_monitors_with_reserved_zones() {
        let mons = [
            HyprMonitor {
                name: "eDP-1".to_string(),
                width: 2560,
                height: 1600,
                x: 0,
                y: 0,
                scale: 1.6,
                transform: 0,
                reserved: [0, 34, 0, 0],
            },
            HyprMonitor {
                name: "DP-1".to_string(),
                width: 3840,
                height: 2160,
                x: 1600,
                y: 0,
                scale: 1.5,
                transform: 1,
                reserved: [0, 34, 0, 0],
            },
        ];

        let edp = find_monitor_at_cursor(&CursorPos { x: 100.0, y: 100.0 }, &mons).unwrap();
        assert_eq!(edp.name, "eDP-1");
        assert_eq!(edp.logical_width, 1600);
        assert_eq!(edp.logical_height, 1000);
        assert_eq!(edp.reserved, [0, 34, 0, 0]);

        let dp = find_monitor_at_cursor(
            &CursorPos {
                x: 1800.0,
                y: 2000.0,
            },
            &mons,
        )
        .unwrap();
        assert_eq!(dp.name, "DP-1");
        assert_eq!(dp.logical_width, 1440);
        assert_eq!(dp.logical_height, 2560);
    }
}
