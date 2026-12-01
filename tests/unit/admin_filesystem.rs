use super::{
    account_ids, copy_profile_tree, copy_regular_file, create_private_directory,
    is_supported_browser_process, path_matches_open_file, process_effective_uid,
    process_has_open_profile_path, process_uses_profile, read_process_file,
};
use std::fs::File;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

struct TestDirectory(PathBuf);

impl TestDirectory {
    fn new(label: &str) -> Self {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock is after the Unix epoch")
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("shamar-{label}-{}-{unique}", std::process::id()));
        std::fs::create_dir_all(&path).expect("create temporary test folder");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))
            .expect("make temporary test folder private");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TestDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn profile_tree_copy_keeps_nested_files_and_skips_chromium_singletons() {
    let temp = TestDirectory::new("copy-tree");
    let source = temp.path().join("source");
    let destination = temp.path().join("destination");
    std::fs::create_dir_all(source.join("Default/Extensions/example")).expect("create source tree");
    std::fs::write(source.join("Default/Preferences"), "settings")
        .expect("write nested source file");
    std::fs::write(source.join("SingletonLock"), "stale lock").expect("write singleton lock");
    std::fs::write(source.join("Default/SingletonCookie"), "stale cookie")
        .expect("write nested singleton file");

    copy_profile_tree(&source, &destination).expect("copy safe profile tree");

    assert_eq!(
        std::fs::read_to_string(destination.join("Default/Preferences"))
            .expect("read copied preferences"),
        "settings"
    );
    assert_eq!(
        std::fs::metadata(&destination)
            .expect("read copied profile permissions")
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert_eq!(
        std::fs::metadata(destination.join("Default/Preferences"))
            .expect("read copied file permissions")
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert!(!destination.join("SingletonLock").exists());
    assert!(!destination.join("Default/SingletonCookie").exists());
}

#[test]
fn profile_tree_copy_rejects_symbolic_links() {
    let temp = TestDirectory::new("copy-symlink");
    let source = temp.path().join("source");
    let destination = temp.path().join("destination");
    std::fs::create_dir_all(&source).expect("create source folder");
    std::fs::write(temp.path().join("outside"), "outside data").expect("write outside file");
    symlink(temp.path().join("outside"), source.join("linked-file"))
        .expect("create source symbolic link");

    let result = copy_profile_tree(&source, &destination);

    assert!(result.is_err());
    assert!(!destination.join("linked-file").exists());
}

#[test]
fn profile_tree_copy_rejects_non_directory_roots() {
    let temp = TestDirectory::new("copy-nondirectory");
    let file = temp.path().join("source-file");
    let link = temp.path().join("source-link");
    std::fs::write(&file, "not a profile folder").expect("write source file");
    symlink(&file, &link).expect("create source symbolic link");

    assert!(copy_profile_tree(&file, &temp.path().join("file-copy")).is_err());
    assert!(copy_profile_tree(&link, &temp.path().join("link-copy")).is_err());
    assert!(!temp.path().join("file-copy").exists());
    assert!(!temp.path().join("link-copy").exists());
}

#[test]
fn regular_file_copy_keeps_the_file_contents() {
    let temp = TestDirectory::new("copy-file");
    let source = temp.path().join("source");
    let destination = temp.path().join("destination");
    std::fs::write(&source, "profile state").expect("write source file");

    copy_regular_file(&source, &destination).expect("copy regular file");

    assert_eq!(
        std::fs::read_to_string(destination).expect("read copied file"),
        "profile state"
    );
}

#[test]
fn regular_file_copy_rejects_symbolic_links() {
    let temp = TestDirectory::new("copy-file-symlink");
    let source = temp.path().join("outside");
    let link = temp.path().join("link");
    let destination = temp.path().join("copy");
    std::fs::write(&source, "profile state").expect("write source file");
    symlink(&source, &link).expect("create symbolic link");

    assert!(copy_regular_file(&link, &destination).is_err());
    assert!(!destination.exists());
}

#[test]
fn regular_file_copy_rejects_hard_links() {
    let temp = TestDirectory::new("copy-file-hardlink");
    let source = temp.path().join("source");
    let linked = temp.path().join("linked");
    let destination = temp.path().join("copy");
    std::fs::write(&source, "profile state").expect("write source file");
    std::fs::hard_link(&source, &linked).expect("create hard link");

    assert!(copy_regular_file(&linked, &destination).is_err());
    assert!(!destination.exists());
}

#[test]
fn regular_file_copy_rejects_device_files() {
    let temp = TestDirectory::new("copy-device-file");
    let destination = temp.path().join("copy");

    assert!(copy_regular_file(Path::new("/dev/null"), &destination).is_err());
    assert!(!destination.exists());
}

#[test]
fn regular_file_copy_does_not_replace_an_existing_destination() {
    let temp = TestDirectory::new("copy-existing-destination");
    let source = temp.path().join("source");
    let destination = temp.path().join("destination");
    std::fs::write(&source, "new data").expect("write source file");
    std::fs::write(&destination, "keep old data").expect("write destination file");

    assert!(copy_regular_file(&source, &destination).is_err());
    assert_eq!(
        std::fs::read_to_string(destination).expect("read unchanged destination"),
        "keep old data"
    );
}

#[test]
fn profile_tree_copy_rejects_hard_links() {
    let temp = TestDirectory::new("copy-tree-hardlink");
    let source = temp.path().join("source");
    std::fs::create_dir(&source).expect("create source folder");
    std::fs::write(temp.path().join("outside"), "outside data").expect("write outside file");
    std::fs::hard_link(temp.path().join("outside"), source.join("linked-file"))
        .expect("create source hard link");

    assert!(copy_profile_tree(&source, &temp.path().join("destination")).is_err());
}

#[test]
fn copy_rejects_a_symlink_in_the_source_parent_path() {
    let temp = TestDirectory::new("copy-parent-symlink");
    let source = temp.path().join("source");
    let alias = temp.path().join("source-alias");
    std::fs::create_dir(&source).expect("create source folder");
    std::fs::write(source.join("state"), "profile state").expect("write source file");
    symlink(&source, &alias).expect("create source folder link");

    assert!(copy_regular_file(&alias.join("state"), &temp.path().join("copy")).is_err());
    assert!(!temp.path().join("copy").exists());
}

#[test]
fn copy_does_not_follow_a_symlink_in_the_destination_parent_path() {
    let temp = TestDirectory::new("copy-destination-parent-symlink");
    let source = temp.path().join("source");
    let outside = temp.path().join("outside");
    let alias = temp.path().join("destination-alias");
    std::fs::create_dir(&outside).expect("create outside folder");
    std::fs::write(&source, "profile state").expect("write source file");
    symlink(&outside, &alias).expect("create destination folder link");

    assert!(copy_regular_file(&source, &alias.join("copy")).is_err());
    assert!(!outside.join("copy").exists());
}

#[test]
fn copy_rejects_a_destination_parent_writable_by_other_accounts() {
    let temp = TestDirectory::new("copy-open-destination");
    let source = temp.path().join("source");
    let destination = temp.path().join("destination");
    std::fs::write(&source, "profile state").expect("write source file");
    std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o777))
        .expect("make destination parent writable by others");

    assert!(copy_regular_file(&source, &destination).is_err());
    assert!(!destination.exists());
}

