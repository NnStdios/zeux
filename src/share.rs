//! Sharing the screen in your call: the picker of what to share (ui/share.slint), what is heard with
//! it, and the small picture of it while it goes on.

use std::cell::{Cell, RefCell};
use std::time::Duration;

use slint::{ComponentHandle, Model, Timer, TimerMode};
use zeux_core::AccountCommand;
use zeux_core::web::Sound;

use crate::mock::model;
use crate::screens::{self, Program, Source};
use crate::{AppWindow, StreamProgram, StreamSource, backend, st};

/// How often the small picture is taken again.
const ANEW: Duration = Duration::from_secs(1);

thread_local! {
    static PICKER: RefCell<Picker> = RefCell::default();
    /// What was picked last, as `AccountCommand::Share` has it.
    static SHARED: RefCell<String> = RefCell::default();
    static LOOKS: Timer = Timer::default();
    /// A picture of it is being taken.
    static TAKEN: Cell<bool> = const { Cell::new(false) };
}

/// What is heard with what's shared. The numbers are places in [`Picker::programs`].
#[derive(Clone, Debug, Default, PartialEq)]
enum Heard {
    /// What goes with the picture, until the user says something else: a screen has everything, a
    /// window its own program.
    #[default]
    WithIt,
    /// All there is but Zeux: the others in the call would hear themselves.
    Everything,
    Nothing,
    Only(Vec<usize>),
    AllBut(Vec<usize>),
}

#[derive(Default)]
struct Picker {
    programs: Vec<Program>,
    /// Of each thing there is to share: whether it's a window, and of which program.
    of: Vec<(bool, Option<usize>)>,
    heard: Heard,
    /// The sound can go along at all.
    sound: bool,
}

impl Picker {
    fn new(found: &[Source], programs: Option<Vec<Program>>) -> Picker {
        let (sound, programs) = (programs.is_some(), programs.unwrap_or_default());
        let of = found.iter().map(|f| (f.window, programs.iter().position(|p| f.window && p.id == f.program))).collect();
        Picker { programs, of, heard: Heard::WithIt, sound }
    }

    /// What is heard, with this one picked.
    fn now(&self, picked: usize) -> Heard {
        match (&self.heard, self.of.get(picked)) {
            (Heard::WithIt, Some((true, Some(p)))) => Heard::Only(vec![*p]),
            (Heard::WithIt, Some((true, None))) => Heard::Nothing,
            (Heard::WithIt, _) => Heard::Everything,
            (h, _) => h.clone(),
        }
    }

    /// A program is to be heard too (where everything is: only that one), or isn't any longer.
    fn mark(&mut self, picked: usize, program: usize, hear: bool) {
        if program >= self.programs.len() {
            return;
        }
        let without = |v: Vec<usize>| v.into_iter().filter(|p| *p != program).collect::<Vec<_>>();
        self.heard = match (self.now(picked), hear) {
            (Heard::Only(v), true) => Heard::Only(without(v).into_iter().chain([program]).collect()),
            (Heard::AllBut(v), true) if v.contains(&program) => Some(without(v)).filter(|v| !v.is_empty()).map_or(Heard::Everything, Heard::AllBut),
            (_, true) => Heard::Only(vec![program]),
            (Heard::Only(v), false) => Some(without(v)).filter(|v| !v.is_empty()).map_or(Heard::Nothing, Heard::Only),
            (Heard::AllBut(v), false) => Heard::AllBut(without(v).into_iter().chain([program]).collect()),
            (Heard::Nothing, false) => Heard::Nothing,
            (_, false) => Heard::AllBut(vec![program]),
        };
    }

    fn sound(&self, picked: usize) -> Sound {
        let ids = |v: &[usize]| v.iter().filter_map(|p| self.programs.get(*p)).map(|p| p.id).collect::<Vec<u32>>();
        let me = std::process::id();
        match self.now(picked) {
            _ if !self.sound => Sound::None,
            Heard::Nothing => Sound::None,
            Heard::Only(v) => Sound::Of(ids(&v)),
            Heard::AllBut(v) => Sound::Without([vec![me], ids(&v)].concat()),
            Heard::WithIt | Heard::Everything => Sound::Without(vec![me]),
        }
    }

    /// 1: it's heard because it was picked, 2: it's left out, 0: neither.
    fn marked(&self, picked: usize, program: usize) -> i32 {
        match self.now(picked) {
            Heard::Only(v) if v.contains(&program) => 1,
            Heard::AllBut(v) if v.contains(&program) => 2,
            _ => 0,
        }
    }

