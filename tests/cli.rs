use std::process::Command;

#[test]
fn admin_rejects_unknown_and_incomplete_commands() {
    let cases = [
        vec!["remove"],
        vec!["add", "work"],
        vec!["add", "work", "Work", "--browser"],
    ];
    for args in cases {
        let output = Command::new(env!("CARGO_BIN_EXE_shamar-admin"))
            .args(args)
            .output()
            .expect("run shamar-admin");

        assert_eq!(output.status.code(), Some(1));
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(
            error.contains("Usage: shamar-admin"),
            "unexpected error: {error}"
        );
    }
}

#[test]
fn admin_rejects_unknown_browser_names() {
    let output = Command::new(env!("CARGO_BIN_EXE_shamar-admin"))
        .args(["add", "work", "Work", "--browser", "unknown"])
        .output()
        .expect("run shamar-admin");

    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("Choose snap, flatpak, or chrome"));
}

#[test]
fn service_rejects_unknown_mode_before_starting() {
    let output = Command::new(env!("CARGO_BIN_EXE_shamar-service"))
        .arg("--invalid")
        .output()
        .expect("run shamar-service");

    assert_eq!(output.status.code(), Some(1));
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("Use --service or --lock-all."));
}
