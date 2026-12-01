use super::Peer;
use super::system::{TreeLockOutcome, set_tree_owner_to_root, set_tree_owner_with_root_fallback};
use shamar::linux;
use shamar::{IDLE_LIMIT_MS, Profile, Response, read_config};
use std::collections::{HashMap, HashSet};
use std::process::Child;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

pub(super) struct ActiveSession {
    pub(super) uid: u32,
    pub(super) last_ping: Mutex<Instant>,
    pub(super) idle_ms: AtomicU64,
    pub(super) lock_requested: AtomicBool,
}

pub(super) struct ServiceState {
    pub(super) active: Mutex<HashMap<String, Arc<ActiveSession>>>,
    pub(super) busy: Mutex<HashSet<String>>,
    pub(super) unavailable: Mutex<HashSet<String>>,
}

impl ServiceState {
    pub(super) fn mark_profile_unavailable(&self, profile_id: &str) {
        if let Ok(mut unavailable) = self.unavailable.lock() {
            unavailable.insert(profile_id.to_owned());
        }
    }
}

pub(super) fn heartbeat(
    profile_id: &str,
    idle_ms: u64,
    peer: Peer,
    state: &ServiceState,
) -> Response {
    let session = match state
        .active
        .lock()
        .ok()
        .and_then(|active| active.get(profile_id).cloned())
    {
        Some(session) => session,
        None => {
            let is_unavailable = state
                .unavailable
                .lock()
                .map(|unavailable| unavailable.contains(profile_id))
                .unwrap_or(true);
            if is_unavailable {
                return Response {
                    ok: false,
                    message: "This profile could not be locked normally and is disabled until Shamar restarts.".to_owned(),
                    profiles: Vec::new(),
                    locked: true,
                };
            }
            return Response {
                locked: true,
                ..Response::success("Profile is locked.")
            };
        }
    };
    if session.uid != peer.uid {
        return Response::error("This desktop account did not open that profile.");
    }
    if let Ok(mut last_ping) = session.last_ping.lock() {
        *last_ping = Instant::now();
    }
    session.idle_ms.store(idle_ms, Ordering::Relaxed);
    if idle_ms >= IDLE_LIMIT_MS {
        session.lock_requested.store(true, Ordering::Release);
        return Response {
            locked: true,
            ..Response::success("Profile is locking.")
        };
    }
    Response::success("Profile is open.")
}

pub(super) fn lock_profile_request(profile_id: &str, peer: Peer, state: &ServiceState) -> Response {
    let session = match state
        .active
        .lock()
        .ok()
        .and_then(|active| active.get(profile_id).cloned())
    {
        Some(session) => session,
        None => {
            return Response {
                locked: true,
                ..Response::success("Profile is already locked.")
            };
        }
    };
    if session.uid != peer.uid {
        return Response::error("This desktop account did not open that profile.");
    }
    session.lock_requested.store(true, Ordering::Release);
    Response::success("Profile is closing.")
}

