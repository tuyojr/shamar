use super::enrollment_process::{self, Controller, Event};
use super::profiles;
use crate::ui::window::WindowWidgets;
use gtk::glib;
use gtk::prelude::*;
use gtk4 as gtk;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::mpsc;
use std::time::Duration;
use zeroize::Zeroizing;

pub(super) fn connect_add_profile(
    button: &gtk::Button,
    parent: &gtk::ApplicationWindow,
    widgets: &WindowWidgets,
) {
    let parent = parent.downgrade();
    let main_widgets = main_widgets_clone(widgets);
    button.connect_clicked(move |_| {
        if let Some(parent) = parent.upgrade() {
            show_add_profile(&parent, main_widgets_clone(&main_widgets));
        }
    });
}

fn show_add_profile(parent: &gtk::ApplicationWindow, main_widgets: WindowWidgets) {
    let window = gtk::Window::builder()
        .title("Add a profile")
        .transient_for(parent)
        .modal(true)
        .default_width(410)
        .default_height(570)
        .resizable(false)
        .build();
    let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
    content.set_margin_top(20);
    content.set_margin_bottom(20);
    content.set_margin_start(22);
    content.set_margin_end(22);

    let heading = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let logo = gtk::Image::from_file(super::window::logo_path());
    logo.set_pixel_size(34);
    let title = gtk::Label::new(Some("Add a profile"));
    title.add_css_class("title-2");
    title.set_xalign(0.0);
    heading.append(&logo);
    heading.append(&title);
    let intro = gtk::Label::new(Some(
        "Choose a name and browser, then link your authenticator.",
    ));
    intro.set_xalign(0.0);
    intro.set_wrap(true);

    let profile = ProfileForm::build();
    let scan = ScanForm::build();
    let stack = gtk::Stack::new();
    stack.set_transition_type(gtk::StackTransitionType::Crossfade);
    stack.set_transition_duration(140);
    stack.add_named(&profile.root, Some("details"));
    stack.add_named(&scan.root, Some("scan"));
    stack.set_visible_child_name("details");

    content.append(&heading);
    content.append(&intro);
    content.append(&stack);
    window.set_child(Some(&content));

    let view = Rc::new(EnrollmentWindow {
        window,
        stack,
        profile,
        scan,
        controller: RefCell::new(None),
        closed: Cell::new(false),
        main_widgets,
    });
    view.connect();
    view.keep_alive();
    view.window.present();
    view.profile.name.grab_focus();
}

struct EnrollmentWindow {
    window: gtk::Window,
    stack: gtk::Stack,
    profile: ProfileForm,
    scan: ScanForm,
    controller: RefCell<Option<Controller>>,
    closed: Cell<bool>,
    main_widgets: WindowWidgets,
}

