use super::Peer;
use super::auth::valid_code;
use super::launch::unlock_reserved;
use super::session::{ServiceState, heartbeat, lock_profile_request};
use super::system::validate_session;
use shamar::{
    MAX_IPC_BYTES, ProfileSummary, Request, Response, SessionInfo, parse_request, read_config,
    valid_id,
};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::Duration;
use zeroize::{Zeroize, Zeroizing};

pub(super) const REQUEST_TIMEOUT: Duration = Duration::from_secs(2);

pub(super) fn handle_connection(
    mut stream: UnixStream,
    request_bytes: Zeroizing<Vec<u8>>,
    peer: Peer,
    state: Arc<ServiceState>,
) {
    let _ = stream.set_write_timeout(Some(REQUEST_TIMEOUT));
    let reply = match read_request(request_bytes.as_slice()) {
        Ok(request) => handle_request(request, peer, &state),
        Err(message) => Response::error(message),
    };
    if serde_json::to_writer(&mut stream, &reply).is_ok() {
        let _ = stream.write_all(b"\n");
    }
}

pub(super) fn handle_request(request: Request, peer: Peer, state: &Arc<ServiceState>) -> Response {
    if peer.uid == 0 {
        return Response::error("Use the desktop app to open profiles.");
    }

    let _profile_lock = if request_uses_profile_lock(&request) {
        match shamar::config_lock::ProfileOperationLock::try_shared() {
            Ok(lock) => Some(lock),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                return Response::error(
                    "An administrator is changing profiles. Try again shortly.",
                );
            }
            Err(_) => return Response::error("Shamar could not check profile access."),
        }
    } else {
        None
    };

    match request {
        Request::List => list_profiles_for_user(peer, state),
        Request::Unlock {
            profile_id,
            code,
            session,
        } => unlock_profile(profile_id, Zeroizing::new(code), session, peer, state),
        Request::Heartbeat {
            profile_id,
            idle_ms,
        } => heartbeat(&profile_id, idle_ms, peer, state),
        Request::Lock { profile_id } => lock_profile_request(&profile_id, peer, state),
    }
}

pub(super) fn request_uses_profile_lock(request: &Request) -> bool {
    !matches!(request, Request::Heartbeat { .. } | Request::Lock { .. })
}

fn list_profiles_for_user(peer: Peer, state: &ServiceState) -> Response {
    let unavailable = match state.unavailable.lock() {
        Ok(unavailable) => unavailable.clone(),
        Err(_) => return Response::error("Shamar could not check profile status."),
    };
    match read_config() {
        Ok(config) => Response {
            ok: true,
            message: String::new(),
            profiles: config
                .profiles
                .into_iter()
                .filter(|profile| profile.desktop_uid == peer.uid)
                .map(|profile| {
                    let is_unavailable = unavailable.contains(&profile.id);
                    ProfileSummary {
                        id: profile.id,
                        name: profile_display_name(&profile.name, is_unavailable),
                    }
                })
                .collect(),
            locked: false,
        },
        Err(message) => Response::error(message),
    }
}

pub(super) fn profile_display_name(name: &str, unavailable: bool) -> String {
    if unavailable {
        format!("{name} (unavailable)")
    } else {
        name.to_owned()
    }
}

fn unlock_profile(
    profile_id: String,
    code: Zeroizing<String>,
    session: SessionInfo,
    peer: Peer,
    state: &Arc<ServiceState>,
) -> Response {
    if !valid_id(&profile_id) || !valid_code(&code) {
        return Response::error("The profile or code is not valid.");
    }
    if let Err(message) = validate_session(&session, peer.uid) {
        return Response::error(message);
    }

    let profile = match find_profile(&profile_id) {
        Ok(profile) => profile,
        Err(message) => return Response::error(message),
    };
    if let Err(message) = reserve_profile(&profile, peer, state) {
        return Response::error(message);
    }

    let result = unlock_reserved(&profile, code, session, peer, state);
    release_profile(&profile_id, state);
    result
}

fn find_profile(profile_id: &str) -> Result<shamar::Profile, String> {
    let config = read_config()?;
    config
        .profiles
        .into_iter()
        .find(|profile| profile.id == profile_id)
        .ok_or_else(|| "That profile is not set up.".to_owned())
}

pub(super) fn reserve_profile(
    profile: &shamar::Profile,
    peer: Peer,
    state: &ServiceState,
) -> Result<(), String> {
    if profile.desktop_uid != peer.uid {
        return Err("That profile belongs to a different desktop account.".to_owned());
    }
    let mut busy = state
        .busy
        .lock()
        .map_err(|_| "Shamar could not open the profile.".to_owned())?;
    let active = state
        .active
        .lock()
        .map_err(|_| "Shamar could not open the profile.".to_owned())?;
    let unavailable = state
        .unavailable
        .lock()
        .map_err(|_| "Shamar could not open the profile.".to_owned())?;
    if unavailable.contains(&profile.id) {
        return Err(
            "That profile could not be locked and is disabled until Shamar restarts.".to_owned(),
        );
    }
    if active.contains_key(&profile.id) || busy.contains(&profile.id) {
        return Err("That profile is already open.".to_owned());
    }
    busy.insert(profile.id.clone());
    Ok(())
}

fn release_profile(profile_id: &str, state: &ServiceState) {
    if let Ok(mut busy) = state.busy.lock() {
        busy.remove(profile_id);
    }
}

pub(super) fn read_request(stream: impl Read) -> Result<Request, String> {
    let mut bytes = Zeroizing::new(Vec::with_capacity(MAX_IPC_BYTES + 1));
    let reader = BufReader::new(stream);
    let size = match reader
        .take((MAX_IPC_BYTES + 1) as u64)
        .read_until(b'\n', &mut bytes)
    {
        Ok(size) => size,
        Err(_) => {
            bytes.zeroize();
            return Err("Could not read the request.".to_owned());
        }
    };
    if size == 0 || size > MAX_IPC_BYTES {
        bytes.zeroize();
        return Err("The request is too large or empty.".to_owned());
    }
    let request = parse_request(&bytes);
    bytes.zeroize();
    request.map_err(|_| "The request was not valid.".to_owned())
}

pub(super) fn read_ready_request(
    stream: &mut UnixStream,
    bytes: &mut Zeroizing<Vec<u8>>,
) -> std::io::Result<bool> {
    let mut chunk = Zeroizing::new([0; 4096]);
    loop {
        if bytes.len() > MAX_IPC_BYTES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "request exceeds the size limit",
            ));
        }
        if bytes.capacity() < MAX_IPC_BYTES + 1 {
            let additional = MAX_IPC_BYTES + 1 - bytes.len();
            bytes
                .try_reserve_exact(additional)
                .map_err(std::io::Error::other)?;
        }
        let remaining = MAX_IPC_BYTES.saturating_add(1).saturating_sub(bytes.len());
        let read_size = remaining.min(chunk.len());
        match stream.read(&mut chunk[..read_size]) {
            Ok(0) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "request ended before its newline",
                ));
            }
            Ok(size) => {
                bytes.extend_from_slice(&chunk[..size]);
                if let Some(end) = bytes.iter().position(|byte| *byte == b'\n') {
                    bytes[end + 1..].zeroize();
                    bytes.truncate(end + 1);
                    return Ok(true);
                }
                if bytes.len() > MAX_IPC_BYTES {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "request exceeds the size limit",
                    ));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => return Ok(false),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
}
