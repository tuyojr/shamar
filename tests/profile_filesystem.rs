use shamar::profile_fs::{
    set_directory_owner, set_tree_owner, set_tree_owner_for_unlock, set_tree_owner_report,
};
use std::fs::hard_link;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

struct TestDirectory(PathBuf);

impl TestDirectory {
    fn new() -> Self {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock is after the Unix epoch")
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("shamar-profile-fs-{}-{unique}", std::process::id()));
        std::fs::create_dir(&path).expect("create temporary test folder");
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

fn current_owner(path: &Path) -> (u32, u32) {
    let metadata = std::fs::metadata(path).expect("read owner metadata");
    (metadata.uid(), metadata.gid())
}

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path)
        .expect("read permissions")
        .permissions()
        .mode()
        & 0o777
}

#[test]
fn tree_owner_update_sets_private_modes_for_regular_files_and_directories() {
    let temp = TestDirectory::new();
    let profile = temp.path().join("profile");
    let nested = profile.join("Default");
    let file = nested.join("Preferences");
    std::fs::create_dir_all(&nested).expect("create profile folders");
    std::fs::write(&file, "settings").expect("write profile file");
    let (uid, gid) = current_owner(temp.path());

    set_tree_owner(&profile, uid, gid).expect("set profile owner and permissions");

    assert_eq!(mode(&profile), 0o700);
    assert_eq!(mode(&nested), 0o700);
    assert_eq!(mode(&file), 0o600);
}

#[test]
fn tree_owner_update_handles_deep_folders_iteratively() {
    let temp = TestDirectory::new();
    let profile = temp.path().join("profile");
    std::fs::create_dir(&profile).expect("create profile folder");
    let mut deepest = profile.clone();
    for _ in 0..80 {
        deepest.push("nested");
        std::fs::create_dir(&deepest).expect("create nested profile folder");
    }
    let (uid, gid) = current_owner(temp.path());

    set_tree_owner(&profile, uid, gid).expect("set deep profile owner and permissions");

    assert_eq!(mode(&profile), 0o700);
    assert_eq!(mode(&deepest), 0o700);
}

#[test]
fn tree_owner_update_locks_directories_before_rejecting_excessive_depth() {
    let temp = TestDirectory::new();
    let profile = temp.path().join("profile");
    std::fs::create_dir(&profile).expect("create profile folder");
    let mut directories = vec![profile.clone()];
    let mut current = profile.clone();
    for _ in 0..257 {
        current.push("nested");
        std::fs::create_dir(&current).expect("create nested profile folder");
        directories.push(current.clone());
    }
    let (owner_uid, owner_gid) = current_owner(temp.path());
    let (uid, gid) = if shamar::linux::effective_uid() == 0 {
        (65_534, 65_534)
    } else {
        (owner_uid, owner_gid)
    };

    assert!(set_tree_owner(&profile, uid, gid).is_err());
    assert_eq!(mode(&profile), 0o700);
    assert_eq!(current_owner(&profile), (uid, gid));
    assert_eq!(
        mode(directories.last().expect("deepest directory exists")),
        0o700
    );
    assert_eq!(
        current_owner(directories.last().expect("deepest directory exists")),
        (uid, gid)
    );

    for directory in directories {
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700))
            .expect("restore temporary test folder permissions");
    }
}

#[test]
#[ignore = "requires root to verify owner changes and the locked-root crash state"]
fn failed_unlock_keeps_the_profile_root_locked_until_children_are_ready() {
    let temp = TestDirectory::new();
    let profile = temp.path().join("profile");
    std::fs::create_dir(&profile).expect("create profile folder");
    let mut deepest = profile.clone();
    for _ in 0..257 {
        deepest.push("nested");
        std::fs::create_dir(&deepest).expect("create nested profile folder");
    }

    assert!(set_tree_owner_for_unlock(&profile, 65_534, 65_534).is_err());
    assert_eq!(current_owner(&profile), (0, 0));
    assert_eq!(mode(&profile), 0o700);
    assert_eq!(current_owner(&profile.join("nested")), (65_534, 65_534));
}

#[test]
#[ignore = "requires root to verify owner changes between Linux accounts"]
fn unlock_changes_the_profile_root_only_after_the_children() {
    let temp = TestDirectory::new();
    let profile = temp.path().join("profile");
    let nested = profile.join("Default");
    let preferences = nested.join("Preferences");
    std::fs::create_dir_all(&nested).expect("create profile folders");
    std::fs::write(&preferences, "settings").expect("write profile settings");
    set_tree_owner(&profile, 65_534, 65_534).expect("lock profile to its service account");

    set_tree_owner_for_unlock(&profile, 65_533, 65_533)
        .expect("open the complete tree for the desktop account");

    assert_eq!(current_owner(&profile), (65_533, 65_533));
    assert_eq!(current_owner(&nested), (65_533, 65_533));
    assert_eq!(current_owner(&preferences), (65_533, 65_533));
    assert_eq!(
        std::fs::read_to_string(preferences).expect("read profile file"),
        "settings"
    );
}

