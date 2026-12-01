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
        active_profile: widgets.active_profile.clone(),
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
        unlock_profile(&profile_id, entered, &widgets);
    });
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
            widgets.active_profile.replace(Some(profile_id.to_owned()));
            widgets.lock_button.set_sensitive(true);
            widgets
                .status
                .set_text("Profile open. It closes after five minutes without activity.");
        }
        Ok(reply) => widgets.status.set_text(&reply.message),
        Err(message) => widgets.status.set_text(&message),
    }
}

pub(super) fn connect_lock(button: &gtk::Button, widgets: &WindowWidgets) {
    let active_profile = widgets.active_profile.clone();
    let status = widgets.status.clone();
    let lock_button = button.clone();
    button.connect_clicked(move |_| {
        let Some(profile_id) = active_profile.borrow().clone() else {
            status.set_text("No profile is open.");
            return;
        };
        match send_request(&Request::Lock { profile_id }) {
            Ok(reply) if reply.ok && reply.locked => {
                active_profile.replace(None);
                lock_button.set_sensitive(false);
                status.set_text("Profile locked. Enter a new code to open it again.");
            }
            Ok(reply) if reply.ok => {
                lock_button.set_sensitive(false);
                status.set_text("Profile is closing. Shamar will lock it when Chromium closes.");
            }
            Ok(reply) => status.set_text(&reply.message),
            Err(message) => status.set_text(&message),
        }
    });
}
