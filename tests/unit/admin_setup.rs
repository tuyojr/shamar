use super::path_exists;
use std::os::unix::fs::symlink;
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
            "shamar-admin-setup-{}-{unique}",
            std::process::id()
        ));
        std::fs::create_dir(&path).expect("create temporary test folder");
        Self(path)
    }
}

impl Drop for TestDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn path_exists_detects_a_dangling_symlink() {
    let temp = TestDirectory::new();
    let missing = temp.0.join("missing");
    let dangling_link = temp.0.join("secret");
    symlink(&missing, &dangling_link).expect("create dangling link");

    assert!(path_exists(&dangling_link).expect("check dangling link"));
    assert!(!path_exists(&missing).expect("check missing path"));
}
