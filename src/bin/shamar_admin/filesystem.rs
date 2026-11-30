use std::fs::{DirBuilder, File};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::Path;
use std::process::Command;
use walkdir::WalkDir;

pub(super) fn copy_profile_tree(source: &Path, destination: &Path) -> Result<(), String> {
    let source_metadata = std::fs::symlink_metadata(source).map_err(|error| error.to_string())?;
    if !source_metadata.is_dir() || source_metadata.file_type().is_symlink() {
        return Err("The source profile is not a safe folder.".to_owned());
    }
    std::fs::create_dir_all(destination).map_err(|error| error.to_string())?;
    for entry in WalkDir::new(source).follow_links(false).min_depth(1) {
        let entry = entry.map_err(|error| error.to_string())?;
        let relative = entry
            .path()
            .strip_prefix(source)
            .map_err(|error| error.to_string())?;
        let name = entry.file_name().to_string_lossy();
        if matches!(
            name.as_ref(),
            "SingletonLock" | "SingletonSocket" | "SingletonCookie"
        ) {
            continue;
        }
        let target = destination.join(relative);
        let metadata =
            std::fs::symlink_metadata(entry.path()).map_err(|error| error.to_string())?;
        if metadata.file_type().is_symlink() || (!metadata.is_dir() && !metadata.is_file()) {
            return Err(
                "The source profile contains a link or special file. It was not copied.".to_owned(),
            );
        }
        if metadata.is_dir() {
            std::fs::create_dir_all(&target).map_err(|error| error.to_string())?;
        } else {
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
            }
            std::fs::copy(entry.path(), &target).map_err(|error| error.to_string())?;
        }
    }
    Ok(())
}

pub(super) fn copy_regular_file(source: &Path, destination: &Path) -> Result<(), String> {
    let metadata = std::fs::symlink_metadata(source).map_err(|error| error.to_string())?;
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return Err("The Chromium state file is not a regular file.".to_owned());
    }
    std::fs::copy(source, destination).map_err(|error| error.to_string())?;
    Ok(())
}

pub(super) fn create_private_directory(path: &Path) -> Result<(), String> {
    let mut builder = DirBuilder::new();
    builder.mode(0o700);
    builder.create(path).map_err(|error| error.to_string())
}

pub(super) fn set_owner_recursive(path: &Path, owner: &str) -> Result<(), String> {
    let status = Command::new("/usr/bin/chown")
        .arg("--no-dereference")
        .arg("--recursive")
        .arg("--preserve-root")
        .arg(format!("{owner}:{owner}"))
        .arg(path)
        .status()
        .map_err(|error| error.to_string())?;
    if !status.success() {
        return Err("Could not set the profile owner.".to_owned());
    }
    Ok(())
}

pub(super) fn set_private_tree(path: &Path) -> Result<(), String> {
    for entry in WalkDir::new(path).follow_links(false).contents_first(true) {
        let entry = entry.map_err(|error| error.to_string())?;
        let metadata =
            std::fs::symlink_metadata(entry.path()).map_err(|error| error.to_string())?;
        if metadata.file_type().is_symlink() {
            continue;
        }
        let mode = if metadata.is_dir() { 0o700 } else { 0o600 };
        std::fs::set_permissions(entry.path(), std::fs::Permissions::from_mode(mode))
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

pub(super) fn ensure_browser_closed(target_uid: u32) -> Result<(), String> {
    let entries = std::fs::read_dir("/proc").map_err(|error| error.to_string())?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name.to_string_lossy().parse::<u32>().is_err() {
            continue;
        }
        let process_directory = match File::open(entry.path()) {
            Ok(directory) => directory,
            Err(_) => continue,
        };
        let comm = match read_process_file(&process_directory, "comm") {
            Ok(comm) => comm,
            Err(_) => continue,
        };
        if !is_supported_browser_process(&comm) {
            continue;
        }
        let status = match read_process_file(&process_directory, "status") {
            Ok(status) => status,
            Err(_) => continue,
        };
        if process_effective_uid(&status) == Some(target_uid) {
            return Err(
                "Close all supported browser windows before importing a profile.".to_owned(),
            );
        }
    }
    Ok(())
}

pub(super) fn read_process_file(
    process_directory: &File,
    file_name: &str,
) -> std::io::Result<String> {
    let directory_path = format!("/proc/self/fd/{}", process_directory.as_raw_fd());
    std::fs::read_to_string(Path::new(&directory_path).join(file_name))
}

fn is_supported_browser_process(comm: &str) -> bool {
    let comm = comm.trim().to_ascii_lowercase();
    comm.starts_with("chromium") || comm == "chrome" || comm == "chrome_crashpad"
}

fn process_effective_uid(status: &str) -> Option<u32> {
    status
        .lines()
        .find_map(|line| line.strip_prefix("Uid:"))?
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()
}

#[cfg(test)]
#[path = "../../../tests/unit/admin_filesystem.rs"]
mod tests;
