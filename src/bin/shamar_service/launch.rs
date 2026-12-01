use super::auth::authenticate;
use super::session::{ActiveSession, ServiceState, supervise_session, terminate_child_group};
use super::system::{
    CallerDetails, TreeLockOutcome, caller_details, gid_for_name,
    set_tree_owner_with_root_fallback, user_ids,
};
use super::{Peer, SETPRIV_PATH};
use shamar::browser::{FLATPAK_APP_ID, FLATPAK_PATH, GOOGLE_CHROME_PATH, SNAP_CHROMIUM_PATH};
use shamar::{Browser, Profile, Response, SessionInfo};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Instant;
use zeroize::Zeroizing;

struct LaunchContext {
    caller: CallerDetails,
    profile_owner: (u32, u32),
    groups: String,
}

pub(super) fn unlock_reserved(
    profile: &Profile,
    code: Zeroizing<String>,
    session: SessionInfo,
    peer: Peer,
    state: &Arc<ServiceState>,
) -> Response {
    let context = match prepare_profile(profile, code, peer, state) {
        Ok(context) => context,
        Err(message) => return Response::error(message),
    };
    let mut command = chromium_command(profile, peer, &session, &context);
    let child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            return Response::error(restore_after_failure(
                profile,
                context.profile_owner,
                state,
                format!("Chromium could not start: {error}"),
            ));
        }
    };

    match start_session_supervisor(child, profile, peer, context.profile_owner, state) {
        Ok(()) => Response::success("Profile opened."),
        Err(message) => Response::error(message),
    }
}

fn prepare_profile(
    profile: &Profile,
    code: Zeroizing<String>,
    peer: Peer,
    state: &ServiceState,
) -> Result<LaunchContext, String> {
    if profile.desktop_uid != peer.uid {
        return Err("That profile belongs to a different desktop account.".to_owned());
    }
    let caller = caller_details(peer)?;
    let profile_owner = user_ids(&profile.pam_user)?;
    authenticate(&profile.pam_user, code)?;

    if let Err(message) = shamar::profile_fs::set_tree_owner_for_unlock(
        std::path::Path::new(&profile.data_dir),
        peer.uid,
        peer.gid,
    ) {
        return Err(restore_after_failure(
            profile,
            profile_owner,
            state,
            format!("The profile could not be opened: {message}"),
        ));
    }
    let profile_group = match gid_for_name(&profile.pam_user) {
        Ok(gid) => gid,
        Err(message) => {
            return Err(restore_after_failure(
                profile,
                profile_owner,
                state,
                message,
            ));
        }
    };

    Ok(LaunchContext {
        groups: caller_groups(caller.groups.clone(), profile_group),
        caller,
        profile_owner,
    })
}

