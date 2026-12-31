//! GIFs to send: found by the platform of the open chat (`Capabilities::gifs`), which gives their
//! addresses, and sent as a message with that. Their pictures are only kept while the picker is open.

use std::cell::RefCell;
use std::time::Duration;

use slint::{Image, Model, Timer, TimerMode};
use zeux_core::{AccountCommand, Gif, media::Animation};

use crate::{App, AppWindow, GifItem, backend, model, st, with_app};

/// Typing goes on: only what stands still this long is looked for.
const PAUSE: Duration = Duration::from_millis(600);

thread_local! {
    /// What is looked for right now, and where.
    static ASKED: RefCell<Option<(String, String)>> = const { RefCell::new(None) };
    static TYPED: Timer = Timer::default();
}

/// The user types what to look for (`now`: they pressed Enter, or picked a word).
pub fn search(ui: &AppWindow, query: &str, now: bool) {
    let query = query.trim().to_string();
    let s = st(ui);
    TYPED.with(Timer::stop);
    if query.is_empty() {
        forget(ui);
        return;
    }
    s.set_gif_busy(true);
    s.set_gif_error("".into());
    let ask = move || {
        with_app(|app, ui| {
            let Some((account, room)) = backend::open_key(app) else { return st(ui).set_gif_busy(false) };
            let new = (account.clone(), query.clone());
            // (the same again, unless it's still on its way or didn't work)
            if ASKED.with_borrow(|a| a.as_ref() == Some(&new)) {
                return st(ui).set_gif_busy(st(ui).get_gifs().row_count() == 0);
            }
            ASKED.set(Some(new));
            backend::account_cmd(&account, AccountCommand::Gifs { room, query: query.clone() });
        })
    };
    let wait = if now { Duration::ZERO } else { PAUSE };
    TYPED.with(|t| t.start(TimerMode::SingleShot, wait, ask));
}

/// They were found, or why not.
pub fn found(ui: &AppWindow, account: String, query: String, gifs: Vec<Gif>, error: &str) {
    if ASKED.with_borrow(|a| a.as_ref() != Some(&(account, query))) {
        return;
    }
    let s = st(ui);
    s.set_gif_busy(false);
    s.set_gif_error(if !error.is_empty() { format!("Couldn't look for GIFs: {error}.").into() } else if gifs.is_empty() { "No GIFs found".into() } else { "".into() });
    if gifs.is_empty() {
        // (to try the same once more)
        ASKED.set(None);
    }
    s.set_gifs(model(gifs.into_iter().map(|g| GifItem { url: g.url.into(), title: g.title.into(), ..Default::default() }).collect()));
}

/// How one of them looks.
pub fn picture(ui: &AppWindow, account: &str, url: &str, animation: &Animation) {
    if ASKED.with_borrow(|a| a.as_ref().is_none_or(|(of, _)| of != account)) {
        return;
    }
    let all = st(ui).get_gifs();
    for i in 0..all.row_count() {
        let Some(mut g) = all.row_data(i).filter(|g| g.url == url) else { continue };
        let (ms, frames) = backend::anim_frames(animation);
        g.image = frames.first().cloned().unwrap_or_default();
        g.ready = !frames.is_empty();
        (g.frames, g.frame_ms) = (model(frames), ms as i32);
        all.set_row_data(i, g);
    }
}

/// One is picked: it goes out by itself, and what is in the composer stays there.
pub fn send(app: &mut App, ui: &AppWindow, i: usize) {
    let Some(g) = st(ui).get_gifs().row_data(i).filter(|g| !g.url.is_empty()) else { return };
    st(ui).set_show_gif(false);
    backend::send_link(app, ui, &g.url);
}

/// The picker is closed, or empty again.
pub fn forget(ui: &AppWindow) {
    TYPED.with(Timer::stop);
    ASKED.set(None);
    let s = st(ui);
    s.set_gif_busy(false);
    s.set_gif_error("".into());
    s.set_gifs(model(vec![]));
}

/// For the scripted runs: a made-up one.
pub fn made_up(i: u8, width: u32, height: u32) -> Animation {
    let frame = |n: u8| zeux_core::media::Picture { width, height, rgba: (0..width * height).flat_map(|p| [i * 25, (p % width) as u8, n * 40, 255]).collect::<Vec<u8>>().into() };
    Animation { frames: (0..6).map(frame).collect(), delays: vec![100; 6] }
}

/// And some that were found.
pub fn pretend(ui: &AppWindow) {
    let one = |i: u8| {
        let (ms, frames) = backend::anim_frames(&made_up(i, 160, 120));
        GifItem { url: format!("https://example.com/{i}").into(), title: format!("Made-up {i}").into(), image: frames.first().cloned().unwrap_or_else(Image::default), ready: i != 4, frames: model(frames), frame_ms: ms as i32, ..Default::default() }
    };
    let s = st(ui);
    s.set_show_gif(true);
    s.set_gifs(model((1..=9).map(one).collect()));
}
