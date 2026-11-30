use super::append_browser_args;
use shamar::{Browser, Profile};
use std::process::Command;

fn profile(browser: Browser) -> Profile {
    Profile {
        id: "work".to_owned(),
        name: "Work".to_owned(),
        pam_user: "shamar-work".to_owned(),
        desktop_uid: 1000,
        browser,
        data_dir: browser.data_dir("work"),
        profile_dir: "Default".to_owned(),
    }
}

fn args_for(browser: Browser) -> Vec<String> {
    let mut command = Command::new("setpriv");
    append_browser_args(&mut command, &profile(browser));
    command
        .get_args()
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect()
}

#[test]
fn flatpak_launch_only_opens_the_selected_profile_folder() {
    let args = args_for(Browser::ChromiumFlatpak);
    assert!(args.iter().any(|arg| arg == "--system"));

    assert_eq!(args[0], "/usr/bin/flatpak");
    assert_eq!(args[1], "run");
    assert_eq!(args[2], "--system");
    assert_eq!(args[3], "--filesystem=/var/lib/shamar/profiles/work/data");
    assert_eq!(args[4], "org.chromium.Chromium");
    assert!(args.contains(&"--user-data-dir=/var/lib/shamar/profiles/work/data".to_owned()));
    assert!(args.contains(&"--profile-directory=Default".to_owned()));
}

#[test]
fn chromium_snap_launch_keeps_the_existing_command() {
    let args = args_for(Browser::ChromiumSnap);

    assert_eq!(args[0], "/snap/bin/chromium");
    assert_eq!(
        args[1],
        "--user-data-dir=/var/snap/chromium/common/shamar/profiles/work/data"
    );
}

#[test]
fn google_chrome_launch_uses_its_fixed_deb_executable() {
    let args = args_for(Browser::GoogleChromeDeb);

    assert_eq!(args[0], "/usr/bin/google-chrome-stable");
    assert_eq!(
        args[1],
        "--user-data-dir=/var/lib/shamar/profiles/work/data"
    );
}
