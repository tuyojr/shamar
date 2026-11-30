use std::ffi::CString;
use std::io;
use std::os::fd::RawFd;
use std::path::Path;

#[derive(Clone, Copy, Debug)]
pub struct PeerCredentials {
    pub pid: i32,
    pub uid: u32,
    pub gid: u32,
}

pub fn effective_uid() -> u32 {
    // SAFETY: geteuid has no pointer arguments and returns the calling process's effective UID.
    unsafe { libc::geteuid() }
}

pub fn set_umask(mask: u32) {
    // SAFETY: umask takes a scalar mode and has no memory preconditions.
    unsafe { libc::umask(mask as libc::mode_t) };
}

pub fn chown_nofollow(path: &Path, uid: u32, gid: u32) -> io::Result<()> {
    let path = CString::new(path.as_os_str().as_encoded_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains a NUL byte"))?;
    // SAFETY: `path` is a live NUL-terminated CString, and AT_SYMLINK_NOFOLLOW prevents
    // changing the target when the final path entry is a symlink.
    let result = unsafe {
        libc::fchownat(
            libc::AT_FDCWD,
            path.as_ptr(),
            uid,
            gid,
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn signal_process_group(group: i32, signal: i32) -> io::Result<()> {
    if group <= 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "process group ID must be positive",
        ));
    }
    // SAFETY: a negative positive-ID targets only that process group; it cannot signal all
    // processes because zero and negative group IDs are rejected above.
    let result = unsafe { libc::kill(-group, signal) };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

pub fn terminate_process_group(group: i32) -> io::Result<()> {
    signal_process_group(group, libc::SIGTERM)
}

pub fn kill_process_group(group: i32) -> io::Result<()> {
    signal_process_group(group, libc::SIGKILL)
}

pub fn process_group_exists(group: i32) -> io::Result<bool> {
    if group <= 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "process group ID must be positive",
        ));
    }
    // SAFETY: as above, the negative ID checks only the requested positive process group.
    let result = unsafe { libc::kill(-group, 0) };
    if result == 0 {
        Ok(true)
    } else {
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ESRCH) {
            Ok(false)
        } else {
            Err(error)
        }
    }
}

pub fn peer_credentials(fd: RawFd) -> io::Result<PeerCredentials> {
    // SAFETY: every field of libc::ucred is an integer type where an all-zero value is valid.
    let mut credentials = unsafe { std::mem::zeroed::<libc::ucred>() };
    let mut length = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: `fd` is borrowed from a live UnixStream, and both pointers refer to writable
    // values of the exact sizes required by SO_PEERCRED.
    let result = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            &mut credentials as *mut _ as *mut libc::c_void,
            &mut length,
        )
    };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    if length as usize != std::mem::size_of::<libc::ucred>() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "peer credentials had an unexpected size",
        ));
    }
    Ok(PeerCredentials {
        pid: credentials.pid,
        uid: credentials.uid,
        gid: credentials.gid,
    })
}
