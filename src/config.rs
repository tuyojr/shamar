use crate::{Browser, valid_id, valid_profile_directory, valid_profile_name};
use serde::{Deserialize, Serialize};
use std::io::Read;

pub const CONFIG_PATH: &str = "/etc/shamar/profiles.json";
pub const PROFILE_ROOT: &str = crate::browser::SNAP_PROFILE_ROOT;
pub const MAX_PROFILES: usize = 64;
const MAX_CONFIG_BYTES: usize = 128 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub profiles: Vec<Profile>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub pam_user: String,
    pub desktop_uid: u32,
    #[serde(default)]
    pub browser: Browser,
    pub data_dir: String,
    pub profile_dir: String,
}

pub fn read_config() -> Result<Config, String> {
    let file = std::fs::File::open(CONFIG_PATH)
        .map_err(|_| "Profile settings are missing. Run shamar-admin init first.".to_owned())?;
    let mut contents = String::new();
    file.take((MAX_CONFIG_BYTES + 1) as u64)
        .read_to_string(&mut contents)
        .map_err(|_| "Profile settings could not be read.".to_owned())?;
    parse_config(&contents)
}

pub fn parse_config(contents: &str) -> Result<Config, String> {
    if contents.len() > MAX_CONFIG_BYTES {
        return Err("Profile settings are too large.".to_owned());
    }
    let config: Config = serde_json::from_str(contents)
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
        validate_profile(profile, &mut ids)?;
    }
    Ok(())
}

fn validate_profile<'a>(
    profile: &'a Profile,
    ids: &mut std::collections::HashSet<&'a str>,
) -> Result<(), String> {
    if !valid_id(&profile.id) || !ids.insert(profile.id.as_str()) {
        return Err("Profile settings contain an invalid or repeated ID.".to_owned());
    }
    if !valid_profile_name(&profile.name) {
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
    let expected = profile.browser.data_dir(&profile.id);
    if profile.data_dir != expected {
        return Err("Profile settings contain an invalid data path.".to_owned());
    }
    Ok(())
}
