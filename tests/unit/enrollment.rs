use super::profile_id_from_name;

#[test]
fn profile_id_uses_lowercase_words() {
    assert_eq!(profile_id_from_name("Work Team"), "work-team");
}

#[test]
fn profile_id_starts_with_a_letter() {
    assert_eq!(profile_id_from_name("2026 Plans"), "profile-2026-plans");
}

#[test]
fn profile_id_has_a_safe_fallback_and_limit() {
    assert_eq!(profile_id_from_name("日本語"), "profile");
    assert_eq!(profile_id_from_name("A".repeat(40).as_str()).len(), 24);
}
