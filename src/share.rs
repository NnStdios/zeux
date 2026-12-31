//! Sharing the screen in your call: the picker of what to share (ui/share.slint), which programs are
//! seen and heard with it, and the small picture of it while it goes on.

use std::cell::{Cell, RefCell};
use std::time::Duration;

use slint::{ComponentHandle, Model, Timer, TimerMode};
use zeux_core::web::Sound;
use zeux_core::{AccountCommand, Capabilities, ShareQuality};

use crate::mock::model;
use crate::compose::{self, Composed, Which};
use crate::screens::{self, Program, Source};
use crate::{AppWindow, StreamProgram, StreamSource, backend, st};

/// How often the small picture is taken again.
const ANEW: Duration = Duration::from_secs(1);
/// How long a picture put together here waits for the call to take it.
const TAKES: Duration = Duration::from_secs(40);

/// What the picture can be: how high, and how often it comes. (The last is as large as it is.)
const HEIGHTS: [(u32, &str); 5] = [(480, "480p"), (720, "720p"), (1080, "1080p"), (1440, "1440p"), (2160, "Source")];
const RATES: [(u32, &str); 3] = [(15, "15 fps"), (30, "30 fps"), (60, "60 fps")];

thread_local! {
    /// The most this call takes, and why not more.
    static MOST: RefCell<(ShareQuality, String)> = RefCell::default();
    static PICKER: RefCell<Picker> = RefCell::default();
    /// What was picked last, as `AccountCommand::Share` has it.
    static SHARED: RefCell<String> = RefCell::default();
    /// The picture of only some programs, while it's shared.
    static COMPOSED: RefCell<Option<Composed>> = const { RefCell::new(None) };
    static LOOKS: Timer = Timer::default();
    /// A picture of it is being taken.
    static TAKEN: Cell<bool> = const { Cell::new(false) };
}

/// Which programs are heard with what's shared, or seen on a screen. The numbers are places in
/// [`Picker::programs`], or in [`Picker::views`].
#[derive(Clone, Debug, Default, PartialEq)]
enum Of {
    /// What goes with the picture, until the user says something else: a screen has everything that
    /// is seen on it, a window its own program. (A screen itself is seen whole.)
    #[default]
    WithIt,
    /// All there is (but Zeux isn't heard: the others in the call would hear themselves).
    Everything,
    Nothing,
    Only(Vec<usize>),
    AllBut(Vec<usize>),
}

impl Of {
    /// A program is to be there too (where everything is: only that one), or isn't any longer.
    fn mark(self, program: usize, on: bool) -> Of {
        let without = |v: Vec<usize>| v.into_iter().filter(|p| *p != program).collect::<Vec<_>>();
        match (self, on) {
            (Of::Only(v), true) => Of::Only(without(v).into_iter().chain([program]).collect()),
            (Of::AllBut(v), true) if v.contains(&program) => Some(without(v)).filter(|v| !v.is_empty()).map_or(Of::Everything, Of::AllBut),
            (_, true) => Of::Only(vec![program]),
            // (with the last one goes everything: it never becomes all there is because of that)
            (Of::Only(v), false) => Some(without(v)).filter(|v| !v.is_empty()).map_or(Of::Nothing, Of::Only),
            (Of::AllBut(v), false) => Of::AllBut(without(v).into_iter().chain([program]).collect()),
            (Of::Nothing, false) => Of::Nothing,
            (_, false) => Of::AllBut(vec![program]),
        }
    }

    /// 1: it was picked, 2: it's left out, 0: neither.
    fn marked(&self, program: usize) -> i32 {
        match self {
            Of::Only(v) if v.contains(&program) => 1,
            Of::AllBut(v) if v.contains(&program) => 2,
            _ => 0,
        }
    }

    /// The same programs, in the other list.
    fn there(&self, from: &[Program], to: &[Program]) -> Of {
        let v = |v: &[usize]| v.iter().filter_map(|p| to.iter().position(|t| Some(t.id) == from.get(*p).map(|f| f.id))).collect::<Vec<_>>();
        match self {
            Of::Only(o) => Some(v(o)).filter(|v| !v.is_empty()).map_or(Of::Nothing, Of::Only),
            Of::AllBut(o) => Some(v(o)).filter(|v| !v.is_empty()).map_or(Of::Everything, Of::AllBut),
            Of::WithIt => Of::Everything,
            o => o.clone(),
        }
    }

