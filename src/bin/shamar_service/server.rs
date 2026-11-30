use super::request::handle_connection;
use super::session::ServiceState;
use super::system::{gid_for_name, lock_all_profiles, require_root};
use shamar::SOCKET_PATH;
use shamar::linux;
use std::collections::{HashMap, HashSet};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;

const WORKER_COUNT: usize = 4;
const CONNECTION_QUEUE: usize = 16;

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
            .spawn(move || {
                loop {
                    let connection = match receiver.lock() {
                        Ok(receiver) => receiver.recv(),
                        Err(_) => return,
                    };
                    let stream = match connection {
                        Ok(stream) => stream,
                        Err(_) => return,
                    };
                    handle_connection(stream, Arc::clone(&state));
                }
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
