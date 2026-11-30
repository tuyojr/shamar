#![forbid(unsafe_code)]

mod ui;

use gtk::prelude::*;
use gtk4 as gtk;

fn main() -> gtk::glib::ExitCode {
    let app = gtk::Application::builder()
        .application_id("org.shamar.shamar")
        .build();

    app.connect_activate(ui::build_window);
    app.run()
}
