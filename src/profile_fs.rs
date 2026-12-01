use std::ffi::{CStr, CString};
use std::fs::{self, File};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path};

#[path = "profile_fs/copy.rs"]
mod copy;
pub use copy::{copy_profile_tree, copy_regular_file, create_private_directory};

const MAX_PROFILE_TREE_DEPTH: usize = 256;
pub const HARD_LINKED_FILES_REASON: &str = "profile contains hard-linked files";

struct DirectoryFrame {
    directory: File,
    entries: fs::ReadDir,
    depth: usize,
}

#[derive(Clone, Copy)]
enum RootUpdateOrder {
    First,
    Last,
}

/// Changes ownership and permissions without resolving entries through mutable paths.
///
/// Each directory is re-owned and made private before its entries are read. Symlinks are
/// skipped. Hard-linked regular files are left unchanged so ownership changes cannot affect files
/// outside the profile. The caller can disable the profile when this occurs.
pub fn set_tree_owner(path: &Path, uid: u32, gid: u32) -> io::Result<()> {
    if set_tree_owner_report(path, uid, gid)? {
        return Err(hard_link_error());
    }
    Ok(())
}

/// Opens a profile while keeping its root directory inaccessible until its contents are ready.
pub fn set_tree_owner_for_unlock(path: &Path, uid: u32, gid: u32) -> io::Result<()> {
    if set_tree_owner_for_unlock_report(path, uid, gid)? {
        return Err(hard_link_error());
    }
    Ok(())
}

/// Updates a profile tree and reports whether shared regular files were left unchanged.
pub fn set_tree_owner_report(path: &Path, uid: u32, gid: u32) -> io::Result<bool> {
    set_tree_owner_report_with_order(path, uid, gid, RootUpdateOrder::First)
}

/// Updates a profile for access and reports whether shared regular files blocked the unlock.
pub fn set_tree_owner_for_unlock_report(path: &Path, uid: u32, gid: u32) -> io::Result<bool> {
    set_tree_owner_report_with_order(path, uid, gid, RootUpdateOrder::Last)
}

fn set_tree_owner_report_with_order(
    path: &Path,
    uid: u32,
    gid: u32,
    root_order: RootUpdateOrder,
) -> io::Result<bool> {
    let root = open_absolute_directory(path)?;
    update_tree(root, uid, gid, root_order)
}

fn hard_link_error() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, HARD_LINKED_FILES_REASON)
}

/// Sets ownership and mode on one directory without following symbolic links.
pub fn set_directory_owner(path: &Path, uid: u32, gid: u32, mode: u32) -> io::Result<()> {
    if mode & !0o777 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "directory mode contains unsupported bits",
        ));
    }
    let directory = open_absolute_directory(path)?;
    set_owner(&directory, uid, gid)?;
    set_mode(&directory, mode)
}

fn open_absolute_directory(path: &Path) -> io::Result<File> {
    if !path.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "profile path must be absolute",
        ));
    }

    let mut directory = open_root_directory()?;
    for component in path.components() {
        match component {
            Component::RootDir => {}
            Component::Normal(name) => {
                let name = c_string(name.as_bytes())?;
                directory = open_directory_at(directory.as_raw_fd(), &name)?;
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "profile path contains an invalid component",
                ));
            }
        }
    }

    if !directory.metadata()?.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "profile root is not a directory",
        ));
    }
    Ok(directory)
}

fn open_root_directory() -> io::Result<File> {
    // SAFETY: the path is a static NUL-terminated string and open returns a new descriptor.
    let fd = unsafe {
        libc::open(
            c"/".as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
        )
    };
    file_from_fd(fd)
}

fn open_directory_at(parent_fd: i32, name: &CStr) -> io::Result<File> {
    // SAFETY: `parent_fd` is held by a live File and `name` is NUL-terminated.
    let fd = unsafe {
        libc::openat(
            parent_fd,
            name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
        )
    };
    file_from_fd(fd)
}

fn open_regular_file_at(parent_fd: i32, name: &CStr) -> io::Result<File> {
    // SAFETY: `parent_fd` is held by a live File and `name` is NUL-terminated.
    let fd = unsafe {
        libc::openat(
            parent_fd,
            name.as_ptr(),
            libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK,
        )
    };
    file_from_fd(fd)
}

fn file_from_fd(fd: i32) -> io::Result<File> {
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `fd` was returned by open/openat and ownership is transferred to File.
    Ok(unsafe { File::from_raw_fd(fd) })
}