impl EnrollmentWindow {
    fn keep_alive(self: &Rc<Self>) {
        let view = Rc::clone(self);
        glib::timeout_add_local(Duration::from_millis(500), move || {
            if view.closed.get() {
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });
    }

    fn connect(self: &Rc<Self>) {
        self.connect_close();
        self.connect_create();
        self.connect_verify();
        self.connect_open_profile();
        self.scan.cancel.connect_clicked({
            let view = Rc::downgrade(self);
            move |_| {
                if let Some(view) = view.upgrade() {
                    view.window.close();
                }
            }
        });
    }

    fn connect_close(self: &Rc<Self>) {
        self.window.connect_close_request({
            let view = Rc::downgrade(self);
            move |_| {
                let Some(view) = view.upgrade() else {
                    return glib::Propagation::Proceed;
                };
                view.closed.set(true);
                if let Some(controller) = view.controller.borrow().as_ref() {
                    controller.cancel();
                }
                glib::Propagation::Proceed
            }
        });
    }

    fn connect_create(self: &Rc<Self>) {
        self.profile.create.connect_clicked({
            let view = Rc::downgrade(self);
            move |_| {
                if let Some(view) = view.upgrade() {
                    view.begin_setup();
                }
            }
        });
    }

    fn begin_setup(self: &Rc<Self>) {
        let profile_name = self.profile.name.text().trim().to_owned();
        let profile_id = self.profile.id.text().trim().to_owned();
        let Some(browser) = self.profile.browser.active_id() else {
            self.profile.status.set_text("Choose a browser.");
            return;
        };
        if !shamar::valid_profile_name(&profile_name) {
            self.profile
                .status
                .set_text("Enter a profile name under 80 characters.");
            return;
        }
        if !shamar::valid_id(&profile_id) {
            self.profile
                .status
                .set_text("Use a short ID with lowercase letters, numbers, and hyphens.");
            return;
        }

        self.profile.set_sensitive(false);
        self.profile
            .status
            .set_text("Waiting for administrator approval…");
        self.scan.reset();
        self.scan.status.set_text("Preparing your scan code…");
        self.scan.spinner.start();
        self.stack.set_visible_child_name("scan");

        let (events_tx, events_rx) = mpsc::channel();
        *self.controller.borrow_mut() = Some(enrollment_process::start(
            profile_id.clone(),
            profile_name.clone(),
            browser.to_string(),
            self.profile.adopt_saved_data.is_active(),
            events_tx,
        ));
        self.watch_setup(events_rx);
    }

    fn watch_setup(self: &Rc<Self>, events: mpsc::Receiver<Event>) {
        let view = Rc::clone(self);
        glib::timeout_add_local(Duration::from_millis(100), move || {
            if view.closed.get() {
                return glib::ControlFlow::Break;
            }
            loop {
                match events.try_recv() {
                    Ok(event) => match view.handle_event(event) {
                        glib::ControlFlow::Continue => {}
                        flow => return flow,
                    },
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        view.finish_error("Profile setup stopped. Try again.");
                        return glib::ControlFlow::Break;
                    }
                }
            }
            glib::ControlFlow::Continue
        });
    }

    fn handle_event(&self, event: Event) -> glib::ControlFlow {
        match event {
            Event::Ready(qr) => {
                self.scan.spinner.stop();
                self.scan
                    .status
                    .set_text("Scan this code with Google or Microsoft Authenticator.");
                self.scan.qr_slot.append(&qr.widget());
                self.scan.code.set_sensitive(true);
                self.scan.verify.set_sensitive(true);
                self.scan.cancel.set_sensitive(true);
                glib::ControlFlow::Continue
            }
            Event::Rejected => {
                self.scan.code.set_text("");
                self.scan.code.set_sensitive(true);
                self.scan.verify.set_sensitive(true);
                self.scan.cancel.set_sensitive(true);
                self.scan
                    .status
                    .set_text("That code did not match. Check your phone’s time and try again.");
                glib::ControlFlow::Continue
            }
            Event::Finished(Ok(result)) => {
                self.scan.spinner.stop();
                self.controller.borrow_mut().take();
                self.scan.show_recovery_codes(&result.recovery_codes);
                self.scan
                    .status
                    .set_text("Authenticator linked. Save these one-time recovery codes.");
                glib::ControlFlow::Break
            }
            Event::Finished(Err(message)) => {
                self.finish_error(&message);
                glib::ControlFlow::Break
            }
        }
    }

    fn finish_error(&self, message: &str) {
        self.scan.spinner.stop();
        self.controller.borrow_mut().take();
        if message.contains(shamar::LEGACY_OWNER_CONFIRMATION_PREFIX) {
            self.profile.adopt_saved_data.set_visible(true);
            self.profile.status.set_text(
                "This data was saved before Shamar recorded its owner. Confirm it belongs to this account before reusing it.",
            );
        } else {
            self.profile.adopt_saved_data.set_visible(false);
            self.profile.adopt_saved_data.set_active(false);
            self.profile.status.set_text(message);
        }
        self.scan.status.set_text(message);
        self.profile.set_sensitive(true);
        self.stack.set_visible_child_name("details");
    }

    fn connect_verify(self: &Rc<Self>) {
        self.scan.verify.connect_clicked({
            let view = Rc::downgrade(self);
            move |_| {
                if let Some(view) = view.upgrade() {
                    view.submit_code();
                }
            }
        });
    }

