use shamar::{MAX_IPC_BYTES, ProfileSummary, Request, Response, SessionInfo, parse_request};

fn session() -> SessionInfo {
    SessionInfo {
        runtime_dir: "/run/user/1000".to_owned(),
        wayland_display: "wayland-0".to_owned(),
        session_bus: "unix:path=/run/user/1000/bus".to_owned(),
    }
}

#[test]
fn every_request_kind_round_trips() {
    let requests = [
        Request::List,
        Request::Unlock {
            profile_id: "work".to_owned(),
            code: "123456".to_owned(),
            session: session(),
        },
        Request::Heartbeat {
            profile_id: "work".to_owned(),
            idle_ms: 12_345,
        },
        Request::Lock {
            profile_id: "work".to_owned(),
        },
    ];

    for request in requests {
        let bytes = serde_json::to_vec(&request).unwrap();
        assert_eq!(parse_request(&bytes).unwrap(), request);
    }
}

#[test]
fn request_parser_rejects_empty_malformed_and_unknown_data() {
    assert!(parse_request(b"").is_err());
    assert!(parse_request(b"not json").is_err());
    assert!(parse_request(br#"{"action":"other"}"#).is_err());
    assert!(parse_request(br#"{"action":"list","action":"list"}"#).is_err());
    assert!(parse_request(br#"{"action":"list","extra":true}"#).is_err());
    assert!(parse_request(br#"{"action":"unlock","profile_id":"work"}"#).is_err());
    assert!(parse_request(br#"{"action":"lock","profile_id":"work","code":"123456"}"#).is_err());
    assert!(parse_request(
        br#"{"action":"unlock","profile_id":"work","code":"123456","session":{"runtime_dir":"/run/user/1000","wayland_display":"wayland-0","session_bus":"unix:path=/run/user/1000/bus","extra":true}}"#
    )
    .is_err());
}

#[test]
fn request_size_limit_is_enforced_at_the_boundary() {
    let mut valid = br#"{"action":"list"}"#.to_vec();
    valid.resize(MAX_IPC_BYTES, b' ');
    assert!(parse_request(&valid).is_ok());
    valid.push(b' ');
    assert!(parse_request(&valid).is_err());
}

#[test]
fn response_defaults_omitted_optional_fields() {
    let response: Response = serde_json::from_str(r#"{"ok":true,"message":"ok"}"#).unwrap();
    assert!(response.profiles.is_empty());
    assert!(!response.locked);
}

#[test]
fn response_rejects_unknown_top_level_and_profile_fields() {
    let unknown_response_field =
        r#"{"ok":true,"message":"ok","unexpected":true}"#;
    let unknown_profile_field = r#"{
        "ok":true,
        "message":"ok",
        "profiles":[{"id":"work","name":"Work","unexpected":true}]
    }"#;

    assert!(serde_json::from_str::<Response>(unknown_response_field).is_err());
    assert!(serde_json::from_str::<Response>(unknown_profile_field).is_err());
}

#[test]
fn response_builders_set_consistent_flags() {
    let error = Response::error("bad request");
    assert!(!error.ok);
    assert!(!error.locked);
    assert!(error.profiles.is_empty());

    let success = Response::success("ok");
    assert!(success.ok);
    assert!(!success.locked);
}

#[test]
fn profile_summaries_keep_only_display_fields() {
    let summary = ProfileSummary {
        id: "work".to_owned(),
        name: "Work".to_owned(),
    };
    let encoded = serde_json::to_value(summary).unwrap();
    assert_eq!(encoded, serde_json::json!({"id": "work", "name": "Work"}));
}
