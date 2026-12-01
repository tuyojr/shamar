use shamar::{CONFIG_PATH, Config, read_config};
use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::process::Command;

pub(super) fn list_profiles() -> Result<(), String> {
    let _profile_lock = shamar::config_lock::ProfileOperationLock::shared()
        .map_err(|_| "Could not check profile settings safely.".to_owned())?;
    let config = load_or_empty_config()?;
    if config.profiles.is_empty() {
        println!("No Shamar profiles yet.");
        return Ok(());
    }
    for profile in config.profiles {
        println!(
            "{}\t{}\t{}",
            profile.id,
            profile.name,
            profile.browser.display_name()
        );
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
    let bytes = serde_json::to_vec_pretty(config).map_err(|error| error.to_string())?;
    write_config_file(Path::new(CONFIG_PATH), &bytes)
}

fn write_config_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| "The profile config path is invalid.".to_owned())?;
    let name = path
        .file_name()
        .ok_or_else(|| "The profile config path is invalid.".to_owned())?
        .to_string_lossy();

    for attempt in 0..16 {
        let temp_path = parent.join(format!(".{name}.{}.{}.tmp", std::process::id(), attempt));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true).mode(0o644);
        let mut file = match options.open(&temp_path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.to_string()),
        };

        let write_result = file
            .write_all(bytes)
            .and_then(|()| file.set_permissions(std::fs::Permissions::from_mode(0o644)))
            .and_then(|()| file.sync_all());
        drop(file);
        if let Err(error) = write_result {
            let _ = std::fs::remove_file(&temp_path);
            return Err(error.to_string());
        }
        if let Err(error) = std::fs::rename(&temp_path, path) {
            let _ = std::fs::remove_file(&temp_path);
            return Err(error.to_string());
        }
        return Ok(());
    }

    Err("Could not create a temporary profile config file.".to_owned())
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
    let passwd = std::fs::read_to_string("/etc/passwd").map_err(|error| error.to_string())?;
    desktop_uid_from_env(
        &passwd,
        std::env::var("PKEXEC_UID").ok().as_deref(),
        std::env::var("SUDO_USER").ok().as_deref(),
    )
}

pub(super) fn username_for_uid(uid: u32) -> Result<String, String> {
    let passwd = std::fs::read_to_string("/etc/passwd").map_err(|error| error.to_string())?;
    username_for_uid_in_passwd(&passwd, uid)
        .map(str::to_owned)
        .ok_or_else(|| "The desktop account was not found.".to_owned())
}

fn username_for_uid_in_passwd(passwd: &str, uid: u32) -> Option<&str> {
    passwd
        .lines()
        .find(|line| line.split(':').nth(2).and_then(|field| field.parse().ok()) == Some(uid))
        .and_then(|line| line.split(':').next())
        .filter(|name| !name.is_empty())
}

fn desktop_uid_from_env(
    passwd: &str,
    pkexec_uid: Option<&str>,
    sudo_user: Option<&str>,
) -> Result<u32, String> {
    let line = if let Some(uid) = pkexec_uid {
        let uid = uid
            .parse::<u32>()
            .map_err(|_| "The desktop account was not found.".to_owned())?;
        passwd
            .lines()
            .find(|line| line.split(':').nth(2).and_then(|field| field.parse().ok()) == Some(uid))
    } else {
        let name = sudo_user.ok_or_else(|| {
            "Run this command with sudo from the desktop account that will use it.".to_owned()
        })?;
        if name == "root" {
            return Err(
                "Run this command with sudo from the desktop account that will use it.".to_owned(),
            );
        }
        passwd
            .lines()
            .find(|line| line.split(':').next() == Some(name))
    }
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

#[cfg(test)]
#[path = "../../../tests/unit/admin_config.rs"]
mod tests;
