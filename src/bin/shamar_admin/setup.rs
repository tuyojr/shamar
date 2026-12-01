use super::browser::{ensure_profile_root, select_browser};
use super::config::{
    desktop_uid, group_exists, load_or_empty_config, run, user_exists, write_config,
};
use super::filesystem::set_owner_recursive;
use shamar::{Browser, CONFIG_PATH, Config, Profile, valid_id, valid_profile_name};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const SECRET_DIR: &str = "/etc/shamar/secrets";

struct ProfileSetupCleanup {
    pam_user: String,
    home: PathBuf,
    data_dir: PathBuf,
    secret_path: PathBuf,
    home_created: bool,
    preserve_data: bool,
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
        let safe_to_remove_user = if self.preserve_data {
            match shamar::profile_fs::set_tree_owner(&self.data_dir, 0, 0)
                .and_then(|()| shamar::profile_fs::set_directory_owner(&self.home, 0, 0, 0o711))
            {
                Ok(()) => true,
                Err(error) => {
                    eprintln!("shamar-admin: could not lock saved profile data: {error}");
                    false
                }
            }
        } else if self.home_created {
            match std::fs::remove_dir_all(&self.home) {
                Ok(()) => true,
                Err(error) => {
                    eprintln!("shamar-admin: could not remove setup folder: {error}");
                    false
                }
            }
        } else {
            true
        };
        if safe_to_remove_user && let Err(error) = run("/usr/sbin/userdel", &[&self.pam_user]) {
            eprintln!("shamar-admin: could not remove setup account: {error}");
        }
        if safe_to_remove_user
            && group_exists(&self.pam_user).unwrap_or(false)
            && let Err(error) = run("/usr/sbin/groupdel", &[&self.pam_user])
        {
            eprintln!("shamar-admin: could not remove setup group: {error}");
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
    if path_exists(&secret_path)? {
        return Err(
            "Old authenticator settings already exist. Ask an administrator to check Shamar."
                .to_owned(),
        );
    }
    let reuse_data = validate_saved_profile_data(&home, &data_dir)?;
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
        data_dir: data_dir.clone(),
        secret_path: secret_path.clone(),
        home_created: false,
        preserve_data: reuse_data,
        secret_may_exist: false,
        committed: false,
    };
    if !reuse_data {
        std::fs::create_dir(&home).map_err(|error| {
            format!(
                "Could not create profile folder {}: {error}",
                home.display()
            )
        })?;
        cleanup.home_created = true;
        std::fs::create_dir(&data_dir).map_err(|error| {
            format!(
                "Could not create profile data folder {}: {error}",
                data_dir.display()
            )
        })?;
    }
    set_owner_recursive(&home, &pam_user).map_err(|error| {
        format!(
            "Could not set the profile account on {}: {error}",
            home.display()
        )
    })?;
    shamar::profile_fs::set_directory_owner(&home, 0, 0, 0o711).map_err(|error| {
        format!(
            "Could not secure the profile folder {}: {error}",
            home.display()
        )
    })?;

    cleanup.secret_may_exist = true;
    generate_authenticator(secret_path.to_str().ok_or("Invalid secret path.")?, name)?;
    // PAM must update this file after a code is used, including recovery codes.
    std::fs::set_permissions(&secret_path, std::fs::Permissions::from_mode(0o600)).map_err(
        |error| {
            format!(
                "Could not protect authenticator settings {}: {error}",
                secret_path.display()
            )
        },
    )?;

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
    write_config(&config).map_err(|error| format!("Could not save profile settings: {error}"))?;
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
            // Keep the default 30-second tolerance without asking a second question.
            "--window-size=3",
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

pub(super) fn remove_profile(id: &str) -> Result<(), String> {
    if !valid_id(id) {
        return Err("Use a short ID with lowercase letters, numbers, and hyphens.".to_owned());
    }
    let mut config = load_or_empty_config()?;
    let profile = take_profile(&mut config, id)?;
    super::filesystem::ensure_browser_closed(profile.desktop_uid)?;

    let data_dir = Path::new(&profile.data_dir);
    shamar::profile_fs::set_tree_owner(data_dir, 0, 0).map_err(|error| {
        format!(
            "Could not lock profile data {}: {error}",
            data_dir.display()
        )
    })?;
    let home = data_dir
        .parent()
        .ok_or_else(|| "The profile folder is invalid.".to_owned())?;
    shamar::profile_fs::set_directory_owner(home, 0, 0, 0o711)
        .map_err(|error| format!("Could not lock profile folder {}: {error}", home.display()))?;

    let secret_path = PathBuf::from(format!(
        "{SECRET_DIR}/{}.google_authenticator",
        profile.pam_user
    ));
    match std::fs::remove_file(&secret_path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(format!("Could not remove authenticator settings: {error}"));
        }
    }
    if user_exists(&profile.pam_user)? {
        run("/usr/sbin/userdel", &[&profile.pam_user])?;
    }
    if group_exists(&profile.pam_user)? {
        run("/usr/sbin/groupdel", &[&profile.pam_user])?;
    }
    write_config(&config).map_err(|error| format!("Could not save profile removal: {error}"))?;
    println!("Profile removed. Its browser data is locked and kept for a later setup.");
    Ok(())
}

fn take_profile(config: &mut Config, id: &str) -> Result<Profile, String> {
    let index = config
        .profiles
        .iter()
        .position(|profile| profile.id == id)
        .ok_or_else(|| "That Shamar profile does not exist.".to_owned())?;
    Ok(config.profiles.remove(index))
}

fn validate_saved_profile_data(home: &Path, data_dir: &Path) -> Result<bool, String> {
    let home_exists = path_exists(home)?;
    let data_exists = path_exists(data_dir)?;
    if !home_exists && !data_exists {
        return Ok(false);
    }
    let home_metadata = std::fs::symlink_metadata(home)
        .map_err(|error| format!("Could not check saved profile folder: {error}"))?;
    let data_metadata = std::fs::symlink_metadata(data_dir)
        .map_err(|error| format!("Could not check saved profile data: {error}"))?;
    if !home_metadata.file_type().is_dir()
        || !data_metadata.file_type().is_dir()
        || home_metadata.uid() != 0
        || data_metadata.uid() != 0
        || home_metadata.mode() & 0o022 != 0
        || data_metadata.mode() & 0o022 != 0
    {
        return Err(
            "Saved profile data is not safely locked. Ask an administrator to check Shamar."
                .to_owned(),
        );
    }
    Ok(true)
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
