use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;

const CONFIG_DIRECTORY: &str = "/etc/shamar";
const LOCK_PATH: &str = "/etc/shamar/profiles.lock";

pub struct ProfileOperationLock {
    _file: File,
}

impl ProfileOperationLock {
    pub fn shared() -> io::Result<Self> {
        let file = Self::open()?;
        file.lock_shared()?;
        Ok(Self { _file: file })
    }

    pub fn try_shared() -> io::Result<Self> {
        let file = Self::open()?;
        file.try_lock_shared().map_err(|error| match error {
            TryLockError::WouldBlock => {
                io::Error::new(io::ErrorKind::WouldBlock, "profile settings are changing")
            }
            TryLockError::Error(error) => error,
        })?;
        Ok(Self { _file: file })
    }

    pub fn exclusive() -> io::Result<Self> {
        let file = Self::open()?;
        file.lock()?;
        Ok(Self { _file: file })
    }

    fn open() -> io::Result<File> {
        open_lock_file(Path::new(CONFIG_DIRECTORY), Path::new(LOCK_PATH), 0)
    }
}

fn open_lock_file(directory_path: &Path, lock_path: &Path, owner_uid: u32) -> io::Result<File> {
    std::fs::create_dir_all(directory_path)?;
    let directory = std::fs::symlink_metadata(directory_path)?;
    if !directory.file_type().is_dir()
        || directory.uid() != owner_uid
        || directory.mode() & 0o022 != 0
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "profile settings folder is not safely owned",
        ));
    }

    let mut options = OpenOptions::new();
    options
        .read(true)
        .write(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW);
    let file = options.open(lock_path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.uid() != owner_uid || metadata.nlink() != 1 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "profile settings lock is not safely owned",
        ));
    }
    file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    Ok(file)
}

#[cfg(test)]
#[path = "../tests/unit/config_lock.rs"]
mod tests;
