use shamar::linux::bind_unix_socket;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

struct TestDirectory(PathBuf);

impl TestDirectory {
    fn new() -> Self {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock is after the Unix epoch")
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "shamar-socket-{}-{unique}",
            std::process::id()
        ));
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

fn current_umask() -> u32 {
    let status = std::fs::read_to_string("/proc/self/status").expect("read process status");
    let value = status
        .lines()
        .find_map(|line| line.strip_prefix("Umask:").map(str::trim))
        .expect("process status contains its umask");
    u32::from_str_radix(value, 8).expect("process umask is octal")
}

#[test]
fn socket_bind_restricts_initial_mode_and_restores_umask_on_errors() {
    let temp = TestDirectory::new();
    let original_umask = current_umask();
    let socket_path = temp.path().join("control.sock");

    let listener = bind_unix_socket(&socket_path).expect("bind restricted socket");
    let mode = std::fs::symlink_metadata(&socket_path)
        .expect("read socket metadata")
        .permissions()
        .mode()
        & 0o777;

    assert_eq!(mode & 0o077, 0);
    assert_eq!(current_umask(), original_umask);
    drop(listener);

    assert!(bind_unix_socket(&temp.path().join("missing/control.sock")).is_err());
    assert_eq!(current_umask(), original_umask);
}