#[test]
fn profile_tree_copy_rejects_excessive_nesting() {
    let temp = TestDirectory::new("copy-deep-tree");
    let source = temp.path().join("source");
    std::fs::create_dir(&source).expect("create source folder");
    let mut current = source.clone();
    for _ in 0..257 {
        current.push("nested");
        std::fs::create_dir(&current).expect("create nested source folder");
    }

    assert!(copy_profile_tree(&source, &temp.path().join("destination")).is_err());
}

#[test]
fn account_lookup_requires_a_complete_matching_passwd_record() {
    let passwd =
        "root:x:0:0:root:/root:/bin/sh\nshamar-work:x:991:987::/var/lib/shamar:/usr/sbin/nologin\n";

    assert_eq!(account_ids(passwd, "shamar-work"), Some((991, 987)));
    assert_eq!(account_ids(passwd, "shamar-other"), None);
    assert_eq!(
        account_ids("shamar-work:x:bad:987::/:/bin/false\n", "shamar-work"),
        None
    );
}

#[test]
fn staging_directory_is_private_from_creation() {
    let temp = TestDirectory::new("private-staging");
    let staging = temp.path().join("data.importing");

    create_private_directory(&staging).expect("create private staging folder");

    let permissions = std::fs::metadata(&staging)
        .expect("read staging folder permissions")
        .permissions()
        .mode();
    assert_eq!(permissions & 0o077, 0);
}

