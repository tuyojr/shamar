use super::window::WindowWidgets;
use gtk::prelude::*;
use gtk4 as gtk;
use shamar::{Request, SessionInfo, send_request};
use zeroize::{Zeroize, Zeroizing};

pub(super) fn connect_open(button: &gtk::Button, widgets: &WindowWidgets) {
    let widgets = WindowWidgets {
        profile_picker: widgets.profile_picker.clone(),
        code: widgets.code.clone(),
        status: widgets.status.clone(),
        lock_button: widgets.lock_button.clone(),
        active_profiles: widgets.active_profiles.clone(),
    };
    button.connect_clicked(move |_| {
        let Some(profile_id) = widgets.profile_picker.active_id() else {
            widgets.status.set_text("Choose a profile first.");
            return;
        };
        let entered = Zeroizing::new(widgets.code.text().to_string());
        widgets.code.set_text("");
        if entered.trim().is_empty() {
            widgets.status.set_text("Enter an authenticator code.");
            return;
        }
        let normalized = normalize_code(&entered);
        unlock_profile(&profile_id, normalized, &widgets);
    });
}

fn normalize_code(code: &str) -> Zeroizing<String> {
    Zeroizing::new(
        code.chars()
            .filter(|character| !character.is_whitespace())
            .collect(),
    )
}

pub(super) fn unlock_profile(
    profile_id: &str,
    entered: Zeroizing<String>,
    widgets: &WindowWidgets,
) {
    let session = match SessionInfo::from_environment() {
        Ok(session) => session,
        Err(message) => {
            widgets.status.set_text(&message);
            return;
        }
    };
    let mut request = Request::Unlock {
        profile_id: profile_id.to_owned(),
        code: entered.to_string(),
        session,
    };
    let reply = send_request(&request);
    if let Request::Unlock { code, .. } = &mut request {
        code.zeroize();
    }

    match reply {
        Ok(reply) if reply.ok => {
            widgets
                .active_profiles
                .borrow_mut()
                .insert(profile_id.to_owned());
            widgets.lock_button.set_sensitive(true);
            widgets
                .status
                .set_text("Profile open. It closes after five minutes without activity.");
        }
        Ok(reply) => {
            widgets.status.set_text(&reply.message);
            let _ = super::profiles::refresh_picker(&widgets.profile_picker, profile_id);
        }
        Err(message) => widgets.status.set_text(&message),
    }
}

pub(super) fn connect_lock(button: &gtk::Button, widgets: &WindowWidgets) {
    let active_profiles = widgets.active_profiles.clone();
    let status = widgets.status.clone();
    let lock_button = button.clone();
    button.connect_clicked(move |_| {
        let profile_ids = active_profiles.borrow().iter().cloned().collect::<Vec<_>>();
        if profile_ids.is_empty() {
            status.set_text("No profile is open.");
            return;
        }
        let mut remaining = 0;
        for profile_id in profile_ids {
            match send_request(&Request::Lock {
                profile_id: profile_id.clone(),
            }) {
                Ok(reply) if reply.ok && reply.locked => {
                    active_profiles.borrow_mut().remove(&profile_id);
                }
                Ok(reply) if reply.ok => remaining += 1,
                Ok(reply) => status.set_text(&reply.message),
                Err(message) => status.set_text(&message),
            }
        }
        lock_button.set_sensitive(!active_profiles.borrow().is_empty());
        if remaining > 0 {
            status.set_text("Profiles are closing. Shamar will lock them when Chromium closes.");
        } else if active_profiles.borrow().is_empty() {
            status.set_text("Profiles locked. Enter a new code to open them again.");
        }
    });
}

#[cfg(test)]
#[path = "../../tests/unit/actions.rs"]
mod tests;
