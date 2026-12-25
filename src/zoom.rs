//! Interface size: the whole window drawn larger or smaller (Ctrl + / Ctrl − / Ctrl 0, and
//! Settings → Appearance → Layout and motion). Slint draws at the window's scale factor, so the
//! size is the screen's own factor times the chosen one; when the screen's changes (the window
//! moved to another monitor), it's set again on top of it.

use std::cell::Cell;

use slint::platform::WindowEvent;
use slint::ComponentHandle;
use slint::winit_030::WinitWindowAccessor;

use crate::{st, AppWindow};

/// The sizes offered, in percent, as browsers have them.
pub const SIZES: [u32; 10] = [67, 75, 80, 90, 100, 110, 125, 150, 175, 200];

thread_local! {
    /// the screen's own scale factor, as winit last said it (0: not asked yet)
    static SCREEN: Cell<f32> = const { Cell::new(0.0) };
}

/// The next size up (`up`) or down from `cur`, or `cur` at either end.
pub fn step(cur: u32, up: bool) -> u32 {
    if up {
        SIZES.iter().copied().find(|&s| s > cur).unwrap_or(cur)
    } else {
        SIZES.iter().rev().copied().find(|&s| s < cur).unwrap_or(cur)
    }
}

/// A saved size, kept to what Settings offers.
pub fn clamp(p: u32) -> u32 {
    p.clamp(SIZES[0], SIZES[SIZES.len() - 1])
}

/// What `SLINT_SCALE_FACTOR` fixes the screen's factor at, if set.
fn fixed() -> Option<f32> {
    std::env::var("SLINT_SCALE_FACTOR").ok().and_then(|x| x.parse::<f32>().ok()).filter(|f| *f > 0.0)
}

/// winit said the screen's factor changed (Slint has just set the window to it).
pub fn screen_changed(k: f64) {
    if fixed().is_none() {
        SCREEN.set(k as f32);
    }
}

/// Draws the window at `percent` of the screen's factor.
pub fn apply(ui: &AppWindow, percent: u32) {
    let w = ui.window();
    let mut screen = SCREEN.get();
    if screen <= 0.0 {
        screen = fixed().or_else(|| w.with_winit_window(|ww| ww.scale_factor() as f32)).unwrap_or(w.scale_factor());
        SCREEN.set(screen);
    }
    let k = screen * clamp(percent) as f32 / 100.0;
    if (w.scale_factor() - k).abs() < 0.0005 {
        return;
    }
    let size = w.size();
    w.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: k });
    w.dispatch_event(WindowEvent::Resized { size: size.to_logical(k) });
    w.request_redraw();
    crate::backdrop::request_soon(ui);
}

/// [`apply`] once the event that asked for it is over (a key press, a pick in Settings):
/// the window isn't told of a new scale in the middle of handling another event.
pub fn apply_soon(ui: &AppWindow, percent: u32) {
    let weak = ui.as_weak();
    slint::Timer::single_shot(std::time::Duration::ZERO, move || {
        if let Some(ui) = weak.upgrade() {
            apply(&ui, percent);
        }
    });
}

/// Ctrl + / Ctrl − (`dir` 1 / -1) or Ctrl 0 (`dir` 0): sets the size, says it, keeps it.
pub fn press(ui: &AppWindow, dir: i32) {
    let s = st(ui);
    let cur = clamp(s.get_zoom().max(0) as u32);
    let next = match dir {
        0 => 100,
        d => step(cur, d > 0),
    };
    s.set_zoom(next as i32);
    apply_soon(ui, next);
    crate::backend::toast(ui, &format!("Interface size {next} %"));
    s.invoke_caret_changed();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_stop_at_the_ends() {
        assert_eq!(step(100, true), 110);
        assert_eq!(step(100, false), 90);
        assert_eq!(step(200, true), 200);
        assert_eq!(step(67, false), 67);
        // a size between two (written by hand) goes to the next one offered
        assert_eq!(step(105, true), 110);
        assert_eq!(step(105, false), 100);
        assert_eq!(clamp(10), 67);
        assert_eq!(clamp(500), 200);
    }
}
