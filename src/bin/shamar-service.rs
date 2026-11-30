#![forbid(unsafe_code)]

use pam_client::{Context, ConversationHandler, ErrorCode, Flag};
use shamar::linux::{self, PeerCredentials};
use shamar::{
    read_config, valid_id, Profile, ProfileSummary, Request, Response, SessionInfo,
    CONFIG_PATH, IDLE_LIMIT_MS, MAX_IPC_BYTES, SOCKET_PATH,
};
use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, CString};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use walkdir::WalkDir;
use zeroize::{Zeroize, Zeroizing};

const WORKER_COUNT: usize = 4;
const CONNECTION_QUEUE: usize = 16;
const CHROMIUM_PATH: &str = "/snap/bin/chromium";
const SETPRIV_PATH: &str = "/usr/bin/setpriv";

type Peer = PeerCredentials;

struct ActiveSession {
    uid: u32,
    last_ping: Mutex<Instant>,
    idle_ms: AtomicU64,
    lock_requested: AtomicBool,
}

struct ServiceState {
    active: Mutex<HashMap<String, Arc<ActiveSession>>>,
    busy: Mutex<HashSet<String>>,
}

struct CodeConversation {
    code: Zeroizing<String>,
    used: bool,
}

impl ConversationHandler for CodeConversation {
    fn prompt_echo_on(&mut self, _prompt: &CStr) -> Result<CString, ErrorCode> {
        Err(ErrorCode::CONV_ERR)
    }

    fn prompt_echo_off(&mut self, _prompt: &CStr) -> Result<CString, ErrorCode> {
        if self.used {
            return Err(ErrorCode::CONV_ERR);
        }
        self.used = true;
        CString::new(self.code.as_bytes()).map_err(|_| ErrorCode::CONV_ERR)
    }

    fn text_info(&mut self, _message: &CStr) {}

    fn error_msg(&mut self, _message: &CStr) {}
}

fn main() {
    let result = match std::env::args().nth(1).as_deref() {
        Some("--service") => run_service(),
        Some("--lock-all") => lock_all_profiles(),
        _ => Err("Use --service or --lock-all.".to_owned()),
    };
    if let Err(message) = result {
        eprintln!("shamar-service: {message}");
        std::process::exit(1);
    }
}

fn run_service() -> Result<(), String> {
    require_root()?;
    lock_all_profiles()?;

    let socket_path = std::path::Path::new(SOCKET_PATH);
    std::fs::create_dir_all("/run/shamar").map_err(|error| error.to_string())?;
    let runtime_group = gid_for_name("shamar")?;
    linux::chown_nofollow(std::path::Path::new("/run/shamar"), 0, runtime_group)
        .map_err(|error| error.to_string())?;
    std::fs::set_permissions("/run/shamar", std::fs::Permissions::from_mode(0o750))
        .map_err(|error| error.to_string())?;
    // Keep the socket private even for the short time before its final mode is set.
    linux::set_umask(0o117);

    if let Ok(metadata) = std::fs::symlink_metadata(socket_path) {
        if !metadata.file_type().is_socket() {
            return Err("The Shamar socket path is not a socket.".to_owned());
        }
        std::fs::remove_file(socket_path).map_err(|error| error.to_string())?;
    }

    let listener = UnixListener::bind(socket_path).map_err(|error| error.to_string())?;
    let group_id = runtime_group;
    // The socket is reachable only by users added to the shamar group.
    linux::chown_nofollow(socket_path, 0, group_id).map_err(|error| error.to_string())?;
    std::fs::set_permissions(socket_path, std::fs::Permissions::from_mode(0o660))
        .map_err(|error| error.to_string())?;

    let state = Arc::new(ServiceState {
        active: Mutex::new(HashMap::new()),
        busy: Mutex::new(HashSet::new()),
    });

    let (sender, receiver) = mpsc::sync_channel::<UnixStream>(CONNECTION_QUEUE);
    let receiver = Arc::new(Mutex::new(receiver));
    for worker_id in 0..WORKER_COUNT {
        let receiver = Arc::clone(&receiver);
        let state = Arc::clone(&state);
        thread::Builder::new()
            .name(format!("shamar-worker-{worker_id}"))
            .spawn(move || loop {
                let connection = match receiver.lock() {
                    Ok(receiver) => receiver.recv(),
                    Err(_) => return,
                };
                let stream = match connection {
                    Ok(stream) => stream,
                    Err(_) => return,
                };
                handle_connection(stream, Arc::clone(&state));
            })
            .map_err(|error| format!("Could not start a request worker: {error}"))?;
    }

    for connection in listener.incoming() {
        match connection {
            Ok(stream) => {
                if sender.send(stream).is_err() {
                    return Err("Shamar's request workers stopped.".to_owned());
                }
            }
            Err(error) => eprintln!("shamar-service: socket error: {error}"),
        }
    }
    Ok(())
}