    fn connect_open_profile(self: &Rc<Self>) {
        self.scan.open_profile.connect_clicked({
            let view = Rc::downgrade(self);
            move |_| {
                let Some(view) = view.upgrade() else {
                    return;
                };
                let profile_id = view.profile.id.text().to_string();
                view.window.close();
                view.main_widgets.code.set_text("");
                let message = match profiles::refresh_picker(
                    &view.main_widgets.profile_picker,
                    &profile_id,
                ) {
                    Ok(true) => "Profile added. Enter a new authenticator code to open it.".to_owned(),
                    Ok(false) => "Profile added, but unavailable to this account. Sign out and back in if it was just added to shamar; otherwise ask an administrator to check the profile owner.".to_owned(),
                    Err(message) => message,
                };
                view.main_widgets.status.set_text(&message);
                view.main_widgets.code.grab_focus();
            }
        });
    }

    fn submit_code(&self) {
        let value = self.scan.code.text().trim().to_owned();
        if value.len() != 6 || !value.bytes().all(|byte| byte.is_ascii_digit()) {
            self.scan
                .status
                .set_text("Enter the six-digit code from your authenticator app.");
            return;
        }
        let value = Zeroizing::new(value);
        let controller = self.controller.borrow();
        let Some(controller) = controller.as_ref() else {
            self.scan
                .status
                .set_text("Profile setup has stopped. Try again.");
            return;
        };
        match controller.submit(value) {
            Ok(()) => {
                self.scan.code.set_text("");
                self.scan.code.set_sensitive(false);
                self.scan.verify.set_sensitive(false);
                self.scan.cancel.set_sensitive(false);
                self.scan.status.set_text("Checking your code…");
            }
            Err(message) => self.scan.status.set_text(&message),
        }
    }
}

struct ProfileForm {
    root: gtk::Box,
    name: gtk::Entry,
    id: gtk::Entry,
    browser: gtk::ComboBoxText,
    adopt_saved_data: gtk::CheckButton,
    create: gtk::Button,
    status: gtk::Label,
}

impl ProfileForm {
    fn build() -> Self {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 10);
        root.set_margin_top(10);
        let name = gtk::Entry::new();
        name.set_placeholder_text(Some("Work"));
        name.set_max_length(80);
        let id = gtk::Entry::new();
        id.set_placeholder_text(Some("work"));
        id.set_max_length(24);
        name.connect_changed({
            let id = id.clone();
            move |entry| id.set_text(&profile_id_from_name(&entry.text()))
        });
        let browser = gtk::ComboBoxText::new();
        browser.append(Some("snap"), "Chromium (Snap)");
        browser.append(Some("flatpak"), "Chromium (Flatpak; all accounts)");
        browser.append(Some("chrome"), "Google Chrome");
        browser.set_active_id(Some("snap"));
        let adopt_saved_data = gtk::CheckButton::with_label(
            "I am an administrator and confirm this data belongs to this account",
        );
        adopt_saved_data.set_visible(false);
        let status = wrapped_label("");
        let create = gtk::Button::with_label("Continue to scan code");
        create.add_css_class("suggested-action");
        root.append(&field("Profile name"));
        root.append(&name);
        root.append(&field("Short ID"));
        root.append(&id);
        root.append(&field("Browser"));
        root.append(&browser);
        root.append(&adopt_saved_data);
        root.append(&status);
        root.append(&create);
        Self {
            root,
            name,
            id,
            browser,
            adopt_saved_data,
            create,
            status,
        }
    }

    fn set_sensitive(&self, enabled: bool) {
        self.name.set_sensitive(enabled);
        self.id.set_sensitive(enabled);
        self.browser.set_sensitive(enabled);
        self.adopt_saved_data.set_sensitive(enabled);
        self.create.set_sensitive(enabled);
    }
}

struct ScanForm {
    root: gtk::Box,
    qr_slot: gtk::Box,
    code: gtk::Entry,
    verify: gtk::Button,
    recovery_codes: gtk::TextView,
    open_profile: gtk::Button,
    cancel: gtk::Button,
    status: gtk::Label,
    spinner: gtk::Spinner,
}