fn caller_groups(mut groups: Vec<u32>, profile_group: u32) -> String {
    if !groups.contains(&profile_group) {
        groups.push(profile_group);
    }
    groups
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

fn chromium_command(
    profile: &Profile,
    peer: Peer,
    session: &SessionInfo,
    context: &LaunchContext,
) -> Command {
    let mut command = Command::new(SETPRIV_PATH);
    command
        .arg(format!("--reuid={}", peer.uid))
        .arg(format!("--regid={}", peer.gid))
        .arg(format!("--groups={}", context.groups))
        .arg("--")
        .env_clear()
        .env("HOME", context.caller.home.as_str())
        .env("USER", context.caller.name.as_str())
        .env("LOGNAME", context.caller.name.as_str())
        .env("PATH", "/usr/bin:/bin")
        .env("XDG_RUNTIME_DIR", &session.runtime_dir)
        .env("WAYLAND_DISPLAY", &session.wayland_display)
        .env("DBUS_SESSION_BUS_ADDRESS", &session.session_bus)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    append_browser_args(&mut command, profile);
    command.process_group(0);
    command
}

fn append_browser_args(command: &mut Command, profile: &Profile) {
    match profile.browser {
        Browser::ChromiumSnap => {
            command.arg(SNAP_CHROMIUM_PATH);
        }
        Browser::ChromiumFlatpak => {
            command
                .arg(FLATPAK_PATH)
                .arg("run")
                .arg("--system")
                .arg(format!("--filesystem={}", profile.data_dir))
                .arg(FLATPAK_APP_ID);
        }
        Browser::GoogleChromeDeb => {
            command.arg(GOOGLE_CHROME_PATH);
        }
    }
    command
        .arg(format!("--user-data-dir={}", profile.data_dir))
        .arg(format!("--profile-directory={}", profile.profile_dir))
        .arg("--no-first-run")
        .arg("--ozone-platform=wayland");
}

#[cfg(test)]
#[path = "../../../tests/unit/launch.rs"]
mod tests;

fn start_session_supervisor(
    child: Child,
    profile: &Profile,
    peer: Peer,
    profile_owner: (u32, u32),
    state: &Arc<ServiceState>,
) -> Result<(), String> {
    let session = Arc::new(ActiveSession {
        uid: peer.uid,
        last_ping: Mutex::new(Instant::now()),
        idle_ms: AtomicU64::new(0),
        lock_requested: AtomicBool::new(false),
    });
    if let Err(message) = insert_active_session(profile, &session, state) {
        let _ = terminate_child_group(child);
        return Err(restore_after_failure(
            profile,
            profile_owner,
            state,
            message,
        ));
    }

    let profile_for_thread = profile.clone();
    let state_for_thread = Arc::clone(state);
    let session_for_thread = Arc::clone(&session);
    let (sender, receiver) = mpsc::sync_channel::<Child>(0);
    let supervisor = thread::Builder::new()
        .name(format!("shamar-session-{}", profile.id))
        .spawn(move || {
            if let Ok(child) = receiver.recv() {
                supervise_session(
                    child,
                    profile_for_thread,
                    profile_owner,
                    session_for_thread,
                    state_for_thread,
                );
            }
        });

    if let Err(error) = supervisor {
        remove_active_session(&profile.id, state);
        let _ = terminate_child_group(child);
        return Err(restore_after_failure(
            profile,
            profile_owner,
            state,
            format!("Shamar could not watch the profile: {error}"),
        ));
    }
    send_child_to_supervisor(sender, child, profile, profile_owner, state)
}

fn insert_active_session(
    profile: &Profile,
    session: &Arc<ActiveSession>,
    state: &ServiceState,
) -> Result<(), String> {
    let mut active = state
        .active
        .lock()
        .map_err(|_| "Shamar could not track the open profile.".to_owned())?;
    active.insert(profile.id.clone(), Arc::clone(session));
    Ok(())
}

fn send_child_to_supervisor(
    sender: mpsc::SyncSender<Child>,
    child: Child,
    profile: &Profile,
    profile_owner: (u32, u32),
    state: &ServiceState,
) -> Result<(), String> {
    if let Err(error) = sender.send(child) {
        remove_active_session(&profile.id, state);
        let _ = terminate_child_group(error.0);
        return Err(restore_after_failure(
            profile,
            profile_owner,
            state,
            "Shamar could not watch the profile.".to_owned(),
        ));
    }
    Ok(())
}

fn remove_active_session(profile_id: &str, state: &ServiceState) {
    if let Ok(mut active) = state.active.lock() {
        active.remove(profile_id);
    }
}

fn restore_after_failure(
    profile: &Profile,
    owner: (u32, u32),
    state: &ServiceState,
    mut message: String,
) -> String {
    if let Err(error) = restore_profile_owner(profile, owner, state) {
        message.push_str("; ");
        message.push_str(&error);
    }
    message
}

fn restore_profile_owner(
    profile: &Profile,
    owner: (u32, u32),
    state: &ServiceState,
) -> Result<(), String> {
    match set_tree_owner_with_root_fallback(&profile.data_dir, owner.0, owner.1) {
        TreeLockOutcome::ProfileAccount => Ok(()),
        TreeLockOutcome::RootFallback { account_error } => {
            state.mark_profile_unavailable(&profile.id);
            Err(format!(
                "Profile {} at {} was secured to root and disabled after relock failed: {account_error}",
                profile.id, profile.data_dir
            ))
        }
        TreeLockOutcome::HardLinksLocked { account_error } => {
            state.mark_profile_unavailable(&profile.id);
            Err(format!(
                "Profile {} at {} was secured to root and disabled because it contains hard-linked files: {account_error}",
                profile.id, profile.data_dir
            ))
        }
        TreeLockOutcome::Unsecured {
            account_error,
            root_error,
        } => {
            state.mark_profile_unavailable(&profile.id);
            eprintln!(
                "shamar-service security error: profile {} at {} could not be secured after a failed open: profile account error: {account_error}; root fallback error: {root_error}; stopping service",
                profile.id, profile.data_dir
            );
            std::process::exit(1);
        }
    }
}
