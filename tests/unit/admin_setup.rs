use super::{
    path_exists, saved_owner_matches, take_profile, validate_saved_owner,
    validate_saved_profile_data,
};
use shamar::{Browser, Config, Profile};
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

#[test]
fn remove_profile_takes_only_the_requested_profile() {
    let mut config = Config {
        profiles: vec![profile("work"), profile("personal")],
    };

    let removed = take_profile(&mut config, "work").expect("remove selected profile");

    assert_eq!(removed.id, "work");
    assert_eq!(config.profiles.len(), 1);
    assert_eq!(config.profiles[0].id, "personal");
}

#[test]
fn remove_profile_reports_an_unknown_id_without_changing_config() {
    let mut config = Config {
        profiles: vec![profile("work")],
    };

    assert!(take_profile(&mut config, "missing").is_err());
    assert_eq!(config.profiles.len(), 1);
}

#[test]
fn saved_profile_validation_accepts_a_missing_profile() {
    let temp = TestDirectory::new();
    let home = temp.0.join("work");
    let data_dir = home.join("data");

    assert!(
        !validate_saved_profile_data(&home, &data_dir, "work", 1000, "bubba", false)
            .expect("check missing data")
    );
}

#[test]
fn saved_profile_data_requires_matching_uid_and_account_name() {
    let saved = (1000, "bubba".to_owned());
    assert!(saved_owner_matches(&saved, 1000, "bubba"));
    assert!(!saved_owner_matches(&saved, 1001, "bubba"));
    assert!(!saved_owner_matches(&saved, 1000, "another-user"));
}

#[test]
fn legacy_saved_data_needs_explicit_adoption() {
    assert!(validate_saved_owner(None, 1000, "bubba", false).is_err());
    assert!(validate_saved_owner(None, 1000, "bubba", true).is_ok());

    let old_uid_only_record = Some((1000, String::new()));
    assert!(validate_saved_owner(old_uid_only_record.clone(), 1000, "bubba", false).is_err());
    assert!(validate_saved_owner(old_uid_only_record, 1000, "bubba", true).is_ok());
}

#[test]
fn adoption_does_not_allow_reusing_another_account_profile() {
    let other_account = Some((1001, "another-user".to_owned()));

    assert!(validate_saved_owner(other_account, 1000, "bubba", true).is_err());
}

#[test]
fn saved_profile_validation_rejects_a_linked_profile_folder() {
    let temp = TestDirectory::new();
    let target = temp.0.join("target");
    std::fs::create_dir_all(target.join("data")).expect("create target profile");
    let home = temp.0.join("work");
    symlink(target, &home).expect("link profile folder");

    assert!(
        validate_saved_profile_data(&home, &home.join("data"), "work", 1000, "bubba", false)
            .is_err()
    );
}

fn profile(id: &str) -> Profile {
    Profile {
        id: id.to_owned(),
        name: id.to_owned(),
        pam_user: format!("shamar-{id}"),
        desktop_uid: 1000,
        browser: Browser::ChromiumFlatpak,
        data_dir: Browser::ChromiumFlatpak.data_dir(id),
        profile_dir: "Default".to_owned(),
    }
}
