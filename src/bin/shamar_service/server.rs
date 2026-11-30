use super::request::{REQUEST_TIMEOUT, handle_connection};
use super::session::ServiceState;
use super::system::{gid_for_name, lock_all_profiles, require_root};
use shamar::linux;
use shamar::{Response, SOCKET_PATH};
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::sync::mpsc::TrySendError;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

const WORKER_COUNT: usize = 4;
const CONNECTION_QUEUE: usize = 16;
const MAX_CONNECTIONS_PER_UID: usize = 2;

#[derive(Default)]
pub(super) struct ConnectionLimiter {
    active: Mutex<HashMap<u32, usize>>,
}

pub(super) struct ConnectionPermit {
    uid: u32,
    limiter: Arc<ConnectionLimiter>,
}

impl ConnectionLimiter {
    pub(super) fn acquire(self: &Arc<Self>, uid: u32) -> Option<ConnectionPermit> {
        let mut active = self.active.lock().ok()?;
        let count = active.entry(uid).or_default();
        if *count >= MAX_CONNECTIONS_PER_UID {
            return None;
        }
        *count += 1;
        Some(ConnectionPermit {
            uid,
            limiter: Arc::clone(self),
        })
    }
}

impl Drop for ConnectionPermit {
    fn drop(&mut self) {
        let Ok(mut active) = self.limiter.active.lock() else {
            return;
        };
        let remove_uid = match active.get_mut(&self.uid) {
            Some(count) => {
                *count -= 1;
                *count == 0
            }
            None => false,
        };
        if remove_uid {
            active.remove(&self.uid);
        }
    }
}

struct WorkerConnection {
    stream: UnixStream,
    _permit: ConnectionPermit,
    deadline: Instant,
}

pub(super) fn run_service() -> Result<(), String> {
    require_root()?;
    lock_all_profiles()?;

    let socket_path = std::path::Path::new(SOCKET_PATH);
    std::fs::create_dir_all("/run/shamar").map_err(|error| error.to_string())?;
    let runtime_group = gid_for_name("shamar")?;
    linux::chown_nofollow(std::path::Path::new("/run/shamar"), 0, runtime_group)
        .map_err(|error| error.to_string())?;
    std::fs::set_permissions("/run/shamar", std::fs::Permissions::from_mode(0o750))
        .map_err(|error| error.to_string())?;
    if let Ok(metadata) = std::fs::symlink_metadata(socket_path) {
        if !metadata.file_type().is_socket() {
            return Err("The Shamar socket path is not a socket.".to_owned());
        }
        std::fs::remove_file(socket_path).map_err(|error| error.to_string())?;
    }

    let listener = linux::bind_unix_socket(socket_path).map_err(|error| error.to_string())?;
    let group_id = runtime_group;
    // The socket is reachable only by users added to the shamar group.
    linux::chown_nofollow(socket_path, 0, group_id).map_err(|error| error.to_string())?;
    std::fs::set_permissions(socket_path, std::fs::Permissions::from_mode(0o660))
        .map_err(|error| error.to_string())?;

    let state = Arc::new(ServiceState {
        active: Mutex::new(HashMap::new()),
        busy: Mutex::new(HashSet::new()),
    });
    let limiter = Arc::new(ConnectionLimiter::default());

    let (sender, receiver) = mpsc::sync_channel::<WorkerConnection>(CONNECTION_QUEUE);
    let receiver = Arc::new(Mutex::new(receiver));
    for worker_id in 0..WORKER_COUNT {
        let receiver = Arc::clone(&receiver);
        let state = Arc::clone(&state);
        thread::Builder::new()
            .name(format!("shamar-worker-{worker_id}"))
            .spawn(move || {
                loop {
                    let connection = match receiver.lock() {
                        Ok(receiver) => receiver.recv(),
                        Err(_) => return,
                    };
                    let connection = match connection {
                        Ok(connection) => connection,
                        Err(_) => return,
                    };
                    let WorkerConnection {
                        stream,
                        _permit,
                        deadline,
                    } = connection;
                    handle_connection(stream, deadline, Arc::clone(&state));
                    drop(_permit);
                }
            })
            .map_err(|error| format!("Could not start a request worker: {error}"))?;
    }

    for connection in listener.incoming() {
        match connection {
            Ok(stream) => {
                let uid = match linux::peer_credentials(stream.as_raw_fd()) {
                    Ok(credentials) => credentials.uid,
                    Err(error) => {
                        eprintln!(
                            "shamar-service: could not read socket peer credentials: {error}"
                        );
                        continue;
                    }
                };
                let Some(permit) = limiter.acquire(uid) else {
                    reject_connection(stream, "Too many simultaneous requests.");
                    continue;
                };
                let connection = WorkerConnection {
                    stream,
                    _permit: permit,
                    deadline: Instant::now() + REQUEST_TIMEOUT,
                };
                match sender.try_send(connection) {
                    Ok(()) => {}
                    Err(TrySendError::Full(connection)) => {
                        reject_connection(connection.stream, "The Shamar service is busy.");
                    }
                    Err(TrySendError::Disconnected(_)) => {
                        return Err("Shamar's request workers stopped.".to_owned());
                    }
                }
            }
            Err(error) => eprintln!("shamar-service: socket error: {error}"),
        }
    }
    Ok(())
}

fn reject_connection(mut stream: UnixStream, message: &str) {
    let _ = stream.set_write_timeout(Some(Duration::from_millis(200)));
    let response = Response::error(message);
    if serde_json::to_writer(&mut stream, &response).is_ok() {
        let _ = stream.write_all(b"\n");
    }
}
