use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

pub const SOCKET_PATH: &str = "/run/shamar/control.sock";
pub const MAX_IPC_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileSummary {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    List,
    Unlock {
        profile_id: String,
        code: String,
        session: SessionInfo,
    },
    Heartbeat {
        profile_id: String,
        idle_ms: u64,
    },
    Lock {
        profile_id: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionInfo {
    pub runtime_dir: String,
    pub wayland_display: String,
    pub session_bus: String,
}

impl SessionInfo {
    pub fn from_environment() -> Result<Self, String> {
        let runtime_dir = std::env::var("XDG_RUNTIME_DIR")
            .map_err(|_| "Shamar needs an active Ubuntu desktop session.".to_owned())?;
        let wayland_display = std::env::var("WAYLAND_DISPLAY")
            .map_err(|_| "Shamar needs a GNOME Wayland session.".to_owned())?;
        let session_bus = std::env::var("DBUS_SESSION_BUS_ADDRESS")
            .map_err(|_| "Shamar could not find the desktop session.".to_owned())?;
        Ok(Self {
            runtime_dir,
            wayland_display,
            session_bus,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Response {
    pub ok: bool,
    pub message: String,
    #[serde(default)]
    pub profiles: Vec<ProfileSummary>,
    #[serde(default)]
    pub locked: bool,
}

impl Response {
    pub fn error(message: impl Into<String>) -> Self {
        Self {
            ok: false,
            message: message.into(),
            profiles: Vec::new(),
            locked: false,
        }
    }

    pub fn success(message: impl Into<String>) -> Self {
        Self {
            ok: true,
            message: message.into(),
            profiles: Vec::new(),
            locked: false,
        }
    }
}

pub fn send_request(request: &Request) -> Result<Response, String> {
    let mut stream = UnixStream::connect(SOCKET_PATH)
        .map_err(|_| "Shamar's background service is not running.".to_owned())?;
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .map_err(|error| error.to_string())?;
    stream
        .set_write_timeout(Some(Duration::from_secs(10)))
        .map_err(|error| error.to_string())?;

    serde_json::to_writer(&mut stream, request).map_err(|error| error.to_string())?;
    stream.write_all(b"\n").map_err(|error| error.to_string())?;
    stream.flush().map_err(|error| error.to_string())?;

    let mut reply = Vec::new();
    let size = BufReader::new(stream)
        .take((MAX_IPC_BYTES + 1) as u64)
        .read_until(b'\n', &mut reply)
        .map_err(|error| error.to_string())?;
    if size == 0 || size > MAX_IPC_BYTES {
        return Err("Shamar returned an invalid reply.".to_owned());
    }
    serde_json::from_slice(&reply).map_err(|_| "Shamar returned an invalid reply.".to_owned())
}

pub fn parse_request(bytes: &[u8]) -> Result<Request, String> {
    if bytes.is_empty() || bytes.len() > MAX_IPC_BYTES {
        return Err("The request is too large or empty.".to_owned());
    }

    let value: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|_| "The request was not valid.".to_owned())?;
    validate_request_fields(&value)?;
    serde_json::from_slice(bytes).map_err(|_| "The request was not valid.".to_owned())
}

fn validate_request_fields(value: &serde_json::Value) -> Result<(), String> {
    let object = value
        .as_object()
        .ok_or_else(|| "The request was not valid.".to_owned())?;
    let action = object
        .get("action")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "The request was not valid.".to_owned())?;
    let allowed_fields: &[&str] = match action {
        "list" => &["action"],
        "unlock" => &["action", "profile_id", "code", "session"],
        "heartbeat" => &["action", "profile_id", "idle_ms"],
        "lock" => &["action", "profile_id"],
        _ => return Err("The request was not valid.".to_owned()),
    };

    if object.len() != allowed_fields.len()
        || object
            .keys()
            .any(|field| !allowed_fields.contains(&field.as_str()))
    {
        return Err("The request was not valid.".to_owned());
    }
    Ok(())
}
