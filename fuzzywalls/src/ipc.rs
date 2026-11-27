use crate::config::{runtime_dir, Config, EnvOverrides};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

pub fn socket_path() -> PathBuf {
    runtime_dir().join("daemon.sock")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "kebab-case")]
pub enum IpcRequest {
    Ping,
    Current {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        config: Option<Config>,
    },
    Rotate {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        overrides: Option<EnvOverrides>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        config: Option<Config>,
    },
    SyncOutput {
        output: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        overrides: Option<EnvOverrides>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        config: Option<Config>,
    },
    PublishCurrent {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        overrides: Option<EnvOverrides>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        config: Option<Config>,
    },
    Remove {
        path: PathBuf,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        overrides: Option<EnvOverrides>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        config: Option<Config>,
    },
    RemoveCurrent {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        overrides: Option<EnvOverrides>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        config: Option<Config>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum IpcResponse {
    Ok {
        #[serde(skip_serializing_if = "Option::is_none")]
        output: Option<String>,
        #[serde(default)]
        trailing_newline: bool,
    },
    Error {
        message: String,
    },
}

impl IpcResponse {
    pub fn ok_empty() -> Self {
        Self::Ok {
            output: None,
            trailing_newline: false,
        }
    }

    pub fn ok_line(output: impl Into<String>) -> Self {
        Self::Ok {
            output: Some(output.into()),
            trailing_newline: true,
        }
    }

    pub fn error(message: impl Into<String>) -> Self {
        Self::Error {
            message: message.into(),
        }
    }
}

pub async fn write_response<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    resp: &IpcResponse,
) -> Result<()> {
    let mut line = serde_json::to_string(resp)?;
    line.push('\n');
    writer.write_all(line.as_bytes()).await?;
    writer.flush().await?;
    Ok(())
}

/// Attempts to send an IPC request to the running daemon socket.
///
/// Returns `Ok(None)` if the daemon is not running so the CLI can fall back
/// transparently to standalone execution.
pub async fn try_send_request(req: &IpcRequest) -> Result<Option<i32>> {
    try_send_request_to(&socket_path(), req).await
}

pub async fn try_send_request_to(path: &Path, req: &IpcRequest) -> Result<Option<i32>> {
    let stream = match UnixStream::connect(path).await {
        Ok(s) => s,
        Err(err)
            if matches!(
                err.kind(),
                std::io::ErrorKind::NotFound
                    | std::io::ErrorKind::ConnectionRefused
                    | std::io::ErrorKind::PermissionDenied
            ) =>
        {
            return Ok(None);
        }
        Err(err) => return Err(err.into()),
    };

    let (read_half, mut write_half) = stream.into_split();
    let mut payload = serde_json::to_string(req)?;
    payload.push('\n');
    write_half.write_all(payload.as_bytes()).await?;
    write_half.flush().await?;

    let mut reader = BufReader::new(read_half);
    let mut line = String::new();
    let n = reader.read_line(&mut line).await?;
    if n == 0 {
        return Err(anyhow::anyhow!(
            "fuzzywalls daemon closed the IPC connection without replying"
        ));
    }

    let resp: IpcResponse = serde_json::from_str(line.trim_end())?;
    let mut stdout = std::io::stdout();
    match resp {
        IpcResponse::Ok {
            output,
            trailing_newline,
        } => {
            if let Some(text) = output {
                if trailing_newline {
                    let _ = writeln!(stdout, "{text}");
                } else {
                    let _ = write!(stdout, "{text}");
                }
                let _ = stdout.flush();
            }
            Ok(Some(0))
        }
        IpcResponse::Error { message } => {
            eprintln!("{message}");
            Ok(Some(1))
        }
    }
}