#[test]
fn process_details_stay_with_the_open_directory_after_rename() {
    let temp = TestDirectory::new("pinned-process");
    let process_path = temp.path().join("1234");
    let renamed_path = temp.path().join("old-process");
    std::fs::create_dir(&process_path).expect("create process folder");
    std::fs::write(process_path.join("comm"), "chromium\n").expect("write process name");
    std::fs::write(
        process_path.join("status"),
        "Uid:\t1000\t1000\t1000\t1000\n",
    )
    .expect("write process status");
    let process_directory = File::open(&process_path).expect("open process folder");

    std::fs::rename(&process_path, &renamed_path).expect("rename opened process folder");
    std::fs::create_dir(&process_path).expect("replace process path");
    std::fs::write(process_path.join("comm"), "firefox\n").expect("write replacement name");
    std::fs::write(
        process_path.join("status"),
        "Uid:\t2000\t2000\t2000\t2000\n",
    )
    .expect("write replacement status");

    let comm = read_process_file(&process_directory, "comm").expect("read pinned process name");
    let status =
        read_process_file(&process_directory, "status").expect("read pinned process status");

    assert_eq!(comm, "chromium\n");
    assert_eq!(process_effective_uid(&status), Some(1000));
}

#[test]
fn chromium_process_names_are_matched_without_accepting_similar_names() {
    assert!(is_supported_browser_process("chromium"));
    assert!(is_supported_browser_process("chrome"));
    assert!(is_supported_browser_process("chrome_crashpad"));
    assert!(!is_supported_browser_process("my-chromium-helper"));
    assert!(!is_supported_browser_process("firefox"));
}

#[test]
fn process_uid_parser_uses_effective_uid() {
    assert_eq!(
        process_effective_uid("Name:\tchromium\nUid:\t1000\t1001\t1002\t1001\n"),
        Some(1001)
    );
    assert_eq!(process_effective_uid("Name:\tchromium\n"), None);
}

#[test]
fn browser_process_match_uses_the_exact_profile_folder() {
    let profile = Path::new("/var/lib/shamar/profiles/work/data");

    assert!(process_uses_profile(
        b"/usr/lib/chromium/chromium\0--user-data-dir=/var/lib/shamar/profiles/work/data\0",
        profile
    ));
    assert!(process_uses_profile(
        b"chrome_crashpad\0--database=/var/lib/shamar/profiles/work/data/Crash Reports\0",
        profile
    ));
    assert!(!process_uses_profile(
        b"chromium\0--user-data-dir=/var/lib/shamar/profiles/work/data-backup\0",
        profile
    ));
    assert!(!process_uses_profile(
        b"chromium\0--user-data-dir=/var/lib/shamar/profiles/personal/data\0",
        profile
    ));
}

#[test]
fn open_profile_file_detection_covers_browser_processes_without_profile_flags() {
    let temp = TestDirectory::new("open-profile-fd");
    let process = temp.path().join("proc/1234");
    let profile = temp.path().join("protected/data");
    std::fs::create_dir_all(process.join("fd")).expect("create fake process fd folder");
    std::fs::create_dir_all(&profile).expect("create profile folder");
    let file = profile.join("Default/Cookies");
    std::fs::create_dir_all(file.parent().expect("cookies parent"))
        .expect("create profile subfolder");
    std::fs::write(&file, "cookie data").expect("write profile file");
    symlink(&file, process.join("fd/17")).expect("link fake process fd to profile file");
    let process_directory = File::open(process).expect("open fake process folder");

    assert!(process_has_open_profile_path(&process_directory, &profile));
}

#[test]
fn open_profile_file_detection_rejects_neighbor_paths_and_handles_deleted_files() {
    let profile = b"/var/lib/shamar/profiles/work/data";

    assert!(!path_matches_open_file(
        b"/var/lib/shamar/profiles/work/data-backup/Cookies",
        profile
    ));
    assert!(path_matches_open_file(
        b"/var/lib/shamar/profiles/work/data/Default/Cookies (deleted)",
        profile
    ));
}