    /// Everything, nothing, or something in between, as the picker's switch has it.
    fn switch(&self) -> i32 {
        match self {
            Of::Nothing => 1,
            Of::Only(_) | Of::AllBut(_) => -1,
            _ => 0,
        }
    }
}

#[derive(Default)]
struct Picker {
    programs: Vec<Program>,
    /// The programs a screen can be shared with only some of. None: it can't.
    views: Vec<Program>,
    /// Of each thing there is to share: whether it's a window, and of which program.
    of: Vec<(bool, Option<usize>)>,
    heard: Of,
    seen: Of,
    /// The sound can go along at all.
    sound: bool,
}

impl Picker {
    fn new(found: &[Source], programs: Option<Vec<Program>>, views: Vec<Program>) -> Picker {
        let (sound, programs) = (programs.is_some(), programs.unwrap_or_default());
        let of = found.iter().map(|f| (f.window, programs.iter().position(|p| f.window && p.id == f.program))).collect();
        Picker { programs, views, of, heard: Of::WithIt, seen: Of::WithIt, sound }
    }

    /// What is heard, with this one picked.
    fn now(&self, picked: usize) -> Of {
        match (&self.heard, self.of.get(picked)) {
            (Of::WithIt, Some((true, Some(p)))) => Of::Only(vec![*p]),
            (Of::WithIt, Some((true, None))) => Of::Nothing,
            (Of::WithIt, _) => self.seen.there(&self.views, &self.programs),
            (h, _) => h.clone(),
        }
    }

    /// A program is to be heard, or isn't.
    fn mark(&mut self, picked: usize, program: usize, hear: bool) {
        if program < self.programs.len() {
            self.heard = self.now(picked).mark(program, hear);
        }
    }

    /// A program is to be seen on a screen, or isn't.
    fn view(&mut self, program: usize, see: bool) {
        if program < self.views.len() {
            self.seen = std::mem::take(&mut self.seen).mark(program, see);
        }
    }

    /// What of a screen is to be put together here. None: it's shared as it is.
    fn which(&self, picked: usize) -> Option<Which> {
        let ids = |v: &[usize]| v.iter().filter_map(|p| self.views.get(*p)).map(|p| p.id).collect::<Vec<u32>>();
        match &self.seen {
            _ if self.of.get(picked).is_none_or(|o| o.0) => None,
            Of::Only(v) => Some(Which::Only(ids(v))),
            Of::AllBut(v) => Some(Which::AllBut(ids(v))),
            Of::Nothing => Some(Which::Only(vec![])),
            _ => None,
        }
    }

    fn sound(&self, picked: usize) -> Sound {
        let ids = |v: &[usize]| v.iter().filter_map(|p| self.programs.get(*p)).map(|p| p.id).collect::<Vec<u32>>();
        let me = std::process::id();
        match self.now(picked) {
            _ if !self.sound => Sound::None,
            Of::Nothing => Sound::None,
            Of::Only(v) => Sound::Of(ids(&v)),
            Of::AllBut(v) => Sound::Without([vec![me], ids(&v)].concat()),
            _ => Sound::Without(vec![me]),
        }
    }

    fn hears(&self, picked: usize) -> String {
        match self.now(picked) {
            Of::Nothing => "Nothing is heard, only seen".into(),
            Of::Only(v) => format!("Heard: only {}", names(&self.programs, &v)),
            Of::AllBut(v) => format!("Heard: everything but {}", names(&self.programs, &v)),
            _ => "Heard: everything your computer plays".into(),
        }
    }

    fn sees(&self) -> String {
        match &self.seen {
            Of::Nothing => "Nothing is seen: click a program".into(),
            Of::Only(v) => format!("Seen: only {}", names(&self.views, v)),
            Of::AllBut(v) => format!("Seen: everything but {}", names(&self.views, v)),
            _ => "Seen: the whole screen".into(),
        }
    }
}

