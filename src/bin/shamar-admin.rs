#![forbid(unsafe_code)]

use shamar::{
    read_config, valid_id, valid_profile_directory, Config, Profile, CONFIG_PATH, PROFILE_ROOT,
};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use walkdir::WalkDir;

const SECRET_DIR: &str = "/etc/shamar/secrets";
const ROOT: &str = PROFILE_ROOT;
const SNAP_COMMON: &str = "/var/snap/chromium/common";

fn main() {
    if shamar::linux::effective_uid() != 0 {
        eprintln!("Run shamar-admin with sudo.");
        std::process::exit(1);
    }

    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let result = match args.first().map(String::as_str) {
        Some("init") if args.len() == 1 => init(),
        Some("add") if args.len() == 3 => add_profile(&args[1], &args[2]),
        Some("import") if args.len() == 4 => import_profile(&args[1], &args[2], &args[3]),
        Some("list") if args.len() == 1 => list_profiles(),
        _ => Err(
            "Usage: shamar-admin init | add <id> <name> | import <id> <user-data-dir> <profile-dir> | list"
                .to_owned(),
        ),
    };

    if let Err(message) = result {
        eprintln!("shamar-admin: {message}");
        std::process::exit(1);
    }
}

fn init() -> Result<(), String> {
    if !Path::new("/snap/bin/chromium").exists() {
        return Err("Install the Chromium snap before setting up Shamar.".to_owned());
    }
    if !group_exists("shamar")? {
        run("/usr/sbin/groupadd", &["--system", "shamar"])?;
    }
    std::fs::create_dir_all(SNAP_COMMON).map_err(|error| error.to_string())?;
    for path in ["/var", "/var/snap", "/var/snap/chromium", SNAP_COMMON] {
        let metadata = std::fs::metadata(path).map_err(|error| error.to_string())?;
        if metadata.permissions().mode() & 0o001 == 0 {
            return Err(format!("The desktop account cannot reach {path}."));
        }
    }
    for path in ["/etc/shamar", SECRET_DIR, ROOT] {
        std::fs::create_dir_all(path).map_err(|error| error.to_string())?;
        let mode = if path == ROOT { 0o711 } else { 0o750 };
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
            .map_err(|error| error.to_string())?;
    }
    if !Path::new(CONFIG_PATH).exists() {
        write_config(&Config { profiles: Vec::new() })?;
    }
    println!("Shamar folders are ready.");
    println!("If your account was just added to shamar, sign out and back in.");
    Ok(())
}

fn add_profile(id: &str, name: &str) -> Result<(), String> {
    if !valid_id(id) {
        return Err("Use a short ID with lowercase letters, numbers, and hyphens.".to_owned());
    }
    if name.trim().is_empty() || name.len() > 80 || name.chars().any(char::is_control) {
        return Err("Choose a profile name under 80 characters.".to_owned());
    }
    let mut config = load_or_empty_config()?;
    if config.profiles.iter().any(|profile| profile.id == id) {
        return Err("That profile ID is already in use.".to_owned());
    }
    if config.profiles.len() >= shamar::MAX_PROFILES {
        return Err(format!("Shamar supports up to {} profiles.", shamar::MAX_PROFILES));
    }

    init()?;
    let desktop_uid = desktop_uid()?;
    let profile_root = PathBuf::from(ROOT);

    let pam_user = format!("shamar-{id}");
    if user_exists(&pam_user)? {
        return Err("The Linux account already exists. Ask an administrator to check Shamar.".to_owned());
    }

    let home = profile_root.join(id);
    let data_dir = home.join("data");
    run(
        "/usr/sbin/useradd",
        &[
            "--system",
            "--user-group",
            "--home-dir",
            home.to_str().ok_or("Invalid profile folder.")?,
            "--no-create-home",
            "--shell",
            "/usr/sbin/nologin",
            &pam_user,
        ],
    )?;
    std::fs::create_dir_all(&data_dir).map_err(|error| error.to_string())?;
    set_owner_recursive(&home, &pam_user)?;
    std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o711))
        .map_err(|error| error.to_string())?;
    set_private_tree(&data_dir)?;

    let secret_path = format!("{SECRET_DIR}/{pam_user}.google_authenticator");
    generate_authenticator(&secret_path, name)?;
    // PAM must update this file after a code is used, including recovery codes.
    std::fs::set_permissions(&secret_path, std::fs::Permissions::from_mode(0o600))
        .map_err(|error| error.to_string())?;

    config.profiles.push(Profile {
        id: id.to_owned(),
        name: name.trim().to_owned(),
        pam_user,
        desktop_uid,
        data_dir: data_dir
            .to_str()
            .ok_or("Invalid profile folder.")?
            .to_owned(),
        profile_dir: "Default".to_owned(),
    });
    write_config(&config)?;
    println!("Profile added. Scan the Shamar QR code with your authenticator app.");
    println!("Keep the one-time recovery codes somewhere away from this computer.");
    Ok(())
}

