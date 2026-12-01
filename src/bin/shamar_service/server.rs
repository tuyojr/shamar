use super::request::{REQUEST_TIMEOUT, handle_connection, read_ready_request};
use super::session::ServiceState;
use super::system::{
    gid_for_name, lock_profiles_on_startup, peer_from_socket, peer_is_shamar_member, require_root,
};
use shamar::linux;
use shamar::{MAX_IPC_BYTES, Response, SOCKET_PATH};
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::mpsc::TrySendError;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

const WORKER_COUNT: usize = 4;
const CONNECTION_QUEUE: usize = 16;
const MAX_CONNECTIONS_PER_UID: usize = 1;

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
    peer: super::Peer,
    deadline: Instant,
    request_bytes: Zeroizing<Vec<u8>>,
}

struct PendingConnection {
    stream: UnixStream,
    _permit: ConnectionPermit,
    peer: super::Peer,
    deadline: Instant,
    request_bytes: Zeroizing<Vec<u8>>,
}

pub(super) fn run_service() -> Result<(), String> {
    require_root()?;
    let unavailable = lock_profiles_on_startup()?;

    let socket_path = std::path::Path::new(SOCKET_PATH);
    std::fs::create_dir_all("/run/shamar").map_err(|error| error.to_string())?;
    let runtime_group = gid_for_name("shamar")?;
    linux::chown_nofollow(std::path::Path::new("/run/shamar"), 0, runtime_group)
        .map_err(|error| error.to_string())?;
    std::fs::set_permissions("/run/shamar", std::fs::Permissions::from_mode(0o711))
        .map_err(|error| error.to_string())?;
    if let Ok(metadata) = std::fs::symlink_metadata(socket_path) {
        if !metadata.file_type().is_socket() {
            return Err("The Shamar socket path is not a socket.".to_owned());
        }
        std::fs::remove_file(socket_path).map_err(|error| error.to_string())?;
    }

    let listener = linux::bind_unix_socket(socket_path).map_err(|error| error.to_string())?;
    let group_id = runtime_group;
    // The service checks current group membership from account records after accepting a peer.
    linux::chown_nofollow(socket_path, 0, group_id).map_err(|error| error.to_string())?;
    std::fs::set_permissions(socket_path, std::fs::Permissions::from_mode(0o666))
        .map_err(|error| error.to_string())?;

    let state = Arc::new(ServiceState {
        active: Mutex::new(HashMap::new()),
        busy: Mutex::new(HashSet::new()),
        unavailable: Mutex::new(unavailable),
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
                        peer,
                        deadline,
                        request_bytes,
                    } = connection;
                    if deadline <= Instant::now() {
                        drop(_permit);
                        continue;
                    }
                    handle_connection(stream, request_bytes, peer, Arc::clone(&state));
                    drop(_permit);
                }
            })
            .map_err(|error| format!("Could not start a request worker: {error}"))?;
    }

    listener
        .set_nonblocking(true)
        .map_err(|error| error.to_string())?;
    serve_connections(listener, sender, limiter)
}

fn serve_connections(
    listener: UnixListener,
    sender: mpsc::SyncSender<WorkerConnection>,
    limiter: Arc<ConnectionLimiter>,
) -> Result<(), String> {
    let mut pending = Vec::with_capacity(CONNECTION_QUEUE);
    let mut poll_fds = Vec::with_capacity(CONNECTION_QUEUE + 1);

    loop {
        pending.retain(|connection: &PendingConnection| connection.deadline > Instant::now());
        poll_fds.clear();
        poll_fds.push(libc::pollfd {
            fd: listener.as_raw_fd(),
            events: if pending_queue_has_room(pending.len()) {
                libc::POLLIN
            } else {
                0
            },
            revents: 0,
        });
        poll_fds.extend(pending.iter().map(|connection| libc::pollfd {
            fd: connection.stream.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        }));

        let polled_pending_count = pending.len();
        let ready = linux::poll(&mut poll_fds, poll_timeout(&pending));
        let ready = match ready {
            Ok(ready) => ready,
            Err(error) => {
                if error.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(format!("Could not wait for service requests: {error}"));
            }
        };
        if ready == 0 {
            continue;
        }

        let listener_events = poll_fds[0].revents;
        if listener_events & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
            return Err("The Shamar socket stopped working.".to_owned());
        }
        if listener_events & libc::POLLIN != 0 {
            accept_connections(&listener, &mut pending, &limiter);
        }

        for index in (0..polled_pending_count).rev() {
            if poll_fds[index + 1].revents == 0 {
                continue;
            }
            let read_result = {
                let connection = &mut pending[index];
                read_ready_request(&mut connection.stream, &mut connection.request_bytes)
            };
            match read_result {
                Ok(false) => {}
                Err(_) => {
                    pending.swap_remove(index);
                }
                Ok(true) => {
                    let connection = pending.swap_remove(index);
                    dispatch_connection(connection, &sender)?;
                }
            }
        }
    }
}