    fn says(&self, picked: usize) -> String {
        let names = |v: &[usize]| {
            let mut n: Vec<&str> = v.iter().filter_map(|p| self.programs.get(*p)).map(|p| p.name.as_str()).collect();
            let more = n.len().saturating_sub(3);
            n.truncate(3);
            match (n.pop(), more) {
                (Some(last), 0) if n.is_empty() => last.to_string(),
                (Some(last), 0) => format!("{} and {last}", n.join(", ")),
                (Some(last), more) => format!("{}, {last} and {more} more", n.join(", ")),
                (None, _) => String::new(),
            }
        };
        match self.now(picked) {
            Heard::Nothing => "Nothing is heard, only seen".into(),
            Heard::Only(v) => format!("Heard: only {}", names(&v)),
            Heard::AllBut(v) => format!("Heard: everything but {}", names(&v)),
            Heard::WithIt | Heard::Everything => "Heard: everything your computer plays".into(),
        }
    }
}

/// Zeux's own picker, with what's there to share as soon as it's looked at. `picks`: the platform can
/// share one screen or window; `sound`: what the computer plays, too.
pub fn pick(ui: &AppWindow, picks: bool, sound: bool) {
    if cfg!(not(windows)) && !sound {
        // the system asks for it itself
        return begin(String::new(), Sound::None);
    }
    to_pick(ui, vec![], None);
    let s = st(ui);
    s.set_stream_looking(true);
    s.set_show_stream_picker(true);
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let found = screens::all(picks);
        let programs = if sound { screens::programs() } else { None };
        let _ = weak.upgrade_in_event_loop(move |ui| {
            // (unless it's closed by now)
            if st(&ui).get_show_stream_picker() {
                to_pick(&ui, found, programs);
            }
        });
    });
}

pub fn to_pick(ui: &AppWindow, found: Vec<Source>, programs: Option<Vec<Program>>) {
    let s = st(ui);
    let picker = Picker::new(&found, programs);
    let row = |(f, (_, program)): (&Source, &(bool, Option<usize>))| StreamSource {
        name: f.name.as_str().into(),
        kind: if f.window { "window" } else { "screen" }.into(),
        id: f.id.as_str().into(),
        picture: f.picture.as_ref().map(backend::to_image).unwrap_or_default(),
        program: program.and_then(|p| picker.programs.get(p)).map(|p| p.name.as_str().into()).unwrap_or_default(),
        ..Default::default()
    };
    s.set_stream_looking(false);
    s.set_stream_picked(0);
    s.set_stream_sound(picker.sound);
    s.set_stream_screens(found.iter().filter(|f| !f.window).count() as i32);
    s.set_stream_sources(model(found.iter().zip(&picker.of).map(row).collect()));
    s.set_stream_programs(model(picker.programs.iter().map(|p| StreamProgram { name: p.name.as_str().into(), mark: 0 }).collect()));
    PICKER.replace(picker);
    marks(ui);
}

/// What is heard, as the picker shows it.
fn marks(ui: &AppWindow) {
    let s = st(ui);
    let picked = s.get_stream_picked().max(0) as usize;
    PICKER.with_borrow(|p| {
        let (programs, sources) = (s.get_stream_programs(), s.get_stream_sources());
        for (i, mut row) in programs.iter().enumerate() {
            let mark = p.marked(picked, i);
            if row.mark != mark {
                row.mark = mark;
                programs.set_row_data(i, row);
            }
        }
        for (i, mut row) in sources.iter().enumerate() {
            let mark = p.of.get(i).and_then(|o| o.1).map_or(0, |of| p.marked(picked, of));
            if row.mark != mark {
                row.mark = mark;
                sources.set_row_data(i, row);
            }
        }
        s.set_stream_heard(p.says(picked).into());
        s.set_stream_all(match p.now(picked) {
            Heard::Nothing => 1,
            Heard::Only(_) | Heard::AllBut(_) => -1,
            _ => 0,
        });
    });
}

/// Another one was picked: what is heard may go with it.
pub fn picked(ui: &AppWindow, i: i32) {
    st(ui).set_stream_picked(i);
    marks(ui);
}

/// Everything is to be heard, or nothing.
pub fn hear_all(ui: &AppWindow, all: bool) {
    PICKER.with_borrow_mut(|p| p.heard = if all { Heard::Everything } else { Heard::Nothing });
    marks(ui);
}

/// A program is to be heard, or left out: by its place in the list, or by a window of it.
pub fn mark(ui: &AppWindow, i: i32, window: bool, hear: bool) {
    let picked = st(ui).get_stream_picked().max(0) as usize;
    PICKER.with_borrow_mut(|p| {
        let program = if window { p.of.get(i.max(0) as usize).and_then(|o| o.1) } else { Some(i.max(0) as usize) };
        if let Some(program) = program.filter(|_| p.sound) {
            p.mark(picked, program, hear);
        }
    });
    marks(ui);
}