pub(super) fn supervise_session(
    mut child: Child,
    profile: Profile,
    owner: (u32, u32),
    session: Arc<ActiveSession>,
    state: Arc<ServiceState>,
) {
    let stop_result = loop {
        if session_should_lock(&session, Instant::now()) {
            break terminate_child_group(child);
        }
        match child.try_wait() {
            Ok(Some(_)) => break terminate_child_group(child),
            Ok(None) => thread::sleep(Duration::from_millis(250)),
            Err(_) => break terminate_child_group(child),
        }
    };

    if let Err(error) = stop_result {
        state.mark_profile_unavailable(&profile.id);
        eprintln!(
            "shamar-service: could not stop Chromium for profile {}: {error}; stopping Shamar so systemd can clean up the service group",
            profile.id
        );
        std::process::exit(1);
    }

    match relock_finished_session(&profile, owner) {
        TreeLockOutcome::ProfileAccount => {}
        TreeLockOutcome::RootFallback { account_error } => {
            state.mark_profile_unavailable(&profile.id);
            eprintln!(
                "shamar-service: profile {} at {} was secured to root and disabled after relock failed: {account_error}",
                profile.id, profile.data_dir
            );
        }
        TreeLockOutcome::HardLinksLocked { account_error } => {
            state.mark_profile_unavailable(&profile.id);
            eprintln!(
                "shamar-service: profile {} at {} was secured to root and disabled because it contains hard-linked files: {account_error}",
                profile.id, profile.data_dir
            );
        }
        TreeLockOutcome::Unsecured {
            account_error,
            root_error,
        } => {
            state.mark_profile_unavailable(&profile.id);
            eprintln!(
                "shamar-service security error: profile {} at {} could not be secured after Chromium closed: profile account error: {account_error}; root fallback error: {root_error}; stopping service",
                profile.id, profile.data_dir
            );
            std::process::exit(1);
        }
    }
    if let Ok(mut active) = state.active.lock() {
        active.remove(&profile.id);
    }
}

fn relock_finished_session(profile: &Profile, owner: (u32, u32)) -> TreeLockOutcome {
    let _profile_lock = match shamar::config_lock::ProfileOperationLock::shared() {
        Ok(lock) => lock,
        Err(error) => {
            return set_tree_owner_to_root(
                &profile.data_dir,
                format!("could not coordinate final profile lock: {error}"),
            );
        }
    };
    let still_configured = read_config().is_ok_and(|config| profile_is_current(&config, profile));
    let current_owner = super::system::user_ids(&profile.pam_user).ok();
    if still_configured && current_owner == Some(owner) {
        set_tree_owner_with_root_fallback(&profile.data_dir, owner.0, owner.1)
    } else {
        set_tree_owner_to_root(
            &profile.data_dir,
            "profile was removed or its account changed before it closed".to_owned(),
        )
    }
}

pub(super) fn profile_is_current(config: &shamar::Config, profile: &Profile) -> bool {
    config.profiles.iter().any(|current| {
        current.id == profile.id
            && current.pam_user == profile.pam_user
            && current.data_dir == profile.data_dir
            && current.desktop_uid == profile.desktop_uid
    })
}

pub(super) fn session_should_lock(session: &ActiveSession, now: Instant) -> bool {
    session.lock_requested.load(Ordering::Acquire)
        || session.idle_ms.load(Ordering::Relaxed) >= IDLE_LIMIT_MS
        || session
            .last_ping
            .lock()
            .map(|last_ping| now.duration_since(*last_ping) > Duration::from_secs(10))
            .unwrap_or(true)
}

pub(super) fn terminate_child_group(mut child: Child) -> Result<(), String> {
    let group = child.id() as i32;
    let _ = linux::terminate_process_group(group);
    if wait_for_child_group_exit(&mut child, group, Duration::from_secs(3))? {
        return Ok(());
    }

    let _ = linux::kill_process_group(group);
    if wait_for_child_group_exit(&mut child, group, Duration::from_secs(2))? {
        Ok(())
    } else {
        Err("Chromium process group remained after SIGKILL".to_owned())
    }
}

fn wait_for_child_group_exit(
    child: &mut Child,
    group: i32,
    timeout: Duration,
) -> Result<bool, String> {
    let deadline = Instant::now() + timeout;
    let mut child_exited = false;
    loop {
        if !child_exited {
            child_exited = child
                .try_wait()
                .map_err(|error| error.to_string())?
                .is_some();
        }
        let group_gone = match linux::process_group_exists(group) {
            Ok(exists) => !exists,
            Err(error) if error.raw_os_error() == Some(libc::ESRCH) => true,
            Err(error) => return Err(error.to_string()),
        };
        if child_exited && group_gone {
            return Ok(true);
        }
        if Instant::now() >= deadline {
            return Ok(false);
        }
        thread::sleep(Duration::from_millis(100));
    }
}
