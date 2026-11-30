#![forbid(unsafe_code)]

use gtk4 as gtk;
use gtk::glib;
use gtk::prelude::*;
use shamar::{send_request, ProfileSummary, Request, SessionInfo};
use std::cell::RefCell;
use std::rc::Rc;
use zeroize::{Zeroize, Zeroizing};

fn main() -> glib::ExitCode {
    let app = gtk::Application::builder()
        .application_id("org.shamar.shamar")
        .build();

    app.connect_activate(build_window);
    app.run()
}

fn build_window(app: &gtk::Application) {
    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title("Shamar")
        .default_width(390)
        .default_height(310)
        .resizable(false)
        .build();

    let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
    content.set_margin_top(22);
    content.set_margin_bottom(22);
    content.set_margin_start(22);
    content.set_margin_end(22);

    let title = gtk::Label::new(Some("Open a protected Chromium profile"));
    title.add_css_class("title-2");
    title.set_xalign(0.0);

    let profile_picker = gtk::ComboBoxText::new();
    let mut initial_message = None;
    let profiles = match send_request(&Request::List) {
        Ok(reply) if reply.ok => reply.profiles,
        Ok(reply) => {
            initial_message = Some(reply.message);
            Vec::new()
        }
        Err(message) => {
            initial_message = Some(message);
            Vec::new()
        }
    };
    fill_profile_picker(&profile_picker, &profiles);

    let code = gtk::Entry::new();
    code.set_visibility(false);
    code.set_input_purpose(gtk::InputPurpose::Digits);
    code.set_max_length(16);
    code.set_placeholder_text(Some("Authenticator code"));
    code.set_activates_default(true);

    let open_button = gtk::Button::with_label("Open profile");
    open_button.add_css_class("suggested-action");
    window.set_default_widget(Some(&open_button));

    let lock_button = gtk::Button::with_label("Lock now");
    lock_button.set_sensitive(false);

    let status = gtk::Label::new(Some("Enter the code for this profile."));
    if let Some(message) = initial_message {
        status.set_text(&message);
    } else if profiles.is_empty() {
        status.set_text("No profiles yet. Ask an administrator to add one.");
    }
    status.set_xalign(0.0);
    status.set_wrap(true);
    status.set_selectable(true);

    let active_profile = Rc::new(RefCell::new(None::<String>));

    {
        let profile_picker = profile_picker.clone();
        let code = code.clone();
        let status = status.clone();
        let lock_button = lock_button.clone();
        let active_profile = active_profile.clone();
        open_button.connect_clicked(move |_| {
            let Some(profile_id) = profile_picker.active_id() else {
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

    {
        let active_profile = active_profile.clone();
        let status = status.clone();
        let lock_button = lock_button.clone();
        lock_button.connect_clicked(move |_| {
            let Some(profile_id) = active_profile.borrow().clone() else {
                status.set_text("No profile is open.");
                return;
            };
            let reply = send_request(&Request::Lock { profile_id });
            match reply {
                Ok(reply) if reply.ok => {
                    active_profile.replace(None);
                    lock_button.set_sensitive(false);
                    status.set_text("Profile locked. Enter a new code to open it again.");
                }
                Ok(reply) => status.set_text(&reply.message),
                Err(message) => status.set_text(&message),
            }
        });
    }

    {
        let active_profile = active_profile.clone();
        let status = status.clone();
        let lock_button = lock_button.clone();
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
                    active_profile.replace(None);
                    lock_button.set_sensitive(false);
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
                    active_profile.replace(None);
                    lock_button.set_sensitive(false);
                    status.set_text("Profile locked. Enter a new code to open it again.");
                }
                Err(_) => {
                    active_profile.replace(None);
                    lock_button.set_sensitive(false);
                    status.set_text("Shamar could not check the session. The profile was locked.");
                }
            }
            glib::ControlFlow::Continue
        });
    }

    content.append(&title);
    content.append(&profile_picker);
    content.append(&code);
    content.append(&open_button);
    content.append(&lock_button);
    content.append(&status);
    window.set_child(Some(&content));
    window.present();
}

fn fill_profile_picker(picker: &gtk::ComboBoxText, profiles: &[ProfileSummary]) {
    for profile in profiles {
        picker.append(Some(&profile.id), &profile.name);
    }
    if !profiles.is_empty() {
        picker.set_active(Some(0));
    }
}

fn gnome_idle_ms() -> Option<u64> {
    let connection = gtk::gio::bus_get_sync(
        gtk::gio::BusType::Session,
        None::<&gtk::gio::Cancellable>,
    )
    .ok()?;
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
