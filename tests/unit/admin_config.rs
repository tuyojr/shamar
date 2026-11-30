use super::write_config_file;
use std::os::unix::fs::{PermissionsExt, symlink};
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
            "shamar-admin-config-{}-{unique}",
            std::process::id()
        ));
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
fn config_write_atomically_replaces_existing_content() {
    let temp = TestDirectory::new();
    let config = temp.path().join("profiles.json");
    std::fs::write(&config, "old config").expect("write existing config");

    write_config_file(&config, b"new config").expect("write config atomically");

    assert_eq!(std::fs::read(&config).expect("read config"), b"new config");
    assert_eq!(
        std::fs::metadata(&config)
            .expect("read config metadata")
            .permissions()
            .mode()
            & 0o777,
        0o644
    );
}

#[test]
fn config_write_replaces_a_destination_symlink_without_following_it() {
    let temp = TestDirectory::new();
    let config = temp.path().join("profiles.json");
    let target = temp.path().join("outside");
    std::fs::write(&target, "outside data").expect("write target file");
    symlink(&target, &config).expect("create destination symlink");

    write_config_file(&config, b"safe config").expect("replace destination symlink");

    assert_eq!(std::fs::read(&config).expect("read config"), b"safe config");
    assert_eq!(
        std::fs::read(&target).expect("read target"),
        b"outside data"
    );
    assert!(
        !std::fs::symlink_metadata(&config)
            .expect("read config link metadata")
            .file_type()
            .is_symlink()
    );
}

#[test]
fn config_write_uses_another_temp_name_when_a_stale_one_exists() {
    let temp = TestDirectory::new();
    let config = temp.path().join("profiles.json");
    let stale_temp = temp
        .path()
        .join(format!(".profiles.json.{}.0.tmp", std::process::id()));
    std::fs::write(&stale_temp, "stale temp").expect("write stale temp file");

    write_config_file(&config, b"safe config").expect("write config after stale temp");

    assert_eq!(std::fs::read(&config).expect("read config"), b"safe config");
    assert_eq!(
        std::fs::read(&stale_temp).expect("read stale temp"),
        b"stale temp"
    );
}
