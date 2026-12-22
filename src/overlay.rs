//! The call overlay (Settings → Voice & video, off until it's turned on): who is in your call
//! and who talks, in a small window over the others while Zeux isn't in front, as over a game.
//! With its own switch it also shows new messages for a few seconds, in a call or not.
//! It's an ordinary window that stays on top, lets the pointer through and never takes the
//! keyboard: nothing goes into the game. So a game in exclusive fullscreen covers it.
//!
//! Wayland lets no window put itself on top: on Hyprland a window rule does it (README).

use crate::{App, AppWindow, CallOverlay, OverlayNote, OverlayPerson, Theme, backend, st, voice_spot, with_app};
use slint::winit_030::{WinitWindowAccessor, winit};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// From the edges of the screen, at 100 %.
const MARGIN: f64 = 24.0;
/// At most this many rows; those who talk stay among them.
const MOST: usize = 12;
/// At most this many messages, the latest.
const NOTES: usize = 3;

struct Overlay {
    win: CallOverlay,
    people: Rc<VecModel<OverlayPerson>>,
    notes: Rc<VecModel<OverlayNote>>,
    shown: bool,
    /// The size and place it was last given.
    placed: Option<(i32, i32, u32, u32)>,
}

thread_local! {
    static OVERLAY: RefCell<Option<Overlay>> = const { RefCell::new(None) };
    static TIMER: slint::Timer = slint::Timer::default();
    static MAKING: Cell<bool> = const { Cell::new(false) };
    /// The messages it shows, the latest first.
    static WAITING: RefCell<Vec<Shown>> = const { RefCell::new(Vec::new()) };
}

/// A message in it, until its time is up.
struct Shown {
    note: OverlayNote,
    /// its picture (`backend::avatar_of`): it may still be on its way
    avatar: slint::SharedString,
    until: Instant,
}

/// New messages while Zeux isn't in front (those that may pop up): into it, if that's on.
pub fn notes(ui: &AppWindow, notes: &[crate::notify::Note]) {
    let s = st(ui);
    if !s.get_call_overlay() || !s.get_overlay_notes() {
        return;
    }
    WAITING.with(|w| {
        let mut w = w.borrow_mut();
        for n in notes {
            let note = OverlayNote {
                title: n.title.as_str().into(),
                text: n.body.lines().next().unwrap_or_default().into(),
                initials: backend::initials(&n.name),
                tone: backend::person_color(&n.room),
                square: n.mention,
                ..Default::default()
            };
            let until = Instant::now() + crate::notify::time_for(&s, &format!("{}{}", n.title, n.body));
            w.insert(0, Shown { note, avatar: backend::avatar_key(&n.account, &n.avatar), until });
        }
        w.truncate(NOTES);
    });
}

/// Those whose time isn't up; none with Zeux in front, where they're seen.
fn waiting(front: bool) -> Vec<OverlayNote> {
    WAITING.with(|w| {
        let mut w = w.borrow_mut();
        let now = Instant::now();
        w.retain(|n| !front && n.until > now);
        w.iter()
            .map(|n| {
                let picture = backend::avatar_of(&n.avatar);
                OverlayNote { pictured: picture.size().width > 0, picture, ..n.note.clone() }
            })
            .collect()
    })
}

/// Fills a list in place where it's as long as it was, so nothing is made anew.
fn fill<T: Clone + PartialEq + 'static>(to: &VecModel<T>, rows: Vec<T>) {
    if to.row_count() != rows.len() {
        return to.set_vec(rows);
    }
    for (i, r) in rows.into_iter().enumerate() {
        if to.row_data(i).as_ref() != Some(&r) {
            to.set_row_data(i, r);
        }
    }
}

/// The backend is asked for a window's attributes as it's made: is it the overlay's?
pub fn making() -> bool {
    MAKING.get()
}

pub fn attributes(a: winit::window::WindowAttributes) -> winit::window::WindowAttributes {
    let a = a.with_title("Zeux overlay").with_transparent(true).with_decorations(false).with_resizable(false).with_active(false).with_window_level(winit::window::WindowLevel::AlwaysOnTop);
    #[cfg(windows)]
    let a = {
        use winit::platform::windows::{CornerPreference, WindowAttributesExtWindows};
        a.with_skip_taskbar(true).with_undecorated_shadow(false).with_corner_preference(CornerPreference::DoNotRound)
    };
    a
}

