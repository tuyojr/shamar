use super::Peer;
use super::auth::{CodeConversation, valid_code};
use super::request::{
    profile_display_name, read_ready_request, read_request, request_uses_profile_lock,
    reserve_profile,
};
use super::server::{ConnectionLimiter, pending_queue_has_room};
use super::session::{
    ActiveSession, ServiceState, heartbeat, lock_profile_request, profile_is_current,
    session_should_lock, terminate_child_group,
};
use super::system::{
    TreeLockOutcome, group_ids_for_user, set_tree_owner_with_fallback_using, validate_session,
};
use pam_client::ConversationHandler;
use shamar::Browser;
use shamar::{Config, IDLE_LIMIT_MS, MAX_IPC_BYTES, Profile, Request, Response, SessionInfo};
use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Write};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

fn peer(uid: u32) -> Peer {
    Peer { uid, gid: uid }
}

fn active_session(uid: u32) -> Arc<ActiveSession> {
    Arc::new(ActiveSession {
        uid,
        last_ping: Mutex::new(Instant::now()),
        idle_ms: AtomicU64::new(0),
        lock_requested: AtomicBool::new(false),
    })
}

fn state_with_session(id: &str, session: Arc<ActiveSession>) -> ServiceState {
    ServiceState {
        active: Mutex::new(HashMap::from([(id.to_owned(), session)])),
        busy: Mutex::new(HashSet::new()),
        unavailable: Mutex::new(HashSet::new()),
    }
}

fn read_request_bytes(bytes: &[u8]) -> Result<Request, String> {
    read_request(Cursor::new(bytes))
}

#[test]
fn child_group_termination_waits_for_background_processes() {
    let mut command = Command::new("/bin/sh");
    command.args(["-c", "sleep 30 & wait"]).process_group(0);
    let child = command.spawn().expect("start a process group");
    let group = child.id() as i32;

    terminate_child_group(child).expect("stop all processes in the group");

    assert!(!shamar::linux::process_group_exists(group).expect("check process group"));
}

#[test]
fn authenticator_code_accepts_only_six_to_twelve_ascii_digits() {
    for code in ["123456", "1234567", "123456789012"] {
        assert!(valid_code(code), "expected {code} to be accepted");
    }
    for code in [
        "",
        "12345",
        "1234567890123",
        "12345a",
        "１２３４５６",
        "123 56",
    ] {
        assert!(!valid_code(code), "expected {code:?} to be rejected");
    }
}

#[test]
fn authenticator_code_is_hidden_and_available_to_pam_only_once() {
    let mut conversation = CodeConversation::new(Zeroizing::new("123456".to_owned()));
    let prompt = c"Authenticator code:";

    assert!(conversation.prompt_echo_on(prompt).is_err());
    let response = match conversation.prompt_echo_off(prompt) {
        Ok(response) => response,
        Err(_) => panic!("first hidden prompt should receive the code"),
    };
    assert_eq!(response.to_bytes(), b"123456",);
    assert!(conversation.prompt_echo_off(prompt).is_err());
}

#[test]
fn desktop_session_details_must_match_the_peer_and_wayland_format() {
    let uid = 1000;
    let valid = SessionInfo {
        runtime_dir: format!("/run/user/{uid}"),
        wayland_display: "wayland-0".to_owned(),
        session_bus: format!("unix:path=/run/user/{uid}/bus"),
    };
    assert!(validate_session(&valid, uid).is_ok());

    let mut wrong_runtime = valid.clone();
    wrong_runtime.runtime_dir = "/tmp/user".to_owned();
    assert!(validate_session(&wrong_runtime, uid).is_err());

    let mut wrong_display = valid.clone();
    wrong_display.wayland_display = "../../tmp/socket".to_owned();
    assert!(validate_session(&wrong_display, uid).is_err());

    let mut wrong_bus = valid;
    wrong_bus.session_bus.push_str(";unixexec,path=/tmp/run");
    assert!(validate_session(&wrong_bus, uid).is_err());
}

#[test]
fn caller_groups_come_from_the_account_record_and_include_socket_gids() {
    let group_file =
        "users:x:1000:\nvideo:x:27:alice,bob\nrender:x:109:alice\nother:x:300:alice2\n";

    let groups = group_ids_for_user(group_file, "alice", 1000, 1000)
        .expect("resolve account group memberships");

    assert_eq!(groups, vec![27, 109, 1000]);
}

#[test]
fn newly_added_group_membership_is_found_without_changing_peer_group_ids() {
    let group_file = "users:x:1000:\nshamar:x:980:bubba\n";

    let groups = group_ids_for_user(group_file, "bubba", 1000, 1000)
        .expect("resolve current account group memberships");

    assert!(groups.contains(&980));
}

