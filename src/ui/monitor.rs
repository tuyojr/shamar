use super::window::WindowWidgets;
use gtk::glib;
use gtk::prelude::*;
use gtk4 as gtk;
use shamar::{Request, send_request};

pub(super) fn start(widgets: &WindowWidgets) {
    let active_profile = widgets.active_profile.clone();
    let status = widgets.status.clone();
    let lock_button = widgets.lock_button.clone();
    glib::timeout_add_seconds_local(2, move || {
        let Some(profile_id) = active_profile.borrow().clone() else {
            return glib::ControlFlow::Continue;
        };

        let idle_ms = match gnome_idle_ms() {
            Some(value) => value,
            None => {
                let _ = send_request(&Request::Lock {
                    profile_id: profile_id.clone(),
                });
                clear_active_profile(&active_profile, &lock_button);
                status.set_text("The idle check stopped. Shamar locked the profile.");
                return glib::ControlFlow::Continue;
            }
        };

        match send_request(&Request::Heartbeat {
            profile_id: profile_id.clone(),
            idle_ms,
        }) {
            Ok(reply) if reply.ok && !reply.locked => {}
            Ok(_) => {
                clear_active_profile(&active_profile, &lock_button);
                status.set_text("Profile locked. Enter a new code to open it again.");
            }
            Err(_) => {
                clear_active_profile(&active_profile, &lock_button);
                status.set_text("Shamar could not check the session. The profile was locked.");
            }
        }
        glib::ControlFlow::Continue
    });
}

fn clear_active_profile(
    active_profile: &std::cell::RefCell<Option<String>>,
    lock_button: &gtk::Button,
) {
    active_profile.replace(None);
    lock_button.set_sensitive(false);
}

fn gnome_idle_ms() -> Option<u64> {
    let connection =
        gtk::gio::bus_get_sync(gtk::gio::BusType::Session, None::<&gtk::gio::Cancellable>).ok()?;
    let value = connection
        .call_sync(
            Some("org.gnome.Mutter.IdleMonitor"),
            "/org/gnome/Mutter/IdleMonitor/Core",
            "org.gnome.Mutter.IdleMonitor",
            "GetIdletime",
            None,
            None,
            gtk::gio::DBusCallFlags::NONE,
            1000,
            None::<&gtk::gio::Cancellable>,
        )
        .ok()?;
    value.get::<(u64,)>().ok().map(|tuple| tuple.0)
}