fn handle_connection(mut stream: UnixStream, state: Arc<ServiceState>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let reply = match peer_from_socket(&stream) {
        Ok(peer) => match read_request(&stream) {
            Ok(request) => handle_request(request, peer, &state),
            Err(message) => Response::error(message),
        },
        Err(message) => Response::error(message),
    };
    if serde_json::to_writer(&mut stream, &reply).is_ok() {
        let _ = stream.write_all(b"\n");
    }
}

fn handle_request(request: Request, peer: Peer, state: &Arc<ServiceState>) -> Response {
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

    let profile = match read_config() {
        Ok(config) => match config.profiles.into_iter().find(|item| item.id == profile_id) {
            Some(profile) => profile,
            None => return Response::error("That profile is not set up."),
        },
        Err(message) => return Response::error(message),
    };

    {
        let mut busy = match state.busy.lock() {
            Ok(guard) => guard,
            Err(_) => return Response::error("Shamar could not open the profile."),
        };
        let active = match state.active.lock() {
            Ok(guard) => guard,
            Err(_) => return Response::error("Shamar could not open the profile."),
        };
        if active.contains_key(&profile_id) || busy.contains(&profile_id) {
            return Response::error("That profile is already open.");
        }
        busy.insert(profile_id.clone());
    }

    let result = unlock_reserved(&profile, code, session, peer, state);
    if let Ok(mut busy) = state.busy.lock() {
        busy.remove(&profile_id);
    }
    result
}