#[test]
fn caller_group_lookup_rejects_a_malformed_matching_group() {
    let result = group_ids_for_user("video:x:not-a-number:alice\n", "alice", 1000, 1000);

    assert!(result.is_err());
}

#[test]
fn request_reader_accepts_valid_request_and_rejects_empty_or_malformed_data() {
    assert_eq!(
        read_request_bytes(br#"{"action":"list"}"#).expect("read valid list request"),
        Request::List
    );
    assert!(read_request_bytes(b"").is_err());
    assert!(read_request_bytes(b"not json\n").is_err());
}

#[test]
fn request_reader_accepts_the_size_limit_and_rejects_larger_input() {
    let mut boundary = br#"{"action":"list"}"#.to_vec();
    boundary.resize(MAX_IPC_BYTES - 1, b' ');
    boundary.push(b'\n');
    assert_eq!(boundary.len(), MAX_IPC_BYTES);
    assert_eq!(
        read_request_bytes(&boundary).expect("read request at the size limit"),
        Request::List
    );

    let mut too_large = br#"{"action":"list"}"#.to_vec();
    too_large.resize(MAX_IPC_BYTES + 1, b' ');
    too_large.push(b'\n');
    assert!(read_request_bytes(&too_large).is_err());
}

#[test]
fn heartbeat_rejects_other_users_without_changing_the_active_session() {
    let session = active_session(1000);
    let state = state_with_session("work", Arc::clone(&session));

    let response = heartbeat("work", 25, peer(2000), &state);

    assert!(!response.ok);
    assert_eq!(session.idle_ms.load(Ordering::Relaxed), 0);
    assert!(!session.lock_requested.load(Ordering::Acquire));
}

#[test]
fn heartbeat_reports_missing_session_as_locked() {
    let state = ServiceState {
        active: Mutex::new(HashMap::new()),
        busy: Mutex::new(HashSet::new()),
        unavailable: Mutex::new(HashSet::new()),
    };

    let response = heartbeat("missing", 0, peer(1000), &state);

    assert!(response.ok);
    assert!(response.locked);
}

#[test]
fn heartbeat_explains_when_an_unavailable_profile_was_secured() {
    let state = ServiceState {
        active: Mutex::new(HashMap::new()),
        busy: Mutex::new(HashSet::new()),
        unavailable: Mutex::new(HashSet::from(["work".to_owned()])),
    };

    let response = heartbeat("work", 0, peer(1000), &state);

    assert!(!response.ok);
    assert!(response.locked);
    assert!(response.message.contains("disabled until Shamar restarts"));
}

#[test]
fn heartbeat_requests_lock_at_the_idle_limit() {
    let session = active_session(1000);
    let state = state_with_session("work", Arc::clone(&session));

    let response = heartbeat("work", IDLE_LIMIT_MS, peer(1000), &state);

    assert!(response.ok);
    assert!(response.locked);
    assert!(session.lock_requested.load(Ordering::Acquire));
}

#[test]
fn a_user_can_request_a_profile_lock_without_waiting_for_its_close() {
    let session = active_session(1000);
    let state = state_with_session("work", Arc::clone(&session));

    let response = lock_profile_request("work", peer(1000), &state);

    assert!(response.ok);
    assert!(!response.locked);
    assert!(
        state
            .active
            .lock()
            .expect("lock active sessions")
            .contains_key("work")
    );
    assert!(session.lock_requested.load(Ordering::Acquire));
}

#[test]
fn idle_nonblocking_request_does_not_wait_for_data() {
    let (_client, mut server) = UnixStream::pair().expect("create local socket pair");
    server
        .set_nonblocking(true)
        .expect("make server socket nonblocking");
    let mut bytes = Zeroizing::new(Vec::new());

    assert!(!read_ready_request(&mut server, &mut bytes).expect("read idle socket"));
    assert!(bytes.is_empty());
}

#[test]
fn partial_nonblocking_request_waits_for_newline_without_blocking() {
    let (mut client, mut server) = UnixStream::pair().expect("create local socket pair");
    server
        .set_nonblocking(true)
        .expect("make server socket nonblocking");
    let mut bytes = Zeroizing::new(Vec::new());

    client
        .write_all(br#"{"action":"list"}"#)
        .expect("write partial request");
    assert!(!read_ready_request(&mut server, &mut bytes).expect("read partial request"));
    assert!(!bytes.is_empty());

    client.write_all(b"\n").expect("finish request line");
    assert!(read_ready_request(&mut server, &mut bytes).expect("read finished request"));
    assert_eq!(
        read_request(bytes.as_slice()).expect("parse complete request"),
        Request::List
    );
}

#[test]
fn nonblocking_request_reader_rejects_input_over_the_size_limit() {
    let (mut client, mut server) = UnixStream::pair().expect("create local socket pair");
    server
        .set_nonblocking(true)
        .expect("make server socket nonblocking");
    let mut bytes = Zeroizing::new(Vec::new());
    let input = vec![b'a'; MAX_IPC_BYTES + 1];
    client.write_all(&input).expect("write oversized request");

    assert!(read_ready_request(&mut server, &mut bytes).is_err());
}

#[test]
fn nonblocking_request_reader_classifies_an_oversized_buffer_as_invalid_data() {
    let (_client, mut server) = UnixStream::pair().expect("create local socket pair");
    server
        .set_nonblocking(true)
        .expect("make server socket nonblocking");
    let mut bytes = Zeroizing::new(vec![b'a'; MAX_IPC_BYTES + 1]);

    assert_eq!(
        read_ready_request(&mut server, &mut bytes)
            .expect_err("oversized buffer must be rejected")
            .kind(),
        std::io::ErrorKind::InvalidData
    );
}

#[test]
fn profile_owner_is_checked_before_reserving_the_profile() {
    let profile = Profile {
        id: "work".to_owned(),
        name: "Work".to_owned(),
        pam_user: "shamar-work".to_owned(),
        desktop_uid: 1000,
        browser: Browser::ChromiumSnap,
        data_dir: "/var/snap/chromium/common/shamar/profiles/work/data".to_owned(),
        profile_dir: "Default".to_owned(),
    };
    let state = ServiceState {
        active: Mutex::new(HashMap::new()),
        busy: Mutex::new(HashSet::new()),
        unavailable: Mutex::new(HashSet::new()),
    };

    assert!(reserve_profile(&profile, peer(2000), &state).is_err());
    assert!(state.busy.lock().expect("lock busy profiles").is_empty());

    reserve_profile(&profile, peer(1000), &state).expect("owner reserves profile");
    assert!(
        state
            .busy
            .lock()
            .expect("lock busy profiles")
            .contains("work")
    );
}

#[test]
fn a_finished_session_only_relocks_to_its_saved_owner_if_config_still_matches() {
    let profile = Profile {
        id: "work".to_owned(),
        name: "Work".to_owned(),
        pam_user: "shamar-work".to_owned(),
        desktop_uid: 1000,
        browser: Browser::ChromiumSnap,
        data_dir: "/var/snap/chromium/common/shamar/profiles/work/data".to_owned(),
        profile_dir: "Default".to_owned(),
    };
    let config = Config {
        profiles: vec![profile.clone()],
    };

    assert!(profile_is_current(&config, &profile));
    assert!(!profile_is_current(
        &Config {
            profiles: Vec::new()
        },
        &profile
    ));
    let mut changed = profile.clone();
    changed.pam_user = "shamar-reused".to_owned();
    assert!(!profile_is_current(&config, &changed));
}

#[test]
fn unavailable_profile_cannot_be_reserved_again() {
    let profile = Profile {
        id: "work".to_owned(),
        name: "Work".to_owned(),
        pam_user: "shamar-work".to_owned(),
        desktop_uid: 1000,
        browser: Browser::ChromiumSnap,
        data_dir: "/var/snap/chromium/common/shamar/profiles/work/data".to_owned(),
        profile_dir: "Default".to_owned(),
    };
    let state = ServiceState {
        active: Mutex::new(HashMap::new()),
        busy: Mutex::new(HashSet::new()),
        unavailable: Mutex::new(HashSet::new()),
    };

    state.mark_profile_unavailable("work");
    let result = reserve_profile(&profile, peer(1000), &state);

    assert_eq!(
        result.expect_err("unavailable profile must not be reserved"),
        "That profile could not be locked and is disabled until Shamar restarts."
    );
    assert!(state.busy.lock().expect("lock busy profiles").is_empty());
}

#[test]
fn unavailable_profile_name_shows_that_it_needs_a_service_retry() {
    assert_eq!(profile_display_name("Work", true), "Work (unavailable)");
    assert_eq!(profile_display_name("Work", false), "Work");
}

#[test]
fn tree_lock_fallback_secures_to_root_before_reporting_the_profile_unavailable() {
    let mut calls = Vec::new();
    let outcome = set_tree_owner_with_fallback_using("/profile", 2000, 2000, |path, uid, gid| {
        calls.push((path.to_owned(), uid, gid));
        if uid == 0 {
            Ok(false)
        } else {
            Err("profile owner change failed".to_owned())
        }
    });

    assert_eq!(
        outcome,
        TreeLockOutcome::RootFallback {
            account_error: "profile owner change failed".to_owned(),
        }
    );
    assert_eq!(
        calls,
        [
            ("/profile".to_owned(), 2000, 2000),
            ("/profile".to_owned(), 0, 0)
        ]
    );
}

#[test]
fn tree_lock_keeps_the_profile_account_when_its_owner_change_succeeds() {
    let mut calls = Vec::new();
    let outcome = set_tree_owner_with_fallback_using("/profile", 2000, 2000, |path, uid, gid| {
        calls.push((path.to_owned(), uid, gid));
        Ok(false)
    });

    assert_eq!(outcome, TreeLockOutcome::ProfileAccount);
    assert_eq!(calls, [("/profile".to_owned(), 2000, 2000)]);
}

#[test]
fn hard_linked_profile_is_locked_to_root_and_disabled_without_stopping_service() {
    let mut calls = Vec::new();
    let outcome = set_tree_owner_with_fallback_using("/profile", 2000, 2000, |path, uid, gid| {
        calls.push((path.to_owned(), uid, gid));
        Ok(true)
    });

    assert_eq!(
        outcome,
        TreeLockOutcome::HardLinksLocked {
            account_error: shamar::profile_fs::HARD_LINKED_FILES_REASON.to_owned(),
        }
    );
    assert_eq!(
        calls,
        [
            ("/profile".to_owned(), 2000, 2000),
            ("/profile".to_owned(), 0, 0)
        ]
    );
}

#[test]
fn heartbeat_and_lock_requests_do_not_wait_for_profile_admin_work() {
    assert!(!request_uses_profile_lock(&Request::Heartbeat {
        profile_id: "work".to_owned(),
        idle_ms: 0,
    }));
    assert!(!request_uses_profile_lock(&Request::Lock {
        profile_id: "work".to_owned(),
    }));
    assert!(request_uses_profile_lock(&Request::List));
}

#[test]
fn tree_lock_reports_when_both_profile_and_root_ownership_fail() {
    let outcome = set_tree_owner_with_fallback_using("/profile", 2000, 2000, |_, uid, _| {
        Err(if uid == 0 {
            "root owner change failed".to_owned()
        } else {
            "profile owner change failed".to_owned()
        })
    });

    assert_eq!(
        outcome,
        TreeLockOutcome::Unsecured {
            account_error: "profile owner change failed".to_owned(),
            root_error: "root owner change failed".to_owned(),
        }
    );
}

#[test]
fn connection_limit_allows_only_one_request_per_account() {
    let limiter = Arc::new(ConnectionLimiter::default());
    let first = limiter.acquire(1000).expect("first request slot");

    assert!(limiter.acquire(1000).is_none());
    let other_account = limiter.acquire(2000).expect("other account request slot");

    drop(first);
    assert!(limiter.acquire(1000).is_some());
    drop(other_account);
}

#[test]
fn full_pending_queue_stops_listener_accepts() {
    assert!(pending_queue_has_room(15));
    assert!(!pending_queue_has_room(16));
}

#[test]
fn another_user_cannot_request_a_profile_lock() {
    let session = active_session(1000);
    let state = state_with_session("work", Arc::clone(&session));

    let response = lock_profile_request("work", peer(2000), &state);

    assert!(!response.ok);
    assert!(!session.lock_requested.load(Ordering::Acquire));
}

#[test]
fn session_locks_when_requested_idle_or_without_recent_heartbeats() {
    let session = active_session(1000);
    assert!(!session_should_lock(&session, Instant::now()));

    session.lock_requested.store(true, Ordering::Release);
    assert!(session_should_lock(&session, Instant::now()));
    session.lock_requested.store(false, Ordering::Release);

    session.idle_ms.store(IDLE_LIMIT_MS, Ordering::Relaxed);
    assert!(session_should_lock(&session, Instant::now()));
    session.idle_ms.store(0, Ordering::Relaxed);

    *session.last_ping.lock().expect("lock last heartbeat") =
        Instant::now() - Duration::from_secs(11);
    assert!(session_should_lock(&session, Instant::now()));
}

#[test]
fn response_builders_have_expected_success_and_error_flags() {
    let success = Response::success("open");
    let error = Response::error("closed");

    assert!(success.ok);
    assert!(!success.locked);
    assert!(!error.ok);
    assert!(!error.locked);
}
