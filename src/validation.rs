pub fn valid_id(value: &str) -> bool {
    !value.is_empty()
        // The shamar- prefix and ID must fit Linux's 32-byte account-name limit.
        && value.len() <= 24
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        && value.as_bytes()[0].is_ascii_lowercase()
}

pub fn valid_profile_directory(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value != "."
        && value != ".."
        && !value.contains('/')
        && !value.contains('\\')
        && value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || byte == b' ' || byte == b'_' || byte == b'-'
        })
}

pub fn valid_profile_name(value: &str) -> bool {
    !value.trim().is_empty() && value.chars().count() <= 80 && !value.chars().any(char::is_control)
}