fn poll_timeout(pending: &[PendingConnection]) -> libc::c_int {
    pending
        .iter()
        .map(|connection| {
            connection
                .deadline
                .saturating_duration_since(Instant::now())
                .as_millis()
        })
        .min()
        .map(|milliseconds| milliseconds.clamp(1, libc::c_int::MAX as u128) as libc::c_int)
        .unwrap_or(-1)
}

pub(super) fn pending_queue_has_room(pending_count: usize) -> bool {
    pending_count < CONNECTION_QUEUE
}

fn accept_connections(
    listener: &UnixListener,
    pending: &mut Vec<PendingConnection>,
    limiter: &Arc<ConnectionLimiter>,
) {
    for _ in 0..CONNECTION_QUEUE {
        if !pending_queue_has_room(pending.len()) {
            return;
        }
        let (stream, _) = match listener.accept() {
            Ok(connection) => connection,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => return,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => {
                eprintln!("shamar-service: socket error: {error}");
                return;
            }
        };
        if let Err(error) = stream.set_nonblocking(true) {
            eprintln!("shamar-service: could not prepare socket: {error}");
            continue;
        }
        let peer = match peer_from_socket(&stream) {
            Ok(peer) => peer,
            Err(message) => {
                eprintln!("shamar-service: {message}");
                continue;
            }
        };
        match peer_is_shamar_member(peer) {
            Ok(true) => {}
            Ok(false) => {
                reject_nonblocking(
                    stream,
                    "Your desktop account is not in the shamar group. Ask an administrator to add it.",
                );
                continue;
            }
            Err(error) => {
                eprintln!("shamar-service: could not verify group access: {error}");
                reject_nonblocking(stream, "Shamar could not verify access to this account.");
                continue;
            }
        }
        let Some(permit) = limiter.acquire(peer.uid) else {
            reject_nonblocking(stream, "Too many simultaneous requests.");
            continue;
        };
        pending.push(PendingConnection {
            stream,
            _permit: permit,
            peer,
            deadline: Instant::now() + REQUEST_TIMEOUT,
            request_bytes: Zeroizing::new(Vec::with_capacity(MAX_IPC_BYTES.min(4096))),
        });
    }
}

fn dispatch_connection(
    pending: PendingConnection,
    sender: &mpsc::SyncSender<WorkerConnection>,
) -> Result<(), String> {
    pending
        .stream
        .set_nonblocking(false)
        .map_err(|error| error.to_string())?;
    let connection = WorkerConnection {
        stream: pending.stream,
        _permit: pending._permit,
        peer: pending.peer,
        deadline: pending.deadline,
        request_bytes: pending.request_bytes,
    };
    match sender.try_send(connection) {
        Ok(()) => Ok(()),
        Err(TrySendError::Full(connection)) => {
            reject_connection(connection.stream, "The Shamar service is busy.");
            drop(connection._permit);
            Ok(())
        }
        Err(TrySendError::Disconnected(_)) => Err("Shamar's request workers stopped.".to_owned()),
    }
}

fn reject_nonblocking(stream: UnixStream, message: &str) {
    if stream.set_nonblocking(false).is_ok() {
        reject_connection(stream, message);
    }
}

fn reject_connection(mut stream: UnixStream, message: &str) {
    let _ = stream.set_write_timeout(Some(Duration::from_millis(200)));
    let response = Response::error(message);
    if serde_json::to_writer(&mut stream, &response).is_ok() {
        let _ = stream.write_all(b"\n");
    }
}
