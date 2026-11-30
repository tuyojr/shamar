use shamar::Browser;
use shamar::browser::{
    FLATPAK_APP_ID, FLATPAK_PATH, GOOGLE_CHROME_PATH, SNAP_CHROMIUM_PATH, SYSTEM_PROFILE_ROOT,
};
use std::os::unix::fs::MetadataExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const SNAP_COMMON: &str = "/var/snap/chromium/common";

pub(super) fn select_browser(requested: Option<Browser>) -> Result<Browser, String> {
    let installed = [
        Browser::ChromiumSnap,
        Browser::ChromiumFlatpak,
        Browser::GoogleChromeDeb,
    ]
    .into_iter()
    .filter(|browser| browser_installed(*browser))
    .collect::<Vec<_>>();
    choose_browser(requested, &installed)
}

fn choose_browser(requested: Option<Browser>, installed: &[Browser]) -> Result<Browser, String> {
    if let Some(browser) = requested {
        if installed.contains(&browser) {
            return Ok(browser);
        }
        return Err(match browser {
            Browser::ChromiumFlatpak => "Flatpak Chromium is not installed system-wide.".to_owned(),
            _ => format!("{} is not installed.", browser.display_name()),
        });
    }
    match installed {
        [browser] => Ok(*browser),
        [] => Err("Install Chromium snap, system Flatpak Chromium, or Google Chrome before adding a profile.".to_owned()),
        _ => Err("More than one supported browser is installed. Add --browser snap, --browser flatpak, or --browser chrome.".to_owned()),
    }
}

fn browser_installed(browser: Browser) -> bool {
    match browser {
        Browser::ChromiumSnap => is_executable(SNAP_CHROMIUM_PATH),
        Browser::GoogleChromeDeb => is_executable(GOOGLE_CHROME_PATH),
        Browser::ChromiumFlatpak => Command::new(FLATPAK_PATH)
            .args(flatpak_info_args())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success()),
    }
}

fn flatpak_info_args() -> [&'static str; 3] {
    ["info", "--system", FLATPAK_APP_ID]
}

fn is_executable(path: &str) -> bool {
    std::fs::metadata(path)
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

pub(super) fn ensure_profile_root(browser: Browser) -> Result<PathBuf, String> {
    let root = PathBuf::from(browser.profile_root());
    if browser == Browser::ChromiumSnap {
        if !is_executable(SNAP_CHROMIUM_PATH) {
            return Err("Install the Chromium snap before adding a Snap profile.".to_owned());
        }
        std::fs::create_dir_all(SNAP_COMMON).map_err(|error| error.to_string())?;
        for path in ["/var", "/var/snap", "/var/snap/chromium", SNAP_COMMON] {
            let metadata = std::fs::metadata(path).map_err(|error| error.to_string())?;
            if metadata.permissions().mode() & 0o001 == 0 {
                return Err(format!("The desktop account cannot reach {path}."));
            }
        }
        let parent = root
            .parent()
            .ok_or_else(|| "Invalid profile storage folder.".to_owned())?;
        ensure_root_owned_directory(parent)?;
        ensure_root_owned_directory(&root)?;
    } else {
        ensure_root_owned_directory(Path::new("/var/lib/shamar"))?;
        ensure_root_owned_directory(Path::new(SYSTEM_PROFILE_ROOT))?;
    }
    Ok(root)
}

fn ensure_root_owned_directory(path: &Path) -> Result<(), String> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            std::fs::create_dir(path).map_err(|error| error.to_string())?;
            std::fs::symlink_metadata(path).map_err(|error| error.to_string())?
        }
        Err(error) => return Err(error.to_string()),
    };
    if !metadata.file_type().is_dir() || metadata.uid() != 0 {
        return Err("The profile storage folder must be a root-owned directory.".to_owned());
    }
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o711))
        .map_err(|error| error.to_string())
}

#[cfg(test)]
#[path = "../../../tests/unit/admin_browser.rs"]
mod tests;
