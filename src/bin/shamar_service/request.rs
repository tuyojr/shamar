use super::Peer;
use super::auth::valid_code;
use super::launch::unlock_reserved;
use super::session::{ServiceState, heartbeat, lock_profile_request};
use super::system::{peer_from_socket, validate_session};
use shamar::{
    MAX_IPC_BYTES, ProfileSummary, Request, Response, SessionInfo, parse_request, read_config,
    valid_id,
};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::{Duration, Instant};
use zeroize::{Zeroize, Zeroizing};

pub(super) const REQUEST_TIMEOUT: Duration = Duration::from_secs(2);

pub(super) fn handle_connection(
    mut stream: UnixStream,
    deadline: Instant,
    state: Arc<ServiceState>,
) {
    let _ = stream.set_write_timeout(Some(REQUEST_TIMEOUT));
    let reply = match peer_from_socket(&stream) {
        Ok(peer) => match read_request(DeadlineReader::until(&mut stream, deadline)) {
            Ok(request) => handle_request(request, peer, &state),
            Err(message) => Response::error(message),
        },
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

    match request {
        Request::List => list_profiles_for_user(peer),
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

fn list_profiles_for_user(peer: Peer) -> Response {
    match read_config() {
        Ok(config) => Response {
            ok: true,
            message: String::new(),
            profiles: config
                .profiles
                .into_iter()
                .filter(|profile| profile.desktop_uid == peer.uid)
                .map(|profile| ProfileSummary {
                    id: profile.id,
                    name: profile.name,
                })
                .collect(),
            locked: false,
        },
        Err(message) => Response::error(message),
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
    let mut bytes = Vec::new();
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

pub(super) struct DeadlineReader<'a> {
    stream: &'a mut UnixStream,
    deadline: Instant,
}

impl<'a> DeadlineReader<'a> {
    pub(super) fn new(stream: &'a mut UnixStream, timeout: Duration) -> Self {
        Self::until(stream, Instant::now() + timeout)
    }

    pub(super) fn until(stream: &'a mut UnixStream, deadline: Instant) -> Self {
        Self { stream, deadline }
    }
}

impl Read for DeadlineReader<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "request deadline elapsed",
            ));
        }
        self.stream.set_read_timeout(Some(remaining))?;
        self.stream.read(buffer)
    }
}
