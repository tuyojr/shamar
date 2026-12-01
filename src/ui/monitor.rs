use super::window::WindowWidgets;
use gtk::glib;
use gtk::prelude::*;
use gtk4 as gtk;
use shamar::{Request, send_request};

pub(super) fn start(widgets: &WindowWidgets) {
    let active_profiles = widgets.active_profiles.clone();
    let status = widgets.status.clone();
    let lock_button = widgets.lock_button.clone();
    let profile_picker = widgets.profile_picker.clone();
    glib::timeout_add_seconds_local(2, move || {
        let profile_ids = active_profiles.borrow().iter().cloned().collect::<Vec<_>>();
        if profile_ids.is_empty() {
            return glib::ControlFlow::Continue;
        }

        let idle_ms = match gnome_idle_ms() {
            Some(value) => value,
            None => {
                for profile_id in &profile_ids {
                    let _ = send_request(&Request::Lock {
                        profile_id: profile_id.clone(),
                    });
                }
                active_profiles.borrow_mut().clear();
                lock_button.set_sensitive(false);
                status.set_text("The idle check stopped. Shamar locked the profile.");
                return glib::ControlFlow::Continue;
            }
        };

        for profile_id in profile_ids {
            match send_request(&Request::Heartbeat {
                profile_id: profile_id.clone(),
                idle_ms,
            }) {
                Ok(reply) if reply.ok && !reply.locked => {}
                Ok(reply) => {
                    active_profiles.borrow_mut().remove(&profile_id);
                    status.set_text(&reply.message);
                    let _ = super::profiles::refresh_picker(&profile_picker, &profile_id);
                }
                Err(_) => {
                    active_profiles.borrow_mut().remove(&profile_id);
                    status.set_text(
                        "Shamar could not confirm the profile is locked. Check the service before using it.",
                    );
                    let _ = super::profiles::refresh_picker(&profile_picker, &profile_id);
                }
            }
        }
        lock_button.set_sensitive(!active_profiles.borrow().is_empty());
        glib::ControlFlow::Continue
    });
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
    value.get::<(u64,)>().map(|tuple| tuple.0)
}
