//! What was open, kept as it changes (`open.toml` next to `prefs.toml`), so a window opened
//! again after a crash (src/watch.rs) shows it again: the chat, and the call you were in, muted
//! as you were. What was typed is in `drafts.toml` as always. Closing Zeux takes the file away:
//! an ordinary start opens as it always did. And `logs/crash.log`, what went wrong.

use std::cell::{Cell, RefCell};
use std::io::Write;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use slint::ComponentHandle;

use crate::watch::Crashed;
use crate::{App, AppWindow, backend, st};

/// (account, room), or for a call (server, room): the server's id has its account's in it.
type Place = (String, String);

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Open {
    #[serde(skip_serializing_if = "Option::is_none")]
    chat: Option<Place>,
    #[serde(skip_serializing_if = "Option::is_none")]
    call: Option<Place>,
    muted: bool,
    deafened: bool,
}

/// What isn't there again after this long isn't opened any more: you're elsewhere by now.
const PATIENCE: Duration = Duration::from_secs(90);
/// The log starts anew at this size.
const LOG_MAX: u64 = 256 * 1024;

thread_local! {
    static WRITTEN: RefCell<Open> = RefCell::default();
    static CLOSED: Cell<bool> = const { Cell::new(false) };
    /// Still to be opened again, and until when.
    static WAITING: RefCell<Option<(Open, Instant)>> = const { RefCell::new(None) };
}

fn path() -> Option<PathBuf> {
    Some(crate::prefs::config_dir()?.join("open.toml"))
}

/// After every change in the window: what's open now, if that's something else.
pub fn note(app: &App, ui: &AppWindow) {
    if CLOSED.get() || !backend::is_real(app) {
        return;
    }
    let s = st(ui);
    let mut now = Open { chat: backend::room_on_screen(app, ui), call: backend::call_place(), muted: s.get_mic_muted(), deafened: s.get_deafened() };
    WAITING.with_borrow_mut(|w| {
        if w.as_ref().is_some_and(|(_, until)| Instant::now() > *until) {
            *w = None;
        }
        if let Some((o, _)) = w {
            now.chat = o.chat.clone().or(now.chat.take());
            now.call = o.call.clone().or(now.call.take());
        }
    });
    WRITTEN.with_borrow_mut(|w| {
        if *w != now {
            if let (Some(f), Ok(text)) = (path(), toml::to_string(&now)) {
                crate::prefs::write_file(&f, &text);
            }
            *w = now;
        }
    });
}

/// Zeux is closing.
pub fn forget() {
    CLOSED.set(true);
    if let Some(f) = path() {
        let _ = std::fs::remove_file(f);
    }
}

/// At the start, once the accounts are on their way.
pub fn start(ui: &AppWindow, crashed: &Crashed) {
    if crashed.times == 0 {
        return;
    }
    log(&format!("Zeux ended by {}; opened again", crashed.why()));
    let open: Open = path().and_then(|f| std::fs::read_to_string(f).ok()).and_then(|t| toml::from_str(&t).ok()).unwrap_or_default();
    let s = st(ui);
    s.set_mic_muted(open.muted);
    s.set_deafened(open.deafened);
    // twice in a row: the chat or the call may be why
    let whole = crashed.times == 1;
    let what = if whole || (open.chat.is_none() && open.call.is_none()) { "" } else { ", this time without what was open" };
    let text = format!("Zeux crashed and opened again{what}. Why is in logs/crash.log");
    let weak = ui.as_weak();
    slint::Timer::single_shot(Duration::from_millis(900), move || {
        if let Some(ui) = weak.upgrade() {
            crate::features::toast(&ui, &text);
        }
    });
    if whole {
        WAITING.set(Some((open, Instant::now() + PATIENCE)));
    }
}

/// The accounts said something: what was open is opened, if it's there by now.
pub fn reopen(app: &mut App, ui: &AppWindow) {
    let Some((open, _)) = WAITING.with_borrow(|w| w.clone()) else { return };
    // the call first: it can bring its channel's page with it
    if open.call.as_ref().is_some_and(|c| backend::rejoin(app, ui, c)) {
        WAITING.with_borrow_mut(|w| w.iter_mut().for_each(|w| w.0.call = None));
    }
    if open.chat.as_ref().is_some_and(|c| backend::open_place(app, ui, c)) {
        WAITING.with_borrow_mut(|w| w.iter_mut().for_each(|w| w.0.chat = None));
    }
    WAITING.with_borrow_mut(|w| {
        w.take_if(|w| w.0.chat.is_none() && w.0.call.is_none());
    });
}

/// You opened a chat yourself: the one from before stays closed.
pub fn elsewhere() {
    WAITING.with_borrow_mut(|w| w.iter_mut().for_each(|w| w.0.chat = None));
}

/// You joined or left a call yourself: the one from before stays over.
pub fn other_call() {
    WAITING.with_borrow_mut(|w| w.iter_mut().for_each(|w| w.0.call = None));
}

// ------------------------------------------------------------------ logs/crash.log

/// A panic says why in the log too: on Windows nobody sees what a program writes.
pub fn log_panics() {
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |p| {
        let thread = std::thread::current();
        log(&format!("Zeux {}, thread '{}': {p}", env!("CARGO_PKG_VERSION"), thread.name().unwrap_or("?")));
        hook(p);
    }));
}

pub fn log(text: &str) {
    let Some(dir) = crate::prefs::config_dir().map(|d| d.join("logs")) else { return };
    let _ = std::fs::create_dir_all(&dir);
    let f = dir.join("crash.log");
    if f.metadata().is_ok_and(|m| m.len() > LOG_MAX) {
        let _ = std::fs::rename(&f, dir.join("crash.old.log"));
    }
    let mut o = std::fs::OpenOptions::new();
    o.append(true).create(true);
    // (a panic can quote what it was working on, a message say)
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    if let Ok(mut f) = o.open(f) {
        let _ = writeln!(f, "{}  {text}", zeux_core::time::stamp(zeux_core::time::now_ms()));
    }
}

/// The watcher (Linux) leaves Zeux closed: said where it can still be seen.
#[cfg_attr(windows, allow(dead_code))]
pub fn gave_up(crashed: &Crashed) {
    log(&format!("Zeux ended by {}, {} times in a row; it stays closed", crashed.why(), crashed.times));
    eprintln!("zeux: it keeps crashing ({}); see logs/crash.log in its folder", crashed.why());
    #[cfg(not(any(windows, target_os = "android")))]
    let _ = notify_rust::Notification::new().appname("Zeux").summary("Zeux keeps crashing").body("It stays closed for now. Why is in logs/crash.log in its folder.").show();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_open_is_kept() {
        let o = Open { chat: Some(("a1".into(), "!r:x.org".into())), call: Some(("m1\u{1f}3".into(), "3/17".into())), muted: true, deafened: false };
        assert_eq!(toml::from_str::<Open>(&toml::to_string(&o).unwrap()).unwrap(), o);
        assert_eq!(toml::from_str::<Open>("muted = true").unwrap(), Open { muted: true, ..Default::default() });
    }
}
