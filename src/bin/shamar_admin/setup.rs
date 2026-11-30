use super::config::{
    desktop_uid, group_exists, load_or_empty_config, run, user_exists, write_config,
};
use super::filesystem::{set_owner_recursive, set_private_tree};
use shamar::{CONFIG_PATH, Config, PROFILE_ROOT, Profile, valid_id, valid_profile_name};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const SECRET_DIR: &str = "/etc/shamar/secrets";
const ROOT: &str = PROFILE_ROOT;
const SNAP_COMMON: &str = "/var/snap/chromium/common";

pub(super) fn init() -> Result<(), String> {
    if !Path::new("/snap/bin/chromium").exists() {
        return Err("Install the Chromium snap before setting up Shamar.".to_owned());
    }
    if !group_exists("shamar")? {
        run("/usr/sbin/groupadd", &["--system", "shamar"])?;
    }
    std::fs::create_dir_all(SNAP_COMMON).map_err(|error| error.to_string())?;
    for path in ["/var", "/var/snap", "/var/snap/chromium", SNAP_COMMON] {
        let metadata = std::fs::metadata(path).map_err(|error| error.to_string())?;
        if metadata.permissions().mode() & 0o001 == 0 {
            return Err(format!("The desktop account cannot reach {path}."));
        }
    }
    for path in ["/etc/shamar", SECRET_DIR, ROOT] {
        std::fs::create_dir_all(path).map_err(|error| error.to_string())?;
        let mode = if path == ROOT { 0o711 } else { 0o750 };
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
            .map_err(|error| error.to_string())?;
    }
    if !Path::new(CONFIG_PATH).exists() {
        write_config(&Config {
            profiles: Vec::new(),
        })?;
    }
    println!("Shamar folders are ready.");
    println!("If your account was just added to shamar, sign out and back in.");
    Ok(())
}

pub(super) fn add_profile(id: &str, name: &str) -> Result<(), String> {
    if !valid_id(id) {
        return Err("Use a short ID with lowercase letters, numbers, and hyphens.".to_owned());
    }
    if !valid_profile_name(name) {
        return Err("Choose a profile name under 80 characters.".to_owned());
    }
    let mut config = load_or_empty_config()?;
    if config.profiles.iter().any(|profile| profile.id == id) {
        return Err("That profile ID is already in use.".to_owned());
    }
    if config.profiles.len() >= shamar::MAX_PROFILES {
        return Err(format!(
            "Shamar supports up to {} profiles.",
            shamar::MAX_PROFILES
        ));
    }

    init()?;
    let desktop_uid = desktop_uid()?;
    let profile_root = PathBuf::from(ROOT);

    let pam_user = format!("shamar-{id}");
    if user_exists(&pam_user)? {
        return Err(
            "The Linux account already exists. Ask an administrator to check Shamar.".to_owned(),
        );
    }

    let home = profile_root.join(id);
    let data_dir = home.join("data");
    run(
        "/usr/sbin/useradd",
        &[
            "--system",
            "--user-group",
            "--home-dir",
            home.to_str().ok_or("Invalid profile folder.")?,
            "--no-create-home",
            "--shell",
            "/usr/sbin/nologin",
            &pam_user,
        ],
    )?;
    std::fs::create_dir_all(&data_dir).map_err(|error| error.to_string())?;
    set_owner_recursive(&home, &pam_user)?;
    std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o711))
        .map_err(|error| error.to_string())?;
    set_private_tree(&data_dir)?;

    let secret_path = format!("{SECRET_DIR}/{pam_user}.google_authenticator");
    generate_authenticator(&secret_path, name)?;
    // PAM must update this file after a code is used, including recovery codes.
    std::fs::set_permissions(&secret_path, std::fs::Permissions::from_mode(0o600))
        .map_err(|error| error.to_string())?;

    config.profiles.push(Profile {
        id: id.to_owned(),
        name: name.trim().to_owned(),
        pam_user,
        desktop_uid,
        data_dir: data_dir
            .to_str()
            .ok_or("Invalid profile folder.")?
            .to_owned(),
        profile_dir: "Default".to_owned(),
    });
    write_config(&config)?;
    println!("Profile added. Scan the Shamar QR code with your authenticator app.");
    println!("Keep the one-time recovery codes somewhere away from this computer.");
    Ok(())
}

pub(super) fn generate_authenticator(secret_path: &str, label: &str) -> Result<(), String> {
    let label_arg = format!("--label={label}");
    let secret_arg = format!("--secret={secret_path}");
    let status = Command::new("/usr/bin/google-authenticator")
        .args([
            "--time-based",
            "--disallow-reuse",
            "--rate-limit=3",
            "--rate-time=30",
            "--emergency-codes=10",
            "--force",
            "--qr-mode=UTF8",
            "--issuer=Shamar",
            &label_arg,
            &secret_arg,
        ])
        .stdin(Stdio::null())
        .status()
        .map_err(|_| "Install libpam-google-authenticator first.".to_owned())?;
    if status.success() {
        Ok(())
    } else {
        Err("The authenticator setup did not finish.".to_owned())
    }
}
