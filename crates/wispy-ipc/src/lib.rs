//! Bounded newline-delimited JSON protocol. One connection, one request, one reply.
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
pub const MAX_MESSAGE: usize = 1 << 20;
#[derive(Clone, Debug)]
pub struct Request {
    pub id: u64,
    pub command: Command,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    Status,
    Displays,
    List,
    Import {
        path: String,
        #[serde(default)]
        apply: bool,
    },
    Apply {
        id: String,
        monitor: Option<wispy_platform::MonitorSelector>,
    },
    Remove {
        id: String,
    },
    Pause,
    Resume,
    Get {
        key: String,
    },
    Set {
        key: String,
        value: Value,
    },
    Autostart {
        enabled: Option<bool>,
    },
    Reload,
    Quit,
    Bench {
        seconds: f64,
        #[serde(default)]
        scene: Option<String>,
    },
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireRequest {
    id: u64,
    command: String,
    #[serde(default)]
    params: serde_json::Map<String, Value>,
}
impl Serialize for Request {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        use serde::ser::Error;
        let mut object = serde_json::to_value(&self.command)
            .map_err(S::Error::custom)?
            .as_object()
            .unwrap()
            .clone();
        let command = object
            .remove("command")
            .unwrap()
            .as_str()
            .unwrap()
            .to_owned();
        WireRequest {
            id: self.id,
            command,
            params: object,
        }
        .serialize(s)
    }
}
impl<'de> Deserialize<'de> for Request {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        use serde::de::Error;
        let wire = WireRequest::deserialize(d)?;
        if matches!(
            wire.command.as_str(),
            "status" | "displays" | "list" | "pause" | "resume" | "reload" | "quit"
        ) && !wire.params.is_empty()
        {
            return Err(D::Error::custom("command takes no parameters"));
        }
        let mut object = wire.params;
        if object.contains_key("command") {
            return Err(D::Error::custom("reserved parameter"));
        }
        object.insert("command".into(), Value::String(wire.command));
        Ok(Self {
            id: wire.id,
            command: serde_json::from_value(Value::Object(object)).map_err(D::Error::custom)?,
        })
    }
}
impl Request {
    pub fn validate(&self) -> Result<()> {
        match &self.command {
            Command::Import { path, .. } => ensure!(
                !path.is_empty() && path.len() < 32768 && !path.contains('\0'),
                "invalid import path"
            ),
            Command::Apply { id, monitor } => {
                ensure!(valid_id(id), "invalid wallpaper id");
                ensure!(
                    monitor.as_ref().is_none_or(|m| m.valid()),
                    "invalid monitor"
                );
            }
            Command::Remove { id } => ensure!(valid_id(id), "invalid wallpaper id"),
            Command::Get { key } | Command::Set { key, .. } => ensure!(
                matches!(
                    key.as_str(),
                    "fps_cap" | "pause_when_hidden" | "wallpaper" | "autostart" | "log_level"
                ),
                "unknown config key"
            ),
            Command::Bench { seconds, scene } => ensure!(
                seconds.is_finite()
                    && *seconds > 0.
                    && *seconds <= 60.
                    && scene.as_ref().is_none_or(|id| valid_id(id)),
                "bench seconds must be (0,60]"
            ),
            _ => {}
        }
        Ok(())
    }
}
fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 80
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
}
/// Stable machine-readable error categories shared by the CLI and IPC.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    DaemonNotRunning,
    DaemonStartFailed,
    InvalidRequest,
    InvalidConfig,
    InvalidPackage,
    UnsupportedVersion,
    WallpaperNotFound,
    MonitorNotFound,
    WallpaperExists,
    WallpaperActive,
    Busy,
    IpcError,
    IoError,
    ComplianceRequired,
    InstallError,
    InternalError,
    RenderError,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ApiError {
    pub code: ErrorCode,
    pub message: String,
}
impl ApiError {
    pub fn new(code: ErrorCode, message: impl ToString) -> Self {
        Self {
            code,
            message: message.to_string(),
        }
    }
    pub fn from_error(error: &anyhow::Error) -> Self {
        if let Some(typed) = error.downcast_ref::<Self>() {
            return Self::new(typed.code, format!("{error:#}"));
        }
        Self::new(
            if error.downcast_ref::<std::io::Error>().is_some() {
                ErrorCode::IoError
            } else {
                ErrorCode::InternalError
            },
            format!("{error:#}"),
        )
    }
}
impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for ApiError {}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Response {
    pub id: u64,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ApiError>,
}
impl Response {
    pub fn success(id: u64, result: Value) -> Self {
        Self {
            id,
            ok: true,
            result: Some(result),
            error: None,
        }
    }
    pub fn from_error(id: u64, error: &anyhow::Error) -> Self {
        let error = ApiError::from_error(error);
        Self::failure(id, error.code, error.message)
    }
    pub fn failure(id: u64, code: ErrorCode, error: impl ToString) -> Self {
        Self {
            id,
            ok: false,
            result: None,
            error: Some(ApiError::new(code, error)),
        }
    }
}
pub fn encode<T: Serialize>(value: &T) -> Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(value)?;
    ensure!(bytes.len() < MAX_MESSAGE, "message too large");
    bytes.push(b'\n');
    Ok(bytes)
}
pub fn decode<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    ensure!(
        bytes.len() <= MAX_MESSAGE && bytes.last() == Some(&b'\n'),
        "invalid message framing or size"
    );
    ensure!(
        !bytes[..bytes.len() - 1].contains(&b'\n'),
        "multiple messages forbidden"
    );
    Ok(serde_json::from_slice(bytes)?)
}
#[cfg(windows)]
mod pipe;
#[cfg(windows)]
pub use pipe::*;
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn round_trip() -> Result<()> {
        let r = Request {
            id: 42,
            command: Command::Apply {
                id: "sample".into(),
                monitor: Some(wispy_platform::MonitorSelector::Id(2)),
            },
        };
        let d: Request = decode(&encode(&r)?)?;
        d.validate()?;
        assert_eq!(d.id, 42);
        let r = Response::success(42, serde_json::json!({"paused":false}));
        assert_eq!(decode::<Response>(&encode(&r)?)?.id, 42);
        Ok(())
    }
    #[test]
    fn reject_bad_messages() {
        assert!(decode::<Request>(b"{}\n{}\n").is_err());
        assert!(decode::<Request>(&vec![b' '; MAX_MESSAGE + 1]).is_err());
        assert!(Request {
            id: 0,
            command: Command::Bench {
                seconds: f64::NAN,
                scene: None
            }
        }
        .validate()
        .is_err());
        assert!(decode::<Request>(b"{\"id\":1,\"command\":\"quit\",\"extra\":1}\n").is_err());
    }
    #[test]
    fn all_commands_round_trip() -> Result<()> {
        let commands = vec![
            Command::Status,
            Command::Displays,
            Command::List,
            Command::Import {
                path: "sample.wisp".into(),
                apply: true,
            },
            Command::Apply {
                id: "sample".into(),
                monitor: None,
            },
            Command::Remove {
                id: "sample".into(),
            },
            Command::Pause,
            Command::Resume,
            Command::Get {
                key: "fps_cap".into(),
            },
            Command::Set {
                key: "fps_cap".into(),
                value: serde_json::json!(144),
            },
            Command::Autostart { enabled: None },
            Command::Reload,
            Command::Quit,
            Command::Bench {
                seconds: 1.,
                scene: None,
            },
        ];
        for command in commands {
            let request = Request { id: 99, command };
            let bytes = encode(&request)?;
            let decoded: Request = decode(&bytes)?;
            assert_eq!(decoded.id, 99);
            assert_eq!(
                serde_json::to_value(decoded.command)?,
                serde_json::to_value(request.command)?
            );
        }
        assert!(decode::<Request>(
            b"{\"id\":1,\"command\":\"quit\",\"params\":{\"unexpected\":1}}\n"
        )
        .is_err());
        assert!(decode::<Request>(
            b"{\"id\":1,\"command\":\"apply\",\"params\":{\"id\":\"sample\",\"unexpected\":1}}\n"
        )
        .is_err());
        Ok(())
    }
}
