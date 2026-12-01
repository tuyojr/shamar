use super::{CODE_PROMPT, read_until, recovery_codes, secret_from_output};
use std::io::Cursor;

#[test]
fn reads_authenticator_prompt_without_needing_a_newline() {
    let mut input = Cursor::new(
        b"Your new secret key is: ABCDEFGH\nEnter code from app (-1 to skip):".to_vec(),
    );
    let mut output = Vec::new();

    assert!(read_until(&mut input, &mut output, &[CODE_PROMPT]).expect("read prompt"));
    assert!(
        String::from_utf8(output)
            .expect("utf8 output")
            .ends_with(CODE_PROMPT)
    );
}

#[test]
fn extracts_only_a_base32_secret_key() {
    let key = secret_from_output(b"Your new secret key is: ABCDEFGH2345\n").expect("secret");

    assert_eq!(key.as_str(), "ABCDEFGH2345");
}

#[test]
fn rejects_missing_or_invalid_secret_keys() {
    assert!(secret_from_output(b"scan setup failed").is_err());
    assert!(secret_from_output(b"Your new secret key is: bad-key\n").is_err());
}

#[test]
fn extracts_only_one_time_recovery_codes() {
    let output = b"Your emergency scratch codes are:\n  12345678\n  00000001\nOther setup text\n";

    assert_eq!(
        recovery_codes(output),
        vec!["12345678".to_owned(), "00000001".to_owned()]
    );
}
