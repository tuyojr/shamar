# Shamar

Shamar asks for an authenticator code before opening a protected Chromium profile. It runs on Ubuntu with GNOME and Wayland and uses the Chromium snap, Linux accounts, and PAM.

When Chromium closes, Shamar locks the profile files under a separate Linux account. After five minutes without keyboard or mouse activity, it closes Chromium and locks the files again. Unsaved text in browser pages can be lost.

## Install the release package

Shamar releases an `amd64` Debian package for Ubuntu 26.04. Download the latest `.deb` from this repository's Releases page.

Install Chromium first if it is not already installed:

```sh
sudo snap install chromium
```

Then install the downloaded file and add your desktop account to the Shamar group:

```sh
sudo apt install ./shamar_1.0.0+*_amd64.deb
sudo usermod -aG shamar "$USER"
```

Sign out and back in, then create Shamar's folders:

```sh
sudo shamar-admin init
```

The package starts the background service. It installs a separate PAM file at `/etc/pam.d/shamar` and leaves Ubuntu's shared login settings alone.

## Build from source

Install the build packages and Chromium snap:

```sh
sudo apt install build-essential libgtk-4-dev libpam0g-dev libpam-google-authenticator pkg-config
sudo snap install chromium
```

With Rust and Cargo installed, run:

```sh
cargo build --release
sudo make install
```

The source installer adds the account that ran `sudo` to the Shamar group. Sign out and back in before opening Shamar.

## Add a profile

Run this from the desktop account that will use the profile. Use a short ID made of lowercase letters, numbers, and hyphens:

```sh
sudo shamar-admin add work "Work"
```

Scan the QR code with Google Authenticator, Microsoft Authenticator, or another app that supports time-based codes. Keep the printed recovery codes somewhere away from this computer. Each profile has its own authenticator setup, and each recovery code works once.

Open Shamar from the app list, choose the profile, and enter its code.

## Import an existing Chromium profile

Close all Chromium windows first. Shamar copies the source and leaves it in place. A snap profile is usually under `~/snap/chromium/common/chromium`; a non-snap profile is often under `~/.config/chromium`.

For example, to copy the `Default` profile from the snap folder:

```sh
sudo shamar-admin import work /home/your-name/snap/chromium/common/chromium Default
```

Replace `/home/your-name` with your Linux home folder. Some sites may ask you to sign in again. Saved passwords may not transfer if they depend on another Linux keyring.

Run `sudo shamar-admin list` to see profile IDs and names. If Shamar stops sending activity updates, the service closes Chromium and locks the profile.

## Checks and releases

Pull requests to `main` check Rust formatting, shell scripts, and workflow files, then run Clippy and tests. After a change reaches `main`, GitHub Actions builds an Ubuntu 26.04 `amd64` package, creates a release, and attaches the `.deb` and its SHA-256 file.

To require the checks before merging, protect `main` in GitHub settings, require pull requests, and require the `CI / check` status.

## Uninstall

Remove Shamar and its PAM file:

```sh
sudo apt purge shamar
sudo gpasswd -d "$USER" shamar
```

Sign out and back in for the group change to take effect. Package removal stops and disables `shamar.service`.

Shamar leaves its profile accounts and data in place. Chromium data stays under `/var/snap/chromium/common/shamar`; settings and authenticator secrets stay under `/etc/shamar`. Back up anything you want to keep before deleting them. Shamar 1.0.0 has no profile deletion command, so run `sudo shamar-admin list` before uninstalling if you plan to remove profiles manually. Remove the `shamar` group only after removing all its members. If no account still uses it, remove the group with `sudo groupdel shamar`.

## License

Shamar uses the [MIT License](LICENSE). You may use, change, combine, and sell it; keep the license and copyright notice with copies or substantial portions.

## Limits

- Shamar supports Ubuntu GNOME on Wayland and the Chromium snap.
- A local administrator can change the setup or read profile files.
- Only add trusted accounts to the `shamar` group. Group members can reach the service socket; two slow requests from each of two members can occupy all four workers until the two-second read deadlines expire.
- Closing Chromium after idle time may discard unsaved page text.
