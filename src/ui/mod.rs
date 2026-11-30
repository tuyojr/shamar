mod actions;
mod monitor;
mod profiles;
mod window;

use gtk::Application;
use gtk4 as gtk;

pub(super) fn build_window(app: &Application) {
    window::build(app);
}