fn update_tree(root: File, uid: u32, gid: u32, root_order: RootUpdateOrder) -> io::Result<bool> {
    let mut stack = Vec::with_capacity(MAX_PROFILE_TREE_DEPTH + 1);
    let root_to_unlock = if matches!(root_order, RootUpdateOrder::Last) {
        Some(root.try_clone()?)
    } else {
        None
    };
    let (root_uid, root_gid) = if matches!(root_order, RootUpdateOrder::Last) {
        (0, 0)
    } else {
        (uid, gid)
    };
    stack.push(open_directory_frame(root, 0, root_uid, root_gid)?);
    let mut has_hardlinked_files = false;

    while !stack.is_empty() {
        let next_entry = match stack.last_mut() {
            Some(frame) => frame.entries.next(),
            None => None,
        };

        let Some(entry) = next_entry else {
            stack.pop();
            continue;
        };

        let entry = entry?;
        let name = c_string(entry.file_name().as_bytes())?;
        let (parent_fd, depth) = stack
            .last()
            .map(|frame| (frame.directory.as_raw_fd(), frame.depth))
            .ok_or_else(|| io::Error::other("profile traversal lost its root folder"))?;
        let metadata = metadata_at(parent_fd, &name)?;
        let kind = metadata.st_mode & libc::S_IFMT;

        if kind == libc::S_IFLNK {
            continue;
        }
        if kind == libc::S_IFDIR {
            let child = open_directory_at(parent_fd, &name)?;
            if !matches_entry(&metadata, &child.metadata()?) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "profile directory changed during ownership update",
                ));
            }
            let next_depth = depth + 1;
            let frame = open_directory_frame(child, next_depth, uid, gid)?;
            if next_depth > MAX_PROFILE_TREE_DEPTH {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "profile folder nesting is too deep",
                ));
            }
            stack.push(frame);
            continue;
        }
        if kind != libc::S_IFREG {
            continue;
        }
        if metadata.st_nlink > 1 {
            has_hardlinked_files = true;
            continue;
        }

        let file = open_regular_file_at(parent_fd, &name)?;
        let file_metadata = file.metadata()?;
        if !matches_entry(&metadata, &file_metadata) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "profile file changed during ownership update",
            ));
        }
        if file_metadata.nlink() > 1 {
            has_hardlinked_files = true;
            continue;
        }
        update_regular_file(&file, uid, gid)?;
    }

    if !has_hardlinked_files && let Some(root) = root_to_unlock {
        update_directory_owner(&root, uid, gid)?;
    }
    Ok(has_hardlinked_files)
}

fn open_directory_frame(
    directory: File,
    depth: usize,
    uid: u32,
    gid: u32,
) -> io::Result<DirectoryFrame> {
    update_directory_owner(&directory, uid, gid)?;
    let entries = fs::read_dir(format!("/proc/self/fd/{}", directory.as_raw_fd()))?;
    Ok(DirectoryFrame {
        directory,
        entries,
        depth,
    })
}

fn update_directory_owner(directory: &File, uid: u32, gid: u32) -> io::Result<()> {
    set_mode(directory, frozen_directory_mode())?;
    set_owner(directory, uid, gid)?;
    set_mode(directory, 0o700)
}

fn update_regular_file(file: &File, uid: u32, gid: u32) -> io::Result<()> {
    set_mode(file, 0)?;
    set_owner(file, uid, gid)?;
    set_mode(file, 0o600)
}

fn matches_entry(expected: &libc::stat, actual: &fs::Metadata) -> bool {
    expected.st_dev == actual.dev() && expected.st_ino == actual.ino()
}

fn metadata_at(directory_fd: i32, name: &CStr) -> io::Result<libc::stat> {
    let mut metadata = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: pointers are valid, writable, and sized for `libc::stat`; the flag prevents
    // following a symbolic link in the final path component.
    let result = unsafe {
        libc::fstatat(
            directory_fd,
            name.as_ptr(),
            metadata.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fstatat initialized the structure after returning success.
    Ok(unsafe { metadata.assume_init() })
}

fn set_owner(file: &File, uid: u32, gid: u32) -> io::Result<()> {
    // SAFETY: `file` owns a live descriptor; IDs are scalar values from validated system records.
    let result = unsafe { libc::fchown(file.as_raw_fd(), uid, gid) };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn set_mode(file: &File, mode: u32) -> io::Result<()> {
    // SAFETY: `file` owns a live descriptor and mode contains only permission bits.
    let result = unsafe { libc::fchmod(file.as_raw_fd(), mode as libc::mode_t) };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn frozen_directory_mode() -> u32 {
    if crate::linux::effective_uid() == 0 {
        0
    } else {
        0o500
    }
}

fn c_string(value: &[u8]) -> io::Result<CString> {
    CString::new(value)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains a NUL byte"))
}