#[test]
fn tree_owner_update_does_not_follow_links_or_change_outside_hardlinks() {
    let temp = TestDirectory::new();
    let profile = temp.path().join("profile");
    std::fs::create_dir(&profile).expect("create profile folder");

    let symlink_target = temp.path().join("outside-symlink-target");
    std::fs::write(&symlink_target, "outside").expect("write symlink target");
    std::fs::set_permissions(&symlink_target, std::fs::Permissions::from_mode(0o644))
        .expect("set symlink target mode");
    symlink(&symlink_target, profile.join("linked-by-symlink")).expect("create profile symlink");

    let outside_directory = temp.path().join("outside-directory");
    std::fs::create_dir(&outside_directory).expect("create external directory");
    let outside_file = outside_directory.join("Preferences");
    std::fs::write(&outside_file, "outside").expect("write external directory file");
    std::fs::set_permissions(&outside_file, std::fs::Permissions::from_mode(0o644))
        .expect("set external directory file mode");
    symlink(
        &outside_directory,
        profile.join("linked-by-directory-symlink"),
    )
    .expect("create profile directory symlink");

    let hardlink_target = temp.path().join("outside-hardlink-target");
    std::fs::write(&hardlink_target, "outside").expect("write hardlink target");
    std::fs::set_permissions(&hardlink_target, std::fs::Permissions::from_mode(0o644))
        .expect("set hardlink target mode");
    hard_link(&hardlink_target, profile.join("linked-by-hardlink"))
        .expect("create profile hardlink");

    let (owner_uid, owner_gid) = current_owner(temp.path());
    let (uid, gid) = if shamar::linux::effective_uid() == 0 {
        (65_534, 65_534)
    } else {
        (owner_uid, owner_gid)
    };
    let hardlink_owner = current_owner(&hardlink_target);

    assert!(set_tree_owner(&profile, uid, gid).is_err());
    assert!(set_tree_owner_report(&profile, uid, gid).expect("update linked profile tree"));

    assert_eq!(mode(&symlink_target), 0o644);
    assert_eq!(mode(&outside_file), 0o644);
    assert_eq!(mode(&hardlink_target), 0o644);
    assert_eq!(current_owner(&hardlink_target), hardlink_owner);
    assert!(profile.join("linked-by-symlink").is_symlink());
    assert!(profile.join("linked-by-directory-symlink").is_symlink());
}

#[test]
fn tree_owner_update_rejects_a_symlink_root() {
    let temp = TestDirectory::new();
    let profile = temp.path().join("profile");
    let profile_link = temp.path().join("profile-link");
    std::fs::create_dir(&profile).expect("create profile folder");
    let file = profile.join("Preferences");
    std::fs::write(&file, "settings").expect("write profile file");
    symlink(&profile, &profile_link).expect("link to profile root");
    let (uid, gid) = current_owner(temp.path());
    let profile_mode = mode(&profile);
    let file_mode = mode(&file);

    assert!(set_tree_owner(&profile_link, uid, gid).is_err());
    assert_eq!(mode(&profile), profile_mode);
    assert_eq!(mode(&file), file_mode);
}

#[test]
fn directory_owner_update_changes_only_the_selected_directory() {
    let temp = TestDirectory::new();
    let home = temp.path().join("home");
    let data = home.join("data");
    std::fs::create_dir_all(&data).expect("create profile folders");
    let (uid, gid) = current_owner(temp.path());
    let data_mode = mode(&data);

    set_directory_owner(&home, uid, gid, 0o711).expect("secure profile home folder");

    assert_eq!(mode(&home), 0o711);
    assert_eq!(mode(&data), data_mode);
    assert_eq!(current_owner(&home), (uid, gid));
}

#[test]
fn directory_owner_update_rejects_a_symlink() {
    let temp = TestDirectory::new();
    let target = temp.path().join("target");
    let link = temp.path().join("link");
    std::fs::create_dir(&target).expect("create target folder");
    symlink(&target, &link).expect("create folder link");
    let target_mode = mode(&target);
    let (uid, gid) = current_owner(temp.path());

    assert!(set_directory_owner(&link, uid, gid, 0o711).is_err());
    assert_eq!(mode(&target), target_mode);
}