impl ScanForm {
    fn build() -> Self {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 10);
        root.set_margin_top(10);
        let status = wrapped_label("Preparing your scan code…");
        let spinner = gtk::Spinner::new();
        spinner.set_halign(gtk::Align::Center);
        let qr_slot = gtk::Box::new(gtk::Orientation::Vertical, 0);
        qr_slot.set_halign(gtk::Align::Center);
        let code = gtk::Entry::new();
        code.set_input_purpose(gtk::InputPurpose::Digits);
        code.set_max_length(6);
        code.set_placeholder_text(Some("6-digit code"));
        code.set_sensitive(false);
        let verify = gtk::Button::with_label("Verify authenticator");
        verify.add_css_class("suggested-action");
        verify.set_sensitive(false);
        let recovery_codes = gtk::TextView::new();
        recovery_codes.set_monospace(true);
        recovery_codes.set_editable(false);
        recovery_codes.set_cursor_visible(false);
        recovery_codes.set_wrap_mode(gtk::WrapMode::WordChar);
        recovery_codes.set_size_request(-1, 130);
        recovery_codes.set_visible(false);
        let open_profile = gtk::Button::with_label("Finish setup");
        open_profile.add_css_class("suggested-action");
        open_profile.set_visible(false);
        let cancel = gtk::Button::with_label("Cancel");
        root.append(&status);
        root.append(&spinner);
        root.append(&qr_slot);
        root.append(&field("Authenticator code"));
        root.append(&code);
        root.append(&verify);
        root.append(&recovery_codes);
        root.append(&open_profile);
        root.append(&cancel);
        Self {
            root,
            qr_slot,
            code,
            verify,
            recovery_codes,
            open_profile,
            cancel,
            status,
            spinner,
        }
    }

    fn reset(&self) {
        if let Some(child) = self.qr_slot.first_child() {
            self.qr_slot.remove(&child);
        }
        self.code.set_text("");
        self.code.set_sensitive(false);
        self.code.set_visible(true);
        self.verify.set_sensitive(false);
        self.verify.set_visible(true);
        self.cancel.set_sensitive(true);
        self.recovery_codes.buffer().set_text("");
        self.recovery_codes.set_visible(false);
        self.open_profile.set_visible(false);
    }

    fn show_recovery_codes(&self, codes: &[String]) {
        if codes.is_empty() {
            self.recovery_codes.buffer().set_text(
                "Recovery codes were not returned. Keep access to your authenticator app.",
            );
        } else {
            self.recovery_codes.buffer().set_text(&codes.join("\n"));
        }
        if let Some(child) = self.qr_slot.first_child() {
            self.qr_slot.remove(&child);
        }
        self.code.set_visible(false);
        self.verify.set_visible(false);
        self.recovery_codes.set_visible(true);
        self.open_profile.set_visible(true);
    }
}

fn field(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    label.add_css_class("heading");
    label
}

fn wrapped_label(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    label.set_wrap(true);
    label
}

fn profile_id_from_name(name: &str) -> String {
    let mut id = String::new();
    for byte in name.trim().bytes() {
        if byte.is_ascii_alphanumeric() {
            if id.len() < 24 {
                id.push(char::from(byte.to_ascii_lowercase()));
            }
        } else if !id.is_empty() && !id.ends_with('-') && id.len() < 24 {
            id.push('-');
        }
    }
    while id.ends_with('-') {
        id.pop();
    }
    if id.is_empty() {
        return "profile".to_owned();
    }
    if !id.as_bytes()[0].is_ascii_lowercase() {
        id.insert_str(0, "profile-");
    }
    id.truncate(24);
    id
}

fn main_widgets_clone(widgets: &WindowWidgets) -> WindowWidgets {
    WindowWidgets {
        profile_picker: widgets.profile_picker.clone(),
        code: widgets.code.clone(),
        status: widgets.status.clone(),
        lock_button: widgets.lock_button.clone(),
        active_profiles: Rc::clone(&widgets.active_profiles),
    }
}

#[cfg(test)]
#[path = "../../tests/unit/enrollment.rs"]
mod tests;
