mod config;
mod filesystem;
mod import;
mod setup;

pub(super) fn run() {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let result = match args.first().map(String::as_str) {
        Some("init") if args.len() == 1 => setup::init(),
        Some("add") if args.len() == 3 => setup::add_profile(&args[1], &args[2]),
        Some("import") if args.len() == 4 => import::import_profile(&args[1], &args[2], &args[3]),
        Some("list") if args.len() == 1 => config::list_profiles(),
        _ => Err("Usage: shamar-admin init | add <id> <name> | import <id> <user-data-dir> <profile-dir> | list".to_owned()),
    };

    if let Err(message) = result {
        eprintln!("shamar-admin: {message}");
        std::process::exit(1);
    }
}
