use std::fs::File;
use std::os::fd::AsRawFd;
use std::path::Path;

pub(super) fn copy_profile_tree(source: &Path, destination: &Path) -> Result<(), String> {
    shamar::profile_fs::copy_profile_tree(source, destination).map_err(|error| error.to_string())
}

pub(super) fn copy_regular_file(source: &Path, destination: &Path) -> Result<(), String> {
    shamar::profile_fs::copy_regular_file(source, destination).map_err(|error| error.to_string())
}

pub(super) fn create_private_directory(path: &Path) -> Result<(), String> {
    shamar::profile_fs::create_private_directory(path).map_err(|error| error.to_string())
}

pub(super) fn set_owner_recursive(path: &Path, owner: &str) -> Result<(), String> {
    let passwd = std::fs::read_to_string("/etc/passwd").map_err(|error| error.to_string())?;
    let (uid, gid) = account_ids(&passwd, owner)
        .ok_or_else(|| "Could not find the profile account.".to_owned())?;
    shamar::profile_fs::set_tree_owner(path, uid, gid)
        .map_err(|_| "Could not set the profile owner safely.".to_owned())
}

fn account_ids(passwd: &str, owner: &str) -> Option<(u32, u32)> {
    let line = passwd
        .lines()
        .find(|line| line.split(':').next() == Some(owner))?;
    let mut fields = line.split(':');
    fields.next()?;
    fields.next()?;
    let uid = fields.next()?.parse().ok()?;
    let gid = fields.next()?.parse().ok()?;
    Some((uid, gid))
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
