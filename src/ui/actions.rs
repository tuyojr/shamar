use super::window::WindowWidgets;
use gtk::prelude::*;
use gtk4 as gtk;
use shamar::{Request, SessionInfo, send_request};
use zeroize::{Zeroize, Zeroizing};

pub(super) fn connect_open(button: &gtk::Button, widgets: &WindowWidgets) {
    let picker = widgets.profile_picker.clone();
    let code = widgets.code.clone();
    let status = widgets.status.clone();
    let lock_button = widgets.lock_button.clone();
    let active_profile = widgets.active_profile.clone();
    button.connect_clicked(move |_| {
        let Some(profile_id) = picker.active_id() else {
            status.set_text("Choose a profile first.");
            return;
        };
        let entered = Zeroizing::new(code.text().to_string());
        code.set_text("");
        if entered.trim().is_empty() {
            status.set_text("Enter an authenticator code.");
            return;
        }

        let session = match SessionInfo::from_environment() {
            Ok(session) => session,
            Err(message) => {
                status.set_text(&message);
                return;
            }
        };
        let mut request = Request::Unlock {
            profile_id: profile_id.to_string(),
            code: entered.to_string(),
            session,
        };
        let reply = send_request(&request);
        if let Request::Unlock { code, .. } = &mut request {
            code.zeroize();
        }

        match reply {
            Ok(reply) if reply.ok => {
                active_profile.replace(Some(profile_id.to_string()));
                lock_button.set_sensitive(true);
                status.set_text("Profile open. It closes after five minutes without activity.");
            }
            Ok(reply) => status.set_text(&reply.message),
            Err(message) => status.set_text(&message),
        }
    });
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
