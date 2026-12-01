use super::config::write_config;
use super::filesystem::{
    copy_profile_tree, copy_regular_file, create_private_directory, ensure_browser_closed,
    set_owner_recursive,
};
use shamar::{read_config, valid_id, valid_profile_directory};
use std::path::Path;

pub(super) fn import_profile(id: &str, source: &str, profile_dir: &str) -> Result<(), String> {
    if !valid_id(id) || !valid_profile_directory(profile_dir) {
        return Err("The profile ID or Chromium profile name is not valid.".to_owned());
    }
    let _profile_lock = shamar::config_lock::ProfileOperationLock::exclusive()
        .map_err(|_| "Could not coordinate the profile import safely.".to_owned())?;
    let mut config = read_config()?;
    let profile = config
        .profiles
        .iter_mut()
        .find(|profile| profile.id == id)
        .ok_or_else(|| "That Shamar profile does not exist.".to_owned())?;
    ensure_browser_closed(profile.desktop_uid)?;
    let destination = Path::new(&profile.data_dir);
    let home = destination
        .parent()
        .ok_or_else(|| "The protected profile folder is invalid.".to_owned())?;
    shamar::profile_fs::set_directory_owner(home, 0, 0, 0o711)
        .map_err(|error| format!("Could not secure the profile folder: {error}"))?;

    let source_root = Path::new(source)
        .canonicalize()
        .map_err(|error| format!("Could not open the source profile: {error}"))?;
    if !source_root.is_dir() || !source_root.starts_with("/home") {
        return Err("Choose a Chromium data folder under /home.".to_owned());
    }
    let source_profile_candidate = source_root.join(profile_dir);
    let source_metadata = std::fs::symlink_metadata(&source_profile_candidate)
        .map_err(|_| "That Chromium profile folder was not found.".to_owned())?;
    if !source_metadata.is_dir() || source_metadata.file_type().is_symlink() {
        return Err("That Chromium profile folder was not found.".to_owned());
    }
    let source_profile = source_profile_candidate
        .canonicalize()
        .map_err(|error| error.to_string())?;
    if !source_profile.starts_with(&source_root) {
        return Err("That Chromium profile folder points outside the data folder.".to_owned());
    }
    let state_file = source_root.join("Local State");
    if !state_file.is_file() {
        return Err("The selected folder does not look like Chromium data.".to_owned());
    }

    if std::fs::read_dir(destination)
        .map_err(|error| error.to_string())?
        .next()
        .is_some()
    {
        return Err("The protected profile already has data.".to_owned());
    }

    let staging = destination.with_file_name("data.importing");
    if staging.exists() {
        return Err("An earlier import needs administrator attention before retrying.".to_owned());
    }
    create_private_directory(&staging)?;
    let copy_result = (|| {
        copy_regular_file(&state_file, &staging.join("Local State"))?;
        copy_profile_tree(&source_profile, &staging.join(profile_dir))?;
        set_owner_recursive(&staging, &profile.pam_user)
    })();
    if let Err(error) = copy_result {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(error);
    }
    if let Err(error) = std::fs::remove_dir(destination) {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(error.to_string());
    }
    if let Err(error) = std::fs::rename(&staging, destination) {
        let _ = std::fs::create_dir(destination);
        let _ = set_owner_recursive(destination, &profile.pam_user);
        let _ = std::fs::remove_dir_all(&staging);
        return Err(error.to_string());
    }
    profile.profile_dir = profile_dir.to_owned();
    write_config(&config)?;

    println!("The profile was copied. The original folder was left in place.");
    println!("Saved sign-ins may need to be checked the first time Chromium opens.");
    Ok(())
}
