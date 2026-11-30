use super::Peer;
use super::auth::{CodeConversation, valid_code};
use super::request::read_request;
use super::session::{
    ActiveSession, ServiceState, heartbeat, lock_profile_request, session_should_lock,
};
use super::system::validate_session;
use pam_client::ConversationHandler;
use shamar::{IDLE_LIMIT_MS, MAX_IPC_BYTES, Request, Response, SessionInfo};
use std::collections::{HashMap, HashSet};
use std::io::Cursor;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

fn peer(uid: u32) -> Peer {
    Peer {
        pid: std::process::id() as i32,
        uid,
        gid: uid,
    }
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
    }
}

fn read_request_bytes(bytes: &[u8]) -> Result<Request, String> {
    read_request(Cursor::new(bytes))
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
    };

    let response = heartbeat("missing", 0, peer(1000), &state);

    assert!(response.ok);
    assert!(response.locked);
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
fn a_user_can_lock_their_profile_and_wait_for_its_close() {
    let session = active_session(1000);
    let state = Arc::new(state_with_session("work", Arc::clone(&session)));
    let state_for_cleanup = Arc::clone(&state);
    let cleanup = thread::spawn(move || {
        thread::sleep(Duration::from_millis(30));
        state_for_cleanup
            .active
            .lock()
            .expect("lock active sessions")
            .remove("work");
    });

    let response = lock_profile_request("work", peer(1000), &state);

    cleanup.join().expect("finish session cleanup");
    assert!(response.ok);
    assert!(response.locked);
    assert!(session.lock_requested.load(Ordering::Acquire));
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
