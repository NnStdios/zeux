//! The call overlay (src/overlay.rs) is a second window over other apps' on a computer; a phone
//! has none.

use crate::AppWindow;

pub fn notes(_: &AppWindow, _: &[crate::notify::Note]) {}

pub fn list_screens(_: &AppWindow) {}

pub fn settings_changed(_: &AppWindow) {}

pub fn close() {}

pub fn snapshot() -> Option<slint::SharedPixelBuffer<slint::Rgba8Pixel>> {
    None
}

pub fn possible() -> bool {
    false
}
