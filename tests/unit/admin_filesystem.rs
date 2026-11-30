use super::{
    copy_profile_tree, copy_regular_file, create_private_directory, is_supported_browser_process,
    process_effective_uid, read_process_file, set_private_tree,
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
fn private_tree_sets_private_modes_for_files_and_folders() {
    let temp = TestDirectory::new("private-tree");
    let nested = temp.path().join("nested");
    std::fs::create_dir(&nested).expect("create nested folder");
    let file = nested.join("Preferences");
    std::fs::write(&file, "settings").expect("write file");

    set_private_tree(temp.path()).expect("set private tree modes");

    let root_mode = std::fs::metadata(temp.path())
        .expect("read root mode")
        .permissions()
        .mode()
        & 0o777;
    let nested_mode = std::fs::metadata(&nested)
        .expect("read nested folder mode")
        .permissions()
        .mode()
        & 0o777;
    let file_mode = std::fs::metadata(&file)
        .expect("read file mode")
        .permissions()
        .mode()
        & 0o777;

    assert_eq!(root_mode, 0o700);
    assert_eq!(nested_mode, 0o700);
    assert_eq!(file_mode, 0o600);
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
fn private_tree_does_not_change_permissions_through_a_link() {
    let temp = TestDirectory::new("private-symlink");
    let outside = temp.path().join("outside");
    let profile = temp.path().join("profile");
    std::fs::write(&outside, "outside data").expect("write external file");
    std::fs::set_permissions(&outside, std::fs::Permissions::from_mode(0o644))
        .expect("set external file mode");
    std::fs::create_dir(&profile).expect("create profile folder");
    symlink(&outside, profile.join("linked-file")).expect("link to external file");

    set_private_tree(&profile).expect("set private profile modes");

    let outside_mode = std::fs::metadata(&outside)
        .expect("read external file mode")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(outside_mode, 0o644);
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
