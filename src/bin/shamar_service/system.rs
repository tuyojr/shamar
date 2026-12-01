use super::Peer;
use shamar::linux;
use shamar::{CONFIG_PATH, SessionInfo, read_config};
use std::collections::HashSet;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::thread;
use std::time::Duration;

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
    let mut home_and_name = None;
    let passwd = std::fs::read_to_string("/etc/passwd").map_err(|error| error.to_string())?;
    let mut primary_gid = None;
    for line in passwd.lines() {
        let fields = line.split(':').collect::<Vec<_>>();
        if fields.len() >= 7 && fields[2].parse::<u32>().ok() == Some(peer.uid) {
            primary_gid = Some(
                fields[3]
                    .parse::<u32>()
                    .map_err(|error| error.to_string())?,
            );
            home_and_name = Some((fields[0].to_owned(), fields[5].to_owned()));
            break;
        }
    }
    let (name, home) = home_and_name.ok_or_else(|| "The desktop user was not found.".to_owned())?;
    let primary_gid = primary_gid.ok_or_else(|| "The desktop user was not found.".to_owned())?;
    // Resolve groups from the account file so a reused PID cannot supply them.
    let group_file = std::fs::read_to_string("/etc/group").map_err(|error| error.to_string())?;
    let groups = group_ids_for_user(&group_file, &name, primary_gid, peer.gid)?;
    Ok(CallerDetails { name, home, groups })
}

pub(super) fn group_ids_for_user(
    group_file: &str,
    username: &str,
    primary_gid: u32,
    peer_gid: u32,
) -> Result<Vec<u32>, String> {
    let mut groups = vec![primary_gid, peer_gid];
    for line in group_file
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
    {
        let fields = line.splitn(4, ':').collect::<Vec<_>>();
        if fields.len() != 4 || !fields[3].split(',').any(|member| member == username) {
            continue;
        }
        groups.push(
            fields[2]
                .parse::<u32>()
                .map_err(|error| error.to_string())?,
        );
    }
    groups.sort_unstable();
    groups.dedup();
    Ok(groups)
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
    shamar::profile_fs::set_tree_owner(std::path::Path::new(path), uid, gid)
        .map_err(|error| error.to_string())
}

pub(super) fn set_tree_owner_with_retry(path: &str, uid: u32, gid: u32) -> Result<(), String> {
    let mut last_error = String::new();
    for attempt in 0..10 {
        match set_tree_owner(path, uid, gid) {
            Ok(()) => return Ok(()),
            Err(error) => last_error = error,
        }
        if attempt < 9 {
            thread::sleep(Duration::from_millis(250));
        }
    }
    Err(last_error)
}

pub(super) fn set_tree_owner_with_root_fallback(
    path: &str,
    uid: u32,
    gid: u32,
) -> Result<(), String> {
    match set_tree_owner_with_retry(path, uid, gid) {
        Ok(()) => Ok(()),
        Err(lock_error) => match set_tree_owner_with_retry(path, 0, 0) {
            Ok(()) => Err(format!(
                "Could not lock the profile to its account: {lock_error}; profile was secured to root and disabled"
            )),
            Err(root_error) => Err(format!(
                "Could not lock the profile: {lock_error}; root fallback failed: {root_error}"
            )),
        },
    }
}

pub(super) fn lock_all_profiles() -> Result<(), String> {
    let mut failures = lock_profiles_on_startup()?.into_iter().collect::<Vec<_>>();
    failures.sort_unstable();
    if failures.is_empty() {
        Ok(())
    } else {
        Err(format!("Could not lock profiles: {}", failures.join(", ")))
    }
}

pub(super) fn lock_profiles_on_startup() -> Result<HashSet<String>, String> {
    require_root()?;
    let config = match read_config() {
        Ok(config) => config,
        Err(_) if !std::path::Path::new(CONFIG_PATH).exists() => return Ok(HashSet::new()),
        Err(error) => return Err(error),
    };
    let mut failures = HashSet::new();
    for profile in config.profiles {
        match user_ids(&profile.pam_user) {
            Ok((uid, gid)) => {
                if let Err(error) = set_tree_owner(&profile.data_dir, uid, gid) {
                    match set_tree_owner(&profile.data_dir, 0, 0) {
                        Ok(()) => eprintln!(
                            "Could not lock profile {} to its account: {error}; locked to root and disabled",
                            profile.id
                        ),
                        Err(root_error) => eprintln!(
                            "Could not lock profile {} to its account: {error}; root fallback also failed: {root_error}; profile disabled",
                            profile.id
                        ),
                    }
                    failures.insert(profile.id);
                }
            }
            Err(error) => {
                let fallback = set_tree_owner(&profile.data_dir, 0, 0);
                if let Err(lock_error) = fallback {
                    eprintln!(
                        "Could not lock profile {}: account lookup failed: {error}; root fallback also failed: {lock_error}; profile disabled",
                        profile.id
                    );
                } else {
                    eprintln!(
                        "Could not use the profile account for {}: {error}; profile was locked to root and disabled",
                        profile.id
                    );
                }
                failures.insert(profile.id);
            }
        }
    }
    Ok(failures)
}
pub(super) fn require_root() -> Result<(), String> {
    if linux::effective_uid() != 0 {
        return Err("This service command must run as root.".to_owned());
    }
    Ok(())
}
