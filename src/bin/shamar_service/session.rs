use super::Peer;
use super::system::set_tree_owner;
use shamar::linux;
use shamar::{IDLE_LIMIT_MS, Profile, Response};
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
    for _ in 0..60 {
        thread::sleep(Duration::from_millis(100));
        if !state
            .active
            .lock()
            .map(|active| active.contains_key(profile_id))
            .unwrap_or(true)
        {
            return Response {
                locked: true,
                ..Response::success("Profile locked.")
            };
        }
    }
    Response {
        ok: false,
        message: "The profile is still closing. Shamar will keep trying to lock it.".to_owned(),
        profiles: Vec::new(),
        locked: false,
    }
}

pub(super) fn supervise_session(
    mut child: Child,
    profile: Profile,
    owner: (u32, u32),
    session: Arc<ActiveSession>,
    state: Arc<ServiceState>,
) {
    loop {
        if session_should_lock(&session, Instant::now()) {
            let _ = terminate_child_group(child);
            break;
        }
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => thread::sleep(Duration::from_millis(250)),
            Err(_) => {
                let _ = terminate_child_group(child);
                break;
            }
        }
    }

    let mut lock_result = Err("Could not lock the profile.".to_owned());
    for _ in 0..10 {
        lock_result = set_tree_owner(&profile.data_dir, owner.0, owner.1);
        if lock_result.is_ok() {
            break;
        }
        thread::sleep(Duration::from_millis(250));
    }
    if let Err(error) = lock_result {
        eprintln!(
            "shamar-service: could not lock profile {}: {error}",
            profile.id
        );
    }
    if let Ok(mut active) = state.active.lock() {
        active.remove(&profile.id);
    }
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
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut child_exited = false;
    loop {
        if !child_exited {
            match child.try_wait() {
                Ok(Some(_)) => child_exited = true,
                Ok(None) => {}
                Err(error) => return Err(error.to_string()),
            }
        }
        let group_exists = linux::process_group_exists(group).unwrap_or(true);
        if child_exited && !group_exists {
            return Ok(());
        }
        if Instant::now() >= deadline {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    let _ = linux::kill_process_group(group);
    if child_exited {
        Ok(())
    } else {
        let _ = child.kill();
        child.wait().map(|_| ()).map_err(|error| error.to_string())
    }
}