fn unlock_reserved(
    profile: &Profile,
    code: Zeroizing<String>,
    session: SessionInfo,
    peer: Peer,
    state: &Arc<ServiceState>,
) -> Response {
    if profile.desktop_uid != peer.uid {
        return Response::error("That profile belongs to a different desktop account.");
    }
    let caller = match caller_details(peer) {
        Ok(details) => details,
        Err(message) => return Response::error(message),
    };

    let profile_owner = match user_ids(&profile.pam_user) {
        Ok(ids) => ids,
        Err(message) => return Response::error(message),
    };

    if let Err(message) = authenticate(&profile.pam_user, code) {
        return Response::error(message);
    }

    if let Err(message) = set_tree_owner(&profile.data_dir, peer.uid, peer.gid) {
        let _ = set_tree_owner(&profile.data_dir, profile_owner.0, profile_owner.1);
        return Response::error(format!("The profile could not be opened: {message}"));
    }

    let profile_group = match gid_for_name(&profile.pam_user) {
        Ok(gid) => gid,
        Err(message) => {
            let _ = set_tree_owner(&profile.data_dir, profile_owner.0, profile_owner.1);
            return Response::error(message);
        }
    };
    let mut groups = caller.groups;
    if !groups.contains(&profile_group) {
        groups.push(profile_group);
    }
    let groups = groups
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",");

    let mut command = Command::new(SETPRIV_PATH);
    command
        .arg(format!("--reuid={}", peer.uid))
        .arg(format!("--regid={}", peer.gid))
        .arg(format!("--groups={groups}"))
        .arg("--")
        .arg(CHROMIUM_PATH)
        .arg(format!("--user-data-dir={}", profile.data_dir))
        .arg(format!("--profile-directory={}", profile.profile_dir))
        .arg("--no-first-run")
        .arg("--ozone-platform=wayland")
        .env_clear()
        .env("HOME", caller.home)
        .env("USER", caller.name.clone())
        .env("LOGNAME", caller.name)
        .env("PATH", "/usr/bin:/bin")
        .env("XDG_RUNTIME_DIR", &session.runtime_dir)
        .env("WAYLAND_DISPLAY", &session.wayland_display)
        .env("DBUS_SESSION_BUS_ADDRESS", &session.session_bus)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command.process_group(0);

    let child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            let _ = set_tree_owner(&profile.data_dir, profile_owner.0, profile_owner.1);
            return Response::error(format!("Chromium could not start: {error}"));
        }
    };

    let session_state = Arc::new(ActiveSession {
        uid: peer.uid,
        last_ping: Mutex::new(Instant::now()),
        idle_ms: AtomicU64::new(0),
        lock_requested: AtomicBool::new(false),
    });
    if let Ok(mut active) = state.active.lock() {
        active.insert(profile.id.clone(), Arc::clone(&session_state));
    } else {
        let _ = terminate_child_group(child);
        let _ = set_tree_owner(&profile.data_dir, profile_owner.0, profile_owner.1);
        return Response::error("Shamar could not track the open profile.");
    }

    let profile_for_thread = profile.clone();
    let owner = profile_owner;
    let state_for_thread = Arc::clone(state);
    let session_for_thread = Arc::clone(&session_state);
    let (supervisor_sender, supervisor_receiver) = mpsc::sync_channel::<Child>(0);
    let supervisor = thread::Builder::new()
        .name(format!("shamar-session-{}", profile.id))
        .spawn(move || {
            if let Ok(child) = supervisor_receiver.recv() {
                supervise_session(
                    child,
                    profile_for_thread,
                    owner,
                    session_for_thread,
                    state_for_thread,
                );
            }
        });
    let _supervisor = match supervisor {
        Ok(supervisor) => supervisor,
        Err(error) => {
            if let Ok(mut active) = state.active.lock() {
                active.remove(&profile.id);
            }
            let _ = terminate_child_group(child);
            let _ = set_tree_owner(&profile.data_dir, profile_owner.0, profile_owner.1);
            return Response::error(format!("Shamar could not watch the profile: {error}"));
        }
    };
    if let Err(error) = supervisor_sender.send(child) {
        if let Ok(mut active) = state.active.lock() {
            active.remove(&profile.id);
        }
        let _ = terminate_child_group(error.0);
        let _ = set_tree_owner(&profile.data_dir, profile_owner.0, profile_owner.1);
        return Response::error("Shamar could not watch the profile.");
    }

    Response::success("Profile opened.")
}

fn heartbeat(profile_id: &str, idle_ms: u64, peer: Peer, state: &ServiceState) -> Response {
    let session = match state.active.lock().ok().and_then(|active| active.get(profile_id).cloned()) {
        Some(session) => session,
        None => return Response { locked: true, ..Response::success("Profile is locked.") },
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
        return Response { locked: true, ..Response::success("Profile is locking.") };
    }
    Response::success("Profile is open.")
}

fn lock_profile_request(profile_id: &str, peer: Peer, state: &ServiceState) -> Response {
    let session = match state.active.lock().ok().and_then(|active| active.get(profile_id).cloned()) {
        Some(session) => session,
        None => return Response { locked: true, ..Response::success("Profile is already locked.") },
    };
    if session.uid != peer.uid {
        return Response::error("This desktop account did not open that profile.");
    }
    session.lock_requested.store(true, Ordering::Release);
    for _ in 0..60 {
        thread::sleep(Duration::from_millis(100));
        if !state.active.lock().map(|active| active.contains_key(profile_id)).unwrap_or(true) {
            return Response { locked: true, ..Response::success("Profile locked.") };
        }
    }
    Response {
        ok: false,
        message: "The profile is still closing. Shamar will keep trying to lock it.".to_owned(),
        profiles: Vec::new(),
        locked: false,
    }
}

