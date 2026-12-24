//! "Hear yourself" (Settings → Voice & video): a few seconds of your microphone, as others would
//! hear it (noise suppression, automatic gain), played back to you. It stays in memory and goes
//! nowhere.

use crate::{App, AppWindow, backend, st, ui};
use slint::{Timer, TimerMode};
use std::cell::RefCell;
use std::time::Duration;
use zeux_voice::{Playing, Recorder};

/// How long it listens.
const LONG: Duration = Duration::from_secs(5);

enum What {
    Opening,
    Listening(Recorder),
    Playing(Playing),
}

struct Test {
    /// Tells it from an earlier one whose microphone is still opening.
    id: u64,
    what: What,
    _timer: Timer,
}

thread_local! {
    static TEST: RefCell<Option<Test>> = const { RefCell::new(None) };
    static LAST: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// The button: starts it, or stops it wherever it is.
pub fn press(_app: &App, ui: &AppWindow) {
    if TEST.with(|t| t.borrow_mut().take()).is_some() {
        return show(ui);
    }
    if st(ui).get_in_voice() {
        return backend::toast(ui, "You're in a call: the others would hear the test. Leave it first");
    }
    let id = LAST.with(|l| {
        l.set(l.get() + 1);
        l.get()
    });
    let timer = Timer::default();
    timer.start(TimerMode::Repeated, Duration::from_millis(50), tick);
    TEST.with(|t| *t.borrow_mut() = Some(Test { id, what: What::Opening, _timer: timer }));
    show(ui);
    let settings = crate::voicemsg::settings(ui);
    // a device can take a while to open: not on the UI's thread
    std::thread::spawn(move || {
        let got = Recorder::start(&settings);
        let _ = slint::invoke_from_event_loop(move || opened(id, got));
    });
}

/// Zeux is closing: the microphone's threads end now, not with the process under them.
pub fn quit() {
    TEST.with(|t| t.borrow_mut().take());
}

fn opened(id: u64, got: Result<Recorder, String>) {
    let error = TEST.with(|t| {
        let mut t = t.borrow_mut();
        // stopped meanwhile: the recorder is dropped, which closes the microphone
        let test = t.as_mut().filter(|t| t.id == id)?;
        match got {
            Ok(r) => {
                test.what = What::Listening(r);
                None
            }
            Err(e) => {
                *t = None;
                Some(e)
            }
        }
    });
    let ui = ui();
    if let Some(e) = error {
        backend::toast(&ui, &format!("The microphone can't be heard: {e}"));
    }
    show(&ui);
}

fn tick() {
    let ui = ui();
    let output = backend::voice_config(&ui).output;
    let gone = !st(&ui).get_show_settings();
    let old = TEST.with(|t| {
        let mut t = t.borrow_mut();
        let now = t.take()?;
        let Test { id, what, _timer } = now;
        let what = match what {
            _ if gone => None,
            What::Listening(r) if r.duration() >= LONG || r.ended() => {
                let clip = r.finish();
                (!clip.duration().is_zero()).then(|| What::Playing(clip.play(Duration::ZERO, (!output.is_empty()).then_some(output))))
            }
            What::Playing(p) if p.position().is_none() => None,
            same => Some(same),
        };
        match what {
            Some(what) => {
                *t = Some(Test { id, what, _timer });
                None
            }
            // (the timer is running now: it's let go of outside its own callback's borrow)
            None => Some(_timer),
        }
    });
    drop(old);
    show(&ui);
}

fn show(ui: &AppWindow) {
    let (state, left, level) = TEST.with(|t| match t.borrow().as_ref().map(|t| &t.what) {
        None => (0, 0, 0.0),
        Some(What::Opening) => (1, LONG.as_secs() as i32, 0.0),
        Some(What::Listening(r)) => {
            let left = LONG.saturating_sub(r.duration()).as_secs_f32().ceil() as i32;
            (1, left, r.levels(3).into_iter().fold(0.0, f32::max))
        }
        Some(What::Playing(_)) => (2, 0, 0.0),
    });
    let s = st(ui);
    s.set_mic_test(state);
    s.set_mic_test_left(left);
    s.set_mic_test_level(level);
}
