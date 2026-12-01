mod browser;
mod config;
mod filesystem;
mod import;
mod setup;

pub(super) fn run() {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let result = match args.first().map(String::as_str) {
        Some("init") if args.len() == 1 => setup::init(),
        Some("add") if args.len() == 3 => setup::add_profile(&args[1], &args[2], None, false),
        Some("add") if args.len() == 4 && args[3] == "--adopt-saved-data" => {
            setup::add_profile(&args[1], &args[2], None, true)
        }
        Some("add") if args.len() == 5 && args[3] == "--browser" => {
            match shamar::Browser::from_cli_name(&args[4]) {
                Some(browser) => setup::add_profile(&args[1], &args[2], Some(browser), false),
                None => Err("Choose snap, flatpak, or chrome for --browser.".to_owned()),
            }
        }
        Some("add")
            if args.len() == 6 && args[3] == "--browser" && args[5] == "--adopt-saved-data" =>
        {
            match shamar::Browser::from_cli_name(&args[4]) {
                Some(browser) => setup::add_profile(&args[1], &args[2], Some(browser), true),
                None => Err("Choose snap, flatpak, or chrome for --browser.".to_owned()),
            }
        }
        Some("import") if args.len() == 4 => import::import_profile(&args[1], &args[2], &args[3]),
        Some("remove") if args.len() == 2 => setup::remove_profile(&args[1]),
        Some("list") if args.len() == 1 => config::list_profiles(),
        _ => Err("Usage: shamar-admin init | add <id> <name> [--browser snap|flatpak|chrome] [--adopt-saved-data] | import <id> <user-data-dir> <profile-dir> | remove <id> | list".to_owned()),
    };

    if let Err(message) = result {
        eprintln!("shamar-admin: {message}");
        std::process::exit(1);
    }
}
