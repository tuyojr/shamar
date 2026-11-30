use serde::{Deserialize, Serialize};

pub const SNAP_PROFILE_ROOT: &str = "/var/snap/chromium/common/shamar/profiles";
pub const SYSTEM_PROFILE_ROOT: &str = "/var/lib/shamar/profiles";
pub const FLATPAK_APP_ID: &str = "org.chromium.Chromium";
pub const SNAP_CHROMIUM_PATH: &str = "/snap/bin/chromium";
pub const FLATPAK_PATH: &str = "/usr/bin/flatpak";
pub const GOOGLE_CHROME_PATH: &str = "/usr/bin/google-chrome-stable";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Browser {
    #[default]
    ChromiumSnap,
    ChromiumFlatpak,
    GoogleChromeDeb,
}

impl Browser {
    pub fn profile_root(self) -> &'static str {
        match self {
            Self::ChromiumSnap => SNAP_PROFILE_ROOT,
            Self::ChromiumFlatpak | Self::GoogleChromeDeb => SYSTEM_PROFILE_ROOT,
        }
    }

    pub fn data_dir(self, id: &str) -> String {
        format!("{}/{id}/data", self.profile_root())
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::ChromiumSnap => "Chromium snap",
            Self::ChromiumFlatpak => "Flatpak Chromium",
            Self::GoogleChromeDeb => "Google Chrome (.deb)",
        }
    }

    pub fn from_cli_name(value: &str) -> Option<Self> {
        match value {
            "snap" => Some(Self::ChromiumSnap),
            "flatpak" => Some(Self::ChromiumFlatpak),
            "chrome" => Some(Self::GoogleChromeDeb),
            _ => None,
        }
    }
}
