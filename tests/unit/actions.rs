use super::normalize_code;

#[test]
fn pasted_authenticator_code_spaces_are_removed() {
    assert_eq!(normalize_code("123 456").as_str(), "123456");
}

#[test]
fn code_normalization_keeps_non_whitespace_for_validation() {
    assert_eq!(normalize_code("123-456").as_str(), "123-456");
}
