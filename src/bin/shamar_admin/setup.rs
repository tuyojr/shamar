use super::browser::{ensure_profile_root, select_browser};
use super::config::{
    desktop_uid, group_exists, load_or_empty_config, run, user_exists, write_config,
};
use super::filesystem::set_owner_recursive;
use shamar::{Browser, CONFIG_PATH, Config, Profile, valid_id, valid_profile_name};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const SECRET_DIR: &str = "/etc/shamar/secrets";

struct ProfileSetupCleanup {
    pam_user: String,
    home: PathBuf,
    secret_path: PathBuf,
    home_created: bool,
    secret_may_exist: bool,
    committed: bool,
}

impl Drop for ProfileSetupCleanup {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        if self.secret_may_exist
            && let Err(error) = std::fs::remove_file(&self.secret_path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            eprintln!("shamar-admin: could not remove setup secret: {error}");
        }
        if self.home_created
            && let Err(error) = std::fs::remove_dir_all(&self.home)
        {
            eprintln!("shamar-admin: could not remove setup folder: {error}");
        }
        if let Err(error) = run("/usr/sbin/userdel", &[&self.pam_user]) {
            eprintln!("shamar-admin: could not remove setup account: {error}");
        }
    }
}

pub(super) fn init() -> Result<(), String> {
    if !group_exists("shamar")? {
        run("/usr/sbin/groupadd", &["--system", "shamar"])?;
    }
    for path in ["/etc/shamar", SECRET_DIR] {
        std::fs::create_dir_all(path).map_err(|error| error.to_string())?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o750))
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

pub(super) fn add_profile(
    id: &str,
    name: &str,
    requested_browser: Option<Browser>,
) -> Result<(), String> {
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

    let desktop_uid = desktop_uid()?;
    let browser = select_browser(requested_browser)?;
    init()?;
    let profile_root = ensure_profile_root(browser)?;

    let pam_user = format!("shamar-{id}");
    if user_exists(&pam_user)? {
        return Err(
            "The Linux account already exists. Ask an administrator to check Shamar.".to_owned(),
        );
    }

    let home = profile_root.join(id);
    let data_dir = home.join("data");
    let secret_path = PathBuf::from(format!("{SECRET_DIR}/{pam_user}.google_authenticator"));
    if path_exists(&home)? || path_exists(&secret_path)? {
        return Err(
            "Old profile setup files already exist. Ask an administrator to check Shamar."
                .to_owned(),
        );
    }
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
    let mut cleanup = ProfileSetupCleanup {
        pam_user: pam_user.clone(),
        home: home.clone(),
        secret_path: secret_path.clone(),
        home_created: false,
        secret_may_exist: false,
        committed: false,
    };
    std::fs::create_dir(&home).map_err(|error| error.to_string())?;
    cleanup.home_created = true;
    std::fs::create_dir(&data_dir).map_err(|error| error.to_string())?;
    set_owner_recursive(&home, &pam_user)?;
    shamar::profile_fs::set_directory_owner(&home, 0, 0, 0o711)
        .map_err(|error| error.to_string())?;

    cleanup.secret_may_exist = true;
    generate_authenticator(secret_path.to_str().ok_or("Invalid secret path.")?, name)?;
    // PAM must update this file after a code is used, including recovery codes.
    std::fs::set_permissions(&secret_path, std::fs::Permissions::from_mode(0o600))
        .map_err(|error| error.to_string())?;

    config.profiles.push(Profile {
        id: id.to_owned(),
        name: name.trim().to_owned(),
        pam_user,
        desktop_uid,
        browser,
        data_dir: data_dir
            .to_str()
            .ok_or("Invalid profile folder.")?
            .to_owned(),
        profile_dir: "Default".to_owned(),
    });
    write_config(&config)?;
    cleanup.committed = true;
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
        .stdin(Stdio::inherit())
        .status()
        .map_err(|_| "Install libpam-google-authenticator first.".to_owned())?;
    if status.success() {
        Ok(())
    } else {
        Err("The authenticator setup did not finish.".to_owned())
    }
}

fn path_exists(path: &Path) -> Result<bool, String> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.to_string()),
    }
}

#[cfg(test)]
#[path = "../../../tests/unit/admin_setup.rs"]
mod tests;
