use super::Peer;
use shamar::linux;
use shamar::{CONFIG_PATH, SessionInfo, read_config};
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use walkdir::WalkDir;

pub(super) fn peer_from_socket(stream: &UnixStream) -> Result<Peer, String> {
    linux::peer_credentials(stream.as_raw_fd())
        .map_err(|_| "Could not identify the desktop user.".to_owned())
}

pub(super) fn validate_session(session: &SessionInfo, uid: u32) -> Result<(), String> {
    if session.runtime_dir != format!("/run/user/{uid}") {
        return Err("The desktop session details were not valid.".to_owned());
    }
    if session.wayland_display.is_empty()
        || session.wayland_display.contains('/')
        || !session
            .wayland_display
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    {
        return Err("The Wayland display name was not valid.".to_owned());
    }
    if session.session_bus != format!("unix:path={}/bus", session.runtime_dir) {
        return Err("The desktop session details were not valid.".to_owned());
    }
    Ok(())
}

pub(super) struct CallerDetails {
    pub(super) name: String,
    pub(super) home: String,
    pub(super) groups: Vec<u32>,
}

pub(super) fn caller_details(peer: Peer) -> Result<CallerDetails, String> {
    let status = std::fs::read_to_string(format!("/proc/{}/status", peer.pid))
        .map_err(|_| "The desktop session ended. Try again.".to_owned())?;
    let mut uid_matches = false;
    let mut home_and_name = None;
    let mut groups = Vec::new();
    let mut primary_gid = peer.gid;
    for line in status.lines() {
        if let Some(value) = line.strip_prefix("Uid:") {
            uid_matches = value
                .split_whitespace()
                .next()
                .and_then(|value| value.parse::<u32>().ok())
                == Some(peer.uid);
        } else if let Some(value) = line.strip_prefix("Gid:") {
            primary_gid = value
                .split_whitespace()
                .next()
                .and_then(|value| value.parse::<u32>().ok())
                .unwrap_or(peer.gid);
        } else if let Some(value) = line.strip_prefix("Groups:") {
            groups = value
                .split_whitespace()
                .filter_map(|item| item.parse::<u32>().ok())
                .collect();
        }
    }
    if !uid_matches {
        return Err("The desktop session changed. Try again.".to_owned());
    }
    groups.push(primary_gid);
    groups.sort_unstable();
    groups.dedup();

    let passwd = std::fs::read_to_string("/etc/passwd").map_err(|error| error.to_string())?;
    for line in passwd.lines() {
        let fields = line.split(':').collect::<Vec<_>>();
        if fields.len() >= 7 && fields[2].parse::<u32>().ok() == Some(peer.uid) {
            home_and_name = Some((fields[0].to_owned(), fields[5].to_owned()));
            break;
        }
    }
    let (name, home) = home_and_name.ok_or_else(|| "The desktop user was not found.".to_owned())?;
    Ok(CallerDetails { name, home, groups })
}

pub(super) fn user_ids(username: &str) -> Result<(u32, u32), String> {
    let passwd = std::fs::read_to_string("/etc/passwd").map_err(|error| error.to_string())?;
    let line = passwd
        .lines()
        .find(|line| line.split(':').next() == Some(username))
        .ok_or_else(|| format!("The profile account {username} is missing."))?;
    let fields = line.split(':').collect::<Vec<_>>();
    if fields.len() < 4 {
        return Err("The profile account record is invalid.".to_owned());
    }
    let uid = fields[2]
        .parse::<u32>()
        .map_err(|error| error.to_string())?;
    let gid = fields[3]
        .parse::<u32>()
        .map_err(|error| error.to_string())?;
    Ok((uid, gid))
}

pub(super) fn gid_for_name(group_name: &str) -> Result<u32, String> {
    let groups = std::fs::read_to_string("/etc/group").map_err(|error| error.to_string())?;
    let line = groups
        .lines()
        .find(|line| line.split(':').next() == Some(group_name))
        .ok_or_else(|| format!("The Linux group {group_name} is missing."))?;
    line.split(':')
        .nth(2)
        .ok_or_else(|| "The Linux group record is invalid.".to_owned())?
        .parse::<u32>()
        .map_err(|error| error.to_string())
}

pub(super) fn set_tree_owner(path: &str, uid: u32, gid: u32) -> Result<(), String> {
    let root = std::path::Path::new(path);
    let metadata = std::fs::symlink_metadata(root).map_err(|error| error.to_string())?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err("The profile data folder is missing or unsafe.".to_owned());
    }

    std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o000))
        .map_err(|error| error.to_string())?;

    for entry in WalkDir::new(root).follow_links(false).contents_first(true) {
        let entry = entry.map_err(|error| error.to_string())?;
        let entry_path = entry.path();
        let metadata = std::fs::symlink_metadata(entry_path).map_err(|error| error.to_string())?;
        linux::chown_nofollow(entry_path, uid, gid).map_err(|error| error.to_string())?;
        if metadata.file_type().is_symlink() {
            continue;
        }
        let mode = if metadata.is_dir() { 0o700 } else { 0o600 };
        std::fs::set_permissions(entry_path, std::fs::Permissions::from_mode(mode))
            .map_err(|error| error.to_string())?;
    }

    // WalkDir with contents_first visits the top folder last, so it is opened only after
    // every child has its new owner and permissions.
    std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700))
        .map_err(|error| error.to_string())?;
    Ok(())
}

pub(super) fn lock_all_profiles() -> Result<(), String> {
    require_root()?;
    let config = match read_config() {
        Ok(config) => config,
        Err(_) if !std::path::Path::new(CONFIG_PATH).exists() => return Ok(()),
        Err(error) => return Err(error),
    };
    let mut failures = Vec::new();
    for profile in config.profiles {
        match user_ids(&profile.pam_user) {
            Ok((uid, gid)) => {
                if let Err(error) = set_tree_owner(&profile.data_dir, uid, gid) {
                    eprintln!("Could not lock profile {}: {error}", profile.id);
                    failures.push(profile.id);
                }
            }
            Err(error) => {
                eprintln!("Could not lock profile {}: {error}", profile.id);
                failures.push(profile.id);
            }
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(format!("Could not lock profiles: {}", failures.join(", ")))
    }
}
pub(super) fn require_root() -> Result<(), String> {
    if linux::effective_uid() != 0 {
        return Err("This service command must run as root.".to_owned());
    }
    Ok(())
}