fn import_profile(id: &str, source: &str, profile_dir: &str) -> Result<(), String> {
    if !valid_id(id) || !valid_profile_directory(profile_dir) {
        return Err("The profile ID or Chromium profile name is not valid.".to_owned());
    }
    ensure_chromium_closed()?;

    let mut config = read_config()?;
    let profile = config
        .profiles
        .iter_mut()
        .find(|profile| profile.id == id)
        .ok_or_else(|| "That Shamar profile does not exist.".to_owned())?;

    let source_root = Path::new(source)
        .canonicalize()
        .map_err(|error| format!("Could not open the source profile: {error}"))?;
    if !source_root.is_dir() || !source_root.starts_with("/home") {
        return Err("Choose a Chromium data folder under /home.".to_owned());
    }
    let source_profile_candidate = source_root.join(profile_dir);
    let source_metadata = std::fs::symlink_metadata(&source_profile_candidate)
        .map_err(|_| "That Chromium profile folder was not found.".to_owned())?;
    if !source_metadata.is_dir() || source_metadata.file_type().is_symlink() {
        return Err("That Chromium profile folder was not found.".to_owned());
    }
    let source_profile = source_profile_candidate
        .canonicalize()
        .map_err(|error| error.to_string())?;
    if !source_profile.starts_with(&source_root) {
        return Err("That Chromium profile folder points outside the data folder.".to_owned());
    }
    let state_file = source_root.join("Local State");
    if !state_file.is_file() {
        return Err("The selected folder does not look like Chromium data.".to_owned());
    }

    let destination = Path::new(&profile.data_dir);
    if std::fs::read_dir(destination)
        .map_err(|error| error.to_string())?
        .next()
        .is_some()
    {
        return Err("The protected profile already has data.".to_owned());
    }

    let staging = destination.with_file_name("data.importing");
    if staging.exists() {
        return Err("An earlier import needs administrator attention before retrying.".to_owned());
    }
    std::fs::create_dir(&staging).map_err(|error| error.to_string())?;
    let copy_result = (|| {
        copy_regular_file(&state_file, &staging.join("Local State"))?;
        copy_profile_tree(&source_profile, &staging.join(profile_dir))?;
        set_owner_recursive(&staging, &profile.pam_user)?;
        set_private_tree(&staging)
    })();
    if let Err(error) = copy_result {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(error);
    }
    if let Err(error) = std::fs::remove_dir(destination) {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(error.to_string());
    }
    if let Err(error) = std::fs::rename(&staging, destination) {
        let _ = std::fs::create_dir(destination);
        let _ = set_owner_recursive(destination, &profile.pam_user);
        let _ = set_private_tree(destination);
        let _ = std::fs::remove_dir_all(&staging);
        return Err(error.to_string());
    }
    profile.profile_dir = profile_dir.to_owned();
    write_config(&config)?;

    println!("The profile was copied. The original folder was left in place.");
    println!("Saved sign-ins may need to be checked the first time Chromium opens.");
    Ok(())
}

fn list_profiles() -> Result<(), String> {
    let config = load_or_empty_config()?;
    if config.profiles.is_empty() {
        println!("No Shamar profiles yet.");
        return Ok(());
    }
    for profile in config.profiles {
        println!("{}\t{}", profile.id, profile.name);
    }
    Ok(())
}

fn generate_authenticator(secret_path: &str, label: &str) -> Result<(), String> {
    let label_arg = format!("--label={label}");
    let secret_arg = format!("--secret={secret_path}");
    let status = Command::new("/usr/bin/google-authenticator")
        .args([
            "--time-based",
            "--disallow-reuse",
            "--rate-limit=3",
            "--rate-time=30",
            "--emergency-codes=10",
            "--force",
            "--qr-mode=UTF8",
            "--issuer=Shamar",
            &label_arg,
            &secret_arg,
        ])
        .stdin(Stdio::null())
        .status()
        .map_err(|_| "Install libpam-google-authenticator first.".to_owned())?;
    if status.success() {
        Ok(())
    } else {
        Err("The authenticator setup did not finish.".to_owned())
    }
}

fn copy_profile_tree(source: &Path, destination: &Path) -> Result<(), String> {
    std::fs::create_dir_all(destination).map_err(|error| error.to_string())?;
    for entry in WalkDir::new(source).follow_links(false).min_depth(1) {
        let entry = entry.map_err(|error| error.to_string())?;
        let relative = entry
            .path()
            .strip_prefix(source)
            .map_err(|error| error.to_string())?;
        let name = entry.file_name().to_string_lossy();
        if matches!(name.as_ref(), "SingletonLock" | "SingletonSocket" | "SingletonCookie") {
            continue;
        }
        let target = destination.join(relative);
        let metadata = std::fs::symlink_metadata(entry.path()).map_err(|error| error.to_string())?;
        if metadata.file_type().is_symlink() || (!metadata.is_dir() && !metadata.is_file()) {
            return Err("The source profile contains a link or special file. It was not copied.".to_owned());
        }
        if metadata.is_dir() {
            std::fs::create_dir_all(&target).map_err(|error| error.to_string())?;
        } else {
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
            }
            std::fs::copy(entry.path(), &target).map_err(|error| error.to_string())?;
        }
    }
    Ok(())
}