fn supervise_session(
    mut child: Child,
    profile: Profile,
    owner: (u32, u32),
    session: Arc<ActiveSession>,
    state: Arc<ServiceState>,
) {
    loop {
        if session.lock_requested.load(Ordering::Acquire)
            || session.idle_ms.load(Ordering::Relaxed) >= IDLE_LIMIT_MS
            || session
                .last_ping
                .lock()
                .map(|last_ping| last_ping.elapsed() > Duration::from_secs(10))
                .unwrap_or(true)
        {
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
        eprintln!("shamar-service: could not lock profile {}: {error}", profile.id);
    }
    if let Ok(mut active) = state.active.lock() {
        active.remove(&profile.id);
    }
}

fn terminate_child_group(mut child: Child) -> Result<(), String> {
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

fn authenticate(username: &str, code: Zeroizing<String>) -> Result<(), String> {
    let conversation = CodeConversation {
        code,
        used: false,
    };
    let mut context = Context::new("shamar", Some(username), conversation)
        .map_err(|_| "Authenticator setup is missing. Ask an administrator to check Shamar.".to_owned())?;
    context
        .authenticate(Flag::NONE)
        .map_err(|_| "That authenticator code was not accepted.".to_owned())?;
    context
        .acct_mgmt(Flag::NONE)
        .map_err(|_| "That profile account is not available.".to_owned())
}

fn read_request(stream: &UnixStream) -> Result<Request, String> {
    let mut bytes = Vec::new();
    let mut reader = BufReader::new(stream);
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
    let request = serde_json::from_slice::<Request>(&bytes);
    bytes.zeroize();
    request.map_err(|_| "The request was not valid.".to_owned())
}

fn peer_from_socket(stream: &UnixStream) -> Result<Peer, String> {
    linux::peer_credentials(stream.as_raw_fd())
        .map_err(|_| "Could not identify the desktop user.".to_owned())
}

fn validate_session(session: &SessionInfo, uid: u32) -> Result<(), String> {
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

struct CallerDetails {
    name: String,
    home: String,
    groups: Vec<u32>,
}

fn caller_details(peer: Peer) -> Result<CallerDetails, String> {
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

fn user_ids(username: &str) -> Result<(u32, u32), String> {
    let passwd = std::fs::read_to_string("/etc/passwd").map_err(|error| error.to_string())?;
    let line = passwd
        .lines()
        .find(|line| line.split(':').next() == Some(username))
        .ok_or_else(|| format!("The profile account {username} is missing."))?;
    let fields = line.split(':').collect::<Vec<_>>();
    if fields.len() < 4 {
        return Err("The profile account record is invalid.".to_owned());
    }
    let uid = fields[2].parse::<u32>().map_err(|error| error.to_string())?;
    let gid = fields[3].parse::<u32>().map_err(|error| error.to_string())?;
    Ok((uid, gid))
}

fn gid_for_name(group_name: &str) -> Result<u32, String> {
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

fn set_tree_owner(path: &str, uid: u32, gid: u32) -> Result<(), String> {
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

fn lock_all_profiles() -> Result<(), String> {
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

fn valid_code(code: &str) -> bool {
    (6..=12).contains(&code.len()) && code.bytes().all(|byte| byte.is_ascii_digit())
}

fn require_root() -> Result<(), String> {
    if linux::effective_uid() != 0 {
        return Err("This service command must run as root.".to_owned());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::valid_code;

    #[test]
    fn authenticator_codes_must_be_six_to_twelve_digits() {
        assert!(valid_code("123456"));
        assert!(valid_code("12345678"));
        assert!(!valid_code("12345"));
        assert!(!valid_code("1234567890123"));
        assert!(!valid_code("12345x"));
    }
}
