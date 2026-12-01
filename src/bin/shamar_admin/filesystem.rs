use std::fs::File;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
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

pub(super) fn ensure_profile_browser_closed(
    target_uid: u32,
    profile_data_dir: &Path,
) -> Result<(), String> {
    let entries = std::fs::read_dir("/proc").map_err(|error| error.to_string())?;
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy().parse::<u32>().is_err() {
            continue;
        }
        let process_directory = match File::open(entry.path()) {
            Ok(directory) => directory,
            Err(_) => continue,
        };
        let status = match read_process_file(&process_directory, "status") {
            Ok(status) => status,
            Err(_) => continue,
        };
        if process_effective_uid(&status) != Some(target_uid) {
            continue;
        }
        let command_line_uses_profile = read_process_file(&process_directory, "comm")
            .ok()
            .is_some_and(|comm| {
                is_supported_browser_process(&comm)
                    && read_process_bytes(&process_directory, "cmdline").is_ok_and(|command_line| {
                        process_uses_profile(&command_line, profile_data_dir)
                    })
            });
        if command_line_uses_profile
            || process_has_open_profile_path(&process_directory, profile_data_dir)
        {
            return Err("Close this Shamar profile before removing it.".to_owned());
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

fn read_process_bytes(process_directory: &File, file_name: &str) -> std::io::Result<Vec<u8>> {
    let directory_path = format!("/proc/self/fd/{}", process_directory.as_raw_fd());
    std::fs::read(Path::new(&directory_path).join(file_name))
}

fn process_has_open_profile_path(process_directory: &File, profile_data_dir: &Path) -> bool {
    let directory_path = format!("/proc/self/fd/{}", process_directory.as_raw_fd());
    let profile_path = profile_data_dir.as_os_str().as_bytes();
    let open_files = Path::new(&directory_path).join("fd");
    let has_open_file = std::fs::read_dir(open_files)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| std::fs::read_link(entry.path()).ok())
        .any(|target| path_matches_open_file(target.as_os_str().as_bytes(), profile_path));
    has_open_file
        || ["cwd", "root"].into_iter().any(|entry| {
            std::fs::read_link(Path::new(&directory_path).join(entry)).is_ok_and(|target| {
                path_matches_open_file(target.as_os_str().as_bytes(), profile_path)
            })
        })
        || read_process_bytes(process_directory, "maps")
            .ok()
            .is_some_and(|maps| {
                maps.split(|byte| *byte == b'\n').any(|line| {
                    line.split(|byte| byte.is_ascii_whitespace())
                        .nth(5)
                        .is_some_and(|path| path_matches_open_file(path, profile_path))
                })
            })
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

fn process_uses_profile(command_line: &[u8], profile_data_dir: &Path) -> bool {
    let path = profile_data_dir.as_os_str().as_bytes();
    let mut arguments = command_line.split(|byte| *byte == 0);
    arguments.clone().any(|argument| {
        argument
            .strip_prefix(b"--user-data-dir=")
            .is_some_and(|value| path_matches(value, path))
    }) || arguments
        .clone()
        .zip(arguments.clone().skip(1))
        .any(|(key, value)| key == b"--user-data-dir" && path_matches(value, path))
        || arguments
            .any(|argument| argument_value(argument).is_some_and(|value| path_matches(value, path)))
}

fn argument_value(argument: &[u8]) -> Option<&[u8]> {
    argument
        .iter()
        .position(|byte| *byte == b'=')
        .map(|index| &argument[index + 1..])
}

fn path_matches(value: &[u8], path: &[u8]) -> bool {
    value == path || (value.starts_with(path) && value.get(path.len()) == Some(&b'/'))
}

fn path_matches_open_file(value: &[u8], path: &[u8]) -> bool {
    let value = value.strip_suffix(b" (deleted)").unwrap_or(value);
    path_matches(value, path)
}

#[cfg(test)]
#[path = "../../../tests/unit/admin_filesystem.rs"]
mod tests;
