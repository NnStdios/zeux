//! Away by itself: nobody at the computer for ten minutes shows you as away to others, until
//! someone is back (Settings → Accounts & profiles → Privacy; off until it's turned on). Your
//! own choice of status stays as it is in the menu.

use crate::{AppWindow, st};
use std::cell::Cell;
use std::time::{Duration, Instant};

const AFTER: Duration = Duration::from_secs(600);

thread_local! {
    static AWAY: Cell<bool> = const { Cell::new(false) };
    /// The last key or movement in Zeux's own window.
    static HERE: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// A key, a click or the pointer moving in Zeux.
pub fn seen() {
    HERE.set(Some(Instant::now()));
}

/// How long nobody has touched the computer (Windows), or Zeux (elsewhere: the system isn't
/// asked).
fn idle() -> Duration {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::SystemInformation::GetTickCount;
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
        let mut i = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
        if unsafe { GetLastInputInfo(&mut i) } != 0 {
            return Duration::from_millis(unsafe { GetTickCount() }.wrapping_sub(i.dwTime).into());
        }
    }
    match HERE.get() {
        Some(t) => t.elapsed(),
        None => {
            seen();
            Duration::ZERO
        }
    }
}

/// The status others are shown: yours, or away when you were online and aren't here.
pub fn shown(state: &str) -> String {
    if AWAY.get() && state == "online" { "idle".into() } else { state.into() }
}

/// Every little while.
pub fn tick(ui: &AppWindow) {
    let s = st(ui);
    // (in a call you're here, whatever your hands do)
    let away = s.get_auto_away() && !s.get_in_voice() && idle() >= AFTER;
    if AWAY.replace(away) != away {
        crate::features::presence_changed(ui);
    }
}
