mod actions;
mod enrollment;
mod enrollment_process;
mod monitor;
mod profiles;
mod qr_code;
mod window;

use gtk::Application;
use gtk4 as gtk;

pub(super) fn build_window(app: &Application) {
    window::build(app);
}