/// Up to three of them by name.
fn names(all: &[Program], v: &[usize]) -> String {
    let mut n: Vec<&str> = v.iter().filter_map(|p| all.get(*p)).map(|p| p.name.as_str()).collect();
    let more = n.len().saturating_sub(3);
    n.truncate(3);
    match (n.pop(), more) {
        (Some(last), 0) if n.is_empty() => last.to_string(),
        (Some(last), 0) => format!("{} and {last}", n.join(", ")),
        (Some(last), more) => format!("{}, {last} and {more} more", n.join(", ")),
        (None, _) => String::new(),
    }
}

/// The most a shared picture may be in the user's call, and why not more.
pub fn allows(most: ShareQuality, why: String) {
    MOST.replace((most, why));
}

/// Those of them that aren't more than `most` (0: all), and the place of the best that isn't more than
/// `want`.
fn offered(all: &[(u32, &str)], most: u32, want: u32) -> (Vec<slint::SharedString>, i32) {
    let there: Vec<_> = all.iter().filter(|(n, _)| most == 0 || *n <= most).collect();
    let at = there.iter().rposition(|(n, _)| *n <= want).unwrap_or(0);
    (there.iter().map(|(_, name)| (*name).into()).collect(), at as i32)
}

/// What the picker offers of it.
pub fn qualities(ui: &AppWindow, there: bool) {
    let s = st(ui);
    let (most, why) = MOST.with_borrow(Clone::clone);
    let (heights, height) = offered(&HEIGHTS, most.height, s.get_share_height().max(0) as u32);
    let (rates, rate) = offered(&RATES, most.fps, s.get_share_fps().max(0) as u32);
    s.set_share_heights(model(if there { heights } else { vec![] }));
    s.set_share_rates(model(if there { rates } else { vec![] }));
    s.set_share_height_at(height);
    s.set_share_rate_at(rate);
    s.set_share_note(why.into());
}

/// Another one was picked, by its place (-1: as it was). It stays so for the next time.
pub fn quality_picked(ui: &AppWindow, height: i32, rate: i32) {
    let s = st(ui);
    if let Some((n, _)) = HEIGHTS.get(height as usize) {
        s.set_share_height(*n as i32);
    }
    if let Some((n, _)) = RATES.get(rate as usize) {
        s.set_share_fps(*n as i32);
    }
    qualities(ui, true);
    s.invoke_caret_changed();
}

/// As it was picked, for a call that lets it be.
fn quality(ui: &AppWindow) -> ShareQuality {
    let s = st(ui);
    if s.get_share_heights().row_count() == 0 {
        return ShareQuality::default();
    }
    ShareQuality { height: s.get_share_height().max(0) as u32, fps: s.get_share_fps().max(0) as u32 }.within(MOST.with_borrow(|m| m.0))
}

/// Zeux's own picker, with what's there to share as soon as it's looked at. The platform can share one
/// screen or window (`picks_screen`), and what the computer plays, too (`shares_sound`).
pub fn pick(ui: &AppWindow, can: &Capabilities) {
    let (picks, sound) = (can.picks_screen, can.shares_sound);
    if cfg!(not(windows)) && !sound {
        // the system asks for it itself
        return begin(String::new(), Sound::None, ShareQuality::default());
    }
    to_pick(ui, vec![], None, vec![]);
    qualities(ui, can.share_quality);
    let s = st(ui);
    s.set_stream_looking(true);
    s.set_show_stream_picker(true);
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let found = screens::all(picks);
        let programs = if sound { screens::programs() } else { None };
        let views = if picks { screens::seen() } else { vec![] };
        let _ = weak.upgrade_in_event_loop(move |ui| {
            // (unless it's closed by now)
            if st(&ui).get_show_stream_picker() {
                to_pick(&ui, found, programs, views);
            }
        });
    });
}

pub fn to_pick(ui: &AppWindow, found: Vec<Source>, programs: Option<Vec<Program>>, views: Vec<Program>) {
    let s = st(ui);
    let picker = Picker::new(&found, programs, views);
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
    let rows = |v: &[Program]| model(v.iter().map(|p| StreamProgram { name: p.name.as_str().into(), mark: 0 }).collect());
    s.set_stream_programs(rows(&picker.programs));
    s.set_stream_views(rows(&picker.views));
    PICKER.replace(picker);
    marks(ui);
}

