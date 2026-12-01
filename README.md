# Shamar

Shamar asks for an authenticator code before opening a protected Chromium or Google Chrome profile. It runs on Ubuntu with GNOME and Wayland and uses Linux accounts and PAM.

When the browser closes, Shamar locks the profile files under a separate Linux account. If that account cannot be used, Shamar tries to lock the files to root and marks the profile unavailable. After five minutes without keyboard or mouse activity, it closes the browser and locks the files again. Unsaved text in browser pages can be lost.

## Install the release package

Shamar releases an `amd64` Debian package for Ubuntu 26.04. Download the latest `.deb` from this repository's Releases page.

Install at least one supported browser first if it is not already installed. Shamar supports the Chromium snap, Flatpak Chromium, and Google Chrome installed from its Debian package. Flatpak Chromium uses the app ID `org.chromium.Chromium`.

Install Flatpak Chromium for all accounts so Shamar's protected Linux account can use it:

```sh
sudo flatpak install --system flathub org.chromium.Chromium
```

Google Chrome's official Linux download is available from [Google](https://support.google.com/chrome/answer/95346). Flatpak Chromium is available from [Flathub](https://flathub.org/apps/org.chromium.Chromium).

Then install the downloaded file and add your desktop account to the Shamar group:

```sh
sudo apt install ./shamar_1.2.2+*_amd64.deb
sudo usermod -aG shamar "$USER"
```

If apt prints an `_apt` unsandboxed notice because the package is in your private Downloads folder, move the `.deb` to `/tmp` and install it from there. If apt prints `/usr/bin/apt_hook_ubuntu_virt: not found`, that message comes from a broken APT hook on the computer, not from Shamar.

Sign out and back in, then create Shamar's folders:

```sh
sudo shamar-admin init
```

The package starts the background service. It installs a separate PAM file at `/etc/pam.d/shamar` and leaves Ubuntu's shared login settings alone.

## Build from source

Install the build packages:

```sh
sudo apt install build-essential libgtk-4-dev libpam0g-dev libpam-google-authenticator pkexec pkg-config
```

With Rust and Cargo installed, run:

```sh
cargo build --release
sudo make install
```

The source installer adds the account that ran `sudo` to the Shamar group. Sign out and back in before opening Shamar.

## Add a profile

For a guided setup, open Shamar from the app list and choose **Add profile**. Enter a name, choose the browser, scan the QR code with Google or Microsoft Authenticator, and enter a six-digit code to confirm the authenticator. Shamar then shows the one-time recovery codes. To open the profile, return to the main window and enter a new code.

You can also add a profile from the terminal. Run this from the desktop account that will use the profile. Use a short ID made of lowercase letters, numbers, and hyphens:

```sh
sudo shamar-admin add work "Work"
```

If more than one supported browser is installed, choose which one to use for this profile:

```sh
sudo shamar-admin add work "Work" --browser flatpak
```

Use `--browser snap` for Chromium snap or `--browser chrome` for Google Chrome. Shamar stores the choice with the profile and always opens it with that browser.

Scan the QR code with Google Authenticator, Microsoft Authenticator, or another app that supports time-based codes. Keep the printed recovery codes somewhere away from this computer. Each profile has its own authenticator setup, and each recovery code works once.

Open Shamar from the app list, choose the profile, and enter a fresh code. The code used to confirm setup cannot be used to open the profile.

## Remove a profile

An administrator can remove a profile's authenticator and Linux account while keeping its browser data locked on disk:

```sh
sudo shamar-admin remove work
```

To set it up again, add the same ID from the same Linux account. Shamar reuses its saved browser data and creates a new authenticator. It checks both the account UID and name. Data removed by Shamar 1.2.0 or earlier has no owner record. In the GUI, an administrator can choose to reuse it after checking who it belongs to. From the terminal, use `--adopt-saved-data` only after making that check. The command refuses to remove a profile while that protected profile is open; other browser windows can stay open.

## Import an existing Chromium profile

Close all Chromium and Chrome windows first. Shamar copies the source and leaves it in place. Common profile folders are `~/snap/chromium/common/chromium` for the Snap, `~/.var/app/org.chromium.Chromium/config/chromium` for Flatpak, and `~/.config/google-chrome` for Google Chrome.

For example, to copy the `Default` profile from the Google Chrome folder:

```sh
sudo shamar-admin import work /home/your-name/.config/google-chrome Default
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

APT may offer to remove `libpam-google-authenticator` afterward if no other package uses it. Run `sudo apt autoremove` only if you want APT to remove those unused dependencies too.

Shamar leaves its profile data in place. Snap profile data stays under `/var/snap/chromium/common/shamar`; Flatpak Chromium and Google Chrome profile data stays under `/var/lib/shamar/profiles`. Settings and authenticator secrets stay under `/etc/shamar`. Back up anything you want to keep before deleting them. Use `sudo shamar-admin list` to find profile IDs, then `sudo shamar-admin remove <id>` to remove each profile. Remove the `shamar` group only after removing all its members. If no account still uses it, remove the group with `sudo groupdel shamar`.

The screenshots show the authenticator setup key. Treat that key as exposed and replace it before using that profile.

## License

Shamar uses the [MIT License](LICENSE). You may use, change, combine, and sell it; keep the license and copyright notice with copies or substantial portions.

## Limits

- Shamar supports Ubuntu GNOME on Wayland and the Chromium snap, Flatpak Chromium, and Google Chrome `.deb` package.
- A local administrator can change the setup or read profile files.
- Shamar changes ownership and permissions to protect profile files. It cannot revoke access through file handles a process opened before the profile was locked.
- Shamar leaves hard-linked files unchanged and locks the profile folders to root. It disables only that profile; other profiles stay available. An administrator must remove the extra link and restart Shamar before reopening it. Shamar will not change data outside the profile.
- Linux treats a UID as the account's security identity. If an account is deleted and recreated with both the same UID and name, Shamar cannot tell that it is a different account.
- The idle timer is meant to lock a profile when you step away. A program already running as your desktop account can keep sending activity messages, so this does not protect against malware running as that account.
- Snap and Flatpak can manage browser processes outside Shamar's process group; shutdown behavior needs confirmation on a real Ubuntu desktop. Idle time during system suspend also needs real-machine verification.
- If a profile can only be locked to root, Shamar marks it unavailable and continues serving other profiles. The app shows “unavailable”; restart Shamar to retry the profile account. If neither owner change works, Shamar refuses to start or stops after the browser closes. Check the service log, repair the profile path and permissions, then run `sudo systemctl restart shamar.service`.
- If the computer's storage refuses both owner changes, Shamar cannot guarantee that profile is protected. Fix the storage or permissions problem before using that profile again.
- Shamar keeps each profile's top folder inaccessible while it prepares the files for opening. It exposes the folder only after the full tree is ready. A desktop process that already holds an open file handle can keep using that handle after Shamar changes ownership.
- Only add trusted accounts to the `shamar` group. Idle connections no longer use request workers. Shamar keeps at most 16 partially received requests, with one connection per account; group members could still fill that bounded queue.
- Closing Chromium after idle time may discard unsaved page text.