/// The screens it can be on, for the settings page: the main one, the one Zeux is on, and the
/// others by where they are. Nothing to choose with one screen.
pub fn list_screens(ui: &AppWindow) {
    let found = ui.window().with_winit_window(|w| {
        let main = w.primary_monitor().or_else(|| w.current_monitor())?;
        let middle = |m: &winit::monitor::MonitorHandle| (m.position().x + m.size().width as i32 / 2, m.position().y + m.size().height as i32 / 2);
        let others: Vec<(String, (i32, i32))> = w.available_monitors().filter(|m| *m != main).filter_map(|m| Some((m.name()?, middle(&m)))).collect();
        Some((middle(&main), others))
    });
    let (main, others) = found.flatten().unwrap_or_default();
    let s = st(ui);
    let chosen = s.get_overlay_screen();
    s.set_overlay_screen_gone(!matches!(chosen.as_str(), "" | "zeux") && !others.iter().any(|o| o.0 == chosen.as_str()));
    let (mut ids, mut names) = (Vec::new(), Vec::new());
    if !others.is_empty() {
        ids.extend(["".into(), "zeux".into()]);
        names.extend(["Main".into(), "The one Zeux is on".into()]);
        names.extend(sides(main, &others.iter().map(|o| o.1).collect::<Vec<_>>()).into_iter().map(slint::SharedString::from));
        ids.extend(others.into_iter().map(|o| slint::SharedString::from(o.0)));
    }
    s.set_overlay_screens(ModelRc::new(VecModel::from(ids)));
    s.set_overlay_screen_names(ModelRc::new(VecModel::from(names)));
}

/// What to call the other screens, by the side of the main one their middle is on.
fn sides(main: (i32, i32), others: &[(i32, i32)]) -> Vec<String> {
    let side = |at: &(i32, i32)| {
        let (dx, dy) = (at.0 - main.0, at.1 - main.1);
        match (dx.abs() >= dy.abs(), dx < 0, dy < 0) {
            (true, true, _) => "Left",
            (true, false, _) => "Right",
            (false, _, true) => "Above",
            (false, _, false) => "Below",
        }
    };
    let all: Vec<&str> = others.iter().map(side).collect();
    all.iter()
        .enumerate()
        .map(|(i, s)| match all.iter().filter(|x| *x == s).count() {
            1 => s.to_string(),
            _ => format!("{s} {}", all[..=i].iter().filter(|x| *x == s).count()),
        })
        .collect()
}

/// The setting changed (or the app started): follows the call from now on, or not.
pub fn settings_changed(ui: &AppWindow) {
    if st(ui).get_overlay_screens().row_count() > 0 {
        list_screens(ui);
    }
    if !st(ui).get_call_overlay() {
        TIMER.with(|t| t.stop());
        close();
        return;
    }
    TIMER.with(|t| {
        if !t.running() {
            t.start(slint::TimerMode::Repeated, Duration::from_millis(120), || with_app(tick));
        }
    });
}

/// The app closes: its last window must be the main one.
pub fn close() {
    // (hidden first: a window going away with its borrow held can call back in here)
    if let Some(o) = OVERLAY.with(|o| o.borrow_mut().take()) {
        let _ = o.win.hide();
    }
}

fn tick(app: &mut App, ui: &AppWindow) {
    let s = st(ui);
    // (asked of the window itself: one opened behind another gets no event about it)
    let front = ui.window().with_winit_window(|w| w.has_focus()).unwrap_or(true);
    let rows = if front { Vec::new() } else { people(app, ui, s.get_overlay_talking()) };
    let notes = waiting(front);
    if rows.is_empty() && notes.is_empty() {
        OVERLAY.with(|o| {
            if let Some(o) = o.borrow_mut().as_mut().filter(|o| o.shown) {
                o.shown = false;
                let _ = o.win.hide();
            }
        });
        // out of the call: its memory goes too
        if !s.get_in_voice() {
            close();
        }
        return;
    }
    if OVERLAY.with(|o| o.borrow().is_none()) {
        MAKING.set(true);
        let made = CallOverlay::new();
        MAKING.set(false);
        let Ok(win) = made else { return };
        let people = Rc::new(VecModel::default());
        win.set_people(ModelRc::from(people.clone()));
        let notes = Rc::new(VecModel::default());
        win.set_notes(ModelRc::from(notes.clone()));
        OVERLAY.with(|o| *o.borrow_mut() = Some(Overlay { win, people, notes, shown: false, placed: None }));
    }
    OVERLAY.with(|o| {
        let mut o = o.borrow_mut();
        let Some(o) = o.as_mut() else { return };
        fill(&o.people, rows);
        fill(&o.notes, notes);
        let corner = s.get_overlay_corner();
        o.win.set_to_right(corner.ends_with("right"));
        o.win.set_to_bottom(corner.starts_with("bottom"));
        o.win.set_zoom(s.get_overlay_size() as f32 / 100.0);
        o.win.set_strength(s.get_overlay_strength());
        o.win.set_talk(ui.global::<Theme>().get_success());
        if !o.shown {
            o.shown = o.win.show().is_ok();
        }
        let zeux_on = ui.window().with_winit_window(|w| w.current_monitor()).flatten();
        place(o, &corner, &s.get_overlay_screen(), zeux_on);
    });
}

