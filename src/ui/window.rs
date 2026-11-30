use super::{actions, monitor, profiles};
use gtk::prelude::*;
use gtk4 as gtk;
use std::cell::RefCell;
use std::rc::Rc;

pub(super) struct WindowWidgets {
    pub(super) profile_picker: gtk::ComboBoxText,
    pub(super) code: gtk::Entry,
    pub(super) status: gtk::Label,
    pub(super) lock_button: gtk::Button,
    pub(super) active_profile: Rc<RefCell<Option<String>>>,
}

pub(super) fn build(app: &gtk::Application) {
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

    let (profile_picker, initial_message, has_profiles) = profiles::load_picker();
    let code = create_code_entry();
    let open_button = gtk::Button::with_label("Open profile");
    open_button.add_css_class("suggested-action");
    window.set_default_widget(Some(&open_button));

    let lock_button = gtk::Button::with_label("Lock now");
    lock_button.set_sensitive(false);
    let status = create_status(initial_message, has_profiles);
    let widgets = WindowWidgets {
        profile_picker,
        code,
        status,
        lock_button,
        active_profile: Rc::new(RefCell::new(None)),
    };

    actions::connect_open(&open_button, &widgets);
    actions::connect_lock(&widgets.lock_button, &widgets);
    monitor::start(&widgets);

    content.append(&title);
    content.append(&widgets.profile_picker);
    content.append(&widgets.code);
    content.append(&open_button);
    content.append(&widgets.lock_button);
    content.append(&widgets.status);
    window.set_child(Some(&content));
    window.present();
}

fn create_code_entry() -> gtk::Entry {
    let entry = gtk::Entry::new();
    entry.set_visibility(false);
    entry.set_input_purpose(gtk::InputPurpose::Digits);
    entry.set_max_length(16);
    entry.set_placeholder_text(Some("Authenticator code"));
    entry.set_activates_default(true);
    entry
}

fn create_status(initial_message: Option<String>, has_profiles: bool) -> gtk::Label {
    let label = gtk::Label::new(Some("Enter the code for this profile."));
    if let Some(message) = initial_message {
        label.set_text(&message);
    } else if !has_profiles {
        label.set_text("No profiles yet. Ask an administrator to add one.");
    }
    label.set_xalign(0.0);
    label.set_wrap(true);
    label.set_selectable(true);
    label
}
