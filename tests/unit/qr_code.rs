use super::{QrImage, percent_encode};

#[test]
fn authenticator_scan_code_is_a_square_matrix() {
    let image = QrImage::for_authenticator("JBSWY3DPEHPK3PXP", "Work").expect("create QR");

    assert!(image.width >= 21);
    assert_eq!(image.modules.len(), image.width * image.width);
    assert!(image.modules.iter().all(|module| *module <= 1));
}

#[test]
fn authenticator_label_is_percent_encoded() {
    assert_eq!(
        percent_encode(b"Shamar:Work & Home"),
        "Shamar%3AWork%20%26%20Home"
    );
}
