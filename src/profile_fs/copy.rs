use super::{
    MAX_PROFILE_TREE_DEPTH, c_string, file_from_fd, matches_entry, metadata_at,
    open_absolute_directory, open_directory_at, open_regular_file_at, set_mode,
};
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

struct CopyFrame {
    source: File,
    destination: File,
    entries: fs::ReadDir,
    depth: usize,
}

/// Creates a private directory without following a link in its parent path.
pub fn create_private_directory(path: &Path) -> io::Result<()> {
    let parent = path.parent().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "directory path has no parent")
    })?;
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "directory path has no name"))?;
    let parent = open_absolute_directory(parent)?;
    validate_destination_parent(&parent)?;
    let name = c_string(name.as_bytes())?;
    create_directory_at(parent.as_raw_fd(), &name, 0o700)?;
    set_mode(&open_directory_at(parent.as_raw_fd(), &name)?, 0o700)?;
    Ok(())
}

/// Copies a regular file using pinned directories and no-follow opens.
pub fn copy_regular_file(source: &Path, destination: &Path) -> io::Result<()> {
    let source_parent = source
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "source file has no parent"))?;
    let source_name = source
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "source file has no name"))?;
    let destination_parent = destination.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "destination file has no parent",
        )
    })?;
    let destination_name = destination.file_name().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "destination file has no name")
    })?;
    let source_parent = open_absolute_directory(source_parent)?;
    let destination_parent = open_absolute_directory(destination_parent)?;
    validate_destination_parent(&destination_parent)?;
    let source_name = c_string(source_name.as_bytes())?;
    let destination_name = c_string(destination_name.as_bytes())?;
    let expected = metadata_at(source_parent.as_raw_fd(), &source_name)?;
    if expected.st_mode & libc::S_IFMT != libc::S_IFREG || expected.st_nlink > 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "source must be a regular file with one link",
        ));
    }
    let mut source_file = open_regular_file_at(source_parent.as_raw_fd(), &source_name)?;
    let source_metadata = source_file.metadata()?;
    if !matches_entry(&expected, &source_metadata) || source_metadata.nlink() > 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "source file changed during copy",
        ));
    }
    let mut destination_file =
        create_regular_file_at(destination_parent.as_raw_fd(), &destination_name)?;
    set_mode(&destination_file, 0o600)?;
    io::copy(&mut source_file, &mut destination_file)?;
    destination_file.flush()
}

/// Copies a Chromium profile without following links or copying files with outside hard links.
pub fn copy_profile_tree(source: &Path, destination: &Path) -> io::Result<()> {
    let source_root = open_absolute_directory(source)?;
    let destination_parent = destination.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "destination folder has no parent",
        )
    })?;
    let destination_name = destination.file_name().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "destination folder has no name",
        )
    })?;
    let destination_parent = open_absolute_directory(destination_parent)?;
    validate_destination_parent(&destination_parent)?;
    let destination_name = c_string(destination_name.as_bytes())?;
    create_directory_at(destination_parent.as_raw_fd(), &destination_name, 0o700)?;
    let destination_root = open_directory_at(destination_parent.as_raw_fd(), &destination_name)?;
    set_mode(&destination_root, 0o700)?;
    copy_directory_contents(source_root, destination_root)
}

fn copy_directory_contents(source: File, destination: File) -> io::Result<()> {
    let entries = read_directory(&source)?;
    let mut stack = vec![CopyFrame {
        source,
        destination,
        entries,
        depth: 0,
    }];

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
        let name_bytes = entry.file_name();
        if is_chromium_singleton(&name_bytes) {
            continue;
        }
        let name = c_string(name_bytes.as_bytes())?;
        let (source_fd, destination_fd, depth) = stack
            .last()
            .map(|frame| {
                (
                    frame.source.as_raw_fd(),
                    frame.destination.as_raw_fd(),
                    frame.depth,
                )
            })
            .ok_or_else(|| io::Error::other("profile copy lost its root folder"))?;
        let metadata = metadata_at(source_fd, &name)?;
        match metadata.st_mode & libc::S_IFMT {
            libc::S_IFDIR => {
                if depth >= MAX_PROFILE_TREE_DEPTH {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "profile folder nesting is too deep",
                    ));
                }
                let source_child = open_directory_at(source_fd, &name)?;
                if !matches_entry(&metadata, &source_child.metadata()?) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "profile directory changed during copy",
                    ));
                }
                create_directory_at(destination_fd, &name, 0o700)?;
                let destination_child = open_directory_at(destination_fd, &name)?;
                set_mode(&destination_child, 0o700)?;
                let entries = read_directory(&source_child)?;
                stack.push(CopyFrame {
                    source: source_child,
                    destination: destination_child,
                    entries,
                    depth: depth + 1,
                });
            }
            libc::S_IFREG => {
                if metadata.st_nlink > 1 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "profile contains a file with more than one link",
                    ));
                }
                let mut source_file = open_regular_file_at(source_fd, &name)?;
                let source_metadata = source_file.metadata()?;
                if !matches_entry(&metadata, &source_metadata) || source_metadata.nlink() > 1 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "profile file changed during copy",
                    ));
                }
                let mut destination_file = create_regular_file_at(destination_fd, &name)?;
                set_mode(&destination_file, 0o600)?;
                io::copy(&mut source_file, &mut destination_file)?;
                destination_file.flush()?;
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "profile contains a symbolic link or special file",
                ));
            }
        }
    }
    Ok(())
}

fn read_directory(directory: &File) -> io::Result<fs::ReadDir> {
    fs::read_dir(format!("/proc/self/fd/{}", directory.as_raw_fd()))
}

fn validate_destination_parent(directory: &File) -> io::Result<()> {
    let metadata = directory.metadata()?;
    if metadata.uid() != crate::linux::effective_uid() || metadata.mode() & 0o022 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "destination parent must be owned by the caller and not writable by others",
        ));
    }
    Ok(())
}

fn is_chromium_singleton(name: &std::ffi::OsStr) -> bool {
    matches!(
        name.to_str(),
        Some("SingletonLock" | "SingletonSocket" | "SingletonCookie")
    )
}

fn create_directory_at(directory_fd: i32, name: &std::ffi::CStr, mode: u32) -> io::Result<()> {
    // SAFETY: `directory_fd` is held by a live File and `name` is NUL-terminated.
    let result = unsafe { libc::mkdirat(directory_fd, name.as_ptr(), mode as libc::mode_t) };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn create_regular_file_at(directory_fd: i32, name: &std::ffi::CStr) -> io::Result<File> {
    // SAFETY: `directory_fd` is held by a live File and `name` is NUL-terminated.
    let fd = unsafe {
        libc::openat(
            directory_fd,
            name.as_ptr(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_CLOEXEC | libc::O_NOFOLLOW,
            0o600,
        )
    };
    file_from_fd(fd)
}
