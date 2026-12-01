use gtk::prelude::*;
use gtk4 as gtk;
use qrcode::{QrCode, types::Color};
use zeroize::Zeroizing;

pub(super) struct QrImage {
    width: usize,
    modules: Zeroizing<Vec<u8>>,
}

impl QrImage {
    pub(super) fn for_authenticator(secret: &str, name: &str) -> Result<Self, String> {
        let account = percent_encode(format!("Shamar:{name}").as_bytes());
        let issuer = percent_encode(b"Shamar");
        let uri = Zeroizing::new(format!(
            "otpauth://totp/{account}?secret={secret}&issuer={issuer}&algorithm=SHA1&digits=6&\
            period=30"
        ));
        let code = QrCode::new(uri.as_bytes())
            .map_err(|_| "Shamar could not create the scan code.".to_owned())?;
        let width = code.width();
        let mut colors = code.into_colors();
        let modules = colors
            .iter_mut()
            .map(|color| {
                let module = u8::from(*color == Color::Dark);
                *color = Color::Light;
                module
            })
            .collect();
        Ok(Self {
            width,
            modules: Zeroizing::new(modules),
        })
    }

    pub(super) fn widget(self) -> gtk::DrawingArea {
        let drawing = gtk::DrawingArea::new();
        drawing.set_content_width(256);
        drawing.set_content_height(256);
        drawing.set_halign(gtk::Align::Center);
        drawing.add_css_class("qr-code");
        let width = self.width;
        let modules = self.modules;
        drawing.set_draw_func(move |_, context, area_width, area_height| {
            let side = f64::from(area_width.min(area_height));
            let dimension = (width + 8) as f64;
            let scale = side / dimension;
            let margin_x = (f64::from(area_width) - side) / 2.0;
            let margin_y = (f64::from(area_height) - side) / 2.0;

            context.set_source_rgb(1.0, 1.0, 1.0);
            let _ = context.paint();
            context.set_source_rgb(0.0, 0.0, 0.0);
            for y in 0..width {
                for x in 0..width {
                    if modules[y * width + x] == 1 {
                        context.rectangle(
                            margin_x + (x + 4) as f64 * scale,
                            margin_y + (y + 4) as f64 * scale,
                            scale,
                            scale,
                        );
                    }
                }
            }
            let _ = context.fill();
        });
        drawing
    }
}

fn percent_encode(bytes: &[u8]) -> String {
    use std::fmt::Write as _;

    let mut encoded = String::with_capacity(bytes.len());
    for byte in bytes {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(*byte));
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

#[cfg(test)]
#[path = "../../tests/unit/qr_code.rs"]
mod tests;
