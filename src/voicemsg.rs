//! Voice messages: the recorder in the message box. Recording, listening to it before it goes,
//! sending. One at a time; it belongs to the chat it was started in and waits there when you
//! open another (a recording under way stops then).

use crate::{App, AppWindow, backend, features, st, ui};
use slint::{ComponentHandle, ModelRc, Timer, TimerMode, VecModel};
use std::cell::RefCell;
use std::time::Duration;
use zeux_core::AccountCommand;
use zeux_voice::{Clip, Playing, Recorder};

/// Bars in the message box, and in a message's card.
pub const BARS: usize = 60;
/// Held and dragged up this far (px), it's kept to listen to instead of sent.
const KEPT_UP: f32 = 80.0;
/// Shorter than this is a slip of the finger, not a message.
const SHORTEST: Duration = Duration::from_millis(400);

/// (account, room) as `backend::open_key`; the demo's have no account.
type Chat = (String, String);

enum What {
    /// The microphone is being opened.
    Opening,
    On(Recorder),
    Done { clip: Clip, playing: Option<Playing>, at: Duration },
}

struct Rec {
    chat: Chat,
    /// Tells this one from an earlier one whose microphone is still opening.
    id: u64,
    what: What,
    timer: Timer,
}

thread_local! {
    static REC: RefCell<Option<Rec>> = const { RefCell::new(None) };
    static LAST: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// The microphone button.
pub fn start(app: &mut App, ui: &AppWindow) {
    let Some(chat) = backend::chat_on_screen(app, ui) else { return };
    let other = REC.with(|r| r.borrow().as_ref().is_some_and(|r| r.chat != chat));
    if other {
        let ask = features::Ask {
            title: "Record a new message?",
            body: "Another chat has one you recorded and haven't sent. It would be thrown away.",
            action: "Record",
            confirm: true,
            danger: true,
            ..Default::default()
        };
        features::ask(ui, ask, move |app, ui, _| {
            discard(ui);
            if backend::chat_on_screen(app, ui).as_ref() == Some(&chat) {
                open(ui, chat);
            }
        });
        return;
    }
    open(ui, chat);
}

fn open(ui: &AppWindow, chat: Chat) {
    let id = LAST.with(|l| {
        l.set(l.get() + 1);
        l.get()
    });
    REC.with(|r| *r.borrow_mut() = Some(Rec { chat, id, what: What::Opening, timer: Timer::default() }));
    show(ui);
    let settings = settings(ui);
    // a device can take a while to open: not on the UI's thread
    std::thread::spawn(move || {
        let got = Recorder::start(&settings);
        let _ = slint::invoke_from_event_loop(move || opened(id, got));
    });
}

/// How the microphone is recorded: the device and what is done to its sound, as in a call.
pub fn settings(ui: &AppWindow) -> zeux_voice::Settings {
    let cfg = backend::voice_config(ui);
    zeux_voice::Settings {
        noise_suppression: cfg.noise_suppression,
        noise: match cfg.noise {
            1 => zeux_voice::Noise::Strong,
            2 => zeux_voice::Noise::Deep,
            _ => zeux_voice::Noise::Normal,
        },
        auto_gain: cfg.auto_gain,
        bitrate: st(ui).get_voice_msg_kbps() * 1000,
        input: (!cfg.input.is_empty()).then_some(cfg.input),
        ..Default::default()
    }
}

fn opened(id: u64, got: Result<Recorder, String>) {
    let ui = ui();
    let error = REC.with(|r| {
        let mut r = r.borrow_mut();
        // cancelled meanwhile: the recorder is dropped, which closes the microphone
        let rec = r.as_mut().filter(|r| r.id == id && matches!(r.what, What::Opening))?;
        match got {
            Ok(x) => {
                rec.what = What::On(x);
                rec.timer.start(TimerMode::Repeated, Duration::from_millis(50), tick);
                None
            }
            Err(e) => {
                *r = None;
                Some(e)
            }
        }
    });
    if let Some(e) = error {
        backend::toast(&ui, &format!("Can't record: {e}"));
    }
    show(&ui);
}

fn tick() {
    let ui = ui();
    let ended = REC.with(|r| {
        let mut r = r.borrow_mut();
        match r.as_mut().map(|r| (&mut r.what, &r.timer)) {
            Some((What::On(x), _)) => x.ended(),
            Some((What::Done { playing, at, .. }, timer)) => {
                match playing.as_ref().map(|p| p.position()) {
                    Some(Some(p)) => *at = p,
                    _ => {
                        // at the end: back to the start
                        (*playing, *at) = (None, Duration::ZERO);
                        timer.stop();
                    }
                }
                false
            }
            _ => false,
        }
    });
    if ended {
        stop(&ui);
    } else {
        show(&ui);
    }
}

/// Stops recording: it can be listened to, then sent or thrown away.
pub fn stop(ui: &AppWindow) {
    REC.with(|r| {
        let mut r = r.borrow_mut();
        let Some(mut rec) = r.take() else { return };
        rec.timer.stop();
        rec.what = match rec.what {
            // nothing recorded yet
            What::Opening => return,
            What::On(x) => {
                let clip = x.finish();
                if clip.duration() < SHORTEST {
                    return;
                }
                What::Done { clip, playing: None, at: Duration::ZERO }
            }
            done => done,
        };
        *r = Some(rec);
    });
    show(ui);
}

/// The microphone button, held, was let go `up` px above where it was pressed: sent, or kept
/// when it was dragged up. Before the microphone opened there is nothing to send.
pub fn let_go(app: &mut App, ui: &AppWindow, up: f32) {
    st(ui).set_rec_hold(false);
    // (stopped on its own meanwhile, at the longest it can be: it waits)
    if !REC.with(|r| matches!(r.borrow().as_ref().map(|r| &r.what), Some(What::On(_) | What::Opening))) {
        return;
    }
    if up > KEPT_UP {
        stop(ui);
    } else {
        send(app, ui);
    }
    show(ui);
}

/// Another window took the focus while it was held: the release won't come here. It waits.
pub fn held_away(ui: &AppWindow) {
    let s = st(ui);
    if s.get_rec_hold() {
        s.set_rec_hold(false);
        stop(ui);
        show(ui);
    }
}

/// Throws it away.
pub fn discard(ui: &AppWindow) {
    REC.with(|r| r.borrow_mut().take());
    show(ui);
}

/// Zeux is closing: the microphone's threads end now, not with the process under them.
pub fn quit() {
    REC.with(|r| r.borrow_mut().take());
}

/// Plays the recording, or pauses it.
pub fn play(ui: &AppWindow) {
    let output = backend::voice_config(ui).output;
    REC.with(|r| {
        let mut r = r.borrow_mut();
        let Some(rec) = r.as_mut() else { return };
        let What::Done { clip, playing, at } = &mut rec.what else { return };
        if playing.take().is_some() {
            rec.timer.stop();
        } else {
            *playing = Some(clip.play(*at, (!output.is_empty()).then_some(output)));
            rec.timer.start(TimerMode::Repeated, Duration::from_millis(50), tick);
        }
    });
    show(ui);
}

/// A click on its waveform, `f` of the way through.
pub fn seek(ui: &AppWindow, f: f32) {
    let on = REC.with(|r| {
        let mut r = r.borrow_mut();
        let Some(What::Done { clip, playing, at }) = r.as_mut().map(|r| &mut r.what) else { return false };
        *at = clip.duration().mul_f32(f.clamp(0.0, 0.999));
        playing.take().is_some()
    });
    if on {
        play(ui);
    } else {
        show(ui);
    }
}

/// Sends it, straight from recording too.
pub fn send(app: &mut App, ui: &AppWindow) {
    stop(ui);
    // (it's still there to send later)
    let why = REC.with(|r| r.borrow().as_ref().map_or("", |r| backend::cannot_send(&r.chat.0, &r.chat.1)));
    if !why.is_empty() {
        backend::toast(ui, why);
        show(ui);
        return;
    }
    let Some(rec) = REC.with(|r| r.borrow_mut().take()) else {
        show(ui);
        return;
    };
    show(ui);
    let What::Done { clip, .. } = rec.what else { return };
    let (duration_ms, waveform) = (clip.duration().as_millis() as u64, clip.waveform(100));
    if rec.chat.0.is_empty() {
        crate::demo_voice(app, ui, duration_ms, &waveform);
        return;
    }
    let reply_to = backend::reply_taken(app, ui);
    backend::back_to_latest(app, ui);
    backend::account_cmd(&rec.chat.0, AccountCommand::SendVoice { room: rec.chat.1, file: clip.ogg(), duration_ms, waveform, reply_to });
}

/// After anything you did: another chat may be on screen. A recording under way stops, and
/// waits in its own chat.
pub fn moved(app: &App, ui: &AppWindow) {
    let Some(mine) = REC.with(|r| r.borrow().as_ref().map(|r| r.chat.clone())) else { return };
    let here = backend::chat_on_screen(app, ui).as_ref() == Some(&mine);
    if st(ui).get_rec_here() == here {
        return;
    }
    st(ui).set_rec_here(here);
    if !here {
        REC.with(|r| {
            if let Some(Rec { what: What::Done { playing, .. }, timer, .. }) = r.borrow_mut().as_mut() {
                *playing = None;
                timer.stop();
            }
        });
        stop(ui);
    }
}

/// The message box's bar as it is now.
fn show(ui: &AppWindow) {
    let s = st(ui);
    REC.with(|r| {
        let r = r.borrow();
        let Some(rec) = r.as_ref() else {
            s.set_rec_state("".into());
            s.set_rec_hold(false);
            // the next one starts in the chat on screen
            s.set_rec_here(true);
            return;
        };
        let (state, time, bars, at, playing) = match &rec.what {
            What::Opening => ("opening", Duration::ZERO, vec![0.0; BARS], 0.0, false),
            What::On(x) => {
                let mut v = x.levels(BARS);
                // the newest at the right end
                v.splice(0..0, std::iter::repeat_n(0.0, BARS - v.len()));
                ("on", x.duration(), v, 0.0, false)
            }
            What::Done { clip, playing, at } => {
                let whole = clip.duration();
                let time = if at.is_zero() { whole } else { *at };
                ("done", time, clip.waveform(BARS), at.as_secs_f32() / whole.as_secs_f32().max(0.001), playing.is_some())
            }
        };
        s.set_rec_state(state.into());
        let secs = time.as_secs();
        s.set_rec_time(format!("{}:{:02}", secs / 60, secs % 60).into());
        s.set_rec_bars(ModelRc::new(VecModel::from(bars)));
        s.set_rec_at(at);
        s.set_rec_playing(playing);
    });
    ui.window().request_redraw();
}
