#![deny(unsafe_code)]

use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

pub const CONFIG_PATH: &str = "/etc/shamar/profiles.json";
pub const SOCKET_PATH: &str = "/run/shamar/control.sock";
pub const PROFILE_ROOT: &str = "/var/snap/chromium/common/shamar/profiles";
pub const IDLE_LIMIT_MS: u64 = 5 * 60 * 1000;
pub const MAX_PROFILES: usize = 64;
pub const MAX_IPC_BYTES: usize = 64 * 1024;
const MAX_CONFIG_BYTES: usize = 128 * 1024;

#[allow(unsafe_code)]
pub mod linux;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Config {
    pub profiles: Vec<Profile>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub pam_user: String,
    pub desktop_uid: u32,
    pub data_dir: String,
    pub profile_dir: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProfileSummary {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Serialize, Deserialize)]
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

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionInfo {
    pub runtime_dir: String,
    pub wayland_display: String,
    pub session_bus: String,
}

#[derive(Debug, Serialize, Deserialize)]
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

pub fn read_config() -> Result<Config, String> {
    let file = std::fs::File::open(CONFIG_PATH)
        .map_err(|_| "Profile settings are missing. Run shamar-admin init first.".to_owned())?;
    let mut contents = String::new();
    file.take((MAX_CONFIG_BYTES + 1) as u64)
        .read_to_string(&mut contents)
        .map_err(|_| "Profile settings could not be read.".to_owned())?;
    if contents.len() > MAX_CONFIG_BYTES {
        return Err("Profile settings are too large.".to_owned());
    }
    let config: Config = serde_json::from_str(&contents)
        .map_err(|_| "Profile settings could not be read.".to_owned())?;
    validate_config(&config)?;
    Ok(config)
}

pub fn validate_config(config: &Config) -> Result<(), String> {
    if config.profiles.len() > MAX_PROFILES {
        return Err(format!("Shamar supports up to {MAX_PROFILES} profiles."));
    }
    let mut ids = std::collections::HashSet::new();
    for profile in &config.profiles {
        if !valid_id(&profile.id) || !ids.insert(profile.id.as_str()) {
            return Err("Profile settings contain an invalid or repeated ID.".to_owned());
        }
        if profile.name.trim().is_empty()
            || profile.name.len() > 80
            || profile.name.chars().any(char::is_control)
        {
            return Err("Profile settings contain an invalid name.".to_owned());
        }
        if profile.pam_user != format!("shamar-{}", profile.id) {
            return Err("Profile settings contain an invalid Linux account.".to_owned());
        }
        if profile.desktop_uid == 0 {
            return Err("Profile settings contain an invalid desktop account.".to_owned());
        }
        if !valid_profile_directory(&profile.profile_dir) {
            return Err("Profile settings contain an invalid Chromium profile name.".to_owned());
        }
        let expected = format!("{PROFILE_ROOT}/{}/data", profile.id);
        if profile.data_dir != expected {
            return Err("Profile settings contain an invalid data path.".to_owned());
        }
    }
    Ok(())
}

pub fn valid_id(value: &str) -> bool {
    !value.is_empty()
        // `shamar-` plus the ID must fit Linux's 32-byte account-name limit.
        && value.len() <= 24
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        && value.as_bytes()[0].is_ascii_lowercase()
}

pub fn valid_profile_directory(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value != "."
        && value != ".."
        && !value.contains('/')
        && !value.contains('\\')
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b' ' || byte == b'_' || byte == b'-')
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

#[cfg(test)]
mod tests {
    use super::{
        valid_id, valid_profile_directory, validate_config, Config, Profile, PROFILE_ROOT,
    };

    fn profile(id: &str) -> Profile {
        Profile {
            id: id.to_owned(),
            name: "Work".to_owned(),
            pam_user: format!("shamar-{id}"),
            desktop_uid: 1000,
            data_dir: format!("{PROFILE_ROOT}/{id}/data"),
            profile_dir: "Default".to_owned(),
        }
    }

    #[test]
    fn profile_ids_accept_lowercase_names_and_reject_bad_values() {
        assert!(valid_id("work-1"));
        assert!(!valid_id(""));
        assert!(!valid_id("Work"));
        assert!(!valid_id("1work"));
        assert!(!valid_id(&format!("a{}", "b".repeat(24))));
    }

    #[test]
    fn profile_directory_names_cannot_escape_the_data_folder() {
        assert!(valid_profile_directory("Profile 1"));
        assert!(!valid_profile_directory(""));
        assert!(!valid_profile_directory(".."));
        assert!(!valid_profile_directory("Default/Other"));
        assert!(!valid_profile_directory("Default\\Other"));
    }

    #[test]
    fn valid_profile_settings_are_accepted() {
        assert!(validate_config(&Config {
            profiles: vec![profile("work")],
        })
        .is_ok());
    }

    #[test]
    fn repeated_profile_ids_are_rejected() {
        assert!(validate_config(&Config {
            profiles: vec![profile("work"), profile("work")],
        })
        .is_err());
    }

    #[test]
    fn profile_count_is_bounded() {
        let profiles = (0..=super::MAX_PROFILES)
            .map(|index| profile(&format!("p{index}")))
            .collect();
        assert!(validate_config(&Config { profiles }).is_err());
    }
}
