use anyhow::Result;
use std::collections::HashMap;
use std::process::Stdio;
use tokio::process::Command;
use tokio::sync::OnceCell;
use tracing::warn;
use zbus::zvariant::Value;
use zbus::Connection;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Urgency {
    Low = 0,
    Normal = 1,
    Critical = 2,
}

impl Urgency {
    fn as_notify_send_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Normal => "normal",
            Self::Critical => "critical",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Notification {
    pub app_name: String,
    pub summary: String,
    pub body: String,
    pub icon: String,
    pub urgency: Urgency,
}

impl Notification {
    pub fn new(summary: impl Into<String>) -> Self {
        Self {
            app_name: "Wallpaper".to_string(),
            summary: summary.into(),
            body: String::new(),
            icon: "image-x-generic".to_string(),
            urgency: Urgency::Normal,
        }
    }

    pub fn body(mut self, body: impl Into<String>) -> Self {
        self.body = body.into();
        self
    }

    pub fn icon(mut self, icon: impl Into<String>) -> Self {
        self.icon = icon.into();
        self
    }

    pub fn urgency(mut self, urgency: Urgency) -> Self {
        self.urgency = urgency;
        self
    }
}

pub struct Notifier {
    bus: OnceCell<Connection>,
}

impl Notifier {
    pub fn new() -> Self {
        Self {
            bus: OnceCell::new(),
        }
    }

    async fn send_dbus(&self, notif: &Notification) -> Result<()> {
        let conn = self
            .bus
            .get_or_try_init(|| async { Connection::session().await })
            .await?;

        let mut hints: HashMap<&str, Value<'_>> = HashMap::new();
        hints.insert("urgency", Value::U8(notif.urgency as u8));
        let actions: Vec<&str> = Vec::new();

        conn.call_method(
            Some("org.freedesktop.Notifications"),
            "/org/freedesktop/Notifications",
            Some("org.freedesktop.Notifications"),
            "Notify",
            &(
                notif.app_name.as_str(),
                0u32,
                notif.icon.as_str(),
                notif.summary.as_str(),
                notif.body.as_str(),
                actions,
                hints,
                -1i32,
            ),
        )
        .await?;
        Ok(())
    }

    async fn send_fallback(&self, notif: &Notification) -> Result<()> {
        let mut cmd = Command::new("notify-send");
        cmd.arg("-a")
            .arg(&notif.app_name)
            .arg("-u")
            .arg(notif.urgency.as_notify_send_str())
            .arg("-i")
            .arg(&notif.icon)
            .arg("--")
            .arg(&notif.summary);
        if !notif.body.is_empty() {
            cmd.arg(&notif.body);
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        let status = cmd.status().await?;
        if !status.success() {
            anyhow::bail!("notify-send exited with status {status}");
        }
        Ok(())
    }

    pub async fn send_best_effort(&self, notif: &Notification) {
        if let Err(dbus_err) = self.send_dbus(notif).await {
            if let Err(fallback_err) = self.send_fallback(notif).await {
                warn!(
                    "Failed to send notification '{}' (D-Bus: {dbus_err}; notify-send: {fallback_err})",
                    notif.summary
                );
            }
        }
    }
}

impl Default for Notifier {
    fn default() -> Self {
        Self::new()
    }
}
