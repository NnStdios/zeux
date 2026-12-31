//! Scrolling with the middle mouse button, as browsers do: pressed over a list, the list moves the
//! way the pointer is from there, faster the farther it is. Held and moved, until the button is let
//! go of; clicked, until the next click, key or turn of the wheel.
//!
//! The vendored Slint core finds the list under the pointer and moves it (`list_under_pointer`,
//! `scroll_by`), so it works in every list there is, without any of them knowing.

use crate::{AppState, AppWindow};
use i_slint_core::item_tree::ItemWeak;
use i_slint_core::items::scroll_by;
use i_slint_core::lengths::LogicalVector;
use slint::{ComponentHandle, Timer, TimerMode};
use std::cell::RefCell;
use std::time::{Duration, Instant};

/// This near to where it began, nothing moves.
const STILL: f32 = 12.0;

struct Scroll {
    list: ItemWeak,
    from: (f32, f32),
    at: (f32, f32),
    /// The button is still down.
    held: bool,
    last: Instant,
    timer: Timer,
}

thread_local! {
    static SCROLL: RefCell<Option<Scroll>> = const { RefCell::new(None) };
}

/// How far the list goes in a second with the pointer so far from where it began.
fn speed(d: f32) -> f32 {
    ((d.abs() - STILL).max(0.0).powf(1.35) * 2.2).copysign(d)
}

pub fn active() -> bool {
    SCROLL.with_borrow(Option::is_some)
}

/// The middle button went down at (x, y). `true`: it's taken.
pub fn pressed(ui: &AppWindow, x: f32, y: f32) -> bool {
    if active() {
        stop(ui);
        return true;
    }
    let Some(list) = i_slint_core::window::WindowInner::from_pub(ui.window()).list_under_pointer() else { return false };
    let timer = Timer::default();
    let weak = ui.as_weak();
    timer.start(TimerMode::Repeated, Duration::from_millis(4), move || step(&weak));
    SCROLL.set(Some(Scroll { list, from: (x, y), at: (x, y), held: true, last: Instant::now(), timer }));
    let s = ui.global::<AppState>();
    s.set_auto_x(x);
    s.set_auto_y(y);
    s.set_auto_scroll(true);
    true
}

pub fn moved(x: f32, y: f32) {
    SCROLL.with_borrow_mut(|s| {
        if let Some(s) = s {
            s.at = (x, y);
        }
    });
}

/// The middle button was let go of. `true`: its press was taken.
pub fn released(ui: &AppWindow) -> bool {
    let dragged = SCROLL.with_borrow_mut(|s| {
        let s = s.as_mut()?;
        let was = std::mem::replace(&mut s.held, false);
        Some(was && (s.at.0 - s.from.0).hypot(s.at.1 - s.from.1) > STILL)
    });
    if dragged == Some(true) {
        stop(ui);
    }
    dragged.is_some()
}

/// Whatever ends it did.
pub fn stop(ui: &AppWindow) {
    if let Some(s) = SCROLL.take() {
        s.timer.stop();
        ui.global::<AppState>().set_auto_scroll(false);
    }
}

fn step(ui: &slint::Weak<AppWindow>) {
    // (moving the list runs the app's own code, which may end this)
    let go = SCROLL.with_borrow_mut(|s| {
        let s = s.as_mut()?;
        let now = Instant::now();
        // (after a hitch it goes on from where it was, it doesn't leap)
        let secs = now.duration_since(s.last).as_secs_f32().min(0.05);
        s.last = now;
        Some((s.list.clone(), LogicalVector::new(-speed(s.at.0 - s.from.0) * secs, -speed(s.at.1 - s.from.1) * secs)))
    });
    let Some((list, by)) = go else { return };
    if (by.x != 0.0 || by.y != 0.0) && !scroll_by(&list, by)
        && let Some(ui) = ui.upgrade()
    {
        stop(&ui);
    }
}

#[cfg(test)]
mod tests {
    use super::speed;

    #[test]
    fn farther_is_faster() {
        assert_eq!((speed(0.0), speed(12.0), speed(-9.0)), (0.0, 0.0, 0.0));
        assert!(speed(30.0) > 0.0 && speed(-30.0) == -speed(30.0));
        assert!(speed(60.0) > 2.0 * speed(30.0) && speed(200.0) < 4000.0);
    }
}
