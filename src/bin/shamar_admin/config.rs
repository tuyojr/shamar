use shamar::{CONFIG_PATH, Config, read_config};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

pub(super) fn list_profiles() -> Result<(), String> {
    let config = load_or_empty_config()?;
    if config.profiles.is_empty() {
        println!("No Shamar profiles yet.");
        return Ok(());
    }
    for profile in config.profiles {
        println!("{}\t{}", profile.id, profile.name);
    }
    Ok(())
}

pub(super) fn load_or_empty_config() -> Result<Config, String> {
    if Path::new(CONFIG_PATH).exists() {
        read_config()
    } else {
        Ok(Config {
            profiles: Vec::new(),
        })
    }
}

pub(super) fn write_config(config: &Config) -> Result<(), String> {
    shamar::validate_config(config)?;
    std::fs::create_dir_all("/etc/shamar").map_err(|error| error.to_string())?;
    let temp_path = "/etc/shamar/profiles.json.tmp";
    let bytes = serde_json::to_vec_pretty(config).map_err(|error| error.to_string())?;
    std::fs::write(temp_path, bytes).map_err(|error| error.to_string())?;
    std::fs::set_permissions(temp_path, std::fs::Permissions::from_mode(0o644))
        .map_err(|error| error.to_string())?;
    std::fs::rename(temp_path, CONFIG_PATH).map_err(|error| error.to_string())?;
    Ok(())
}

pub(super) fn group_exists(name: &str) -> Result<bool, String> {
    let groups = std::fs::read_to_string("/etc/group").map_err(|error| error.to_string())?;
    Ok(groups
        .lines()
        .any(|line| line.split(':').next() == Some(name)))
}

pub(super) fn user_exists(name: &str) -> Result<bool, String> {
    let users = std::fs::read_to_string("/etc/passwd").map_err(|error| error.to_string())?;
    Ok(users
        .lines()
        .any(|line| line.split(':').next() == Some(name)))
}

pub(super) fn run(program: &str, args: &[&str]) -> Result<(), String> {
    let status = Command::new(program)
        .args(args)
        .status()
        .map_err(|error| format!("Could not run {program}: {error}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{program} did not finish successfully."))
    }
}

pub(super) fn desktop_uid() -> Result<u32, String> {
    let name = std::env::var("SUDO_USER").map_err(|_| {
        "Run this command with sudo from the desktop account that will use it.".to_owned()
    })?;
    if name == "root" {
        return Err(
            "Run this command with sudo from the desktop account that will use it.".to_owned(),
        );
    }
    let passwd = std::fs::read_to_string("/etc/passwd").map_err(|error| error.to_string())?;
    let line = passwd
        .lines()
        .find(|line| line.split(':').next() == Some(name.as_str()))
        .ok_or_else(|| "The desktop account was not found.".to_owned())?;
    let fields = line.split(':').collect::<Vec<_>>();
    if fields.len() < 7 {
        return Err("The desktop account record is invalid.".to_owned());
    }
    let uid = fields[2]
        .parse::<u32>()
        .map_err(|error| error.to_string())?;
    if uid == 0 {
        return Err("Shamar profiles need a non-root desktop account.".to_owned());
    }
    Ok(uid)
}