fn copy_regular_file(source: &Path, destination: &Path) -> Result<(), String> {
    let metadata = std::fs::symlink_metadata(source).map_err(|error| error.to_string())?;
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return Err("The Chromium state file is not a regular file.".to_owned());
    }
    std::fs::copy(source, destination).map_err(|error| error.to_string())?;
    Ok(())
}

fn set_owner_recursive(path: &Path, owner: &str) -> Result<(), String> {
    let status = Command::new("/usr/bin/chown")
        .arg("--no-dereference")
        .arg("--recursive")
        .arg("--preserve-root")
        .arg(format!("{owner}:{owner}"))
        .arg(path)
        .status()
        .map_err(|error| error.to_string())?;
    if !status.success() {
        return Err("Could not set the profile owner.".to_owned());
    }
    Ok(())
}

fn set_private_tree(path: &Path) -> Result<(), String> {
    for entry in WalkDir::new(path).follow_links(false).contents_first(true) {
        let entry = entry.map_err(|error| error.to_string())?;
        let metadata = std::fs::symlink_metadata(entry.path()).map_err(|error| error.to_string())?;
        if metadata.file_type().is_symlink() {
            continue;
        }
        let mode = if metadata.is_dir() { 0o700 } else { 0o600 };
        std::fs::set_permissions(entry.path(), std::fs::Permissions::from_mode(mode))
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn ensure_chromium_closed() -> Result<(), String> {
    let entries = std::fs::read_dir("/proc").map_err(|error| error.to_string())?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name.to_string_lossy().parse::<u32>().is_err() {
            continue;
        }
        let comm = std::fs::read_to_string(entry.path().join("comm")).unwrap_or_default();
        let comm = comm.trim().to_ascii_lowercase();
        if comm.contains("chromium") || comm == "chrome" || comm == "chrome_crashpad" {
            return Err("Close all Chromium windows before importing a profile.".to_owned());
        }
    }
    Ok(())
}

fn load_or_empty_config() -> Result<Config, String> {
    if Path::new(CONFIG_PATH).exists() {
        read_config()
    } else {
        Ok(Config { profiles: Vec::new() })
    }
}

fn write_config(config: &Config) -> Result<(), String> {
    shamar::validate_config(config)?;
    std::fs::create_dir_all("/etc/shamar").map_err(|error| error.to_string())?;
    let temp_path = "/etc/shamar/profiles.json.tmp";
    let bytes = serde_json::to_vec_pretty(config).map_err(|error| error.to_string())?;
    std::fs::write(temp_path, bytes).map_err(|error| error.to_string())?;
    std::fs::set_permissions(temp_path, std::fs::Permissions::from_mode(0o644))
        .map_err(|error| error.to_string())?;
    std::fs::rename(temp_path, CONFIG_PATH).map_err(|error| error.to_string())?;
    Ok(())
}

fn group_exists(name: &str) -> Result<bool, String> {
    let groups = std::fs::read_to_string("/etc/group").map_err(|error| error.to_string())?;
    Ok(groups.lines().any(|line| line.split(':').next() == Some(name)))
}

fn user_exists(name: &str) -> Result<bool, String> {
    let users = std::fs::read_to_string("/etc/passwd").map_err(|error| error.to_string())?;
    Ok(users.lines().any(|line| line.split(':').next() == Some(name)))
}

fn run(program: &str, args: &[&str]) -> Result<(), String> {
    let status = Command::new(program)
        .args(args)
        .status()
        .map_err(|error| format!("Could not run {program}: {error}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{program} did not finish successfully."))
    }
}

fn desktop_uid() -> Result<u32, String> {
    let name = std::env::var("SUDO_USER")
        .map_err(|_| "Run this command with sudo from the desktop account that will use it.".to_owned())?;
    if name == "root" {
        return Err("Run this command with sudo from the desktop account that will use it.".to_owned());
    }
    let passwd = std::fs::read_to_string("/etc/passwd").map_err(|error| error.to_string())?;
    let line = passwd
        .lines()
        .find(|line| line.split(':').next() == Some(name.as_str()))
        .ok_or_else(|| "The desktop account was not found.".to_owned())?;
    let fields = line.split(':').collect::<Vec<_>>();
    if fields.len() < 7 {
        return Err("The desktop account record is invalid.".to_owned());
    }
    let uid = fields[2].parse::<u32>().map_err(|error| error.to_string())?;
    if uid == 0 {
        return Err("Shamar profiles need a non-root desktop account.".to_owned());
    }
    Ok(uid)
}
