mod auth;
mod launch;
mod request;
mod server;
mod session;
mod system;

use shamar::linux::PeerCredentials;

type Peer = PeerCredentials;
const CHROMIUM_PATH: &str = "/snap/bin/chromium";
const SETPRIV_PATH: &str = "/usr/bin/setpriv";

pub(super) fn run() {
    let result = match std::env::args().nth(1).as_deref() {
        Some("--service") => server::run_service(),
        Some("--lock-all") => system::lock_all_profiles(),
        _ => Err("Use --service or --lock-all.".to_owned()),
    };
    if let Err(message) = result {
        eprintln!("shamar-service: {message}");
        std::process::exit(1);
    }
}

#[cfg(test)]
#[path = "../../../tests/unit/service.rs"]
mod tests;
