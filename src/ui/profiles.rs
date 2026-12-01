use gtk::prelude::*;
use gtk4 as gtk;
use shamar::{ProfileSummary, Request, send_request};

pub(super) fn load_picker() -> (gtk::ComboBoxText, Option<String>, bool) {
    let picker = gtk::ComboBoxText::new();
    let (profiles, message) = match send_request(&Request::List) {
        Ok(reply) if reply.ok => (reply.profiles, None),
        Ok(reply) => (Vec::new(), Some(reply.message)),
        Err(message) => (Vec::new(), Some(message)),
    };
    fill_picker(&picker, &profiles);
    let has_profiles = !profiles.is_empty();
    (picker, message, has_profiles)
}

pub(super) fn refresh_picker(picker: &gtk::ComboBoxText, selected: &str) -> Result<bool, String> {
    let reply = send_request(&Request::List)?;
    if !reply.ok {
        return Err(reply.message);
    }
    picker.remove_all();
    let profiles = reply.profiles;
    fill_picker(picker, &profiles);
    Ok(picker.set_active_id(Some(selected)))
}

fn fill_picker(picker: &gtk::ComboBoxText, profiles: &[ProfileSummary]) {
    for profile in profiles {
        picker.append(Some(&profile.id), &profile.name);
    }
    if !profiles.is_empty() {
        picker.set_active(Some(0));
    }
}
