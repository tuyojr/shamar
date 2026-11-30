use super::{choose_browser, flatpak_info_args};
use shamar::Browser;

#[test]
fn one_installed_browser_is_selected_automatically() {
    assert_eq!(
        choose_browser(None, &[Browser::ChromiumFlatpak]),
        Ok(Browser::ChromiumFlatpak)
    );
}

#[test]
fn multiple_installed_browsers_require_a_choice() {
    let result = choose_browser(None, &[Browser::ChromiumFlatpak, Browser::GoogleChromeDeb]);

    assert!(result.is_err());
    assert!(
        result
            .unwrap_err()
            .contains("More than one supported browser")
    );
}

#[test]
fn explicit_choice_must_be_installed() {
    assert_eq!(
        choose_browser(
            Some(Browser::GoogleChromeDeb),
            &[Browser::ChromiumFlatpak, Browser::GoogleChromeDeb]
        ),
        Ok(Browser::GoogleChromeDeb)
    );
    assert!(choose_browser(Some(Browser::ChromiumSnap), &[Browser::ChromiumFlatpak]).is_err());
    assert!(
        choose_browser(Some(Browser::ChromiumFlatpak), &[])
            .expect_err("system Flatpak is not installed")
            .contains("system-wide")
    );
}

#[test]
fn no_installed_browser_returns_a_setup_message() {
    let error = choose_browser(None, &[]).expect_err("no browser is installed");

    assert!(error.contains("Install Chromium snap"));
}

#[test]
fn flatpak_detection_checks_the_system_installation() {
    assert_eq!(
        flatpak_info_args(),
        ["info", "--system", "org.chromium.Chromium"]
    );
}
