use super::browser::{ensure_profile_root, select_browser};
use super::config::{
    desktop_uid, group_exists, load_or_empty_config, run, user_exists, username_for_uid,
    write_config,
};
use super::filesystem::set_owner_recursive;
use shamar::{Browser, CONFIG_PATH, Config, Profile, valid_id, valid_profile_name};
use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const SECRET_DIR: &str = "/etc/shamar/secrets";
const REMOVED_OWNER_DIR: &str = "/etc/shamar/removed-profiles";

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
    let _profile_lock = shamar::config_lock::ProfileOperationLock::exclusive()
        .map_err(|_| "Could not coordinate Shamar setup safely.".to_owned())?;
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
    adopt_legacy_data: bool,
) -> Result<(), String> {
    if !valid_id(id) {
        return Err("Use a short ID with lowercase letters, numbers, and hyphens.".to_owned());
    }
    if !valid_profile_name(name) {
        return Err("Choose a profile name under 80 characters.".to_owned());
    }
    {
        let _profile_lock = shamar::config_lock::ProfileOperationLock::shared()
            .map_err(|_| "Could not check profile settings safely.".to_owned())?;
        let config = load_or_empty_config()?;
        if config.profiles.iter().any(|profile| profile.id == id) {
            return Err("That profile ID is already in use.".to_owned());
        }
        if config.profiles.len() >= shamar::MAX_PROFILES {
            return Err(format!(
                "Shamar supports up to {} profiles.",
                shamar::MAX_PROFILES
            ));
        }
    }

    let desktop_uid = desktop_uid()?;
    let desktop_name = username_for_uid(desktop_uid)?;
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
    let reuse_data = validate_saved_profile_data(
        &home,
        &data_dir,
        id,
        desktop_uid,
        &desktop_name,
        adopt_legacy_data,
    )?;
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

    let _profile_lock = shamar::config_lock::ProfileOperationLock::exclusive()
        .map_err(|_| "Could not save profile settings safely.".to_owned())?;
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
    if let Err(error) = remove_saved_owner(id) {
        eprintln!("shamar-admin: could not clear the saved profile owner record: {error}");
    }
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
    let _profile_lock = shamar::config_lock::ProfileOperationLock::exclusive()
        .map_err(|_| "Could not coordinate profile removal safely.".to_owned())?;
    let mut config = load_or_empty_config()?;
    let profile = take_profile(&mut config, id)?;
    super::filesystem::ensure_profile_browser_closed(
        profile.desktop_uid,
        Path::new(&profile.data_dir),
    )?;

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
    let desktop_name = username_for_uid(profile.desktop_uid).unwrap_or_default();
    write_saved_owner(id, profile.desktop_uid, &desktop_name)?;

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

fn validate_saved_profile_data(
    home: &Path,
    data_dir: &Path,
    id: &str,
    desktop_uid: u32,
    desktop_name: &str,
    adopt_legacy_data: bool,
) -> Result<bool, String> {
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
    validate_saved_owner(
        read_saved_owner(id)?,
        desktop_uid,
        desktop_name,
        adopt_legacy_data,
    )?;
    Ok(true)
}

fn validate_saved_owner(
    saved_owner: Option<(u32, String)>,
    desktop_uid: u32,
    desktop_name: &str,
    adopt_legacy_data: bool,
) -> Result<(), String> {
    let Some(saved_owner) = saved_owner.filter(|owner| !owner.1.is_empty()) else {
        return if adopt_legacy_data {
            Ok(())
        } else {
            Err(legacy_saved_owner_error())
        };
    };
    if saved_owner_matches(&saved_owner, desktop_uid, desktop_name) {
        Ok(())
    } else {
        Err(saved_owner_mismatch().to_owned())
    }
}

fn saved_owner_path(id: &str) -> PathBuf {
    Path::new(REMOVED_OWNER_DIR).join(format!("{id}.uid"))
}

fn read_saved_owner(id: &str) -> Result<Option<(u32, String)>, String> {
    let directory = Path::new(REMOVED_OWNER_DIR);
    let metadata = match std::fs::symlink_metadata(directory) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("Could not check saved profile owners: {error}")),
    };
    if !metadata.file_type().is_dir() || metadata.uid() != 0 || metadata.mode() & 0o022 != 0 {
        return Err("Saved profile owner folder is not safely owned.".to_owned());
    }
    let path = saved_owner_path(id);
    let metadata = match std::fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("Could not check saved profile owner: {error}")),
    };
    if !metadata.file_type().is_file()
        || metadata.uid() != 0
        || metadata.nlink() != 1
        || metadata.mode() & 0o077 != 0
    {
        return Err("Saved profile owner record is not safely owned.".to_owned());
    }
    let owner = std::fs::read_to_string(path)
        .map_err(|error| format!("Could not read saved profile owner: {error}"))?;
    let mut lines = owner.lines();
    let uid = lines
        .next()
        .and_then(|line| line.parse::<u32>().ok())
        .ok_or_else(|| "Saved profile owner record is invalid.".to_owned())?;
    let username = lines.next().unwrap_or_default().to_owned();
    if lines.next().is_some() {
        return Err("Saved profile owner record is invalid.".to_owned());
    }
    Ok(Some((uid, username)))
}

fn write_saved_owner(id: &str, uid: u32, username: &str) -> Result<(), String> {
    ensure_saved_owner_directory()?;
    let path = saved_owner_path(id);
    let existing = read_saved_owner(id)?;
    let mut options = OpenOptions::new();
    options
        .write(true)
        .create(existing.is_none())
        .truncate(existing.is_some())
        .mode(0o600)
        .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW);
    let mut file = options
        .open(path)
        .map_err(|error| format!("Could not write saved profile owner: {error}"))?;
    writeln!(file, "{uid}\n{username}")
        .and_then(|()| file.sync_all())
        .map_err(|error| format!("Could not save profile owner: {error}"))
}

fn ensure_saved_owner_directory() -> Result<(), String> {
    let path = Path::new(REMOVED_OWNER_DIR);
    match std::fs::create_dir(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => {
            return Err(format!(
                "Could not create saved profile owner folder: {error}"
            ));
        }
    }
    let metadata = std::fs::symlink_metadata(path)
        .map_err(|error| format!("Could not check saved profile owner folder: {error}"))?;
    if !metadata.file_type().is_dir() || metadata.uid() != 0 || metadata.mode() & 0o022 != 0 {
        return Err("Saved profile owner folder is not safely owned.".to_owned());
    }
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
        .map_err(|error| format!("Could not secure saved profile owner folder: {error}"))
}

fn remove_saved_owner(id: &str) -> Result<(), String> {
    let path = saved_owner_path(id);
    if read_saved_owner(id)?.is_none() {
        return Ok(());
    }
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.to_string()),
    }
}

fn saved_owner_mismatch() -> &'static str {
    "Saved profile data belongs to another desktop account."
}

fn legacy_saved_owner_error() -> String {
    format!(
        "{} An administrator can confirm reuse with --adopt-saved-data.",
        shamar::LEGACY_OWNER_CONFIRMATION_PREFIX
    )
}

fn saved_owner_matches(saved_owner: &(u32, String), desktop_uid: u32, desktop_name: &str) -> bool {
    saved_owner.0 == desktop_uid && saved_owner.1 == desktop_name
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