/// Puts it in its corner of its screen (`AppState.overlay-screen`; the main one while that one
/// isn't there), as big as what's in it.
fn place(o: &mut Overlay, corner: &str, screen: &str, zeux_on: Option<winit::monitor::MonitorHandle>) {
    let (w, h) = (o.win.get_want_w() as f64, o.win.get_want_h() as f64);
    let zoom = o.win.get_zoom() as f64;
    let was = o.placed;
    let now = o.win.window().with_winit_window(|win| {
        let wanted = match screen {
            "" => None,
            "zeux" => zeux_on,
            name => win.available_monitors().find(|m| m.name().as_deref() == Some(name)),
        };
        let m = wanted.or_else(|| win.primary_monitor()).or_else(|| win.current_monitor())?;
        let sf = win.scale_factor();
        let (size, at) = (m.size(), m.position());
        let (w, h, gap) = ((w * sf).ceil() as u32, (h * sf).ceil() as u32, (MARGIN * zoom * sf) as i32);
        let x = if corner.ends_with("right") { at.x + size.width as i32 - w as i32 - gap } else { at.x + gap };
        let y = if corner.starts_with("bottom") { at.y + size.height as i32 - h as i32 - gap } else { at.y + gap };
        if was.is_none() {
            // the pointer goes to what's under it
            let _ = win.set_cursor_hittest(false);
        }
        Some((x, y, w, h))
    });
    let Some(Some((x, y, w, h))) = now else { return };
    if was != Some((x, y, w, h)) {
        o.win.window().set_size(slint::PhysicalSize::new(w, h));
        o.win.window().set_position(slint::PhysicalPosition::new(x, y));
        o.placed = Some((x, y, w, h));
        if std::env::var_os("ZEUX_MEMSTEPS").is_some() {
            println!("overlay at {x},{y} {w}x{h}");
        }
    }
}

/// Who it shows, in the call's order: everyone (or only who talks), at most `MOST`.
fn people(app: &App, ui: &AppWindow, talking_only: bool) -> Vec<OverlayPerson> {
    let Some((p, ws, sv, ch)) = voice_spot(app, ui) else { return Vec::new() };
    let Some(c) = app.profiles.get(p).and_then(|p| p.workspaces.get(ws)).and_then(|w| w.servers.get(sv)).and_then(|s| s.channels.get(ch)) else { return Vec::new() };
    let keep = pick(&c.users.iter().map(|u| u.talking && !u.muted).collect::<Vec<_>>(), talking_only, MOST);
    keep.into_iter()
        .map(|i| {
            let u = &c.users[i];
            let picture = backend::avatar_of(&u.avatar);
            OverlayPerson {
                name: u.name.clone(),
                initials: u.initials.clone(),
                tone: u.color,
                pictured: picture.size().width > 0,
                picture,
                talking: u.talking,
                muted: u.muted,
                deafened: u.deafened,
            }
        })
        .collect()
}

/// Which rows fit: those who talk first, the rest in their order; shown in the call's order.
fn pick(talking: &[bool], talking_only: bool, most: usize) -> Vec<usize> {
    let mut v: Vec<usize> = (0..talking.len()).filter(|&i| talking[i]).collect();
    if !talking_only {
        v.extend((0..talking.len()).filter(|&i| !talking[i]));
    }
    v.truncate(most);
    v.sort_unstable();
    v
}

/// The overlay as a picture (the scripted runs' `snap:overlay=path`).
pub fn snapshot() -> Option<slint::SharedPixelBuffer<slint::Rgba8Pixel>> {
    OVERLAY.with(|o| o.borrow().as_ref().filter(|o| o.shown).and_then(|o| o.win.window().take_snapshot().ok()))
}

/// For the settings page: whether this system lets a window stay on top.
pub fn possible() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_none()
}

#[cfg(test)]
mod tests {
    use super::{pick, sides};

    #[test]
    fn screens_by_their_side() {
        let main = (1280, 720);
        assert_eq!(sides(main, &[(-781, -540)]), ["Left"]);
        assert_eq!(sides(main, &[(3500, 720), (1280, -500), (1200, 2000)]), ["Right", "Above", "Below"]);
        assert_eq!(sides(main, &[(-900, 0), (4000, 0), (-3000, 0)]), ["Left 1", "Right", "Left 2"]);
        assert!(sides(main, &[]).is_empty());
    }

    #[test]
    fn who_fits() {
        let t = [false, true, false, false, true];
        assert_eq!(pick(&t, false, 9), [0, 1, 2, 3, 4]);
        assert_eq!(pick(&t, true, 9), [1, 4]);
        // the ones who talk have a place, also the last one
        assert_eq!(pick(&t, false, 3), [0, 1, 4]);
        assert!(pick(&[], false, 3).is_empty());
    }
}
