#![deny(unsafe_code)]

pub mod browser;
pub mod config;
pub mod config_lock;
#[allow(unsafe_code)]
pub mod linux;
#[allow(unsafe_code)]
pub mod profile_fs;

pub const LEGACY_OWNER_CONFIRMATION_PREFIX: &str = "Legacy saved profile data has no owner record.";
pub mod protocol;
pub mod validation;

pub use browser::Browser;
pub use config::{
    CONFIG_PATH, Config, MAX_PROFILES, PROFILE_ROOT, Profile, parse_config, read_config,
    validate_config,
};
pub use protocol::{
    MAX_IPC_BYTES, ProfileSummary, Request, Response, SOCKET_PATH, SessionInfo, parse_request,
    send_request,
};
pub use validation::{valid_id, valid_profile_directory, valid_profile_name};

pub const IDLE_LIMIT_MS: u64 = 5 * 60 * 1000;
