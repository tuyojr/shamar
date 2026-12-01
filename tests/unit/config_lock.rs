use super::open_lock_file;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

struct TestDirectory(PathBuf);

impl TestDirectory {
    fn new() -> Self {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock is after the Unix epoch")
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "shamar-config-lock-{}-{unique}",
            std::process::id()
        ));
        std::fs::create_dir(&path).expect("create lock test folder");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))
            .expect("make lock test folder private");
        Self(path)
    }
}

impl Drop for TestDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn lock_file_is_private_and_exclusive_waits_for_shared_users() {
    let temp = TestDirectory::new();
    let lock_path = temp.0.join("profiles.lock");
    let uid = std::fs::metadata(&temp.0)
        .expect("read test folder owner")
        .uid();
    let shared = open_lock_file(&temp.0, &lock_path, uid).expect("open lock file");
    shared.lock_shared().expect("take shared lock");
    let exclusive = open_lock_file(&temp.0, &lock_path, uid).expect("open second lock handle");

    assert!(exclusive.try_lock().is_err());
    assert_eq!(
        std::fs::metadata(&lock_path)
            .expect("read lock file permissions")
            .permissions()
            .mode()
            & 0o777,
        0o600
    );

    drop(shared);
    exclusive
        .try_lock()
        .expect("take lock after shared handle closes");
}

#[test]
fn lock_file_does_not_follow_a_symbolic_link() {
    let temp = TestDirectory::new();
    let target = temp.0.join("outside");
    let lock_path = temp.0.join("profiles.lock");
    std::fs::write(&target, "outside data").expect("write target");
    symlink(&target, &lock_path).expect("create lock path link");
    let uid = std::fs::metadata(&temp.0)
        .expect("read test folder owner")
        .uid();

    assert!(open_lock_file(&temp.0, &lock_path, uid).is_err());
    assert_eq!(
        std::fs::read(&target).expect("read target"),
        b"outside data"
    );
}