/// It's this one.
pub fn this(ui: &AppWindow, i: usize) {
    if let Some(x) = st(ui).get_stream_sources().row_data(i) {
        begin(x.id.into(), PICKER.with_borrow(|p| p.sound(i)));
    }
    // (their pictures aren't kept)
    to_pick(ui, vec![], None);
}

fn begin(what: String, sound: Sound) {
    if let Some(account) = backend::call_account() {
        SHARED.replace(what.clone());
        backend::account_cmd(&account, AccountCommand::Share { what: Some(what), sound });
    }
}

/// Nothing is shared any longer. (That it isn't, the platform says: `VoiceStatus::sharing`.)
pub fn end() {
    if let Some(account) = backend::call_account() {
        backend::account_cmd(&account, AccountCommand::Share { what: None, sound: Sound::None });
    }
}

/// While it's shared there's a small picture of it, taken here: not what the platform sends.
pub fn shown(ui: &AppWindow, on: bool) {
    let s = st(ui);
    let was = s.get_streaming();
    s.set_streaming(on);
    if on == was {
        return;
    }
    s.set_share_picture(Default::default());
    if !on {
        return LOOKS.with(|t| t.stop());
    }
    take(ui);
    let weak = ui.as_weak();
    LOOKS.with(|t| {
        t.start(TimerMode::Repeated, ANEW, move || {
            let Some(ui) = weak.upgrade() else { return };
            if !st(&ui).get_streaming() {
                st(&ui).set_share_picture(Default::default());
                LOOKS.with(|t| t.stop());
            } else if ui.window().is_visible() && !ui.window().is_minimized() {
                take(&ui);
            }
        })
    });
}

fn take(ui: &AppWindow) {
    if TAKEN.replace(true) {
        return;
    }
    let (weak, what) = (ui.as_weak(), SHARED.with_borrow(Clone::clone));
    std::thread::spawn(move || {
        let picture = screens::one(&what);
        let _ = weak.upgrade_in_event_loop(move |ui| {
            TAKEN.set(false);
            // (one that can't be drawn now stays as it was)
            if let Some(p) = picture.filter(|_| st(&ui).get_streaming()) {
                st(&ui).set_share_picture(backend::to_image(&p));
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A screen, a window of the first program, and one of a program that isn't known.
    fn picker() -> Picker {
        let source = |window, program| Source { id: String::new(), name: String::new(), window, picture: None, program };
        let programs = ["Firefox", "mpv", "Game", "Spotify", "Steam"].iter().zip(11..).map(|(n, id)| Program { id, name: n.to_string() }).collect();
        Picker::new(&[source(false, 0), source(true, 11), source(true, 99)], Some(programs))
    }

    #[test]
    fn what_goes_with_the_picture() {
        let me = std::process::id();
        let p = picker();
        assert_eq!([0, 1, 2].map(|i| p.sound(i)), [Sound::Without(vec![me]), Sound::Of(vec![11]), Sound::None]);
        assert_eq!([p.marked(0, 0), p.marked(1, 0), p.marked(1, 1)], [0, 1, 0]);
        let silent = Picker::new(&[], None);
        assert_eq!(silent.sound(0), Sound::None);
    }

    #[test]
    fn programs_are_heard_or_left_out() {
        let me = std::process::id();
        // of everything, some are left out, and are heard again
        let mut p = picker();
        p.mark(0, 1, false);
        p.mark(0, 3, false);
        p.mark(0, 3, false);
        assert_eq!((p.sound(0), p.says(0)), (Sound::Without(vec![me, 12, 14]), "Heard: everything but mpv and Spotify".into()));
        assert_eq!((p.marked(0, 1), p.marked(0, 0)), (2, 0));
        p.mark(0, 1, true);
        p.mark(0, 3, true);
        assert_eq!(p.sound(0), Sound::Without(vec![me]));
        // of everything, only the ones picked, whatever is shared then
        p.mark(0, 2, true);
        p.mark(0, 1, true);
        assert_eq!((p.sound(0), p.sound(1)), (Sound::Of(vec![13, 12]), Sound::Of(vec![13, 12])));
        p.mark(0, 2, false);
        p.mark(0, 0, false);
        assert_eq!((p.sound(0), p.says(0)), (Sound::Of(vec![12]), "Heard: only mpv".into()));
        // and with the last one goes the sound: never everything because of that
        p.mark(0, 1, false);
        p.mark(0, 1, false);
        assert_eq!(p.sound(0), Sound::None);
        // with a window's own program goes another
        let mut p = picker();
        p.mark(1, 1, true);
        assert_eq!(p.sound(1), Sound::Of(vec![11, 12]));
        p.mark(1, 9, true);
        for i in 2..5 {
            p.mark(1, i, true);
        }
        assert_eq!(p.says(1), "Heard: only Firefox, mpv, Game and 2 more");
    }
}
