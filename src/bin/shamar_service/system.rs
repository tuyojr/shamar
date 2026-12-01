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

pub(super) fn peer_is_shamar_member(peer: Peer) -> Result<bool, String> {
    let caller = caller_details(peer)?;
    let shamar_gid = gid_for_name("shamar")?;
    Ok(caller.groups.contains(&shamar_gid))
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

pub(super) fn set_tree_owner(path: &str, uid: u32, gid: u32) -> Result<bool, String> {
    shamar::profile_fs::set_tree_owner_report(std::path::Path::new(path), uid, gid)
        .map_err(|error| error.to_string())
}

pub(super) fn set_tree_owner_with_retry(path: &str, uid: u32, gid: u32) -> Result<bool, String> {
    let mut last_error = String::new();
    for attempt in 0..10 {
        match set_tree_owner(path, uid, gid) {
            Ok(hard_links) => return Ok(hard_links),
            Err(error) => last_error = error,
        }
        if attempt < 9 {
            thread::sleep(Duration::from_millis(250));
        }
    }
    Err(last_error)
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum TreeLockOutcome {
    ProfileAccount,
    RootFallback {
        account_error: String,
    },
    HardLinksLocked {
        account_error: String,
    },
    Unsecured {
        account_error: String,
        root_error: String,
    },
}

pub(super) fn set_tree_owner_with_root_fallback(path: &str, uid: u32, gid: u32) -> TreeLockOutcome {
    set_tree_owner_with_fallback_using(path, uid, gid, set_tree_owner_with_retry)
}

pub(super) fn set_tree_owner_with_fallback_using(
    path: &str,
    uid: u32,
    gid: u32,
    mut set_owner: impl FnMut(&str, u32, u32) -> Result<bool, String>,
) -> TreeLockOutcome {
    let account_error = match set_owner(path, uid, gid) {
        Ok(false) => return TreeLockOutcome::ProfileAccount,
        Ok(true) => shamar::profile_fs::HARD_LINKED_FILES_REASON.to_owned(),
        Err(error) => error,
    };
    match set_owner(path, 0, 0) {
        Ok(true) => TreeLockOutcome::HardLinksLocked { account_error },
        Ok(false) => TreeLockOutcome::RootFallback { account_error },
        Err(root_error) => TreeLockOutcome::Unsecured {
            account_error,
            root_error,
        },
    }
}

pub(super) fn set_tree_owner_to_root(path: &str, account_error: String) -> TreeLockOutcome {
    match set_tree_owner_with_retry(path, 0, 0) {
        Ok(true) => TreeLockOutcome::HardLinksLocked { account_error },
        Ok(false) => TreeLockOutcome::RootFallback { account_error },
        Err(root_error) => TreeLockOutcome::Unsecured {
            account_error,
            root_error,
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
    let _profile_lock = shamar::config_lock::ProfileOperationLock::shared()
        .map_err(|_| "Shamar could not coordinate profile setup.".to_owned())?;
    let config = match read_config() {
        Ok(config) => config,
        Err(_) if !std::path::Path::new(CONFIG_PATH).exists() => return Ok(HashSet::new()),
        Err(error) => return Err(error),
    };
    let mut failures = HashSet::new();
    let mut unsecured = Vec::new();
    for profile in config.profiles {
        let outcome = match user_ids(&profile.pam_user) {
            Ok((uid, gid)) => set_tree_owner_with_root_fallback(&profile.data_dir, uid, gid),
            Err(account_error) => set_tree_owner_to_root(&profile.data_dir, account_error),
        };
        match outcome {
            TreeLockOutcome::ProfileAccount => {}
            TreeLockOutcome::RootFallback { account_error } => {
                eprintln!(
                    "Shamar: profile {} at {} was locked to root and disabled because its profile account could not be used: {account_error}",
                    profile.id, profile.data_dir
                );
                failures.insert(profile.id);
            }
            TreeLockOutcome::HardLinksLocked { account_error } => {
                eprintln!(
                    "Shamar: profile {} at {} was locked to root and disabled because it contains hard-linked files: {account_error}",
                    profile.id, profile.data_dir
                );
                failures.insert(profile.id);
            }
            TreeLockOutcome::Unsecured {
                account_error,
                root_error,
            } => {
                eprintln!(
                    "Shamar security error: profile {} at {} could not be secured: profile account error: {account_error}; root fallback error: {root_error}",
                    profile.id, profile.data_dir
                );
                unsecured.push(profile.id.clone());
                failures.insert(profile.id);
            }
        }
    }
    if !unsecured.is_empty() {
        unsecured.sort_unstable();
        return Err(format!(
            "Shamar did not start because these profiles could not be secured: {}. Check the service log and fix their ownership or storage errors.",
            unsecured.join(", ")
        ));
    }
    Ok(failures)
}
pub(super) fn require_root() -> Result<(), String> {
    if linux::effective_uid() != 0 {
        return Err("This service command must run as root.".to_owned());
    }
    Ok(())
}