/// What is seen and heard, as the picker shows it.
fn marks(ui: &AppWindow) {
    let s = st(ui);
    let picked = s.get_stream_picked().max(0) as usize;
    PICKER.with_borrow(|p| {
        let heard = p.now(picked);
        for (rows, of) in [(s.get_stream_programs(), &heard), (s.get_stream_views(), &p.seen)] {
            for (i, mut row) in rows.iter().enumerate().filter(|(i, r)| r.mark != of.marked(*i)) {
                row.mark = of.marked(i);
                rows.set_row_data(i, row);
            }
        }
        let sources = s.get_stream_sources();
        for (i, mut row) in sources.iter().enumerate() {
            let mark = p.of.get(i).and_then(|o| o.1).map_or(0, |of| heard.marked(of));
            if row.mark != mark {
                row.mark = mark;
                sources.set_row_data(i, row);
            }
        }
        s.set_stream_heard(p.hears(picked).into());
        s.set_stream_all(heard.switch());
        s.set_stream_seen(p.sees().into());
        s.set_stream_whole(p.seen.switch());
    });
}

/// Another one was picked: what is heard may go with it.
pub fn picked(ui: &AppWindow, i: i32) {
    st(ui).set_stream_picked(i);
    marks(ui);
}

/// Everything is to be heard, or nothing.
pub fn hear_all(ui: &AppWindow, all: bool) {
    PICKER.with_borrow_mut(|p| p.heard = if all { Of::Everything } else { Of::Nothing });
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

/// A program is to be seen on a screen that is shared, or left out of it.
pub fn view(ui: &AppWindow, i: i32, see: bool) {
    PICKER.with_borrow_mut(|p| p.view(i.max(0) as usize, see));
    marks(ui);
}

/// The whole screen is to be seen, with everything on it.
pub fn view_all(ui: &AppWindow) {
    PICKER.with_borrow_mut(|p| p.seen = Of::Everything);
    marks(ui);
}

/// It's this one.
pub fn this(ui: &AppWindow, i: usize) {
    if let Some(x) = st(ui).get_stream_sources().row_data(i) {
        let (which, sound) = PICKER.with_borrow(|p| (p.which(i), p.sound(i)));
        match which.map(|w| compose::of(&x.id, w)) {
            None => begin(x.id.into(), sound, quality(ui)),
            Some(Some(c)) => {
                let id = c.id.clone();
                begin(id.clone(), sound, quality(ui));
                COMPOSED.set(Some(c));
                // (one the call doesn't take isn't kept)
                let weak = ui.as_weak();
                Timer::single_shot(TAKES, move || {
                    if weak.upgrade().is_some_and(|ui| !st(&ui).get_streaming()) {
                        COMPOSED.with_borrow_mut(|c| c.take_if(|c| c.id == id));
                    }
                });
            }
            // (never the whole screen instead)
            Some(None) => backend::toast(ui, "Couldn't put the picture of the screen together. Nothing is shared."),
        }
    }
    // (their pictures aren't kept)
    to_pick(ui, vec![], None, vec![]);
}

fn begin(what: String, sound: Sound, quality: ShareQuality) {
    if let Some(account) = backend::call_account() {
        SHARED.replace(what.clone());
        COMPOSED.set(None);
        backend::account_cmd(&account, AccountCommand::Share { what: Some(what), sound, quality });
    }
}

/// Nothing is shared any longer. (That it isn't, the platform says: `VoiceStatus::sharing`.)
pub fn end() {
    if let Some(account) = backend::call_account() {
        backend::account_cmd(&account, AccountCommand::Share { what: None, sound: Sound::None, quality: ShareQuality::default() });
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
        COMPOSED.set(None);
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
        // (Zeux can be seen, but isn't heard)
        let views = [("Firefox", 11), ("Notes", 20), ("Zeux", 21), ("Game", 13)].map(|(n, id)| Program { id, name: n.into() });
        Picker::new(&[source(false, 0), source(true, 11), source(true, 99)], Some(programs), views.into())
    }

    #[test]
    fn only_what_the_call_takes_is_offered() {
        let names = |v: (Vec<slint::SharedString>, i32)| (v.0.iter().map(|n| n.to_string()).collect::<Vec<_>>().join(" "), v.1);
        assert_eq!(names(offered(&HEIGHTS, 720, 1080)), ("480p 720p".into(), 1));
        assert_eq!(names(offered(&HEIGHTS, 1080, 480)), ("480p 720p 1080p".into(), 0));
        assert_eq!(names(offered(&HEIGHTS, 0, 2160)), ("480p 720p 1080p 1440p Source".into(), 4));
        assert_eq!(names(offered(&RATES, 30, 60)), ("15 fps 30 fps".into(), 1));
        assert_eq!(names(offered(&RATES, 60, 0)), ("15 fps 30 fps 60 fps".into(), 0));
        let most = ShareQuality { height: 720, fps: 30 };
        assert_eq!(ShareQuality { height: 2160, fps: 15 }.within(most), ShareQuality { height: 720, fps: 15 });
        assert_eq!(ShareQuality::default().within(most), ShareQuality::default());
        assert_eq!(most.within(ShareQuality::default()), most);
    }

    #[test]
    fn what_goes_with_the_picture() {
        let me = std::process::id();
        let p = picker();
        assert_eq!([0, 1, 2].map(|i| p.sound(i)), [Sound::Without(vec![me]), Sound::Of(vec![11]), Sound::None]);
        assert_eq!([p.now(0).marked(0), p.now(1).marked(0), p.now(1).marked(1)], [0, 1, 0]);
        let silent = Picker::new(&[], None, vec![]);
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
        assert_eq!((p.sound(0), p.hears(0)), (Sound::Without(vec![me, 12, 14]), "Heard: everything but mpv and Spotify".into()));
        assert_eq!((p.now(0).marked(1), p.now(0).marked(0)), (2, 0));
        p.mark(0, 1, true);
        p.mark(0, 3, true);
        assert_eq!(p.sound(0), Sound::Without(vec![me]));
        // of everything, only the ones picked, whatever is shared then
        p.mark(0, 2, true);
        p.mark(0, 1, true);
        assert_eq!((p.sound(0), p.sound(1)), (Sound::Of(vec![13, 12]), Sound::Of(vec![13, 12])));
        p.mark(0, 2, false);
        p.mark(0, 0, false);
        assert_eq!((p.sound(0), p.hears(0)), (Sound::Of(vec![12]), "Heard: only mpv".into()));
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
        assert_eq!(p.hears(1), "Heard: only Firefox, mpv, Game and 2 more");
    }

    #[test]
    fn programs_are_seen_or_left_out() {
        let me = std::process::id();
        let mut p = picker();
        assert_eq!((p.which(0), p.sees()), (None, "Seen: the whole screen".into()));
        // only some of it: what they play goes along, and nothing else
        p.view(0, true);
        p.view(1, true);
        assert_eq!((p.which(0), p.sees()), (Some(Which::Only(vec![11, 20])), "Seen: only Firefox and Notes".into()));
        assert_eq!(p.sound(0), Sound::Of(vec![11]));
        // (a window is shared as it is)
        assert_eq!((p.which(1), p.sound(1)), (None, Sound::Of(vec![11])));
        // with the last one, nothing is left: never the whole screen because of that
        p.view(0, false);
        p.view(1, false);
        assert_eq!((p.which(0), p.sound(0), p.seen.switch()), (Some(Which::Only(vec![])), Sound::None, 1));
        // everything but some
        let mut p = picker();
        p.view(2, false);
        assert_eq!((p.which(0), p.sound(0)), (Some(Which::AllBut(vec![21])), Sound::Without(vec![me])));
        p.view(3, false);
        p.view(9, false);
        assert_eq!((p.which(0), p.sound(0)), (Some(Which::AllBut(vec![21, 13])), Sound::Without(vec![me, 13])));
        // the sound can be something else
        p.mark(0, 1, true);
        assert_eq!((p.which(0), p.sound(0)), (Some(Which::AllBut(vec![21, 13])), Sound::Of(vec![12])));
        p.view(2, true);
        p.view(3, true);
        assert_eq!(p.which(0), None);
    }
}
