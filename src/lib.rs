//! Zeux UI: the whole app except the launcher (src/main.rs).
//! The real accounts come from the backend (src/backend.rs). The made-up profiles, chats and
//! people of the UI prototype (src/mock.rs) are only in builds with `--features demo`.

// (a phone has no window to drag, no second one and no files dropped on it: what does those is
// left out of the wiring there, not out of every file)
#![cfg_attr(target_os = "android", allow(dead_code))]

#[cfg(target_os = "android")]
mod android;
mod autoscroll;
mod away;
mod backdrop;
mod backend;
mod browser;
mod caret;
mod calls;
mod checks;
mod back;
mod commands;
mod callview;
mod compose;
mod drafts;
mod easing;
mod emoji;
mod features;
use zeux_core::fold;
mod fontchain;
mod forward;
mod gifs;
mod fonts;
mod highlight;
mod linkapps;
mod linkcheck;
mod hop;
mod images;
mod lastroom;
#[cfg(not(target_os = "android"))]
mod keepass;
mod later;
mod logins;
mod marks;
pub mod launch;
mod material;
mod menus;
mod metered;
#[cfg(not(target_os = "android"))]
mod overlay;
#[cfg(target_os = "android")]
#[path = "android/overlay.rs"]
mod overlay;
mod convert;
mod mictest;
mod mock;
mod notify;
mod places;
mod platforms;
mod opener;
mod plugins;
mod player;
mod prefs;
mod profiles;
mod ptt;
mod rail;
mod recent;
mod rich;
mod rows;
mod saved;
mod screens;
mod setfind;
#[cfg(target_os = "linux")]
mod secrets;
mod share;
mod signin;
mod sounds;
mod splash;
mod status;
mod sysfont;
mod palette;
mod people;
mod pfp;
mod theme;
mod threads;
mod zoom;
#[cfg(windows)]
mod toasts;
mod typefx;
mod update;
mod vim;
mod vimre;
mod voicemsg;
mod visual;
mod watch;
mod wheel;

pub use launch::Launch;

/// `cargo build --features demo`: the made-up profiles and chats (src/mock.rs) next to the
/// real accounts, for working on the UI without a network. Off in everyday builds.
pub(crate) const DEMO: bool = cfg!(feature = "demo");

// ui/*.slint, as Rust
pub use zeux_ui_window::*;

/// The clipboard, and the window under Slint's: on Android stand-ins for them.
#[cfg(target_os = "android")]
pub(crate) use android::{clip as arboard, window as winit_030};
#[cfg(not(target_os = "android"))]
pub(crate) use {arboard, slint::winit_030};

use mock::{c, model, ProfileData, Target};
use slint::{Color, ComponentHandle, Image, Model, ModelRc, SharedString, Timer, TimerMode, VecModel};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

// ------------------------------------------------------------------ state
struct App {
    profiles: Vec<ProfileData>,
    p: usize,
    ws: usize,
    server: usize,
    channel: usize,
    dm: Option<usize>,
    /// (profile, ws, server, channel)
    voice: Option<(usize, usize, usize, usize)>,
    visible: Vec<usize>,
    messages: Rc<VecModel<Message>>,
    channels: Rc<VecModel<Channel>>,
    servers: Rc<VecModel<Server>>,
    accounts: Rc<VecModel<Account>>,
    plugins: Rc<VecModel<Plugin>>,
    store: Rc<VecModel<Plugin>>,
    images: HashMap<String, Image>,
    /// (profile, workspace) -> the server open there last, by its ID.
    last_server: HashMap<(usize, usize), String>,
    last_rooms: lastroom::LastRooms,
    switcher: Vec<Target>,
    themes: Vec<theme::ThemeSpec>,
    fonts: Vec<String>,
    recent_emoji: Vec<SharedString>,
    /// Reactions used last, newest first (src/recent.rs).
    recent_reactions: Vec<String>,
    reply: Option<(String, String)>,
    /// One of your messages being edited in the box: its id, and the draft it stands in for.
    editing: Option<(String, drafts::Draft)>,
    /// unsent text per chat (src/drafts.rs); the open chat's is in AppState.draft
    drafts: std::collections::BTreeMap<String, drafts::Draft>,
    chat_key: Option<String>,
    /// the thread open in the chat's place: its first message's id (src/threads.rs)
    thread: Option<String>,
    drafts_written: String,
    drafts_timer: Timer,
    gifs: Vec<GifItem>,
    rng: u64,
    load_timer: Timer,
    /// Filters, panes, profiles, vim, settings (src/features.rs).
    x: features::State,
}

thread_local! {
    /// Shift is held down (from the window's events).
    static SHIFT_HELD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    static UI: RefCell<Option<slint::Weak<AppWindow>>> = const { RefCell::new(None) };
}

fn ui() -> AppWindow {
    UI.with(|u| u.borrow().as_ref().and_then(|w| w.upgrade())).expect("ui alive")
}

/// Puts `now` in a list a page shows, touching only the rows that differ: a list made anew is
/// empty for a moment, and the page scrolls up to what is left.
pub(crate) fn keep_rows<T: Clone + PartialEq + 'static>(rows: &VecModel<T>, now: Vec<T>) {
    while rows.row_count() > now.len() {
        rows.remove(rows.row_count() - 1);
    }
    for (i, x) in now.into_iter().enumerate() {
        match rows.row_data(i) {
            None => rows.push(x),
            Some(was) if was != x => rows.set_row_data(i, x),
            Some(_) => {}
        }
    }
}

/// The same for a list nobody holds but its property: the list to set there (`was` itself, if it
/// can take the rows).
pub(crate) fn kept<T: Clone + PartialEq + 'static>(was: ModelRc<T>, now: Vec<T>) -> ModelRc<T> {
    match was.as_any().downcast_ref::<VecModel<T>>() {
        Some(rows) => keep_rows(rows, now),
        None => return model(now),
    }
    was
}

fn with_app<R>(f: impl FnOnce(&mut App, &AppWindow) -> R) -> R {
    let ui = ui();
    APP.with(|a| {
        let mut a = a.borrow_mut();
        let app = a.as_mut().expect("app");
        let r = f(app, &ui);
        backend::screen_changed(app, &ui);
        voicemsg::moved(app, &ui);
        back::note(app, &ui);
        places::note(app, &ui);
        r
    })
}

impl App {
    fn rand(&mut self) -> u64 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        self.rng
    }
    fn prof(&self) -> &ProfileData {
        &self.profiles[self.p]
    }
    fn prof_mut(&mut self) -> &mut ProfileData {
        &mut self.profiles[self.p]
    }
    fn fill_images(&self, v: &mut [Message]) {
        for m in v.iter_mut() {
            if m.has_image && !m.image_ready {
                if let Some(key) = m.id.split('|').nth(1) {
                    if let Some(img) = self.images.get(key) {
                        m.image = img.clone();
                        m.image_ready = true;
                    }
                }
            }
        }
    }
}

fn st(ui: &AppWindow) -> AppState<'_> {
    ui.global::<AppState>()
}

/// The reaction picker's list; the hover toolbar shows the first `quick-reactions` of it.
fn show_reactions(app: &App, s: &AppState) {
    let all: Vec<SharedString> = recent::with_defaults(&app.recent_reactions).iter().map(|r| SharedString::from(r.as_str())).collect();
    s.set_recent_reactions(model(all));
}

/// The reaction picker's `react-for` when it's for a message in the title bar's notifications
/// (`notify::picked`), not one in the open chat.
pub const NOTICE_REACT: i32 = 1 << 20;

/// Reply to message `mi`: the composer shows what it answers.
pub(crate) fn reply_to(app: &mut App, ui: &AppWindow, mi: usize) {
    let Some(m) = app.messages.row_data(mi) else { return };
    let text = if m.text.is_empty() { "attachment".to_string() } else { m.text.to_string() };
    backend::set_reply(&m.id);
    app.reply = Some((m.author.to_string(), text));
    st(ui).set_reply_to(m.author);
    // straight to typing the answer, however the reply was picked (the message's menu, its
    // hover button, r on the timeline)
    features::pane_move(app, ui, "composer");
}

/// One of yours with text to change (not a file, not a poll: an edit would put plain text in
/// its place).
pub(crate) fn editable(m: &Message) -> bool {
    m.own && !m.pending && !m.system && m.media_kind.is_empty() && m.poll_state.is_empty()
}

/// Edit message `mi` (one of yours) in the message box: its text goes in, and what was typed
/// there waits until the edit is saved or dropped.
pub(crate) fn start_edit(app: &mut App, ui: &AppWindow, mi: usize) {
    let Some(m) = app.messages.row_data(mi) else { return };
    if !editable(&m) || !backend::real_chat(app) {
        return;
    }
    let s = st(ui);
    let saved = match app.editing.take() {
        Some((_, d)) => d,
        None => current_draft(app, ui),
    };
    app.editing = Some((m.id.to_string(), saved));
    app.reply = None;
    s.set_reply_to("".into());
    s.set_editing(true);
    put_draft(ui, &commands::typed(&m.author, &m.text));
    features::pane_move(app, ui, "composer");
}

/// The edit is saved or dropped: what was typed before comes back.
pub(crate) fn end_edit(app: &mut App, ui: &AppWindow) {
    let Some((_, d)) = app.editing.take() else { return };
    let s = st(ui);
    s.set_editing(false);
    put_draft(ui, &d.text);
    s.set_reply_to(d.reply.as_ref().map(|r| r.0.clone()).unwrap_or_default().into());
    app.reply = d.reply;
}

/// Ctrl+Shift+↑ / ↓ (↑ in an empty box): edit your message before (-1) or after (1) the one
/// being edited; not editing, -1 is your last one (of the newest 50). Past your newest, the
/// edit stops and what was typed comes back. The timeline shows the message. False when
/// there was nothing to do.
fn edit_step(app: &mut App, ui: &AppWindow, dir: i32) -> bool {
    let n = app.messages.row_count();
    let mine = |i: usize| app.messages.row_data(i).is_some_and(|m| editable(&m));
    let at = app.editing.as_ref().and_then(|(id, _)| app.messages.iter().position(|m| m.id == id.as_str()));
    let next = match (at, dir < 0) {
        (None, true) => (n.saturating_sub(50)..n).rev().find(|&i| mine(i)),
        (None, false) => return false,
        (Some(a), true) => (0..a).rev().find(|&i| mine(i)),
        (Some(a), false) => (a + 1..n).find(|&i| mine(i)),
    };
    let Some(mi) = next else {
        if at.is_some() && dir > 0 {
            end_edit(app, ui);
            return true;
        }
        // the oldest one: it stays
        return at.is_some();
    };
    start_edit(app, ui, mi);
    if app.editing.is_none() {
        return false;
    }
    let s = st(ui);
    s.set_jump_msg(mi as i32);
    s.set_edit_tick(s.get_edit_tick() + 1);
    true
}

/// "s/old/new" sent (every "old" with "/g"): your last message (of the newest 50) with that
/// changed, as Discord and Slack do. False when it isn't one, or that message has no "old":
/// then it's sent as typed.
fn substitute(app: &mut App, ui: &AppWindow, text: &str) -> bool {
    let Some((old, new, all)) = commands::substitution(text) else { return false };
    if !backend::real_chat(app) || !backend::chat_caps(ui).edits {
        return false;
    }
    let n = app.messages.row_count();
    let Some(m) = (n.saturating_sub(50)..n).rev().filter_map(|i| app.messages.row_data(i)).find(editable) else { return false };
    let was = commands::typed(&m.author, &m.text);
    if !was.contains(old) {
        return false;
    }
    let now = if all { was.replace(old, new) } else { was.replacen(old, new, 1) };
    if now.trim().is_empty() {
        backend::toast(ui, "That would leave the message empty");
        return true;
    }
    backend::edit(app, &m.id, now.trim());
    st(ui).set_draft("".into());
    true
}

/// "+👍" / "+:thumbsup:" sent: that reaction on the chat's last message (yours taken back, if
/// it's there), as Discord and Slack do. False when it isn't one, or there's no message.
fn react_last(app: &mut App, ui: &AppWindow, text: &str) -> bool {
    let Some(key) = commands::reaction(text) else { return false };
    if !backend::real_chat(app) || !backend::chat_caps(ui).reactions {
        return false;
    }
    let n = app.messages.row_count();
    let Some(mi) = (0..n).rev().find(|&i| app.messages.row_data(i).is_some_and(|m| !m.system && !m.pending)) else { return false };
    backend::react(app, mi, &key);
    st(ui).set_draft("".into());
    true
}

/// Alt+↑ / ↓: the chat before or after the open one in the sidebar, round its ends; `unread`:
/// the next one with something new (muted ones left out). In Home the DMs, else the open
/// server's rooms; for `unread` those in closed categories too.
fn chat_step(app: &mut App, ui: &AppWindow, dir: i32, unread: bool) {
    let home = app.ws == 0;
    let (list, at): (Vec<usize>, Option<usize>) = if home {
        let dms = &app.prof().dms;
        let rows = app.x.dm_rows.iter().copied();
        (rows.filter(|&i| !unread || dms[i].mentions > 0 || (dms[i].item.unread > 0 && !dms[i].item.muted)).collect(), app.dm)
    } else {
        let Some(sd) = app.prof().workspaces.get(app.ws).and_then(|w| w.servers.get(app.server)) else { return };
        let on_page = st(ui).get_server_home();
        let ok = |i: &usize| {
            let c = &sd.channels[*i];
            c.kind != "category" && (c.kind != "voice" || sd.server.protocol == "mumble") && (!unread || c.mentions > 0 || (c.unread && !c.muted))
        };
        let list = if unread { (0..sd.channels.len()).filter(ok).collect() } else { app.visible.iter().copied().filter(ok).collect() };
        (list, (!on_page).then_some(app.channel))
    };
    let place = |i: usize| if home { app.x.dm_rows.iter().position(|&r| r == i) } else { Some(i) };
    let Some(to) = step_to(&list, at, dir, place) else { return };
    if home {
        open_dm(app, ui, to);
    } else {
        select_channel(app, ui, to);
    }
    features::pane_move(app, ui, "composer");
}

/// The entry of `list` after (`dir` > 0) or before `at`, round the ends; `at` needn't be in it.
/// `place` is where an entry stands in the order shown.
fn step_to(list: &[usize], at: Option<usize>, dir: i32, place: impl Fn(usize) -> Option<usize>) -> Option<usize> {
    let Some(here) = at.and_then(&place) else { return if dir > 0 { list.first() } else { list.last() }.copied() };
    let next = if dir > 0 {
        list.iter().find(|&&i| place(i) > Some(here)).or(list.first())
    } else {
        list.iter().rev().find(|&&i| place(i) < Some(here)).or(list.last())
    };
    next.copied().filter(|&i| Some(i) != at)
}

#[cfg(test)]
mod step_tests {
    use super::{platform_filter, step_to};

    #[test]
    fn an_at_names_a_platform() {
        let p = [("matrix", "Matrix".to_string()), ("mumble", "Mumble".to_string()), ("discord", "Discord".to_string())];
        let f = |q: &str| platform_filter(q, &p);
        assert_eq!(f("@matrix gen eral"), (vec!["matrix".to_string()], "gen eral".to_string()));
        assert_eq!(f("dice @m").0, ["matrix", "mumble"]);
        assert_eq!(f("@ana"), (vec![], "@ana".to_string()));
        assert_eq!(f("@"), (vec![], "@".to_string()));
    }

    #[test]
    fn minutes() {
        let m = super::minutes_text;
        assert_eq!([m(0), m(12), m(60), m(125)], ["", "12 min", "1 h", "2 h 5 min"]);
    }

    #[test]
    fn steps_round_the_list() {
        let all = [1, 2, 5, 7];
        let id = |i| Some(i);
        assert_eq!(step_to(&all, Some(2), 1, id), Some(5));
        assert_eq!(step_to(&all, Some(2), -1, id), Some(1));
        assert_eq!((step_to(&all, Some(7), 1, id), step_to(&all, Some(1), -1, id)), (Some(1), Some(7)));
        // from one that isn't in it (a read room, looking for unread ones), and from none
        assert_eq!((step_to(&all, Some(3), 1, id), step_to(&all, Some(3), -1, id)), (Some(5), Some(2)));
        assert_eq!((step_to(&all, None, 1, id), step_to(&all, None, -1, id)), (Some(1), Some(7)));
        assert_eq!((step_to(&[4], Some(4), 1, id), step_to(&[], Some(4), 1, id)), (None, None));
        // the DMs are shown in another order than they are kept in
        let shown = [3, 1, 2];
        let place = |i| shown.iter().position(|&r| r == i);
        assert_eq!((step_to(&shown, Some(3), 1, place), step_to(&shown, Some(3), -1, place)), (Some(1), Some(2)));
    }
}

/// Puts `text` in the message box, the caret after it.
fn put_draft(ui: &AppWindow, text: &str) {
    let s = st(ui);
    s.set_draft_cursor(text.len() as i32);
    s.set_draft_anchor(text.len() as i32);
    s.set_draft_marks(Default::default());
    s.set_draft(text.into());
    s.set_draft_epoch(s.get_draft_epoch() + 1);
}

/// A reaction picked on a desktop notification (its action): it goes on the message, and is
/// one you used.
#[cfg(all(unix, not(any(target_os = "macos", target_os = "android"))))]
fn react_from_popup(account: &str, room: &str, event: &str, key: &str) {
    with_app(|app, ui| {
        reacted(app, ui, key);
        backend::react_to(account, room, event, key);
    })
}

pub(crate) fn notice_react(app: &mut App, ui: &AppWindow, p: &notify::Picked, key: &str) {
    if p.event.is_empty() {
        return;
    }
    if !notify::reacted(p, key) {
        reacted(app, ui, key);
    }
    backend::react_to(&p.account, &p.room, &p.event, key);
}

fn reacted(app: &mut App, ui: &AppWindow, key: &str) {
    recent::used(&mut app.recent_reactions, key);
    show_reactions(app, &st(ui));
}

// ------------------------------------------------------------------ helpers
fn bump_scroll() {
    for ms in [10u64, 60, 180] {
        Timer::single_shot(Duration::from_millis(ms), move || {
            let ui = ui();
            let s = st(&ui);
            s.set_scroll_tick(s.get_scroll_tick() + 1);
        });
    }
}

fn workspaces_ui(app: &App) -> Vec<Workspace> {
    let p = app.prof();
    p.workspaces
        .iter()
        .map(|w| {
            if w.kind == "home" {
                // what the account filter shows, as the inbox below lists it
                let servers = || p.workspaces.iter().flat_map(|w| &w.servers).filter(|s| features::shown(app, &s.server.protocol, &s.server.account));
                let dms = || p.dms.iter().filter(|d| features::shown(app, &d.item.protocol, &d.account));
                let in_rooms: i32 = servers().flat_map(|s| &s.channels).map(|c| c.pings()).sum();
                let heard = || dms().filter(|d| !d.item.muted);
                let m = in_rooms + heard().map(|d| d.mentions).sum::<i32>();
                let waiting = in_rooms + heard().map(|d| d.mentions.max(d.item.unread)).sum::<i32>();
                let rooms = servers().flat_map(|s| &s.channels).filter(|c| c.news()).count();
                let unread_chats = (heard().filter(|d| d.item.unread > 0).count() + rooms) as i32;
                Workspace { kind: w.kind.into(), name: w.name.into(), filtered: false, unread: m > 0, mentions: m, accounts: p.accounts.len() as i32, unread_chats, waiting }
            } else {
                // an account the account filter hides counts for nothing
                let servers = || w.servers.iter().filter(|s| features::shown(app, &s.server.protocol, &s.server.account));
                let mentions: i32 = servers().map(|s| s.channels.iter().map(|c| c.pings()).sum::<i32>()).sum();
                let unread_chats = servers().flat_map(|s| &s.channels).filter(|c| c.news()).count() as i32;
                let unread = unread_chats > 0;
                let accounts = p.accounts.iter().filter(|a| a.protocol == w.kind).count() as i32;
                let filtered = app.x.filters.iter().any(|f| f == w.kind);
                Workspace { kind: w.kind.into(), name: w.name.into(), filtered, unread, mentions, accounts, unread_chats, waiting: 0 }
            }
        })
        .collect()
}

fn server_ui(sd: &mock::ServerData) -> Server {
    let mut s = sd.server.clone();
    s.unread = sd.channels.iter().any(|c| c.news());
    s.mentions = sd.channels.iter().map(|c| c.pings()).sum();
    s.live = sd.channels.iter().any(|c| c.users.iter().any(|u| u.streaming));
    let voice: Vec<&VoiceUser> = sd.channels.iter().flat_map(|c| c.users.iter()).collect();
    s.voice_count = voice.len() as i32;
    s.voice = model(voice.into_iter().take(RAIL_VOICE).cloned().collect());
    s
}

/// How many of a server's people in voice its rail label lists.
const RAIL_VOICE: usize = 8;

fn refresh_workspaces(app: &App, ui: &AppWindow) {
    st(ui).set_workspaces(kept(st(ui).get_workspaces(), workspaces_ui(app)));
}

/// The rail (see features::refresh_rail): it doesn't depend on where you are.
fn refresh_servers(app: &mut App, ui: &AppWindow) {
    features::refresh_rail(app, ui);
}

/// Whether a room is listed with only the unread ones shown: something new in it, open, or
/// people talking there.
fn stays_unread(ch: &mock::ChannelData, open: bool) -> bool {
    open || (ch.unread && !ch.muted) || ch.mentions > 0 || !ch.users.is_empty()
}

/// Only the unread rooms in the sidebar, or all of them again.
fn set_only_unread(app: &mut App, ui: &AppWindow, on: bool) {
    st(ui).set_only_unread(on);
    refresh_channels(app, ui);
    features::save_soon(ui);
}

fn refresh_channels(app: &mut App, ui: &AppWindow) {
    let sd = &app.profiles[app.p].workspaces[app.ws].servers[app.server];
    let mut visible = Vec::new();
    let mut hidden = false;
    let only = st(ui).get_only_unread();
    let open = (!st(ui).get_server_home()).then_some(app.channel);
    let mut left_out = 0;
    for (i, ch) in sd.channels.iter().enumerate() {
        if ch.kind == "category" {
            // (one with nothing left in it goes too)
            if only && visible.last().is_some_and(|&l: &usize| sd.channels[l].kind == "category") {
                visible.pop();
            }
            hidden = ch.collapsed && !only;
            visible.push(i);
        } else if !hidden {
            if only && !stays_unread(ch, open == Some(i)) {
                left_out += 1;
            } else {
                visible.push(i);
            }
        }
    }
    if only && visible.last().is_some_and(|&l: &usize| sd.channels[l].kind == "category") {
        visible.pop();
    }
    st(ui).set_read_hidden(left_out);
    let v: Vec<Channel> = visible.iter().map(|&i| sd.channels[i].to_ui()).collect();
    let s = st(ui);
    let home = s.get_server_home();
    if home {
        s.set_server_rooms(kept(s.get_server_rooms(), server_rooms(sd)));
    }
    app.visible = visible;
    rows::put(&app.channels, v);
    s.set_channels(ModelRc::from(app.channels.clone()));
    s.set_active_channel(if home { -1 } else { app.visible.iter().position(|&r| r == app.channel).map(|x| x as i32).unwrap_or(-1) });
    s.set_server_offline(sd.offline.clone().into());
    s.set_server_connecting(sd.connecting);
    s.set_rooms_move(backend::rooms_move(app));
    s.set_server_takes_rooms(app.ws > 0 && backend::takes_rooms(app, app.ws, app.server));
    backend::show_joinable(app, ui);
}

/// Updates only the channel rows that are visible (e.g. the voice users).
/// Nothing when no server is open (home, the DMs): a voice chat goes on talking there.
fn refresh_channel_rows(app: &App) {
    let Some(sd) = app.profiles.get(app.p).and_then(|p| p.workspaces.get(app.ws)).and_then(|w| w.servers.get(app.server)) else { return };
    for (vi, &ri) in app.visible.iter().enumerate() {
        if let Some(ch) = sd.channels.get(ri) {
            rows::put_row(&app.channels, vi, ch.to_ui());
        }
    }
}

fn set_messages(app: &mut App, ui: &AppWindow, mut v: Vec<Message>) {
    // the open chat's messages again (the cache's, then the server's, often seconds later):
    // the list stays where it was scrolled to, not the bottom (a chat opened now has its
    // place from switch_draft)
    let s = st(ui);
    let again = SET_FOR.with(|k| std::mem::replace(&mut *k.borrow_mut(), app.chat_key.clone())) == app.chat_key;
    if BOTTOM_NEXT.get() {
        s.set_restore_from_bottom(0.0);
    } else if again && app.chat_key.is_some() && s.get_restore_from_bottom() <= 0.0 && s.get_chat_from_bottom() > 2.0 {
        s.set_restore_from_bottom(s.get_chat_from_bottom());
        s.set_restore_id(s.get_chat_top_id());
        s.set_restore_off(s.get_chat_top_off());
    }
    let mut id = s.get_restore_id();
    // the message it's held at is gone (deleted): the next one that is still there
    if s.get_restore_from_bottom() > 0.0 && !id.is_empty() && !v.iter().any(|m| m.id == id) {
        let next = app.messages.iter().skip_while(|m| m.id != id).find(|m| v.iter().any(|n| n.id == m.id));
        if let Some(m) = next {
            id = m.id;
            s.set_restore_id(id.clone());
            s.set_restore_off(0.0);
        }
    }
    s.set_restore_msg(v.iter().position(|m| !id.is_empty() && m.id == id).map_or(-1, |i| i as i32));
    app.fill_images(&mut v);
    backend::fill_pictures(&mut v);
    app.messages.set_vec(v);
    s.set_messages(ModelRc::from(app.messages.clone()));
    s.set_new_below(0);
    features::messages_changed(app, ui);
    bump_scroll();
}

fn typing_for(server: &str, channel: &str) -> &'static str {
    if !DEMO {
        return "";
    }
    match (server, channel) {
        ("rust", "general") => "ferris_fan and lifetimes_lena are typing…",
        ("kafeterija", "general") => "ana is typing…",
        ("kafana", "Lobby") => "luka is typing…",
        ("gamenight", "general") => "vuk is typing…",
        _ => "",
    }
}

// ------------------------------------------------------------------ navigation
fn apply_profile(app: &mut App, ui: &AppWindow) {
    fill_profile(app, ui);
    let start = app.prof().start;
    if backend::start_ok(app) {
        open_target(app, ui, start);
        // (a phone starts at the lists)
        st(ui).set_phone_page(0);
    } else {
        // nothing to open yet (a real account still syncing): Home
        select_workspace(app, ui, 0);
        // (a phone without an account: Home's page, which says how to add one)
        st(ui).set_phone_page(i32::from(!any_account() && !DEMO));
    }
}

fn any_account() -> bool {
    prefs::config_dir().and_then(|d| std::fs::read_dir(zeux_core::accounts_dir(&d)).ok()).is_some_and(|mut d| d.next().is_some())
}

/// The open profile's lists; what is open in it comes after.
fn fill_profile(app: &mut App, ui: &AppWindow) {
    let s = st(ui);
    // what this profile showed last
    let prefs = app.x.prefs.clone();
    features::load_shown(app, &prefs);
    let p = app.prof();
    let me_handle = p.accounts.first().map(|a| a.handle.clone()).unwrap_or_default();
    s.set_me_handle(me_handle);
    backend::show_accounts(app, ui);
    s.set_accounts(ModelRc::from(app.accounts.clone()));
    backend::show_profiles(app, ui);
    features::refresh_dms(app, ui);
    features::refresh_home(app, ui);
    refresh_workspaces(app, ui);
    refresh_servers(app, ui);
}

/// Opens profile `i` of the list: one of yours, or (after them) one of the demo's.
fn select_profile(app: &mut App, ui: &AppWindow, i: usize) {
    let own = backend::own_profiles();
    if i < own {
        // (a voice call goes on: its account is connected all the same)
        return backend::open_profile(app, ui, i);
    }
    let p = if own > 0 { i - own + 1 } else { i };
    if p >= app.profiles.len() {
        return;
    }
    remove_me_from_voice(app);
    let s = st(ui);
    s.set_in_voice(false);
    s.set_streaming(false);
    app.p = p;
    apply_profile(app, ui);
}

fn select_workspace(app: &mut App, ui: &AppWindow, i: usize) {
    if i >= app.prof().workspaces.len() {
        return;
    }
    let s = st(ui);
    app.ws = i;
    s.set_active_workspace(i as i32);
    let kind = app.prof().workspaces[i].kind;
    s.set_active_kind(kind.into());
    s.set_show_emoji(false);
    s.set_show_gif(false);
    if i == 0 {
        app.dm = None;
        s.set_home_page("overview".into());
        player::left_chat(ui);
        features::set_active_rail(app, ui);
        features::refresh_dms(app, ui);
        features::side_reset(app, ui);
        return;
    }
    let last = app.last_server.get(&(app.p, i));
    let srv = app.prof().workspaces.get(i).and_then(|w| w.servers.iter().position(|sd| last.is_some_and(|l| sd.server.id == *l))).unwrap_or(0);
    select_server(app, ui, srv);
}

/// The open chat's protocol, and what the chat offers for it.
pub(crate) fn set_chat_protocol(s: &AppState, protocol: SharedString) {
    let c = backend::caps(&protocol);
    s.set_server_caps(Caps {
        read_only: c.read_only,
        reads_first: c.reads_first,
        reactions: c.reactions,
        replies: c.replies,
        edits: c.edits,
        resend: c.resend,
        pins: c.pins,
        threads: c.threads,
        new_threads: c.new_threads,
        e2ee: c.e2ee,
        channel_order: c.channel_order,
        voice_messages: c.voice_messages,
        receipts: c.receipts,
        polls: c.polls,
        gifs: c.gifs,
        calls: c.dm_calls,
    });
    s.set_server_protocol(protocol);
}

fn select_server(app: &mut App, ui: &AppWindow, i: usize) {
    if app.ws == 0 {
        // Home: rail shows favorites, so clicking opens the target.
        if let Some((_, t)) = app.prof().favorites.get(i).cloned() {
            open_target(app, ui, t);
        }
        return;
    }
    if app.prof().workspaces.get(app.ws).and_then(|w| w.servers.get(i)).is_none() {
        return;
    }
    let s = st(ui);
    app.server = i;
    app.dm = None;
    let id = app.prof().workspaces[app.ws].servers[i].server.id.to_string();
    app.last_server.insert((app.p, app.ws), id);
    features::set_active_rail(app, ui);
    let sd = &app.profiles[app.p].workspaces[app.ws].servers[i];
    s.set_server_name(sd.server.name.clone());
    set_chat_protocol(&s, sd.server.protocol.clone());
    s.set_server_account(sd.server.account.clone());
    s.set_server_account_color(sd.server.account_color);
    s.set_server_c1(sd.server.color);
    s.set_server_c2(sd.server.color2);
    s.set_server_meta(sd.meta.clone().into());
    s.set_member_count(sd.member_count);
    s.set_member_cursor(-1);
    features::refresh_members(app, ui);
    // the room you had open here, else the server's own page (also while it has no rooms:
    // a Mumble server that isn't connected)
    match app.last_rooms.get(&sd.server.id).and_then(|r| sd.channels.iter().position(|c| room_id(c) == r)) {
        Some(ch) => {
            app.channel = ch;
            refresh_channels(app, ui);
            select_channel(app, ui, ch);
        }
        None => {
            app.channel = sd.default_channel;
            open_server_home(app, ui);
        }
    }
    features::side_reset(app, ui);
}

/// The open server's own page: what it is, its rooms with the latest activity first.
fn open_server_home(app: &mut App, ui: &AppWindow) {
    if app.prof().workspaces.get(app.ws).and_then(|w| w.servers.get(app.server)).is_none() {
        return;
    }
    let s = st(ui);
    app.dm = None;
    let id = app.prof().workspaces[app.ws].servers[app.server].server.id.to_string();
    app.last_rooms.forget(&id);
    s.set_home_page("overview".into());
    s.set_server_home(true);
    player::left_chat(ui);
    s.set_show_emoji(false);
    s.set_show_gif(false);
    let sd = &app.prof().workspaces[app.ws].servers[app.server];
    s.set_server_topic(sd.topic.clone().into());
    s.set_channel_name(sd.server.name.clone());
    refresh_channels(app, ui);
}

fn server_rooms(sd: &mock::ServerData) -> Vec<RoomCard> {
    let mut v: Vec<(u64, RoomCard)> = sd
        .channels
        .iter()
        .enumerate()
        .filter(|(_, c)| c.kind != "category")
        .map(|(i, c)| {
            (
                c.ts_ms,
                RoomCard {
                    index: i as i32,
                    name: c.name.clone().into(),
                    topic: c.topic.lines().next().unwrap_or("").into(),
                    kind: c.kind.into(),
                    avatar: c.avatar.clone().into(),
                    unread: c.unread,
                    mentions: c.mentions,
                    muted: c.muted,
                    time: if c.ts_ms > 0 { zeux_core::time::short(c.ts_ms).into() } else { "".into() },
                    users: c.users.len() as i32,
                },
            )
        })
        .collect();
    // some keep their own order (Mumble's tree)
    if !backend::caps(&sd.server.protocol).channel_order {
        v.sort_by(|a, b| b.0.cmp(&a.0));
    }
    v.into_iter().map(|x| x.1).collect()
}

/// What names a room among its server's (the demo's have no IDs).
fn room_id(c: &mock::ChannelData) -> &str {
    if c.id.is_empty() { &c.name } else { &c.id }
}

/// The server opens at this room the next time.
fn left_open(app: &mut App, ws: usize, server: usize, channel: usize) {
    let Some(sd) = app.profiles[app.p].workspaces.get(ws).and_then(|w| w.servers.get(server)) else { return };
    if let Some(c) = sd.channels.get(channel) {
        app.last_rooms.set(&sd.server.id, room_id(c), sd.server.protocol != "mumble" && backend::is_real(app));
    }
}

fn select_channel(app: &mut App, ui: &AppWindow, real: usize) {
    // a workspace without servers (Home) has no channels to pick
    if app.prof().workspaces.get(app.ws).and_then(|w| w.servers.get(app.server)).is_none() {
        return;
    }
    let s = st(ui);
    threads::leave(app, ui);
    app.dm = None;
    // another chat's rows: the text selected by a drag isn't in these
    let_go_messages(ui);
    s.set_home_page("overview".into());
    s.set_server_home(false);
    s.set_show_emoji(false);
    s.set_show_gif(false);
    app.channel = real;
    left_open(app, app.ws, app.server, real);
    let sd = &app.prof().workspaces[app.ws].servers[app.server];
    if let Some(ch) = sd.channels.get(real) {
        let group = format!("{}/{}", app.prof().profile.name, sd.server.id);
        let only = sd.channels.iter().filter(|c| c.name == ch.name).count() == 1;
        let (name, id) = (ch.name.to_string(), room_id(ch).to_string());
        drafts::adopt(&mut app.drafts, &group, &name, &id, only);
        switch_draft(app, ui, drafts::key(&group, &id));
    }
    let (p, ws, sv) = (app.p, app.ws, app.server);
    let sd = &mut app.profiles[p].workspaces[ws].servers[sv];
    let server_id = sd.server.id.to_string();
    let Some(ch) = sd.channels.get_mut(real) else { return };
    s.set_channel_name(ch.name.clone().into());
    s.set_channel_kind(ch.kind.into());
    s.set_chat_notify(if ch.muted { "mute" } else if ch.mentions_only { "mentions" } else { "all" }.into());
    s.set_channel_topic(ch.topic.clone().into());
    // (a real account's says for itself: backend::chat_lock)
    s.set_chat_e2ee(backend::caps(&sd.server.protocol).e2ee);
    s.set_typing(typing_for(&server_id, &ch.name).into());
    // mark as read
    let was_unread = ch.unread || ch.mentions > 0;
    ch.unread = false;
    ch.mentions = 0;
    let loaded = ch.loaded;
    let msgs = ch.messages.clone();
    ch.loaded = true;
    if was_unread {
        // the rail again, not its row: in a closed folder the row is the folder's (it became
        // the server's icon, outside the folder), and the folder's dot is its servers'
        features::refresh_rail(app, ui);
        // read: it leaves the inbox
        app.profiles[p].inbox.retain(|(_, t)| !matches!(*t, mock::Target::Channel { ws: w, server: s, channel: c } if (w, s, c) == (ws, sv, real)));
        refresh_workspaces(app, ui);
        features::refresh_home(app, ui);
    }
    refresh_channels(app, ui);
    // a real account's room: its messages come from the backend
    if backend::open_channel(app, ui) {
        return;
    }

    if loaded {
        s.set_loading(false);
        set_messages(app, ui, msgs);
    } else {
        // First open: async load (simulated). In production: SQLite cache, then the network.
        s.set_loading(true);
        app.messages.set_vec(vec![]);
        let key = (p, ws, sv, real);
        app.load_timer.start(TimerMode::SingleShot, Duration::from_millis(240), move || {
            with_app(|app, ui| {
                if (app.p, app.ws, app.server, app.channel) != key || app.dm.is_some() {
                    return;
                }
                let msgs = app.profiles[key.0].workspaces[key.1].servers[key.2].channels[key.3].messages.clone();
                st(ui).set_loading(false);
                set_messages(app, ui, msgs);
            });
        });
    }
}

fn open_dm(app: &mut App, ui: &AppWindow, i: usize) {
    let s = st(ui);
    threads::leave(app, ui);
    let_go_messages(ui);
    if app.ws != 0 {
        app.ws = 0;
        s.set_active_workspace(0);
        s.set_active_kind("home".into());
    }
    app.dm = Some(i);
    s.set_home_page("dm".into());
    features::set_active_rail(app, ui);
    s.set_loading(false);
    let d = &app.prof().dms[i];
    let group = format!("{}/dm/{}", app.prof().profile.name, d.account);
    let only = app.prof().dms.iter().filter(|x| x.item.name == d.item.name && x.account == d.account).count() == 1;
    let name = d.item.name.to_string();
    let id = backend::dm_room(app, i).unwrap_or_else(|| name.clone());
    drafts::adopt(&mut app.drafts, &group, &name, &id, only);
    switch_draft(app, ui, drafts::key(&group, &id));
    let d = &mut app.profiles[app.p].dms[i];
    let was_unread = d.item.unread > 0 || d.mentions > 0;
    d.item.unread = 0;
    d.mentions = 0;
    s.set_channel_name(d.item.name.clone());
    s.set_channel_kind("dm".into());
    s.set_chat_notify(if d.item.muted { "mute" } else if d.mentions_only { "mentions" } else { "all" }.into());
    s.set_channel_topic(format!("Direct message · {}", d.account).into());
    s.set_chat_e2ee(backend::caps(&d.item.protocol).e2ee);
    set_chat_protocol(&s, d.item.protocol.clone());
    s.set_server_account(d.account.clone().into());
    s.set_server_account_color(d.account_color);
    s.set_typing("".into());
    let msgs = d.messages.clone();
    if was_unread {
        // read: it leaves the inbox
        app.profiles[app.p].inbox.retain(|(_, t)| *t != mock::Target::Dm(i));
        refresh_workspaces(app, ui);
        features::refresh_home(app, ui);
    }
    features::refresh_dms(app, ui);
    set_messages(app, ui, msgs);
    backend::open_dm(app, ui);
    calls::show(app, ui);
    // who's in it, if already known (else when the account says)
    features::refresh_members(app, ui);
}

thread_local! {
    /// Where each chat was left, when not at its bottom.
    static PLACES: RefCell<HashMap<String, Place>> = RefCell::new(HashMap::new());
    /// The chat whose messages were last put in the list (set_messages)
    static SET_FOR: RefCell<Option<String>> = const { RefCell::new(None) };
    /// The chat opening now opens at its bottom, wherever it was left (a notification's: its
    /// new messages are what it's opened for)
    static BOTTOM_NEXT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// What each chat had picked when it was left: the message (its id) and the pane the
    /// keyboard was on in it (timeline or message box). Coming back puts them back.
    static PICKED: RefCell<HashMap<String, (String, String)>> = RefCell::new(HashMap::new());
    /// The message to pick once the timeline takes the keyboard in the chat just opened.
    static PICK_NEXT: RefCell<String> = const { RefCell::new(String::new()) };
    /// How each chat's message box was left, with something typed in it: vim's mode, the
    /// caret and a visual selection. An empty box opens in insert mode.
    static BOX_AT: RefCell<HashMap<String, vim::BoxAt>> = RefCell::new(HashMap::new());
}

/// The chat's own pane the keyboard was last on in the open chat ("timeline" or "composer").
fn chat_pane(app: &App) -> String {
    let key = app.chat_key.clone().unwrap_or_default();
    PICKED.with(|p| p.borrow().get(&key).map(|x| x.1.clone())).unwrap_or_else(|| "composer".into())
}

/// The keyboard leaves the open chat's pane `pane` for `next`. The timeline keeps the message
/// picked in it (only one really picked); leaving the chat, the pane is where it comes back to.
fn leave_chat_pane(app: &App, ui: &AppWindow, pane: &str, next: &str) {
    let Some(key) = app.chat_key.clone() else { return };
    let s = st(ui);
    PICKED.with(|p| {
        let mut p = p.borrow_mut();
        let e = p.entry(key).or_insert_with(|| (String::new(), "composer".into()));
        if pane == "timeline" {
            let i = s.get_cursor_msg();
            if i >= 0 {
                if let Some(m) = s.get_messages().row_data(i as usize) {
                    e.0 = m.id.to_string();
                }
            }
        }
        if !matches!(next, "timeline" | "composer" | "header") {
            e.1 = pane.to_string();
        }
    });
}

/// The timeline takes the keyboard with nothing picked: the message picked when the chat was
/// last left (or this one's pane, its messages loaded again since), else the last one.
fn remembered_msg(app: Option<&App>, ui: &AppWindow) -> i32 {
    let s = st(ui);
    let mut id = PICK_NEXT.with(|p| std::mem::take(&mut *p.borrow_mut()));
    if id.is_empty() {
        if let Some(key) = app.and_then(|a| a.chat_key.clone()) {
            id = PICKED.with(|p| p.borrow().get(&key).map(|x| x.0.clone())).unwrap_or_default();
        }
    }
    let msgs = s.get_messages();
    (!id.is_empty()).then(|| msgs.iter().position(|m| m.id == id.as_str())).flatten().map_or(msgs.row_count() as i32 - 1, |i| i as i32)
}

/// Scrolled up at least this far (logical px from the bottom), a chat is found where it was left.
pub(crate) const KEEP_PLACE: f32 = 60.0;

/// Where a chat is scrolled to: the message at the top of the view and how far past its top the
/// view begins; and how far it is from the bottom, for when that message isn't there (a guess:
/// the list only knows the heights of the rows it has shown).
#[derive(Clone, Debug, Default)]
struct Place {
    id: SharedString,
    off: f32,
    from_bottom: f32,
}

/// Keeps what was typed in the chat being left and puts back what was typed in `key` before,
/// and keeps where the chat was scrolled to.
/// The sidebar's line for the draft of the chat `key_of` names ("": none). The last chat
/// opened keeps its in the message box (the rows hide it while that chat is on screen); read
/// here, the row follows the typing.
fn draft_line(key_of: impl FnOnce(&App) -> Option<String>) -> slint::SharedString {
    APP.with(|a| {
        let Ok(a) = a.try_borrow() else { return String::new() };
        let Some(app) = a.as_ref() else { return String::new() };
        let Some(key) = key_of(app) else { return String::new() };
        if app.chat_key.as_deref() == Some(key.as_str()) {
            let Some(ui) = UI.with(|u| u.borrow().as_ref().and_then(|w| w.upgrade())) else { return String::new() };
            let s = st(&ui);
            let d = match &app.editing {
                Some((_, behind)) => behind.clone(),
                None => drafts::Draft { text: s.get_draft().to_string(), reply: app.reply.clone().filter(|_| !s.get_reply_to().is_empty()) },
            };
            return d.line();
        }
        app.drafts.get(&key).map(|d| d.line()).unwrap_or_default()
    })
    .into()
}

fn switch_draft(app: &mut App, ui: &AppWindow, key: String) {
    if app.chat_key.as_deref() == Some(key.as_str()) {
        return;
    }
    backend::chat_opened();
    // the box as it is left: vim's mode, the caret, a selection (none in a message being
    // edited: the draft behind it comes back in insert mode, the caret after it)
    let s = st(ui);
    let at = match app.editing {
        Some(_) => None,
        None => app.x.vim.try_borrow().ok().map(|v| v.leave(&s.get_draft(), s.get_draft_caret().max(0) as usize)),
    };
    // an edit doesn't follow you to another chat: the draft it stood in for is kept
    end_edit(app, ui);
    // nor do the pinned messages, or a message being looked for
    s.set_show_pins(false);
    backend::forget_jump(ui);
    // the place in the chat being left, and the one in the chat coming (0: its bottom)
    let left = if s.get_restore_from_bottom() > 0.0 {
        // (left again before it got there)
        Place { id: s.get_restore_id(), off: s.get_restore_off(), from_bottom: s.get_restore_from_bottom() }
    } else {
        Place { id: s.get_chat_top_id(), off: s.get_chat_top_off(), from_bottom: s.get_chat_from_bottom() }
    };
    PLACES.with(|p| {
        let mut p = p.borrow_mut();
        if let Some(old) = app.chat_key.as_ref() {
            // (older messages a jump went to: the chat opens at its latest ones, where they aren't)
            if left.from_bottom >= KEEP_PLACE && !s.get_viewing_old() {
                p.insert(old.clone(), left);
            } else {
                p.remove(old);
            }
        }
        if BOTTOM_NEXT.get() {
            p.remove(&key);
        }
        let at = p.get(&key).cloned().unwrap_or_default();
        s.set_restore_from_bottom(at.from_bottom);
        // (until the list says where it is: not the chat being left's)
        s.set_chat_from_bottom(at.from_bottom);
        s.set_restore_id(at.id.clone());
        s.set_restore_off(at.off);
        s.set_chat_top_id(at.id);
        s.set_chat_top_off(at.off);
    });
    // the message picked in the chat being left, and the pane, if it is one of the chat's;
    // the chat coming picks its own again when the timeline takes the keyboard
    let pane = s.get_pane().to_string();
    if matches!(pane.as_str(), "timeline" | "composer") {
        leave_chat_pane(app, ui, &pane, "");
    }
    let next = PICKED.with(|p| p.borrow().get(&key).map(|x| x.0.clone())).unwrap_or_default();
    PICK_NEXT.with(|p| *p.borrow_mut() = next);
    s.set_cursor_msg(-1);
    s.set_bar_msg(-1);
    if let Some(old) = app.chat_key.take() {
        let d = current_draft(app, ui);
        // a `:` line being typed ends with the chat (as if Esc)
        s.set_vim_cmdline("".into());
        BOX_AT.with(|b| {
            let mut b = b.borrow_mut();
            match at {
                Some(at) if !d.is_empty() => b.insert(old.clone(), at),
                _ => b.remove(&old),
            };
        });
        if d.is_empty() {
            app.drafts.remove(&old);
        } else {
            app.drafts.insert(old, d);
        }
    }
    let d = app.drafts.get(&key).cloned().unwrap_or_default();
    // the box as the chat was left (insert mode, the caret after the text, if it wasn't)
    let at = BOX_AT.with(|b| b.borrow().get(&key).copied()).filter(|_| !d.text.is_empty());
    let (mut anchor, mut caret, mut marks) = (d.text.len(), d.text.len(), Default::default());
    if let Ok(mut v) = app.x.vim.try_borrow_mut() {
        let o = v.come_back(&d.text, at);
        (anchor, caret, marks) = (o.anchor, o.cursor, features::vim_marks(&o.marks));
        s.set_vim_mode(o.mode.name().into());
        s.set_vim_pending("".into());
    }
    s.set_draft_cursor(caret as i32);
    s.set_draft_anchor(anchor as i32);
    s.set_draft_marks(marks);
    s.set_draft(d.text.into());
    s.set_reply_to(d.reply.as_ref().map(|r| r.0.clone()).unwrap_or_default().into());
    app.reply = d.reply;
    // the caret where it was
    s.set_draft_epoch(s.get_draft_epoch() + 1);
    app.chat_key = Some(key);
    // (the sidebar's rows look again: the chat left may have a draft now)
    s.set_drafts_tick(s.get_drafts_tick().wrapping_add(1));
    hop::seen(app);
    // the box is what's selected in it: it flashes
    s.set_chat_tick(s.get_chat_tick() + 1);
    store_drafts(app, ui);
}

/// The open chat's draft (the real text if vim shows a `:s` preview in its place).
fn current_draft(app: &App, ui: &AppWindow) -> drafts::Draft {
    let text = app.x.vim.try_borrow_mut().ok().and_then(|mut v| v.abandon_cmdline());
    drafts::Draft { text: text.unwrap_or_else(|| st(ui).get_draft().to_string()), reply: live_reply(app, ui) }
}

/// The message being replied to, unless its banner was closed.
fn live_reply(app: &App, ui: &AppWindow) -> Option<(String, String)> {
    app.reply.clone().filter(|_| !st(ui).get_reply_to().is_empty())
}

/// Something was typed: it's on disk in a moment, however long the typing goes on.
fn store_drafts_soon() {
    thread_local!(static SOON: Timer = Timer::default());
    SOON.with(|t| {
        if !t.running() {
            t.start(TimerMode::SingleShot, Duration::from_millis(300), || {
                let ui = self::ui();
                APP.with(|a| {
                    if let Some(app) = a.try_borrow_mut().ok().as_mut().and_then(|a| a.as_mut()) {
                        store_drafts(app, &ui);
                    }
                });
            });
        }
    });
}

/// Writes drafts.toml if a draft changed since it was last written.
fn store_drafts(app: &mut App, ui: &AppWindow) {
    let mut all = app.drafts.clone();
    if let Some(k) = &app.chat_key {
        let d = match &app.editing {
            // the box holds a message being edited: the draft is what waits behind it
            Some((_, d)) => d.clone(),
            None => {
                let text = app.x.vim.try_borrow().ok().and_then(|v| v.text_behind_preview());
                drafts::Draft { text: text.unwrap_or_else(|| st(ui).get_draft().to_string()), reply: live_reply(app, ui) }
            }
        };
        all.insert(k.clone(), d);
    }
    let text = drafts::to_text(&all);
    if text != app.drafts_written {
        drafts::save_text(&text);
        app.drafts_written = text;
    }
    app.last_rooms.store(st(ui).get_keep_rooms());
}

/// A notification was clicked: its chat opens (in the real profile) and the window comes up.
fn open_room(account: &str, room: &str) {
    with_app(|app, ui| {
        // (a phone's Settings cover it)
        if ui.global::<Theme>().get_phone() {
            st(ui).set_show_settings(false);
        }
        open_chat_of(app, ui, account, room);
        use crate::winit_030::WinitWindowAccessor;
        ui.window().with_winit_window(|w| {
            w.set_minimized(false);
            w.focus_window();
        });
    })
}

/// What `f` puts on screen shows its newest messages, not where the chat was left.
fn at_bottom(f: impl FnOnce()) {
    BOTTOM_NEXT.set(true);
    f();
    BOTTOM_NEXT.set(false);
}

/// The account's chat `room` opens, at its newest messages. `false`: it isn't there.
pub(crate) fn open_chat_of(app: &mut App, ui: &AppWindow, account: &str, room: &str) -> bool {
    backend::go_to_account(app, ui, account);
    backend::go_to_hidden(app, ui, account, room);
    let Some(t) = backend::target_of(app, account, room).filter(|_| backend::is_real(app)) else { return false };
    // at its newest messages (the one clicked), not where it was left
    at_bottom(|| open_target(app, ui, t));
    true
}

/// Reply, from a notification, to the account's message `event` in `room` (by `author`): its
/// chat opens with the message box answering it.
pub(crate) fn reply_from_notice(app: &mut App, ui: &AppWindow, account: &str, room: &str, event: &str, author: &str, text: &str) {
    if !open_chat_of(app, ui, account, room) {
        return;
    }
    let text = if text.is_empty() { "attachment".to_string() } else { text.to_string() };
    backend::set_reply(event);
    app.reply = Some((author.to_string(), text));
    st(ui).set_reply_to(author.into());
    features::pane_move(app, ui, "composer");
}

fn open_target(app: &mut App, ui: &AppWindow, t: Target) {
    st(ui).set_phone_page(1);
    match t {
        Target::Dm(i) => open_dm(app, ui, i),
        Target::Channel { ws, server, channel } => {
            let s = st(ui);
            if app.ws != ws {
                app.ws = ws;
                s.set_active_workspace(ws as i32);
                s.set_active_kind(app.prof().workspaces[ws].kind.into());
            }
            left_open(app, ws, server, channel);
            let is_voice = app.prof().workspaces[ws].servers[server].channels[channel].kind == "voice";
            select_server(app, ui, server);
            if is_voice && backend::caps(app.prof().workspaces[ws].kind).voice_in_every_channel {
                select_channel(app, ui, channel);
            }
        }
    }
}

// ------------------------------------------------------------------ voice
/// Where your call is: (profile, workspace, server, channel).
fn voice_spot(app: &App, ui: &AppWindow) -> Option<(usize, usize, usize, usize)> {
    if !st(ui).get_in_voice() {
        return None;
    }
    if app.voice.is_some() {
        return app.voice;
    }
    // a real one: the channel you're in on its server (people can move you)
    let sid = backend::voice_server()?;
    let p = app.profiles.iter().position(|pd| pd.workspaces.iter().any(|w| w.servers.iter().any(|sd| sd.server.id == sid)))?;
    for (wi, w) in app.profiles[p].workspaces.iter().enumerate() {
        for (si, sd) in w.servers.iter().enumerate() {
            if sd.server.id == sid {
                let ci = sd.channels.iter().position(|c| c.users.iter().any(|u| u.is_me))?;
                return Some((p, wi, si, ci));
            }
        }
    }
    None
}

/// Opens your call: its channel on Mumble, its server elsewhere.
/// How long the call has been going on for you ("" in its first minute), as its card says it.
fn call_length(ui: &AppWindow) {
    thread_local! {
        static SINCE: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
    }
    let s = st(ui);
    let since = s.get_in_voice().then(|| SINCE.get().unwrap_or_else(Instant::now));
    SINCE.set(since);
    let long = since.map(|t| minutes_text(t.elapsed().as_secs() / 60)).unwrap_or_default();
    if s.get_voice_for() != long.as_str() {
        s.set_voice_for(long.into());
    }
}

/// "12 min", "1 h 5 min"; "" for none.
fn minutes_text(min: u64) -> String {
    match (min / 60, min % 60) {
        (0, 0) => String::new(),
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

fn go_to_voice(app: &mut App, ui: &AppWindow) {
    if let Some((account, room)) = backend::direct_call().filter(|_| st(ui).get_in_voice()) {
        open_chat_of(app, ui, &account, &room);
        return;
    }
    let Some((p, ws, server, channel)) = voice_spot(app, ui) else { return };
    if p != app.p {
        return;
    }
    if backend::caps(app.prof().workspaces[ws].kind).voice_in_every_channel {
        // every channel is text too: open the call's
        open_target(app, ui, Target::Channel { ws, server, channel });
        if app.channel != channel || st(ui).get_server_home() {
            select_channel(app, ui, channel);
        }
        return;
    }
    // a voice channel has no chat of its own: its server, where the call shows in the list
    let s = st(ui);
    let moved = app.ws != ws;
    if moved {
        app.ws = ws;
        s.set_active_workspace(ws as i32);
        s.set_active_kind(app.prof().workspaces[ws].kind.into());
    }
    if moved || app.server != server || app.dm.is_some() {
        select_server(app, ui, server);
    }
}

fn remove_me_from_voice(app: &mut App) {
    if let Some((p, ws, sv, ch)) = app.voice.take() {
        app.profiles[p].workspaces[ws].servers[sv].channels[ch].users.retain(|u| !u.is_me);
    }
}

fn me_user(ui: &AppWindow) -> VoiceUser {
    let s = st(ui);
    VoiceUser {
        id: Default::default(),
        name: s.get_me_name(),
        avatar: s.get_me_avatar(),
        initials: s.get_me_initials(),
        color: s.get_me_color(),
        talking: false,
        muted: s.get_mic_muted(),
        deafened: s.get_deafened(),
        streaming: s.get_streaming(),
        camera: s.get_camera_on(),
        is_me: true,
    }
}

fn join_voice(app: &mut App, ui: &AppWindow, real: usize) {
    if backend::join(app, ui, real) {
        return;
    }
    let s = st(ui);
    let (p, ws, sv) = (app.p, app.ws, app.server);
    if ws == 0 || real >= app.profiles[p].workspaces[ws].servers[sv].channels.len() {
        return;
    }
    if app.voice == Some((p, ws, sv, real)) {
        if backend::caps(app.prof().workspaces[ws].kind).voice_in_every_channel {
            select_channel(app, ui, real);
        }
        return;
    }
    remove_me_from_voice(app);
    s.set_streaming(false);
    let me = me_user(ui);
    let sd = &mut app.profiles[p].workspaces[ws].servers[sv];
    sd.channels[real].users.push(me);
    s.set_in_voice(true);
    s.set_voice_channel(sd.channels[real].name.clone().into());
    s.set_voice_server(sd.server.name.clone());
    s.set_voice_protocol(sd.server.protocol.clone());
    s.set_ping(12 + (app.rand() % 20) as i32);
    app.voice = Some((p, ws, sv, real));
    if backend::caps(app.prof().workspaces[ws].kind).voice_in_every_channel {
        select_channel(app, ui, real); // Mumble: every channel is voice + text
    } else {
        refresh_channel_rows(app);
    }
}

fn update_me_in_voice(app: &mut App, ui: &AppWindow) {
    let me = me_user(ui);
    if let Some((p, ws, sv, ch)) = app.voice {
        for u in app.profiles[p].workspaces[ws].servers[sv].channels[ch].users.iter_mut() {
            if u.is_me {
                *u = me.clone();
            }
        }
        if (p, ws, sv) == (app.p, app.ws, app.server) {
            refresh_channel_rows(app);
        }
    }
}

fn tick_voice(app: &mut App) {
    // the made-up voice users take turns talking (not the people of a real account's server)
    if !DEMO || app.ws == 0 || (app.p == 0 && backend::is_real(app)) {
        return;
    }
    let (p, ws, sv) = (app.p, app.ws, app.server);
    let mut changed = false;
    let n = app.visible.len();
    for vi in 0..n {
        let ri = app.visible[vi];
        let len = app.profiles[p].workspaces[ws].servers[sv].channels[ri].users.len();
        for ui_ in 0..len {
            let r = app.rand();
            let u = &mut app.profiles[p].workspaces[ws].servers[sv].channels[ri].users[ui_];
            if u.is_me || u.muted || u.deafened {
                continue;
            }
            if r % 100 < 22 {
                u.talking = !u.talking;
                changed = true;
            }
        }
    }
    if changed {
        refresh_channel_rows(app);
    }
}

// ------------------------------------------------------------------ switcher
/// The `@matrix` or `@discord` in what's searched for: whether a platform (its id) is let
/// through, and the rest of the search. An `@` with no platform of that name is text.
fn platform_filter(q: &str, platforms: &[(&str, String)]) -> (Vec<String>, String) {
    let (mut only, mut rest) = (Vec::new(), Vec::new());
    for w in q.split_whitespace() {
        let of: Vec<String> = match w.strip_prefix('@').filter(|n| !n.is_empty()) {
            Some(n) => platforms.iter().filter(|(id, name)| id.starts_with(n) || name.to_lowercase().starts_with(n)).map(|p| p.0.to_string()).collect(),
            None => vec![],
        };
        if of.is_empty() { rest.push(w) } else { only.extend(of) }
    }
    (only, rest.join(" "))
}

fn switcher_query(app: &mut App, ui: &AppWindow, q: &str) {
    let q = q.to_lowercase();
    let platforms: Vec<(&str, String)> = app.prof().workspaces.iter().skip(1).map(|w| (w.kind, backend::caps(w.kind).name)).collect();
    let (only, q) = platform_filter(&q, &platforms);
    let wanted = |kind: &str| only.is_empty() || only.iter().any(|o| o == kind);
    // how well it matches decides the order (fold::rank); unread only breaks near-ties
    let mut items: Vec<(i32, SwitcherItem, Target)> = Vec::new();
    let p = app.prof();
    for (wi, w) in p.workspaces.iter().enumerate().skip(1).filter(|(_, w)| wanted(w.kind)) {
        for (si, sd) in w.servers.iter().enumerate() {
            for (ci, ch) in sd.channels.iter().enumerate() {
                if ch.kind == "category" {
                    continue;
                }
                let label = if ch.kind == "voice" { ch.name.clone() } else { format!("#{}", ch.name) };
                let ctx = format!("{} · {}", sd.server.name, sd.server.account);
                // the room's own name first, else with its server's
                let Some(m) = fold::rank(&ch.name, &q).or_else(|| fold::rank(&format!("{} {}", ch.name, sd.server.name), &q).map(|m| m - 15)) else {
                    continue;
                };
                let score = m + (if ch.mentions > 0 { 3 } else { 0 }) + (if ch.unread { 2 } else { 0 });
                items.push((
                    score,
                    SwitcherItem {
                        label: label.into(),
                        context: ctx.into(),
                        protocol: w.kind.into(),
                        kind: ch.kind.into(),
                        initials: sd.server.initials.clone(),
                        color: sd.server.color,
                        unread: ch.unread,
                    },
                    Target::Channel { ws: wi, server: si, channel: ci },
                ));
            }
        }
    }
    for (di, d) in p.dms.iter().enumerate().filter(|(_, d)| wanted(&d.item.protocol)) {
        let Some(m) = fold::rank(&d.item.name, &q) else {
            continue;
        };
        let score = m + if d.item.unread > 0 { 3 } else { 0 };
        items.push((
            score,
            SwitcherItem {
                label: d.item.name.clone(),
                context: format!("Direct message · {}", d.account).into(),
                protocol: d.item.protocol.clone(),
                kind: "dm".into(),
                initials: d.item.initials.clone(),
                color: d.item.color,
                unread: d.item.unread > 0,
            },
            Target::Dm(di),
        ));
    }
    items.sort_by(|a, b| b.0.cmp(&a.0));
    items.truncate(8);
    app.switcher = items.iter().map(|i| i.2).collect();
    let s = st(ui);
    s.set_switcher_items(model(items.into_iter().map(|i| i.1).collect()));
    s.set_switcher_index(0);
}

// ------------------------------------------------------------------ entry points
/// Entry point of `zeux_ui.dll`, called by the Windows launcher.
#[unsafe(no_mangle)]
pub extern "C" fn zeux_run(launch: &Launch) {
    run(*launch);
}

/// The same as [`platform`], for the Windows launcher.
#[unsafe(no_mangle)]
pub extern "C" fn zeux_platform() -> bool {
    platform()
}

/// Runs one built-in platform instead of the app, if that is what this process was started for
/// (`zeux --platform matrix`, by `platforms::connectors`): it doesn't return then.
pub fn platform() -> bool {
    platforms::serve()
}

/// Splits off the watcher that opens Zeux again after a crash (Linux; `watch::start`), and says
/// how this one is to start.
#[cfg(not(windows))]
pub fn watched() -> Launch {
    let c = watch::start(back::gave_up);
    Launch { crashes: c.times, crash_code: c.code, ..Launch::none() }
}

/// Runs the app until its window closes.
pub fn run(launch: Launch) {
    zeux_core::memory::give_back();
    back::log_panics();
    let crashed = watch::Crashed { times: launch.crashes, code: launch.crash_code };
    fonts::install();
    let t0 = Instant::now();
    let t_entry = splash::process_age_ms();
    let bench = std::env::var("ZEUX_BENCH").ok();
    let close_splash = launch.close_splash;
    let splash_ms = move || {
        let us = launch.splash_shown_us.map_or(0, |f| f());
        (us > 0).then(|| us as f64 / 1000.0)
    };

    // Translucent by default on Windows 11 (the OS blurs behind it) and on Linux (see-through
    // with a compositor, no blur yet); a choice saved in the settings wins. Older Windows and
    // ZEUX_OPAQUE: opaque.
    let blur = material::blur_supported();
    profiles::first_is_main();
    // (a new version that was fetched is put in place, and opens instead of this one)
    if update::at_start() {
        return closing();
    }
    let prefs = prefs::load();
    let system_titlebar = prefs.system_titlebar;
    // window.txt (what the loading screen showed) only when the settings have none
    let translucent = cfg!(not(target_os = "android")) && std::env::var_os("ZEUX_OPAQUE").is_none()
        && (blur || !cfg!(windows))
        && prefs.theme.translucent.unwrap_or(!launch.has_placement || launch.translucent);
    // (on Android the activity made it: src/android/mod.rs)
    #[cfg(not(target_os = "android"))]
    let _ = slint::BackendSelector::new()
        .with_winit_window_attributes_hook(move |a| {
            if overlay::making() {
                return overlay::attributes(a);
            }
            material::window_attributes(a, translucent, true).with_decorations(system_titlebar)
        })
        .select();

    let ui = match AppWindow::new() {
        Ok(ui) => ui,
        // (nowhere to open it, or the session just ended: nothing to try again)
        Err(e) => {
            back::log(&format!("The window can't be made: {e}"));
            eprintln!("zeux: the window can't be made: {e}");
            std::process::exit(1);
        }
    };
    plugins::start(&prefs.platforms_off);
    backend::show_platforms(&ui);
    plugins::show(&ui);
    let t_new = t0.elapsed().as_secs_f64() * 1000.0;
    UI.with(|u| *u.borrow_mut() = Some(ui.as_weak()));
    if launch.has_placement {
        // Open exactly under the loading screen, so the panels line up.
        ui.window().set_position(slint::PhysicalPosition::new(launch.x, launch.y));
        ui.window().set_size(slint::PhysicalSize::new(launch.w, launch.h));
        if launch.maximized {
            ui.window().set_maximized(true);
            ui.global::<AppState>().set_maximized(true);
        }
    }
    // scripted tests: the window where no monitor is (Windows parks windows at -32000), so
    // nothing shows on anyone's screen; `ZEUX_OFFSCREEN=1440,900` sets its size
    if let Ok(v) = std::env::var("ZEUX_OFFSCREEN") {
        let mut it = v.split(',').filter_map(|x| x.trim().parse::<u32>().ok());
        let (w, h) = (it.next().unwrap_or(1440), it.next().unwrap_or(900));
        ui.global::<AppState>().set_any_size(true);
        ui.window().set_position(slint::PhysicalPosition::new(-32000, -32000));
        ui.window().set_size(slint::PhysicalSize::new(w, h));
    }

    // Theme first (default), the rest of the presets in the background.
    let themes = theme::builtin();
    theme::apply(&ui, &themes[0]);
    ui.global::<Theme>().set_translucent(translucent);
    if let Some(a) = std::env::var("ZEUX_WINDOW_ALPHA").ok().and_then(|v| v.parse::<f32>().ok()) {
        ui.global::<Theme>().set_window_alpha(a.clamp(0.0, 1.0));
    }
    let t = ui.global::<Theme>();
    t.set_font_family(theme::default_font().into());
    t.set_mono_family(theme::default_mono().into());
    t.set_emoji_family(theme::emoji_font().into());

    let s = st(&ui);
    s.set_presets(model(themes.iter().map(theme::preview).collect()));
    let cols = s.get_emoji_cols().max(1) as usize;
    // (made again when another skin tone is picked)
    let cats = std::cell::RefCell::new((String::new(), emoji::categories(cols)));
    s.on_emoji_groups(move |recent, reacting, tone| {
        let mut kept = cats.borrow_mut();
        if kept.0 != tone.as_str() {
            emoji::set_tone(&tone);
            *kept = (tone.to_string(), emoji::categories(cols));
        }
        let cats = &kept.1;
        model(emoji::with_recent(cats, recent.iter().collect(), if reacting { "YOUR REACTIONS" } else { "RECENT" }, cols))
    });
    s.on_emoji_search(|q, tone| {
        emoji::set_tone(&tone);
        model(emoji::search(&q))
    });
    s.set_recent_emoji(model(["👍", "😂", "🔥", "❤", "🎉", "🦀", "👀", "🫡"].iter().map(|e| mock::emoji(e)).collect()));
    let gifs = if DEMO { mock::gifs() } else { vec![] };
    s.set_gifs(model(gifs.clone()));
    s.set_keybinds(model(mock::keybinds()));
    s.set_stream_sources(model(if DEMO { mock::stream_sources() } else { vec![] }));
    s.set_demo(DEMO);
    if !DEMO {
        s.set_me_name("".into());
        s.set_me_initials("?".into());
    }
    s.set_themes_dir(theme::user_dir().map(|p| p.display().to_string()).unwrap_or_default().into());
    s.set_version(env!("ZEUX_VERSION").into());
    s.set_built(built().unwrap_or_default().into());
    s.set_system_blur_supported(blur);
    s.set_system_titlebar(system_titlebar);
    material::set_custom_frame(ui.window(), !system_titlebar);

    let app = App {
        profiles: if DEMO { vec![mock::personal_profile(), mock::work_profile()] } else { vec![] },
        p: 0,
        ws: 0,
        server: 0,
        channel: 0,
        dm: None,
        voice: None,
        visible: vec![],
        messages: Rc::new(VecModel::default()),
        channels: Rc::new(VecModel::default()),
        servers: Rc::new(VecModel::default()),
        accounts: Rc::new(VecModel::default()),
        plugins: Rc::new(VecModel::from(if DEMO { mock::plugins() } else { vec![] })),
        store: Rc::new(VecModel::from(if DEMO { mock::store_plugins() } else { vec![] })),
        images: HashMap::new(),
        last_server: HashMap::new(),
        last_rooms: if prefs.keep_rooms { lastroom::LastRooms::load() } else { Default::default() },
        switcher: vec![],
        themes,
        fonts: vec![],
        recent_emoji: vec![],
        recent_reactions: recent::load(),
        reply: None,
        editing: None,
        drafts: drafts::load(),
        chat_key: None,
        thread: None,
        drafts_written: String::new(),
        drafts_timer: Timer::default(),
        gifs,
        rng: 0x9E3779B97F4A7C15,
        load_timer: Timer::default(),
        x: features::State::new(&prefs),
    };
    s.set_plugins(ModelRc::from(app.plugins.clone()));
    s.set_store_plugins(ModelRc::from(app.store.clone()));
    show_reactions(&app, &s);
    APP.with(|a| *a.borrow_mut() = Some(app));

    with_app(|app, ui| {
        // what others are told, before any account says anything
        status::set_shared(features::status_of(&prefs));
        status::start(prefs.private_receipts, prefs.send_typing);
        zeux_core::set_indexing(features::indexing_of(&prefs));
        zeux_core::set_discord_writing(prefs.discord_writing);
        // first: outside demo builds it makes the only profile
        backend::start(app);
        features::apply_prefs(app, ui, &prefs, prefs::Sections::ALL, true);
        apply_profile(app, ui);
        st(ui).set_font_built_in(theme::default_font().into());
        st(ui).set_font_of_system(sysfont::current().unwrap_or_else(|| theme::LEGACY_FONT.into()).into());
        // the first start of all
        st(ui).set_show_welcome(!DEMO && !prefs.welcomed && !any_account());
        back::start(ui, &crashed);
    });
    wire_callbacks(&ui);
    features::wire(&ui);
    pfp::wire(&ui);
    // drafts reach the disk while they're typed (`store_drafts_soon`), so a crash loses little;
    // this is for what else changes one (a reply picked)
    with_app(|app, _| {
        app.drafts_timer.start(TimerMode::Repeated, Duration::from_secs(2), || {
            APP.with(|a| {
                if let Ok(mut a) = a.try_borrow_mut() {
                    if let Some(app) = a.as_mut() {
                        store_drafts(app, &self::ui());
                    }
                }
            });
        });
    });

    // ---- background work (never blocks the first frame) ----
    // 1) "decoding" images (the demo chats' pictures)
    let weak = ui.as_weak();
    if DEMO { std::thread::spawn(move || {
        let bufs = images::generate_all();
        let _ = weak.upgrade_in_event_loop(move |_ui| {
            with_app(|app, ui| {
                for (k, b) in bufs {
                    app.images.insert(k, Image::from_rgba8(b));
                }
                let mut v: Vec<Message> = app.messages.iter().collect();
                app.fill_images(&mut v);
                for (i, m) in v.into_iter().enumerate() {
                    app.messages.set_row_data(i, m);
                }
                let _ = ui;
            });
        });
    }); }
    // 2) system fonts for the font picker: scanned after the first frame (see scan_system_fonts)
    // 3) user themes from the themes/ folder
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        theme::ensure_user_dir();
        let user = theme::load_user_themes();
        let _ = weak.upgrade_in_event_loop(move |ui| add_user_themes(&ui, user));
    });
    // ...and again whenever a theme file is added, saved or removed
    let weak = ui.as_weak();
    theme::watch(move || {
        let user = theme::load_user_themes();
        let _ = weak.upgrade_in_event_loop(move |ui| add_user_themes(&ui, user));
    });
    caret::init(&ui);
    {
        let weak = ui.as_weak();
        ui.global::<Theme>().on_backdrop_wanted(move || {
            if let Some(ui) = weak.upgrade() {
                backdrop::request(&ui);
            }
        });
        let weak = ui.as_weak();
        ui.global::<Theme>().on_set_hole(move |key, x, y, w, h, r| {
            if let Some(ui) = weak.upgrade() {
                backdrop::set_hole(&ui, &key, [x, y, w, h, r]);
            }
        });
        let weak = ui.as_weak();
        ui.global::<Theme>().on_holes_open(move |keys| {
            if let Some(ui) = weak.upgrade() {
                backdrop::holes_open(&ui, &keys);
            }
        });
    }

    // ---- timers (voice "talking" and stream stats) ----
    let voice_timer = Timer::default();
    // (with_app also brings the call window up to date: who joined, who talks)
    voice_timer.start(TimerMode::Repeated, Duration::from_millis(380), || {
        with_app(|app, ui| {
            tick_voice(app);
            call_length(ui);
            calls::show(app, ui);
        });
    });
    // timed mutes and reminders (src/later.rs)
    let later_timer = Timer::default();
    later_timer.start(TimerMode::Repeated, Duration::from_secs(10), || {
        later::tick(&self::ui());
        away::tick(&self::ui());
    });
    let stats_timer = Timer::default();
    stats_timer.start(TimerMode::Repeated, Duration::from_millis(700), || {
        with_app(|app, ui| {
            let s = st(ui);
            if !DEMO || !s.get_viewing_stream() {
                return;
            }
            let target = [30, 60, 120, 144][s.get_stream_fps_choice().clamp(0, 3) as usize];
            let r = app.rand();
            s.set_stream_fps(target - (r % 3) as i32);
            s.set_stream_latency(17 + (r >> 8) as i32 % 9);
            s.set_stream_mbps(14.0 + ((r >> 16) % 80) as f32 / 10.0);
        });
    });

    // ---- first frame: measure it, then hand over from the snapshot ----
    // The rendering notifier only names the GPU renderer; the frame itself is timed from the
    // first winit RedrawRequested: a zero timer queued there runs right after Slint painted it.
    // Times are counted from process creation (so they include loading the .exe) when the OS
    // can tell, otherwise from the start of main().
    let since_start = move || splash::process_age_ms().unwrap_or_else(|| t0.elapsed().as_secs_f64() * 1000.0);
    let t_setup = since_start();
    let tracing = bench.is_some();
    // Only the OpenGL renderer reports itself through the notifier; name the others up front.
    let software = std::env::var("SLINT_BACKEND").is_ok_and(|b| b.contains("software"));
    let renderer_name = Rc::new(std::cell::Cell::new(match () {
        _ if software => "Software · CPU",
        _ if cfg!(feature = "skia") => "Skia · Direct3D / Vulkan",
        _ => "Software · CPU",
    }));
    {
        let rn = renderer_name.clone();
        let punch_ui = ui.as_weak();
        let _ = ui.window().set_rendering_notifier(move |state, api| {
            if tracing {
                trace(since_start(), &format!("notifier {state:?}"));
            }
            if matches!(state, slint::RenderingState::RenderingSetup) {
                rn.set(match api {
                    slint::GraphicsAPI::NativeOpenGL { .. } => "FemtoVG · OpenGL",
                    _ => "GPU",
                });
                // our patched FemtoVG cuts xray holes itself (vendor/i-slint-renderer-femtovg)
                if matches!(api, slint::GraphicsAPI::NativeOpenGL { .. }) && !cfg!(feature = "skia") {
                    if let Some(ui) = punch_ui.upgrade() {
                        ui.global::<Theme>().set_punch(true);
                    }
                }
            }
        });
    }
    let weak = ui.as_weak();
    i_slint_core::window::on_touch(move |t, p| weak.upgrade().is_none_or(|ui| touched(&ui, t, p.x, p.y)));
    #[cfg(target_os = "android")]
    {
        let _ = (bench, close_splash, &splash_ms, &renderer_name, t_new, t_setup, t_entry);
        android::start(&ui);
        let weak = ui.as_weak();
        // (the first frame is there by then)
        Timer::single_shot(Duration::from_millis(400), move || {
            watch::window_up(&crashed);
            if let Some(ui) = weak.upgrade() {
                st(&ui).set_startup_ms(format!("{:.0}", since_start()).into());
                st(&ui).set_renderer("Skia".into());
                zoom::apply(&ui, st(&ui).get_zoom().max(0) as u32);
            }
            scan_system_fonts(weak);
        });
    }
    #[cfg(not(target_os = "android"))]
    {
        use crate::winit_030::{winit::event::WindowEvent, EventResult, WinitWindowAccessor};
        let weak = ui.as_weak();
        let done = std::cell::Cell::new(false);
        let bench = bench.clone();
        let material_done = std::cell::Cell::new(false);
        let pointer = std::cell::Cell::new((0f32, 0f32));
        ui.window().on_winit_window_event(move |win, ev| {
            if !material_done.get() {
                // The window exists now: stretch the blur over all of it.
                material_done.set(true);
                if let Some(ui) = weak.upgrade() {
                    let t = ui.global::<Theme>();
                    material::apply(win, t.get_translucent(), t.get_dark());
                }
                // the interface size, once the window knows its screen
                let weak = weak.clone();
                slint::Timer::single_shot(std::time::Duration::ZERO, move || {
                    if let Some(ui) = weak.upgrade() {
                        zoom::apply(&ui, st(&ui).get_zoom().max(0) as u32);
                    }
                });
            }
            // another monitor: Slint sets the window to its factor; the size goes on top again
            if let WindowEvent::ScaleFactorChanged { scale_factor, .. } = ev {
                zoom::screen_changed(*scale_factor);
                let weak = weak.clone();
                slint::Timer::single_shot(std::time::Duration::ZERO, move || {
                    if let Some(ui) = weak.upgrade() {
                        zoom::apply(&ui, st(&ui).get_zoom().max(0) as u32);
                    }
                });
            }
            if matches!(ev, WindowEvent::Resized(_) | WindowEvent::Focused(_)) {
                material::refresh_frame(win);
            }
            if let WindowEvent::MouseInput {
                state: crate::winit_030::winit::event::ElementState::Pressed,
                button: crate::winit_030::winit::event::MouseButton::Right,
                ..
            } = ev
            {
                right_press_after(weak.clone());
            }
            // files dragged here from another program, and dropped (one event each)
            let over = match ev {
                WindowEvent::HoveredFile(_) => Some(true),
                WindowEvent::HoveredFileCancelled | WindowEvent::DroppedFile(_) => Some(false),
                _ => None,
            };
            if let (Some(over), Some(ui)) = (over, weak.upgrade()) {
                st(&ui).set_files_over(over);
            }
            if let WindowEvent::DroppedFile(path) = ev {
                dropped(path.to_string_lossy().into_owned());
            }
            // Shift, for a click that means another thing with it (a link)
            if let WindowEvent::ModifiersChanged(m) = ev {
                SHIFT_HELD.set(m.state().shift_key());
                // Ctrl let go: the chat Ctrl+Tab stopped at is the newest
                if !m.state().control_key() {
                    slint::Timer::single_shot(std::time::Duration::ZERO, || with_app(|app, _| hop::ctrl_up(app)));
                }
            }
            // where the pointer is, for the island a left press selects (AppState.island-press)
            if let WindowEvent::CursorMoved { position, .. } = ev {
                pointer.set((position.x as f32, position.y as f32));
                away::seen();
                if autoscroll::active()
                    && let Some(ui) = weak.upgrade()
                {
                    let k = ui.window().scale_factor().max(0.1);
                    autoscroll::moved(position.x as f32 / k, position.y as f32 / k);
                }
            }
            // the middle button scrolls the list under the pointer; whatever else is pressed
            // while it does ends that, and does nothing else
            if let Some(ui) = weak.upgrade() {
                use crate::winit_030::winit::event::{ElementState, MouseButton};
                let taken = match ev {
                    WindowEvent::MouseInput { state: ElementState::Pressed, button: MouseButton::Middle, .. } => {
                        let ((x, y), k) = (pointer.get(), ui.window().scale_factor().max(0.1));
                        autoscroll::pressed(&ui, x / k, y / k)
                    }
                    WindowEvent::MouseInput { state: ElementState::Released, button: MouseButton::Middle, .. } => autoscroll::released(&ui),
                    WindowEvent::MouseInput { state: ElementState::Pressed, .. } | WindowEvent::MouseWheel { .. } if autoscroll::active() => {
                        autoscroll::stop(&ui);
                        true
                    }
                    WindowEvent::KeyboardInput { event, .. } if autoscroll::active() && event.state.is_pressed() => {
                        autoscroll::stop(&ui);
                        event.logical_key == crate::winit_030::winit::keyboard::Key::Named(crate::winit_030::winit::keyboard::NamedKey::Escape)
                    }
                    WindowEvent::Focused(false) => {
                        autoscroll::stop(&ui);
                        false
                    }
                    _ => false,
                };
                if taken {
                    return EventResult::PreventDefault;
                }
            }
            if let WindowEvent::MouseInput {
                state: crate::winit_030::winit::event::ElementState::Pressed,
                button: crate::winit_030::winit::event::MouseButton::Left,
                ..
            } = ev
            {
                if let Some(ui) = weak.upgrade() {
                    let (x, y) = pointer.get();
                    let k = ui.window().scale_factor().max(0.1);
                    note_press(&ui, x / k, y / k);
                    drag_pressed(&ui);
                }
                left_press_after(weak.clone());
            }
            if let WindowEvent::MouseInput {
                state: crate::winit_030::winit::event::ElementState::Released,
                button: crate::winit_030::winit::event::MouseButton::Left,
                ..
            } = ev
            {
                left_release_after(weak.clone(), pointer.get().1);
            }
            if matches!(ev, WindowEvent::KeyboardInput { .. } | WindowEvent::MouseInput { .. } | WindowEvent::MouseWheel { .. }) {
                away::seen();
            }
            if matches!(ev, WindowEvent::Focused(true))
                || matches!(ev, WindowEvent::KeyboardInput { event, .. } if event.state.is_pressed())
            {
                if let Some(ui) = weak.upgrade() {
                    if matches!(ev, WindowEvent::KeyboardInput { .. }) {
                        st(&ui).set_by_pointer(false);
                    }
                    keyboard_back(&ui);
                }
            }
            if let WindowEvent::Focused(f) = ev {
                // the caret: an outline that doesn't blink while another window has the focus
                // and looping animations stop (if set so)
                if let Some(ui) = weak.upgrade() {
                    ui.global::<CaretFx>().set_window_active(*f);
                    set_focused(&ui, *f);
                    if !*f {
                        voicemsg::held_away(&ui);
                    } else if st(&ui).get_show_add_account() || (st(&ui).get_show_settings() && st(&ui).get_settings_page() == 5) {
                        plugins::look();
                    }
                }
                // the open chat is read as messages come only while Zeux is in front
                let f = *f;
                slint::Timer::single_shot(Duration::ZERO, move || backend::focus_changed(f));
            }
            if matches!(ev, WindowEvent::Resized(_)) {
                if let Some(ui) = weak.upgrade() {
                    if features::popover_open(&ui) {
                        backdrop::request(&ui);
                    }
                }
            }
            if done.get() {
                return EventResult::Propagate;
            }
            if tracing {
                let name = format!("{ev:?}");
                trace(since_start(), &format!("winit {}", name.split(['(', ' ', '{']).next().unwrap_or("")));
            }
            if matches!(ev, WindowEvent::RedrawRequested) {
                done.set(true);
                watch::window_up(&crashed);
                let (weak, rn, bench) = (weak.clone(), renderer_name.clone(), bench.clone());
                Timer::single_shot(Duration::ZERO, move || {
                    let ms = since_start();
                    // Two frames of grace for the compositor, then remove the picture.
                    // The user started the app: bring its window to the front before the loading
                    // screen (which never takes the focus) goes away.
                    if let Some(ui) = weak.upgrade() {
                        use crate::winit_030::WinitWindowAccessor;
                        ui.window().with_winit_window(|w| w.focus_window());
                        // the system may keep another window in front: then no event says that
                        // this one hasn't got the focus
                        let weak = weak.clone();
                        Timer::single_shot(Duration::from_millis(500), move || {
                            let Some(ui) = weak.upgrade() else { return };
                            let on = ui.window().with_winit_window(|w| w.has_focus()).unwrap_or(true);
                            if !on && ui.global::<Theme>().get_focused() {
                                ui.global::<CaretFx>().set_window_active(false);
                                set_focused(&ui, false);
                                backend::focus_changed(false);
                            }
                        });
                    }
                    if let Some(close) = close_splash {
                        Timer::single_shot(Duration::from_millis(30), move || close());
                    }
                    scan_system_fonts(weak.clone());
                    if let Some(path) = &bench {
                        // Benchmark run: quit shortly after the first frame.
                        Timer::single_shot(Duration::from_millis(400), || {
                            let _ = slint::quit_event_loop();
                        });
                        let splash = splash_ms().map_or("-".into(), |v| format!("{v:.1}"));
                        let log = TRACE.with_borrow(|t| t.join("\n"));
                        let _ = std::fs::write(
                            path,
                            format!(
                                "{ms:.1} splash={splash} ui={:.1} renderer={} window+{t_new:.1} setup={t_setup:.1}\n{log}",
                                t_entry.unwrap_or(0.0),
                                rn.get()
                            ),
                        );
                    }
                    if let Some(ui) = weak.upgrade() {
                        let s = st(&ui);
                        s.set_startup_ms(format!("{ms:.0}").into());
                        s.set_splash_ms(splash_ms().map_or(-1, |v| v.round() as i32));
                        s.set_renderer(rn.get().into());
                    }
                });
            }
            EventResult::Propagate
        });
    }
    // Remember the window and settings for the next start, whichever way the window is closed.
    let weak = ui.as_weak();
    ui.window().on_close_requested(move || {
        if let Some(ui) = weak.upgrade() {
            save_look(&ui);
        }
        closing();
        overlay::close();
        slint::CloseRequestResponse::HideWindow
    });

    // Start view, for screenshots/demos: ZEUX_VIEW=home|matrix,server=0,channel=1|mumble|discord|settings|accounts|plugins|stream|picker|emoji|gif|switcher|add|work|voice
    // the keyboard starts in the message box (once the panes exist and are drawn)
    {
        let weak = ui.as_weak();
        Timer::single_shot(Duration::from_millis(30), move || {
            if let Some(ui) = weak.upgrade() {
                ui.global::<AppState>().invoke_pane_move("refocus".into());
            }
        });
    }
    if let Ok(view) = std::env::var("ZEUX_VIEW") {
        apply_start_view(&view);
    }
    update::start(&ui);
    if let Ok(file) = std::env::var("ZEUX_MEMTEST") {
        memtest(file, crashed.times > 0);
    }

    ui.run().expect("event loop");
    closing();
    voicemsg::quit();
    mictest::quit();
    #[cfg(windows)]
    toasts::quit();
    // the network thread ends before the process does
    backend::shutdown();
    // (a new version that waits: its files, once nothing of this one works any longer)
    update::finish();
}

/// Zeux is closed on purpose: it's not opened again, and opens at its start the next time.
fn closing() {
    watch::closing();
    back::forget();
}

/// Remembers where the window is and the theme colors, for the next loading screen.
fn save_look(ui: &AppWindow) {
    let t = ui.global::<Theme>();
    let s = st(ui);
    let rgb = |c: Color| (c.red() as u32) << 16 | (c.green() as u32) << 8 | c.blue() as u32;
    let mut look = splash::Look::default_with(0, 0, 0, 0, ui.window().scale_factor(), t.get_translucent());
    look.members = s.get_show_members() && s.get_active_kind() != "home";
    look.dark = t.get_dark();
    look.bg = rgb(t.get_bg());
    look.window_alpha = t.get_window_alpha();
    look.radius = t.get_radius();
    look.accent = rgb(t.get_accent());
    look.accent_2 = rgb(t.get_accent_2());
    splash::save(ui.window(), look);
    save_prefs(ui);
    APP.with(|a| {
        if let Ok(mut a) = a.try_borrow_mut() {
            if let Some(app) = a.as_mut() {
                store_drafts(app, ui);
            }
        }
    });
}

fn save_prefs(ui: &AppWindow) {
    features::save_prefs(ui);
}

/// Memory in use right now: in RAM and Zeux's alone (Task Manager's "Memory" column), and
/// committed (reserved for Zeux, much of it by the graphics driver, not all of it in RAM).
fn memory_text() -> String {
    match memory_mb() {
        Some((p, c, _)) => format!("{p:.0} MB (Task Manager) · {c:.0} MB committed"),
        None => "unknown".into(),
    }
}

/// (private working set, private commit, whole working set) in MB.
fn memory_mb() -> Option<(f64, f64, f64)> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX2};
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let mut c: PROCESS_MEMORY_COUNTERS_EX2 = unsafe { std::mem::zeroed() };
        c.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX2>() as u32;
        // SAFETY: the struct is the size it says, and the pseudo handle needs no closing
        let ok = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut c as *mut _ as *mut PROCESS_MEMORY_COUNTERS, c.cb) };
        if ok == 0 {
            return None;
        }
        let mb = |b: usize| b as f64 / 1048576.0;
        Some((mb(c.PrivateWorkingSetSize), mb(c.PrivateUsage), mb(c.WorkingSetSize)))
    }
    #[cfg(not(windows))]
    {
        let s = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
        let kb = |k: &str| s.lines().find(|l| l.starts_with(k)).and_then(|l| l.split_whitespace().nth(1)?.parse::<f64>().ok());
        let anon = kb("RssAnon:")? / 1024.0;
        Some((anon, anon, kb("VmRSS:")? / 1024.0))
    }
}

/// ZEUX_MEMTEST=<file>: a scripted walk through the app (workspaces, chats, DMs, Settings and
/// its pages), writing the memory after each step to the file, then quits. For comparing
/// builds and renderers (`step<TAB>Task Manager MB<TAB>committed MB<TAB>working set MB`).
fn memtest(file: String, again: bool) {
    let mut steps: Vec<(String, Box<dyn Fn(&mut App, &AppWindow)>)> = Vec::new();
    let mut add = |name: &str, f: Box<dyn Fn(&mut App, &AppWindow)>| steps.push((name.to_string(), f));
    add("start", Box::new(|_, _| {}));
    add("idle 5s", Box::new(|_, _| {}));
    // ZEUX_MEMSTEPS: your own walk instead ("ws:1,chat:0,settings:1,close,idle,view:emoji")
    // (ZEUX_MEMSTEPS_AGAIN: the one after a crash; else it would crash the same way)
    if let Ok(list) = std::env::var(if again { "ZEUX_MEMSTEPS_AGAIN" } else { "ZEUX_MEMSTEPS" }) {
        // `;` between steps when a step has a comma in it (click:x,y)
        let sep = if list.contains(';') { ';' } else { ',' };
        for t in list.split(sep).map(|t| t.trim().to_string()).filter(|t| !t.is_empty()) {
            let (k, v) = t.split_once(':').unwrap_or((t.as_str(), ""));
            let (k, v, n) = (k.to_string(), v.to_string(), v.parse::<usize>().unwrap_or(0));
            add(&t, Box::new(move |app, ui| match k.as_str() {
                "ws" => select_workspace(app, ui, n),
                "chat" => {
                    if let Some(&real) = app.visible.get(n) {
                        select_channel(app, ui, real);
                    }
                }
                "dm" => {
                    if let Some(&i) = app.x.dm_rows.get(n) {
                        open_dm(app, ui, i);
                    }
                }
                "settings" => open_settings(ui, n as i32),
                "close" => st(ui).set_show_settings(false),
                // the window's size in pixels (`size:2560,1400`)
                "size" => {
                    let mut it = v.split(',').filter_map(|x| x.trim().parse::<u32>().ok());
                    if let (Some(w), Some(h)) = (it.next(), it.next()) {
                        ui.window().set_size(slint::PhysicalSize::new(w, h));
                    }
                }
                // another window in front (this one goes to the taskbar)
                "away" => {
                    use crate::winit_030::WinitWindowAccessor;
                    ui.window().with_winit_window(|w| w.set_minimized(true));
                }
                // a file on disk, in the player
                "play" => player::play_file(ui, &v),
                // new messages in the call overlay, one a line: `note:name|text`
                "note" => {
                    let (name, body) = v.split_once('|').unwrap_or((v.as_str(), ""));
                    let n = notify::Note { title: name.into(), body: body.into(), room: name.into(), event: String::new(), account: "test".into(), avatar: String::new(), picture: None, name: name.into(), mention: name.contains('·'), popup: true, fresh: true, late: None, call: false };
                    overlay::notes(ui, &[n]);
                }
                // a notification in the title bar's island (`notice:room|name|text`), and with a
                // message ID, that message with a reaction (`notice:room|name|text|id|✅`)
                "notice" => {
                    let mut it = v.splitn(5, '|').map(str::to_string);
                    let (room, name, body) = (it.next().unwrap_or_default(), it.next().unwrap_or_default(), it.next().unwrap_or_default());
                    let (event, key) = (it.next().unwrap_or_default(), it.next().unwrap_or_default());
                    let n = notify::Note { title: name.clone(), body: body.clone(), room, event: event.clone(), account: "test".into(), avatar: String::new(), picture: None, name: name.clone(), mention: false, popup: false, fresh: true, late: None, call: false };
                    notify::island(ui, vec![n]);
                    if !event.is_empty() {
                        let reactions = if key.is_empty() { vec![] } else { vec![Reaction { emoji: key.into(), pic: "".into(), count: 1, mine: false, who: "".into() }] };
                        let m = Message { id: event.into(), author: name.into(), text: body.into(), reactions: model(reactions), ..Default::default() };
                        notify::watched(ui, "test", vec![m]);
                    }
                }
                // a crash, for src/watch.rs
                "panic" => panic!("{v}"),
                "view" => {
                    let v = v.clone();
                    slint::Timer::single_shot(Duration::ZERO, move || apply_start_view(&v));
                }
                // input from inside (Slint's own events: no OS focus, nothing else on screen
                // gets it) and pictures of the window
                "click" | "rclick" | "tap" | "hold" | "drag" | "lift" | "swipe" | "pinch" | "ctrl" | "down" | "up" | "middle" | "middleup" | "move" | "wheel" | "attach" | "type" | "key" | "snap" | "active" | "blur" => {
                    let (k, v) = (k.clone(), v.clone());
                    let weak = ui.as_weak();
                    slint::Timer::single_shot(Duration::ZERO, move || {
                        if let Some(ui) = weak.upgrade() {
                            test_input(&ui, &k, &v);
                        }
                    });
                }
                // the real accounts (src/backend.rs): server:<name>, room:<name>, account:N, addaccount:matrix
                other => backend::test_step(app, ui, other, &v),
            }));
        }
    } else {
        for (w, name) in [(1usize, "matrix"), (3, "discord")] {
            add(name, Box::new(move |app, ui| select_workspace(app, ui, w)));
            for c in 0..6 {
                add(&format!("{name} chat {c}"), Box::new(move |app, ui| {
                    if let Some(&real) = app.visible.get(c) {
                        select_channel(app, ui, real);
                    }
                }));
            }
        }
        add("home", Box::new(|app, ui| select_workspace(app, ui, 0)));
        for d in 0..4 {
            add(&format!("dm {d}"), Box::new(move |app, ui| {
                if let Some(&i) = app.x.dm_rows.get(d) {
                    open_dm(app, ui, i);
                }
            }));
        }
        for (page, name) in [(1, "appearance"), (7, "cursor"), (6, "about"), (0, "accounts")] {
            add(&format!("settings {name}"), Box::new(move |_, ui| open_settings(ui, page)));
        }
        add("settings closed", Box::new(|_, ui| st(ui).set_show_settings(false)));
        add("matrix again", Box::new(|app, ui| select_workspace(app, ui, 1)));
        add("idle", Box::new(|_, _| {}));
        add("idle", Box::new(|_, _| {}));
    }
    let mut log = String::new();
    let mut i = 0;
    let timer = Timer::default();
    let ms = std::env::var("ZEUX_MEMSTEP_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(1500);
    timer.start(TimerMode::Repeated, Duration::from_millis(ms), move || {
        if i < steps.len() {
            with_app(|app, ui| (steps[i].1)(app, ui));
        }
        // measured on the next tick, after the step has been drawn
        if i > 0 {
            if let Some((p, c, w)) = memory_mb() {
                log.push_str(&format!("{}\t{p:.1}\t{c:.1}\t{w:.1}\n", steps[i - 1].0));
                let _ = std::fs::write(&file, &log);
            }
        }
        i += 1;
        if i > steps.len() {
            let _ = slint::quit_event_loop();
        }
    });
    // kept alive for the rest of the run
    std::mem::forget(timer);
}

/// Nothing has the keyboard, or what had it is hidden (Slint drops it at the next key, and
/// that key goes nowhere): another window took the focus and something closed meanwhile.
/// Back to the pane it was in (the open dialog, if any), before the key reaches Slint, so
/// the key moves there as ever.
fn keyboard_back(ui: &AppWindow) {
    let inner = i_slint_core::window::WindowInner::from_pub(ui.window());
    let lost = match inner.focus_item.borrow().upgrade() {
        None => true,
        Some(item) => !item.is_visible() && {
            // one a list only scrolled away keeps it
            let mut p = item.parent_item(i_slint_core::item_tree::ParentItemTraversalMode::StopAtPopups);
            let mut scrolled = false;
            while let Some(i) = p {
                if i.downcast::<i_slint_core::items::Flickable>().is_some() {
                    scrolled = true;
                    break;
                }
                p = i.parent_item(i_slint_core::item_tree::ParentItemTraversalMode::StopAtPopups);
            }
            !scrolled
        },
    };
    if !lost {
        return;
    }
    let s = ui.global::<AppState>();
    if s.get_overlay() {
        s.set_keys_tick(s.get_keys_tick() + 1);
    } else {
        APP.with(|a| {
            if let Ok(mut a) = a.try_borrow_mut() {
                if let Some(app) = a.as_mut() {
                    features::pane_move(app, ui, "refocus");
                }
            }
        });
    }
    // the panes take the keyboard in `changed` handlers: run them now, not after this key
    i_slint_core::properties::ChangeTracker::run_change_handlers();
}

/// A file dropped on the window. Several come one by one: attached together a moment after the
/// last, in the chat that's open.
fn dropped(path: String) {
    thread_local! {
        static FILES: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
        static SOON: Timer = Timer::default();
    }
    FILES.with(|f| f.borrow_mut().push(path));
    SOON.with(|t| {
        t.start(TimerMode::SingleShot, Duration::from_millis(60), || {
            let all = FILES.with(|f| std::mem::take(&mut *f.borrow_mut()));
            with_app(|app, ui| {
                let (files, folders): (Vec<_>, Vec<_>) = all.into_iter().partition(|p| std::path::Path::new(p).is_file());
                if !folders.is_empty() {
                    backend::toast(ui, "A folder can't be attached: drop the files in it");
                }
                if !files.is_empty() {
                    backend::attach_files(app, ui, files);
                }
            });
        });
    });
}

/// Zeux got or lost the focus. The looping animations' clock (`Theme.clock`) stops and goes on
/// with it at once: app.slint does the same a little later, and what was drawn in between was
/// from where the clock stopped the last time (a moving picture jumped back to its start).
fn set_focused(ui: &AppWindow, on: bool) {
    let t = ui.global::<Theme>();
    if t.get_focused() == on {
        return;
    }
    if t.get_pause_unfocused() {
        if on {
            t.set_live_at(i_slint_core::animations::animation_tick() as i64 - t.get_held());
        } else {
            t.set_held(t.get_clock());
        }
    }
    t.set_focused(on);
}

/// A left press about to reach Slint: where it is (logical px) and whether a search field has
/// the keyboard yet (AppState.island-press).
/// A left press: text selected across messages before is let go of.
fn drag_pressed(ui: &AppWindow) {
    let_go_messages(ui);
}

/// Lets go of text selected across messages (the vendored Slint core's `cross_selection`).
pub(crate) fn let_go_messages(ui: &AppWindow) {
    i_slint_core::items::cross_selection::clear();
    st(ui).set_cross_sel(false);
}

/// The text selected by a drag across messages: the first and the last message it is in,
/// and what of each message's texts is selected (whether all of the text), by message.
pub(crate) fn cross_messages() -> Option<(usize, usize, std::collections::BTreeMap<usize, CrossRow>)> {
    let mut by = std::collections::BTreeMap::<usize, CrossRow>::new();
    for (id, text, whole) in i_slint_core::items::cross_selection::pieces() {
        // (ui/chat.slint: each message's texts are `zeux-msg:<row>`, its name and time
        // `zeux-head:<row>`)
        if let Some(i) = id.strip_prefix("zeux-msg:").and_then(|i| i.parse().ok()) {
            by.entry(i).or_default().body.push((text, whole));
        } else if let Some(i) = id.strip_prefix("zeux-head:").and_then(|i| i.parse().ok()) {
            by.entry(i).or_default().head.push(text);
        }
    }
    let (&a, &b) = (by.keys().next()?, by.keys().next_back()?);
    Some((a, b, by))
}

/// What a drag across messages selected of one: of its name and time, and of its texts (each
/// with whether all of it).
#[derive(Default)]
pub(crate) struct CrossRow {
    head: Vec<String>,
    body: Vec<(String, bool)>,
}

/// The text selected by a drag across messages, as text: what is shown selected, each name and
/// time selected over the message's text, as other clients copy it. A message selected whole
/// is copied whole (its code blocks, files and pictures too). False when nothing is selected
/// across messages.
pub(crate) fn copy_messages(app: &App, ui: &AppWindow) -> bool {
    let Some((a, b, by)) = cross_messages() else { return false };
    let none = CrossRow::default();
    let mut out = String::new();
    for i in a..=b {
        let Some(m) = app.messages.row_data(i) else { continue };
        let r = by.get(&i).unwrap_or(&none);
        let part = r.body.iter().any(|(_, whole)| !whole);
        // (a message between the ends without text, a picture, is selected whole too)
        let body = if part {
            r.body.iter().map(|(t, _)| t.as_str()).filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n")
        } else if r.body.is_empty() && (i == a || i == b) {
            String::new()
        } else if !m.text.is_empty() {
            m.text.to_string()
        } else if !m.file_name.is_empty() {
            format!("[{}]", m.file_name)
        } else if m.has_image {
            "[picture]".to_string()
        } else {
            String::new()
        };
        let head = r.head.iter().map(|t| t.trim()).filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" — ");
        if !head.is_empty() {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&head);
            out.push('\n');
        }
        if !body.is_empty() {
            out.push_str(&body);
            out.push('\n');
        }
    }
    let n = b - a + 1;
    match features::clipboard(|c| c.set_text(out.trim_end().to_string())) {
        Ok(()) => features::toast(ui, &if n == 1 { "Copied".to_string() } else { format!("Copied {n} messages") }),
        Err(e) => features::toast(ui, &format!("Couldn't copy: {e}")),
    }
    true
}

/// A finger on the screen, a computer's or a phone's (the vendored Slint core tells): counted
/// as the mouse's buttons are. Held down in one place and lifted there it is the right one, held
/// and moved the left one that drags. Whether it is a hold.
fn touched(ui: &AppWindow, t: i_slint_core::window::Touched, x: f32, y: f32) -> bool {
    use i_slint_core::window::Touched;
    away::seen();
    let s = st(ui);
    if !s.get_touch() {
        s.set_touch(true);
    }
    match t {
        Touched::Down => {
            s.set_held_drag(false);
            note_press(ui, x, y);
            left_press_after(ui.as_weak());
            count_after(ui.as_weak(), |s| s.set_copy_bar(s.get_text_kept() || s.get_cross_sel()));
        }
        // (the microphone held down records until it's let go)
        Touched::Held if s.get_rec_hold() => return false,
        Touched::Held => {
            #[cfg(target_os = "android")]
            android::buzz();
            s.set_bar_msg(-1);
            count_after(ui.as_weak(), |s| s.set_holds(s.get_holds().wrapping_add(1)));
        }
        Touched::Field => {
            #[cfg(target_os = "android")]
            android::buzz();
        }
        Touched::Drag => {
            s.set_held_drag(true);
            drag_pressed(ui);
        }
        Touched::Menu => right_press_after(ui.as_weak()),
        // sideways: a phone's pages go along (AppState.slide-x), and one of them stays
        Touched::Slide => {
            if !s.get_sliding() {
                if !s.get_can_slide() {
                    return false;
                }
                // (from here on: it has gone some pixels already, they'd be a jump)
                SLIDE.set(Slide { from: x, last: x, at: Instant::now(), speed: 0.0 });
                s.set_slide_x(0.0);
                s.set_sliding(true);
                return true;
            }
            let mut f = SLIDE.get();
            f.moves(x, Instant::now());
            SLIDE.set(f);
            s.set_slide_x(x - f.from);
        }
        Touched::Slid(lifted) => {
            let mut f = SLIDE.get();
            f.moves(x, Instant::now());
            s.invoke_slide_end(if lifted { f.goes(ui.window().size().width as f32 / ui.window().scale_factor().max(0.1)) } else { 0 });
        }
        // (on a handle of the selection: it stays)
        Touched::Tap { .. } if s.get_sel_grabbed() => {}
        Touched::Tap { text } => {
            drag_pressed(ui);
            count_after(ui.as_weak(), move |s| {
                s.set_tap_text(text);
                s.set_taps(s.get_taps().wrapping_add(1));
            });
        }
        Touched::Up => {
            left_release_after(ui.as_weak(), y * ui.window().scale_factor());
            count_after(ui.as_weak(), |s| {
                s.set_held_drag(false);
                // what a finger selected is copied with a button, there's no Ctrl+C
                s.set_copy_bar(s.get_text_kept() || s.get_cross_sel());
            });
        }
    }
    true
}

/// A finger that slides a phone's pages: where it began, where and when it was last, how fast it
/// went there (px/ms).
#[derive(Clone, Copy)]
struct Slide {
    from: f32,
    last: f32,
    at: Instant,
    speed: f32,
}

thread_local! {
    static SLIDE: std::cell::Cell<Slide> = std::cell::Cell::new(Slide { from: 0.0, last: 0.0, at: Instant::now(), speed: 0.0 });
}

impl Slide {
    fn moves(&mut self, x: f32, now: Instant) {
        let ms = now.duration_since(self.at).as_secs_f32() * 1000.0;
        // (it rested where it was: what it did before doesn't count)
        let old = if ms > 80.0 { 0.0 } else { self.speed };
        if ms >= 1.0 {
            self.speed = old * 0.4 + (x - self.last) / ms * 0.6;
            (self.last, self.at) = (x, now);
        }
    }

    /// Which page it leads to on a window so wide: the next (1), the one before (-1), or none (0).
    /// A flick does wherever it ends, a slow one from a third of the page on.
    fn goes(&self, width: f32) -> i32 {
        let by = self.last - self.from;
        let flick = self.speed.abs() > 0.35 && self.speed * by > 0.0;
        let back = self.speed.abs() > 0.35 && self.speed * by < 0.0;
        if back || !flick && by.abs() < width / 3.0 {
            0
        } else if by < 0.0 {
            1
        } else {
            -1
        }
    }
}

/// Does `f` once Slint has handled what is going on.
fn count_after(weak: slint::Weak<AppWindow>, f: impl FnOnce(AppState) + 'static) {
    Timer::single_shot(Duration::ZERO, move || {
        if let Some(ui) = weak.upgrade() {
            f(st(&ui));
        }
    });
}

/// Copies the text selected in the chat, of one message or across several; then it is let go of.
fn copy_selected(app: &App, ui: &AppWindow) {
    if !copy_messages(app, ui) {
        let window = i_slint_core::window::WindowInner::from_pub(ui.window());
        let focus = window.focus_item.borrow().upgrade();
        if let Some(i) = focus
            && let Some(t) = i.downcast::<i_slint_core::items::StyledTextItem>()
        {
            t.as_pin_ref().copy(&window.window_adapter(), &i);
            t.as_pin_ref().clear_selection();
            features::toast(ui, "Copied");
        }
    }
    let_go_messages(ui);
    st(ui).set_copy_bar(false);
}

fn note_press(ui: &AppWindow, x: f32, y: f32) {
    let s = st(ui);
    s.set_press_x(x);
    s.set_press_y(y);
    s.set_field_seen(s.get_field_tick());
    s.set_press_tick(s.get_pane_tick());
    s.set_by_pointer(true);
}

/// A left press: counted in AppState.left-press once Slint has handled it. A message's text
/// takes the press to select, so its row is picked from there.
fn left_press_after(weak: slint::Weak<AppWindow>) {
    Timer::single_shot(Duration::ZERO, move || {
        if let Some(ui) = weak.upgrade() {
            let s = st(&ui);
            s.set_left_press(s.get_left_press().wrapping_add(1));
        }
    });
}

/// A left release: counted in AppState.left-release once Slint has handled it, so a click
/// that sent the keyboard somewhere (a server opened: its message box) has done so before
/// the island pressed in is selected (AppState.island-press). Not at the press: the island
/// would light until the release, and then the one the click went to. A press that selected
/// text (a message's) leaves the keyboard in it, or the selection would end at once.
fn left_release_after(weak: slint::Weak<AppWindow>, y: f32) {
    Timer::single_shot(Duration::ZERO, move || {
        if let Some(ui) = weak.upgrade() {
            let s = st(&ui);
            let focus = i_slint_core::window::WindowInner::from_pub(ui.window()).focus_item.borrow().upgrade();
            let selected = focus
                .and_then(|f| f.downcast::<i_slint_core::items::StyledTextItem>())
                .is_some_and(|t| t.as_pin_ref().has_selection());
            s.set_text_kept(selected);
            s.set_cross_sel(i_slint_core::items::cross_selection::active());
            s.set_left_release(s.get_left_release().wrapping_add(1));
            if s.get_rec_hold() {
                let up = s.get_press_y() - y / ui.window().scale_factor().max(0.1);
                with_app(|app, ui| voicemsg::let_go(app, ui, up));
            }
        }
    });
}

/// A right press: counted in AppState.right-press once Slint has handled it, so what is under
/// the pointer and opened a menu of its own has done so (a message then leaves it be).
fn right_press_after(weak: slint::Weak<AppWindow>) {
    Timer::single_shot(Duration::ZERO, move || {
        if let Some(ui) = weak.upgrade() {
            let s = st(&ui);
            s.set_right_press(s.get_right_press().wrapping_add(1));
        }
    });
}

/// A ZEUX_MEMSTEPS input step: `click:x,y` `rclick:x,y` `move:x,y` (logical px), `wheel:dy`, `type:text`,
/// `tap:x,y` `hold:x,y` `lift:x,y` `swipe:x,y,dx,dy` (a finger's), `key:enter|shift-enter|esc|back|tab|backspace|up|down|left|right`, `ctrl:1` `ctrl:0` (held), `snap:file.png`, `active` (as if the window
/// had the focus), `blur` (nothing has the keyboard).
fn test_input(ui: &AppWindow, k: &str, v: &str) {
    use slint::platform::{Key, PointerEventButton, WindowEvent};
    let w = ui.window();
    let at = || {
        let (x, y) = v.split_once(',').unwrap_or(("0", "0"));
        slint::LogicalPosition::new(x.trim().parse().unwrap_or(0.0), y.trim().parse().unwrap_or(0.0))
    };
    let key = |text: slint::SharedString| {
        // (as the window's own keys do)
        keyboard_back(ui);
        w.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        w.dispatch_event(WindowEvent::KeyReleased { text });
    };
    match k {
        // nothing has the keyboard (as after another window had it)
        "blur" => {
            i_slint_core::window::WindowInner::from_pub(w).focus_item.replace(Default::default());
        }
        "active" => {
            w.dispatch_event(WindowEvent::WindowActiveChanged(true));
            ui.global::<CaretFx>().set_window_active(true);
        }
        "move" => {
            w.dispatch_event(WindowEvent::PointerMoved { position: at() });
            autoscroll::moved(at().x, at().y);
        }
        // the middle button: pressed, and let go of
        "middle" => {
            w.dispatch_event(WindowEvent::PointerMoved { position: at() });
            eprintln!("middle taken: {}", autoscroll::pressed(ui, at().x, at().y));
        }
        "middleup" => _ = autoscroll::released(ui),
        // a press and a release on their own (a drag: down, moves, up)
        "down" => {
            let position = at();
            w.dispatch_event(WindowEvent::PointerMoved { position });
            note_press(ui, position.x, position.y);
            drag_pressed(ui);
            left_press_after(ui.as_weak());
            w.dispatch_event(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
        }
        "up" => {
            let position = at();
            w.dispatch_event(WindowEvent::PointerMoved { position });
            w.dispatch_event(WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
            left_release_after(ui.as_weak(), position.y * w.scale_factor());
        }
        "click" | "rclick" => {
            let position = at();
            let button = if k == "rclick" { PointerEventButton::Right } else { PointerEventButton::Left };
            w.dispatch_event(WindowEvent::PointerMoved { position });
            if k == "rclick" {
                // (as the window's own right press does)
                right_press_after(ui.as_weak());
            } else {
                note_press(ui, position.x, position.y);
                drag_pressed(ui);
                left_press_after(ui.as_weak());
            }
            w.dispatch_event(WindowEvent::PointerPressed { position, button });
            w.dispatch_event(WindowEvent::PointerReleased { position, button });
            if k == "click" {
                left_release_after(ui.as_weak(), position.y * w.scale_factor());
            }
        }
        // a finger: `tap:x,y`, `hold:x,y` (down, for a long press; `lift:x,y` ends it), and
        // `swipe:x,y,dx,dy` over a tenth of a second
        "tap" | "hold" | "drag" | "lift" | "swipe" | "pinch" => {
            use i_slint_core::{input::TouchPhase, platform::InternalEvent};
            let finger = |id, phase, x: f32, y: f32| {
                let position = i_slint_core::lengths::LogicalPoint::new(x, y);
                w.dispatch_event(WindowEvent::internal(InternalEvent::Touch { id, position, phase, event_time: None, history: Default::default() }));
            };
            let touch = |phase, x, y| finger(0, phase, x, y);
            let n: Vec<f32> = v.split(',').filter_map(|n| n.trim().parse().ok()).collect();
            let &[x, y, ref by @ ..] = &n[..] else { return };
            match (k, by) {
                ("lift", _) => touch(TouchPhase::Ended, x, y),
                // (with a number: so many, one right after another)
                ("tap", _) => {
                    for _ in 0..by.first().map_or(1, |n| *n as usize) {
                        touch(TouchPhase::Started, x, y);
                        touch(TouchPhase::Ended, x, y);
                    }
                }
                // two fingers side by side round (x, y), from so far apart to so far, the place
                // between them going by (dx, dy)
                ("pinch", [from, to, dx, dy]) => {
                    let both = |phase, at: f32| {
                        let (x, y, half) = (x + dx * at, y + dy * at, (from + (to - from) * at) / 2.0);
                        finger(0, phase, x - half, y);
                        finger(1, phase, x + half, y);
                    };
                    both(TouchPhase::Started, 0.0);
                    for i in 1..=20 {
                        std::thread::sleep(Duration::from_millis(5));
                        both(TouchPhase::Moved, i as f32 / 20.0);
                    }
                    both(TouchPhase::Ended, 1.0);
                }
                // (of a finger that is down already)
                ("drag", [dx, dy]) => {
                    for i in 1..=10 {
                        std::thread::sleep(Duration::from_millis(10));
                        touch(TouchPhase::Moved, x + dx * i as f32 / 10.0, y + dy * i as f32 / 10.0);
                    }
                }
                ("swipe", [dx, dy]) => {
                    touch(TouchPhase::Started, x, y);
                    for i in 1..=10 {
                        std::thread::sleep(Duration::from_millis(10));
                        touch(TouchPhase::Moved, x + dx * i as f32 / 10.0, y + dy * i as f32 / 10.0);
                    }
                    touch(TouchPhase::Ended, x + dx, y + dy);
                }
                _ => touch(TouchPhase::Started, x, y),
            }
        }
        // Ctrl is held from now on (`ctrl:1`), or let go of
        "ctrl" => {
            let text = Key::Control.into();
            w.dispatch_event(if v == "1" { WindowEvent::KeyPressed { text } } else { WindowEvent::KeyReleased { text } });
        }
        // `wheel:dy` in the middle of the window, `wheel:dy@x,y` at a place
        "wheel" => {
            let (dy, place) = v.split_once('@').unwrap_or((v, ""));
            let position = if place.is_empty() {
                slint::LogicalPosition::new(w.size().width as f32 / 2.0 / w.scale_factor(), w.size().height as f32 / 2.0 / w.scale_factor())
            } else {
                let (x, y) = place.split_once(',').unwrap_or(("0", "0"));
                slint::LogicalPosition::new(x.trim().parse().unwrap_or(0.0), y.trim().parse().unwrap_or(0.0))
            };
            w.dispatch_event(WindowEvent::PointerScrolled { position, delta_x: 0.0, delta_y: dy.trim().parse().unwrap_or(0.0) });
        }
        // `attach:path`: a file for the next message, as the +'s dialog gives
        "attach" => with_app(|app, ui| backend::attach_files(app, ui, vec![v.to_string()])),
        "type" => {
            for c in v.chars() {
                key(c.to_string().into());
            }
        }
        "key" => {
            let k = match v {
                "enter" => Key::Return,
                "esc" => Key::Escape,
                "back" => Key::Back,
                "tab" => Key::Tab,
                "backspace" => Key::Backspace,
                "up" => Key::UpArrow,
                "down" => Key::DownArrow,
                "left" => Key::LeftArrow,
                "right" => Key::RightArrow,
                "pgup" => Key::PageUp,
                "pgdn" => Key::PageDown,
                "f1" => Key::F1,
                "f11" => Key::F11,
                "ctrl-enter" => {
                    w.dispatch_event(WindowEvent::KeyPressed { text: Key::Control.into() });
                    key(Key::Return.into());
                    w.dispatch_event(WindowEvent::KeyReleased { text: Key::Control.into() });
                    return;
                }
                "shift-enter" => {
                    w.dispatch_event(WindowEvent::KeyPressed { text: Key::Shift.into() });
                    key(Key::Return.into());
                    w.dispatch_event(WindowEvent::KeyReleased { text: Key::Shift.into() });
                    return;
                }
                // Ctrl+Tab / Ctrl+Shift+Tab: the key itself, not the word
                "ctrl-tab" | "ctrl-shift-tab" => {
                    let held: Vec<Key> = if v.contains("shift") { vec![Key::Control, Key::Shift] } else { vec![Key::Control] };
                    held.iter().for_each(|&k| w.dispatch_event(WindowEvent::KeyPressed { text: k.into() }));
                    key(Key::Tab.into());
                    held.iter().rev().for_each(|&k| w.dispatch_event(WindowEvent::KeyReleased { text: k.into() }));
                    return;
                }
                // ctrl-shift-p: with Shift held too
                c if c.starts_with("ctrl-shift-") => {
                    let held = [Key::Control, Key::Shift];
                    held.iter().for_each(|&k| w.dispatch_event(WindowEvent::KeyPressed { text: k.into() }));
                    key(c[11..].to_uppercase().into());
                    held.iter().rev().for_each(|&k| w.dispatch_event(WindowEvent::KeyReleased { text: k.into() }));
                    return;
                }
                // ctrl-h: a letter with Control held
                c if c.starts_with("ctrl-") => {
                    w.dispatch_event(WindowEvent::KeyPressed { text: Key::Control.into() });
                    key(c[5..].into());
                    w.dispatch_event(WindowEvent::KeyReleased { text: Key::Control.into() });
                    return;
                }
                // alt-up / alt-down, with Shift: alt-shift-up / alt-shift-down
                c if c.starts_with("alt-") => {
                    let shift = c.contains("shift-");
                    let held: Vec<Key> = if shift { vec![Key::Alt, Key::Shift] } else { vec![Key::Alt] };
                    held.iter().for_each(|&k| w.dispatch_event(WindowEvent::KeyPressed { text: k.into() }));
                    key(if c.ends_with("up") { Key::UpArrow } else { Key::DownArrow }.into());
                    held.iter().rev().for_each(|&k| w.dispatch_event(WindowEvent::KeyReleased { text: k.into() }));
                    return;
                }
                // one character as typed (j, k, G)
                c if c.chars().count() == 1 => {
                    key(c.into());
                    return;
                }
                _ => return,
            };
            key(k.into());
        }
        "snap" => {
            // "overlay=path": the call overlay's window
            let (px, v) = match v.strip_prefix("overlay=") {
                Some(v) => (overlay::snapshot(), v),
                None => (w.take_snapshot().ok(), v),
            };
            let Some(px) = px else { return eprintln!("snap {v}: nothing to show") };
            let res = (|| -> Result<(), Box<dyn std::error::Error>> {
                let f = std::io::BufWriter::new(std::fs::File::create(v)?);
                let mut enc = png::Encoder::new(f, px.width(), px.height());
                enc.set_color(png::ColorType::Rgba);
                enc.set_depth(png::BitDepth::Eight);
                enc.write_header()?.write_image_data(px.as_bytes())?;
                Ok(())
            })();
            if let Err(e) = res {
                eprintln!("snap {v}: {e}");
            }
        }
        _ => {}
    }
}

/// Lists the system font families for the font picker. The names come from the font collection
/// Slint already has (only the system's list of names, no font file is read); it used to be a
/// second scan of its own that opened every font file. After the first frame, off the UI thread.
fn scan_system_fonts(weak: slint::Weak<AppWindow>) {
    let mut collection = slint::fontique_012::shared_collection();
    std::thread::spawn(move || {
        let ours = fonts::downloaded();
        ours.iter().for_each(|f| {
            fonts::load(f);
        });
        let mut fams: Vec<String> = collection.family_names().map(String::from).chain(ours).collect();
        fams.sort_by_key(|a| a.to_lowercase());
        fams.dedup();
        // the bundled font first (it isn't installed, so the system doesn't list it)
        if let Some(f) = fonts::family() {
            fams.retain(|x| x != f);
            fams.insert(0, f.to_string());
        }
        let _ = weak.upgrade_in_event_loop(move |ui| {
            let s = st(&ui);
            s.set_font_count(fams.len() as i32);
            s.set_fonts_filtered(model(fams.iter().map(SharedString::from).collect()));
            with_app(|app, ui| {
                app.fonts = fams;
                // a font in the list may not be installed here: now we know
                features::apply_font_chain(app, ui);
                features::font_hits(app, ui);
            });
        });
    });
}

thread_local! {
    static TRACE: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}
fn trace(ms: f64, what: &str) {
    TRACE.with_borrow_mut(|t| t.push(format!("{ms:8.1}  {what}")));
}

/// Puts the user's themes in the list. If the theme in use is one of them (picked last time, or
/// just edited in its file), it is applied again from the file.
fn add_user_themes(ui: &AppWindow, user: Vec<theme::ThemeSpec>) {
    with_app(|app, _| {
        let builtin = theme::builtin().len();
        let active = st(ui).get_active_preset();
        let startup = app.x.startup_theme.take();
        let active_name = if active >= builtin as i32 {
            app.themes.get(active as usize).and_then(|t| t.name.clone())
        } else {
            // first load: the saved theme, if it isn't a built-in one
            startup.filter(|n| !app.themes[..builtin].iter().any(|t| t.name.as_ref() == Some(n)))
        };
        let first = active < builtin as i32 && active_name.is_some();
        let old = active_name.as_ref().and_then(|n| app.themes.iter().find(|t| t.name.as_ref() == Some(n)).cloned());
        app.themes.truncate(builtin);
        app.themes.extend(user);
        st(ui).set_presets(model(app.themes.iter().map(theme::preview).collect()));
        let Some(name) = active_name else { return };
        match app.themes.iter().position(|t| t.name.as_ref() == Some(&name)) {
            Some(i) if i >= builtin => {
                let spec = app.themes[i].clone();
                st(ui).set_active_preset(i as i32);
                if first || old.as_ref().map(|o| format!("{o:?}")) != Some(format!("{spec:?}")) {
                    features::apply_theme_keeping_overrides(app, ui, &spec);
                }
            }
            // its file is gone: keep the look, nothing is selected
            _ if active >= builtin as i32 => st(ui).set_active_preset(-1),
            _ => {}
        }
    });
}

fn apply_start_view(view: &str) {
    for part in view.split(',') {
        with_app(|app, ui| {
            let s = st(ui);
            match part.trim() {
                "home" => select_workspace(app, ui, 0),
                "matrix" => select_workspace(app, ui, 1),
                "mumble" => {
                    select_workspace(app, ui, 2);
                    join_voice(app, ui, 0);
                }
                "discord" => select_workspace(app, ui, 3),
                "voice" => {
                    select_workspace(app, ui, 3);
                    join_voice(app, ui, 8);
                }
                "vim" => {
                    s.set_vim_enabled(true);
                    s.set_focus_composer(s.get_focus_composer() + 1);
                }
                "settings" => open_settings(ui, 1),
                "accounts" => open_settings(ui, 0),
                "voicesettings" => open_settings(ui, 2),
                "plugins" => open_settings(ui, 5),
                "about" => open_settings(ui, 6),
                "keybinds" => open_settings(ui, 4),
                "cursor" => open_settings(ui, 7),
                "share" => {
                    open_settings(ui, 8);
                    let p = features::share_preview(app, ui);
                    s.set_share_code(p.into());
                }
                "stream" => {
                    s.set_viewing_stream(true);
                    s.set_stream_user("vuk".into());
                    s.set_stream_initials("V".into());
                    s.set_stream_color(c(0xef4444));
                    s.set_stream_title("Raid · Lounge · Game Night".into());
                }
                "picker" => s.set_show_stream_picker(true),
                "emoji" => s.set_show_emoji(true),
                "gif" => s.set_show_gif(true),
                "switcher" => {
                    s.set_show_switcher(true);
                    switcher_query(app, ui, "");
                }
                "add" => {
                    s.set_add_account_protocol("matrix".into());
                    s.set_show_add_account(true);
                }
                "profile" => s.set_show_profile_menu(true),
                "work" => {
                    app.p = 1;
                    apply_profile(app, ui);
                }
                "light" => {
                    let i = app.themes.iter().position(|t| t.name.as_deref() == Some("Nordic Mist")).unwrap_or(0);
                    let spec = app.themes[i].clone();
                    theme::apply(ui, &spec);
                    s.set_active_preset(i as i32);
                    material::apply(ui.window(), ui.global::<Theme>().get_translucent(), false);
                }
                // server=N, channel=N: the server and channel at those places in the open
                // workspace (for screenshots of a chat)
                p if p.starts_with("server=") => {
                    if let Ok(i) = p[7..].parse() {
                        select_server(app, ui, i);
                    }
                }
                p if p.starts_with("channel=") => {
                    if let Ok(i) = p[8..].parse() {
                        select_channel(app, ui, i);
                    }
                }
                "opaque" => {
                    ui.global::<Theme>().set_translucent(false);
                    material::apply(ui.window(), false, true);
                }
                _ => {}
            }
        });
    }
}

// ------------------------------------------------------------------ callbacks
fn wire_callbacks(win: &AppWindow) {
    let s = st(win);

    s.on_select_profile(|i| with_app(|app, ui| select_profile(app, ui, i.max(0) as usize)));
    s.on_step_profile(|by| {
        with_app(|app, ui| {
            let s = st(ui);
            let n = s.get_profiles().row_count();
            if n < 2 {
                s.set_show_profile_menu(true);
                return;
            }
            select_profile(app, ui, (s.get_active_profile().max(0) + by).rem_euclid(n as i32) as usize);
            s.set_toast(app.prof().profile.name.clone());
            s.set_toast_tick(s.get_toast_tick() + 1);
        })
    });
    s.on_new_profile(|| with_app(|_, ui| backend::new_profile(ui)));
    s.on_own_rail_set(|on| with_app(|app, ui| backend::own_order(app, ui, on)));
    s.on_own_status_set(|on| status::own_set(&ui(), on));
    s.on_unhide_server(|i| with_app(|app, ui| backend::unhide_server(app, ui, i.max(0) as usize)));
    s.on_rename_profile(|i| with_app(|_, ui| backend::rename_profile(ui, i.max(0) as usize)));
    s.on_delete_profile(|i| with_app(|_, ui| backend::delete_profile(ui, i.max(0) as usize)));
    s.on_account_here(|i, on| with_app(|app, ui| {
        if let Some(a) = backend::account_at(app, i) {
            backend::account_here(app, ui, &a, on);
        }
    }));
    s.on_move_account(|from, to| with_app(|app, ui| backend::move_account(app, ui, from, to)));
    s.on_select_workspace(|i| with_app(|app, ui| select_workspace(app, ui, i as usize)));
    s.on_rail_server(|n| with_app(|app, _| app.x.rail.iter().enumerate().filter(|r| r.1 .0 != features::FOLDER).nth(n.max(0) as usize).map_or(-1, |r| r.0 as i32)));
    s.on_rail_drop(|from, at| with_app(|app, ui| features::rail_drop(app, ui, from.max(0) as usize, at)));
    s.on_prompt_done(|text| with_app(|app, ui| features::prompt_done(app, ui, &text)));
    // the rail lists servers of every protocol: open the one clicked, wherever it lives
    s.on_select_server(|i| {
        with_app(|app, ui| {
            let Some(&(ws, sv)) = app.x.rail.get(i as usize) else { return };
            // a folder opens or closes
            if ws == features::FOLDER {
                features::rail_edit(app, ui, i as usize, "toggle");
                return;
            }
            if app.ws != ws {
                app.ws = ws;
                let s = st(ui);
                s.set_active_workspace(ws as i32);
                s.set_active_kind(app.prof().workspaces[ws].kind.into());
            }
            select_server(app, ui, sv);
            // opening a Mumble server that isn't connected connects it
            backend::open_offline_server(app, ui);
        })
    });
    s.on_select_channel(|vi| {
        with_app(|app, ui| {
            if let Some(&real) = app.visible.get(vi as usize) {
                select_channel(app, ui, real);
            }
        })
    });
    // the title bar's notification: a click opens its chat; gone, the next one
    s.on_notice_open(notify::island_open);
    s.on_notice_away(|| notify::away(&ui()));
    s.on_notice_dismiss(|i| notify::island_dismiss(&ui(), i));
    s.on_notice_hover(|on| notify::hover(&ui(), on));
    s.on_notice_react(|i, j, key| {
        with_app(|app, ui| {
            if let Some(p) = notify::line_at(i, j) {
                notice_react(app, ui, &p, &key);
            }
        })
    });
    s.on_notice_menu(|i, j, x, y| {
        with_app(|app, ui| {
            let Some(p) = notify::line_at(i, j) else { return };
            notify::pick(Some(p));
            menus::open(app, ui, "notice", 0, x, y);
        })
    });
    s.on_room_drop(|from, to, after| {
        with_app(|app, ui| {
            let at = |vi: i32| app.visible.get(vi.max(0) as usize).copied();
            if let (Some(from), Some(to)) = (at(from), at(to)) {
                backend::move_room(app, ui, from, to, after);
            }
        })
    });
    s.on_toggle_category(|vi| {
        with_app(|app, ui| {
            let Some(&real) = app.visible.get(vi as usize) else { return };
            let (p, ws, sv) = (app.p, app.ws, app.server);
            let ch = &mut app.profiles[p].workspaces[ws].servers[sv].channels[real];
            ch.collapsed = !ch.collapsed;
            refresh_channels(app, ui);
        })
    });
    s.on_open_dm(|i| {
        with_app(|app, ui| {
            if let Some(&d) = app.x.dm_rows.get(i as usize) {
                open_dm(app, ui, d);
            }
        })
    });
    s.on_open_favorite(|i| {
        with_app(|app, ui| {
            if let Some((_, t)) = app.prof().favorites.get(i as usize).cloned() {
                open_target(app, ui, t);
            }
        })
    });
    s.on_open_inbox(|i| {
        with_app(|app, ui| {
            let Some((item, t)) = app.prof().inbox.get(i as usize).cloned() else { return };
            app.prof_mut().inbox[i as usize].0.unread = false;
            features::refresh_home(app, ui);
            refresh_workspaces(app, ui);
            open_target(app, ui, t);
            if item.kind == "stream" {
                if let Target::Channel { channel, .. } = t {
                    join_voice(app, ui, channel);
                }
                watch_stream(ui, &item.title);
            }
        })
    });
    s.on_join_live(|i| {
        with_app(|app, ui| {
            let Some((l, t)) = app.prof().live.get(i as usize).cloned() else { return };
            open_target(app, ui, t);
            // a voice channel: in; a room with a call: it's open (calls aren't supported yet)
            if let (Target::Channel { channel, .. }, true) = (t, l.joinable) {
                join_voice(app, ui, channel);
            }
        })
    });
    s.on_go_home_overview(|| {
        with_app(|app, ui| {
            app.dm = None;
            st(ui).set_home_page("overview".into());
            player::left_chat(ui);
        })
    });

    s.on_send_message(|text| {
        // (what's in the box stays there)
        if !with_app(|app, ui| backend::takes_messages(app, ui)) {
            return;
        }
        let text = text.trim().to_string();
        // an edit: saved if its text changed (emptied: it stays as it was)
        let edited = with_app(|app, ui| {
            let Some((id, _)) = app.editing.clone() else { return false };
            if !text.is_empty() {
                backend::edit(app, &id, &text);
            }
            end_edit(app, ui);
            true
        });
        if edited {
            return;
        }
        if text.is_empty() && !with_app(|app, _| backend::has_pending(app)) {
            return;
        }
        if with_app(|app, ui| substitute(app, ui, &text) || react_last(app, ui, &text)) {
            return;
        }
        let text = match with_app(|app, ui| commands::run(app, ui, &text)) {
            commands::Ran::No => text,
            commands::Ran::Say(t) => t,
            commands::Ran::Kept => return,
            commands::Ran::Done => return with_app(|_, ui| st(ui).set_draft("".into())),
        };
        // "/date 5.2.2024": the chat goes to that day
        if let Some(day) = backend::command_rest(&text, "/date").filter(|_| with_app(|app, _| backend::has_days(app))) {
            with_app(|app, ui| {
                st(ui).set_draft("".into());
                if day.is_empty() { backend::ask_day(app, ui) } else { backend::go_to_day(app, ui, day) }
            });
            return;
        }
        // "/poll Where? | Home | Kafana": the poll dialog, filled in with that
        if let Some(rest) = backend::poll_command(&text).filter(|_| with_app(|app, _| backend::takes_polls(app))) {
            with_app(|app, ui| {
                st(ui).set_draft("".into());
                backend::open_new_poll(app, ui, rest);
            });
            return;
        }
        with_app(|app, ui| {
            let s = st(ui);
            typefx::quiet();
            if backend::send_message(app, ui, &text) {
                app.reply = None;
                s.set_draft("".into());
                s.set_reply_to("".into());
                return;
            }
            let now = chrono_like_now();
            let mut m = mock::msg(mock::ME, &now, &text);
            // the banner's × clears only reply-to
            if let Some((a, t)) = app.reply.take().filter(|_| !s.get_reply_to().is_empty()) {
                m = mock::with_reply(m, &a, &t);
            }
            push_message(app, ui, m);
            s.set_draft("".into());
            s.set_reply_to("".into());
        })
    });
    s.on_text_typed(|text, caret, tried| typefx::changed(&ui(), &text, caret, tried));
    s.on_rec_start(|| with_app(voicemsg::start));
    s.on_rec_stop(|| voicemsg::stop(&ui()));
    s.on_rec_discard(|| voicemsg::discard(&ui()));
    s.on_rec_play(|| voicemsg::play(&ui()));
    s.on_rec_seek(|f| voicemsg::seek(&ui(), f));
    s.on_rec_send(|| with_app(voicemsg::send));
    s.on_gif_search(|query, now| gifs::search(&ui(), &query, now));
    s.on_gif_closed(|| if !DEMO { gifs::forget(&ui()) });
    s.on_send_gif(|i| {
        with_app(|app, ui| {
            if !DEMO {
                return gifs::send(app, ui, i as usize);
            }
            let Some(g) = app.gifs.get(i as usize).cloned() else { return };
            let key = format!("gif:{i}");
            if !app.images.contains_key(&key) {
                let to = |c: Color| ((c.red() as u32) << 16) | ((c.green() as u32) << 8) | c.blue() as u32;
                let buf = images::mesh(320, 200, to(g.c1), to(g.c2), to(g.c3), i as f32);
                app.images.insert(key.clone(), Image::from_rgba8(buf));
            }
            let mut m = mock::with_image(mock::msg(mock::ME, &chrono_like_now(), ""), &key, 300.0, 188.0, 0, 0);
            m.placeholder_1 = g.c1;
            m.placeholder_2 = g.c2;
            m.is_gif = true;
            push_message(app, ui, m);
            st(ui).set_show_gif(false);
        })
    });
    s.on_toggle_reaction(|mi, ri| {
        with_app(|app, ui| {
            let Some(mut m) = app.messages.row_data(mi as usize) else { return };
            if let Some(r) = m.reactions.row_data(ri as usize).filter(|r| !r.mine) {
                reacted(app, ui, &r.emoji);
            }
            if backend::is_real(app) {
                if let Some(r) = m.reactions.row_data(ri as usize) {
                    backend::react(app, mi as usize, &r.emoji);
                }
                return;
            }
            let mut rs: Vec<Reaction> = m.reactions.iter().collect();
            if let Some(r) = rs.get_mut(ri as usize) {
                r.mine = !r.mine;
                r.count += if r.mine { 1 } else { -1 };
            }
            rs.retain(|r| r.count > 0);
            m.reactions = model(rs);
            store_message(app, mi as usize, m);
        })
    });
    s.on_quick_react(|mi, emoji| {
        with_app(|app, ui| {
            if mi == NOTICE_REACT {
                if let Some(p) = notify::picked() {
                    notice_react(app, ui, &p, &emoji);
                }
                return;
            }
            // already yours: the toolbar and the picker take it back, like clicking its chip
            let mine = app.messages.row_data(mi as usize).is_some_and(|m| m.reactions.iter().any(|r| r.emoji == emoji && r.mine));
            if !mine {
                reacted(app, ui, &emoji);
            }
            if backend::react(app, mi as usize, &emoji) {
                return;
            }
            let Some(mut m) = app.messages.row_data(mi as usize) else { return };
            let mut rs: Vec<Reaction> = m.reactions.iter().collect();
            if let Some(r) = rs.iter_mut().find(|r| r.emoji == emoji) {
                if !r.mine {
                    r.mine = true;
                    r.count += 1;
                }
            } else {
                rs.push(Reaction { emoji, pic: "".into(), count: 1, mine: true, who: "".into() });
            }
            m.reactions = model(rs);
            store_message(app, mi as usize, m);
        })
    });
    s.on_reply(|mi| with_app(|app, ui| reply_to(app, ui, mi.max(0) as usize)));
    s.on_edit_message(|mi| with_app(|app, ui| start_edit(app, ui, mi.max(0) as usize)));
    s.on_open_pins(|x, y| with_app(|app, ui| backend::open_pins(app, ui, x, y)));
    s.on_open_threads(|x, y| with_app(|app, ui| threads::open_list(app, ui, x, y)));
    s.on_thread_pick(|i| with_app(|app, ui| threads::pick(app, ui, i.max(0) as usize)));
    s.on_open_thread(|i| with_app(|app, ui| threads::open(app, ui, i.max(0) as usize)));
    s.on_close_thread(|| with_app(threads::close));
    s.on_rail_dm_open(|i| {
        with_app(|app, ui| {
            if let Some(&d) = app.x.rail_dms.get(i.max(0) as usize) {
                open_dm(app, ui, d);
            }
        })
    });
    s.on_open_notify(|x, y| with_app(|app, ui| menus::open_notify(app, ui, x, y)));
    s.on_forward_search(|q| with_app(|_, ui| forward::search(ui, &q)));
    s.on_forward_toggle(|i| with_app(|_, ui| forward::toggle(ui, i.max(0) as usize)));
    s.on_forward_send(|note| with_app(|app, ui| forward::send(app, ui, &note)));
    s.on_room_set(|what, v| backend::with_picker(move || with_app(|_, ui| backend::room_set(ui, &what, &v))));
    s.on_room_permission(|what, level| with_app(|_, ui| backend::room_permission(ui, &what, level)));
    s.on_space_new_room(|| with_app(|app, ui| backend::open_new_room(app, ui, Some((app.ws, app.server)), false)));
    s.on_space_add_rooms(|| with_app(|app, ui| forward::open_rooms(app, ui, app.ws, app.server)));
    s.on_open_new_room(|space| with_app(|app, ui| backend::open_new_room(app, ui, None, space)));
    s.on_create_room(|name, topic, join, encrypted| with_app(|app, ui| backend::create_room(app, ui, &name, &topic, &join, encrypted)));
    s.on_room_role(|who, level| with_app(|_, ui| backend::room_role(ui, &who, level)));
    s.on_search_all(|x, y, more| with_app(|app, ui| backend::search_all(app, ui, x, y, more)));
    s.on_found_closed(|| with_app(|app, _| backend::found_closed(app)));
    s.on_back_to_latest(|| with_app(backend::back_to_latest));
    s.on_load_common(|| with_app(|app, ui| backend::load_common(app, ui)));
    s.on_open_common(|i| with_app(|app, ui| backend::open_common(app, ui, i.max(0) as usize)));
    s.on_ask_day(|| with_app(|app, ui| backend::ask_day(app, ui)));
    s.on_poll_vote(|mi, ai| with_app(|app, ui| backend::poll_vote(app, ui, mi.max(0) as usize, ai.max(0) as usize)));
    s.on_open_new_poll(|| with_app(|app, ui| backend::open_new_poll(app, ui, "")));
    s.on_poll_answer(|i, text| backend::poll_answer(&ui(), i.max(0) as usize, text));
    s.on_send_poll(|question, several, hidden| with_app(|app, ui| backend::send_poll(app, ui, &question, several, hidden)));
    s.on_poll_end(|mi| with_app(|app, ui| backend::poll_end(app, ui, mi.max(0) as usize)));
    s.on_load_newer(|| with_app(|app, _| backend::load_newer(app)));
    s.on_pin_jump(|i| with_app(|app, ui| backend::pin_jump(app, ui, i.max(0) as usize)));
    s.on_pin_remove(|i| with_app(|app, ui| backend::pin_remove(app, ui, i.max(0) as usize)));
    s.on_edit_step(|d| with_app(|app, ui| edit_step(app, ui, d)));
    s.on_chat_step(|d, unread| with_app(|app, ui| chat_step(app, ui, d, unread)));
    s.on_chat_hop(|back| with_app(|app, ui| hop::step(app, ui, back)));
    s.on_wrap_marks(|text, anchor, cursor, mark| {
        let (text, anchor, cursor) = marks::wrap(&text, anchor.max(0) as usize, cursor.max(0) as usize, &mark);
        Wrapped { text: text.into(), anchor: anchor as i32, cursor: cursor as i32, done: true }
    });
    s.on_paste_link(|text, anchor, cursor| {
        let clip = features::clipboard(|c| c.get_text()).unwrap_or_default();
        match marks::link_over(&text, anchor.max(0) as usize, cursor.max(0) as usize, &clip) {
            Some((text, caret)) => Wrapped { text: text.into(), anchor: caret as i32, cursor: caret as i32, done: true },
            None => Wrapped { text, anchor, cursor, done: false },
        }
    });
    s.on_cancel_edit(|| with_app(end_edit));

    s.on_join_voice(|vi| {
        with_app(|app, ui| {
            if let Some(&real) = app.visible.get(vi as usize) {
                join_voice(app, ui, real);
            }
        })
    });
    s.on_leave_voice(|| {
        with_app(|app, ui| {
            if backend::leave_voice(ui) {
                return calls::show(app, ui);
            }
            let voice = app.voice;
            remove_me_from_voice(app);
            let s = st(ui);
            s.set_in_voice(false);
            s.set_streaming(false);
            if let Some((p, ws, sv, _)) = voice {
                if (p, ws, sv) == (app.p, app.ws, app.server) {
                    refresh_channel_rows(app);
                }
            }
        })
    });
    s.on_call_here(|| with_app(|app, ui| backend::call_here(app, ui)));
    s.on_answer(|yes| with_app(|app, ui| backend::answer(app, ui, yes)));
    s.on_open_server_home(|| with_app(open_server_home));
    s.on_go_to_voice(|| with_app(go_to_voice));
    s.on_open_room_card(|i| {
        with_app(|app, ui| {
            let i = i.max(0) as usize;
            let voice = app.prof().workspaces.get(app.ws).and_then(|w| w.servers.get(app.server)).and_then(|sd| sd.channels.get(i)).is_some_and(|c| c.kind == "voice");
            if voice {
                join_voice(app, ui, i);
            } else {
                select_channel(app, ui, i);
            }
        })
    });
    s.on_join_room(|id, sure| with_app(|app, ui| backend::join_room(app, ui, &id, sure)));
    s.on_server_mark_read(|| with_app(|app, ui| menus::pick_on(app, ui, "this-server", 0, "read")));
    s.on_toggle_mute(|| with_app(menus::toggle_mute));
    s.on_toggle_deafen(|| with_app(menus::toggle_deafen));
    s.on_open_ctx_menu(|what, i, x, y| with_app(|app, ui| menus::open(app, ui, &what, i, x, y)));
    s.on_ctx_menu_pick(|id| with_app(|app, ui| menus::pick(app, ui, &id)));
    s.on_message_action(|mi, what| with_app(|app, ui| menus::message_action(app, ui, mi.max(0) as usize, &what)));
    s.on_message_key(|mi, key| with_app(|app, ui| menus::message_key(app, ui, mi.max(0) as usize, &key)));
    s.on_inbox_menu(|i, x, y| with_app(|app, ui| menus::open(app, ui, "inbox", i, x, y)));
    // an inbox row's message: as a notification's (its reactions, its menu)
    s.on_inbox_react(|i, j, key| {
        with_app(|app, ui| {
            if let Some(p) = backend::inbox_picked(app, i.max(0) as usize, usize::try_from(j).ok()) {
                notice_react(app, ui, &p, &key);
            }
        })
    });
    // (the row's menu: its message's when it has one)
    s.on_inbox_line_menu(|i, j, x, y| with_app(|app, ui| menus::open_inbox_line(app, ui, i, j, x, y)));
    // the first inbox row at `top` (ui/home.slint's ibox), the latest above it
    s.on_inbox_first(|rows, top, base, line, react| {
        let ys: Vec<f32> = rows.iter().enumerate().map(|(k, r)| k as f32 * base + r.lines as f32 * line + r.reacts as f32 * react).collect();
        ys.partition_point(|&y| y <= top).saturating_sub(1) as i32
    });
    s.on_inbox_on_screen(|on| with_app(|app, ui| features::inbox_shown(app, ui, on)));
    // (the window may open on Home's overview: nothing changes to say so)
    Timer::single_shot(Duration::ZERO, || {
        let ui = ui();
        let s = st(&ui);
        if s.get_active_kind() == "home" && s.get_home_page() == "overview" {
            s.invoke_inbox_on_screen(true);
        }
    });
    s.on_inbox_read(|i| {
        with_app(|app, ui| {
            let rows: Vec<usize> = if i >= 0 { vec![i as usize] } else { st(ui).get_inbox_rows().iter().map(|r| r.i.max(0) as usize).collect() };
            menus::inbox_read(app, ui, &rows);
        })
    });
    s.on_voice_settings_changed(|| with_app(backend::voice_settings_changed));
    s.on_voice_msg_changed(|| features::save_soon(&ui()));
    s.on_list_devices(|| with_app(|_, ui| backend::list_devices(ui)));
    s.on_start_stream(|src| {
        with_app(|app, ui| {
            let s = st(ui);
            s.set_show_stream_picker(false);
            if !DEMO {
                return if src < 0 { backend::share(ui, src == -2) } else { share::this(ui, src as usize) };
            }
            if !s.get_in_voice() {
                return;
            }
            s.set_streaming(true);
            update_me_in_voice(app, ui);
            let srcs = mock::stream_sources();
            let name = srcs.get(src as usize).map(|x| x.name.clone()).unwrap_or_default();
            s.set_stream_user(s.get_me_name());
            s.set_stream_initials(s.get_me_initials());
            s.set_stream_color(s.get_me_color());
            s.set_stream_title(format!("Your stream · {name}").into());
            s.set_stream_viewers(3);
            s.set_viewing_stream(true);
        })
    });
    s.on_stream_pick(|i| with_app(|_, ui| share::picked(ui, i)));
    s.on_stream_hear_all(|all| with_app(|_, ui| share::hear_all(ui, all)));
    s.on_stream_mark(|i, window, hear| with_app(|_, ui| share::mark(ui, i, window, hear)));
    s.on_stream_view(|i, see| with_app(|_, ui| share::view(ui, i, see)));
    s.on_stream_view_all(|| with_app(|_, ui| share::view_all(ui)));
    s.on_share_quality(|height, rate| with_app(|_, ui| share::quality_picked(ui, height, rate)));
    s.on_stop_stream(|| {
        with_app(|app, ui| {
            let s = st(ui);
            if !DEMO {
                return share::end();
            }
            s.set_streaming(false);
            if s.get_stream_user() == s.get_me_name() {
                s.set_viewing_stream(false);
            }
            update_me_in_voice(app, ui);
        })
    });
    s.on_watch_stream(|user, camera| with_app(|app, ui| if DEMO { watch_stream(ui, &user) } else { callview::watch(app, ui, &user, camera) }));
    s.on_stream_fullscreen(|on| with_app(|_, ui| callview::full(ui, on)));
    s.on_close_stream(|| with_app(|_, ui| if DEMO { st(ui).set_viewing_stream(false) } else { callview::close(ui) }));

    s.on_switcher_query(|q| with_app(|app, ui| switcher_query(app, ui, &q)));
    s.on_switcher_pick(|i| {
        with_app(|app, ui| {
            if let Some(t) = app.switcher.get(i as usize).copied() {
                st(ui).set_show_switcher(false);
                open_target(app, ui, t);
            }
        })
    });

    // themes
    s.on_apply_preset(|i| {
        with_app(|app, ui| {
            if let Some(spec) = app.themes.get(i as usize).cloned() {
                // picking a theme drops what was set over the last one
                app.x.overrides.clear();
                features::apply_theme_keeping_overrides(app, ui, &spec);
                st(ui).set_active_preset(i);
            }
        })
    });
    s.on_set_translucent(|on| {
        let ui = ui();
        let t = ui.global::<Theme>();
        t.set_translucent(on);
        material::apply(ui.window(), on, t.get_dark());
        // kept right away (the loading screen reads window.txt), not only on a clean close
        save_look(&ui);
        features::save_soon(&ui);
    });
    s.on_set_accent(|col| {
        with_app(|app, ui| {
            let t = ui.global::<Theme>();
            t.set_accent(col);
            t.set_accent_fg(theme::on_color(col));
            features::follow_accent(app, ui);
        })
    });
    s.on_set_font(|f| {
        with_app(|app, ui| {
            fontchain::add(&mut app.x.font_chain, &f);
            features::apply_font_chain(app, ui);
            features::save_soon(ui);
        })
    });
    s.on_drop_font(|name| with_app(|app, ui| features::drop_font(app, ui, &name)));
    s.on_get_font(|f| with_app(|app, ui| features::get_font(app, ui, &f)));
    // from before the font list: on puts the system font first, off takes it to the end
    s.on_set_font_system(|on| {
        with_app(|app, ui| {
            let c = &mut app.x.font_chain;
            if on {
                fontchain::add(c, fontchain::SYSTEM);
            } else if let Some(i) = c.iter().position(|f| f == fontchain::SYSTEM) {
                let f = c.remove(i);
                c.push(f);
            }
            features::apply_font_chain(app, ui);
            features::save_soon(ui);
        })
    });
    s.on_font_remove(|i| {
        with_app(|app, ui| {
            fontchain::remove(&mut app.x.font_chain, i.max(0) as usize);
            features::apply_font_chain(app, ui);
            features::save_soon(ui);
        })
    });
    s.on_font_shift(|i, d| {
        with_app(|app, ui| {
            fontchain::shift(&mut app.x.font_chain, i.max(0) as usize, d);
            features::apply_font_chain(app, ui);
            features::save_soon(ui);
        })
    });
    // the desktop font changed while we follow it
    sysfont::watch(|f| {
        let _ = slint::invoke_from_event_loop(move || {
            with_app(|_, ui| {
                if st(ui).get_font_system() {
                    ui.global::<Theme>().set_font_family(f.into());
                }
            })
        });
    });
    s.on_filter_fonts(|q| {
        with_app(|app, ui| {
            app.x.font_query = q.to_string();
            features::font_hits(app, ui);
        })
    });
    s.on_set_radius(|v| with_app(|_, ui| ui.global::<Theme>().set_radius(v.round().clamp(0.0, 200.0))));
    s.on_memory_text(|| memory_text().into());
    s.on_set_font_size(|v| {
        with_app(|_, ui| {
            ui.global::<Theme>().set_font_size(v.round().clamp(6.0, 48.0));
            features::save_soon(ui);
        })
    });
    s.on_reload_themes(|| {
        let user = theme::load_user_themes();
        add_user_themes(&ui(), user);
    });

    // plugins, accounts
    s.on_platform_power(|p, on| with_app(|app, ui| plugins::power(app, ui, &p, on)));
    s.on_platform_restart(|p| plugins::restart(&p));
    s.on_platform_log(|p| plugins::log(&ui(), &p));
    s.on_open_plugins_folder(|| plugins::open_folder(false));
    s.on_look_for_plugins(plugins::look);
    s.on_open_logs_folder(|| plugins::open_folder(true));
    s.on_toggle_plugin(|i| {
        with_app(|app, _| {
            if let Some(mut p) = app.plugins.row_data(i as usize) {
                p.enabled = !p.enabled;
                app.plugins.set_row_data(i as usize, p);
            }
        })
    });
    s.on_install_plugin(|i| {
        with_app(|app, _| {
            if let Some(mut p) = app.store.row_data(i as usize) {
                p.installed = true;
                app.store.set_row_data(i as usize, p.clone());
                p.enabled = true;
                app.plugins.push(p);
            }
        })
    });
    s.on_connect_account(|p, server, user, password, extra| backend::connect(&p, &server, &user, &password, &extra));
    s.on_login_protocol(|p| backend::login_protocol(&p));
    s.on_cancel_login(|| backend::cancel_login());
    s.on_pick_login_method(|p, i| backend::pick_login_method(&p, i.max(0) as usize));
    s.on_connect_platform(|p| backend::connect_platform(&p));
    s.on_look_for_logins(|| logins::look(&ui()));
    s.on_login_fill_ask(|p, server, user, whole| logins::ask(&ui(), &p, &server, &user, whole));
    s.on_login_fill_pick(|at| logins::pick(&ui(), at));
    s.on_add_mumble_server(|server, password| backend::add_mumble_server(&server, &password));
    s.on_server_link(|what| {
        with_app(|app, ui| {
            let (ws, sv) = (app.ws, app.server);
            backend::server_link(app, ui, ws, sv, &what);
        })
    });
    s.on_update_check(update::check);
    s.on_update_get(update::get);
    s.on_update_restart(|| update::restart(&ui()));
    s.on_sign_in_again(|id| with_app(|app, ui| backend::sign_in_again(app, ui, &id)));
    s.on_account_open(|i| with_app(|app, ui| backend::account_open(app, ui, &backend::account_at(app, i).unwrap_or_default())));
    s.on_account_power(|i, on| with_app(|app, ui| backend::account_power(app, ui, &backend::account_at(app, i).unwrap_or_default(), on)));
    s.on_account_action(|a, t| backend::with_picker(move || backend::account_action(&a, &t)));
    s.on_start_account(|| with_app(backend::start_account));
    s.on_verify_session(|| with_app(|app, ui| backend::verify_session(app, ui)));
    s.on_answer_invite(|i, yes| with_app(|app, ui| backend::answer_invite(app, ui, i as usize, yes)));
    s.on_pick_file(|save, name| backend::pick_file(save, &name).into());
    s.on_new_chat_from(|i| with_app(|app, ui| backend::new_chat_from(app, ui, i)));
    s.on_start_chat(|t| with_app(|app, ui| backend::start_chat(app, ui, &t)));
    s.on_attach(|| with_app(backend::attach));
    s.on_open_attach(|| with_app(backend::open_attach));
    s.on_remove_pending(|i| with_app(|app, ui| backend::remove_pending(app, ui, i.max(0) as usize)));
    s.on_paste_image(|| with_app(backend::paste_image));
    s.on_load_older(|| with_app(backend::load_older));
    s.on_more_members(|| with_app(backend::more_members));
    // the tools some options need (ffmpeg, cjxl, libmpv): looked for off the UI thread, so
    // the start doesn't wait for the PATH to be searched
    std::thread::spawn(|| {
        let ffmpeg = convert::has_tool("ffmpeg");
        let jxl = convert::has_tool("cjxl") || ffmpeg;
        let mpv = player::available();
        let _ = slint::invoke_from_event_loop(move || {
            let w = ui();
            let s = st(&w);
            s.set_has_ffmpeg(ffmpeg);
            s.set_has_jxl_tool(jxl);
            s.set_has_libmpv(mpv);
        });
    });
    s.on_open_pending(|i| with_app(|app, ui| backend::preview_pending(app, ui, i.max(0) as usize)));
    s.on_pending_option(|w, on| with_app(|app, ui| backend::pending_option(app, ui, &w, on)));
    s.on_play_pending(|| with_app(backend::play_pending));
    // a video or audio link plays in the player when that's on (and it can), else the browser
    // a link clicked (its embed's title too): the system's app for it, a video's as well; only
    // an embed's picture or play button plays it here
    // (with Shift held: in the browser's private window)
    s.on_link_app_icon(|path| linkapps::icon(&path));
    s.on_link_app_search(|q| linkapps::search(&ui(), &q));
    s.on_link_app_pick(|i| linkapps::picked(&ui(), i));
    s.on_link_rule_for(|site| linkapps::for_site(&ui(), &site));
    s.on_link_rule_forget(|site| linkapps::forget(&ui(), &site));
    s.on_open_link(|url| {
        if SHIFT_HELD.get() {
            backend::open_link_private(&ui(), &url);
        } else {
            backend::open_link(&url);
        }
    });
    // the sidebar: a chat's draft, but the open one's (from a binding: nothing while the app's
    // state is busy, the rows ask again at the next AppState.drafts-tick)
    s.on_room_draft(|id, name, _| draft_line(|app| {
        let sd = app.prof().workspaces.get(app.ws).and_then(|w| w.servers.get(app.server))?;
        let rid = if id.is_empty() { name.as_str() } else { id.as_str() };
        Some(drafts::key(&format!("{}/{}", app.prof().profile.name, sd.server.id), rid))
    }));
    s.on_dm_draft(|i, _| draft_line(|app| {
        let d = app.prof().dms.get(usize::try_from(i).ok()?)?;
        let id = backend::dm_room_now(app, i as usize).unwrap_or_else(|| d.item.name.to_string());
        Some(drafts::key(&format!("{}/dm/{}", app.prof().profile.name, d.account), &id))
    }));
    // a link in a message: one that shows another site than it opens asks first
    s.on_open_message_link(|url, raw| {
        // somebody the message names: who it is
        if let Some((id, name)) = rich::user_of(&url) {
            with_app(|app, ui| features::open_mentioned(app, ui, &id, &name));
            return;
        }
        let private = SHIFT_HELD.get();
        // a matrix.to link to a room here (or a message in it) opens it here, as in Element
        let open = move |app: &mut App, ui: &AppWindow, url: &str| {
            let there = linkcheck::matrix_to(url).and_then(|(room, event)| backend::matrix_room(app, &room).map(|a| (a, room, event)));
            if let Some((account, room, event)) = there {
                if backend::open_chat_at(app, ui, &account, &room, event.as_deref()) {
                    return;
                }
            }
            if private { backend::open_link_private(ui, url) } else { backend::open_link(url) }
        };
        let ui = ui();
        match linkcheck::mismatch(&raw, &url) {
            Some((shows, goes)) => {
                let body = format!("It shows {shows}, but it opens {goes}:\n\n{url}");
                let ask = features::Ask { title: "This link goes to another site", body: &body, action: "Open it", confirm: true, ..Default::default() };
                let url = url.to_string();
                features::ask(&ui, ask, move |app, ui, _| open(app, ui, &url));
            }
            None => with_app(|app, ui| open(app, ui, &url)),
        }
    });
    // an embed's picture or play button: in the player
    s.on_play_embed(|i, url| {
        let ui = ui();
        if !player::play_link(&ui, &url, i) {
            features::toast(&ui, if player::available() { "Playing this needs yt-dlp: it opened in the browser" } else { "Playing this needs mpv: it opened in the browser" });
            backend::open_link(&url);
        }
    });
    s.on_save_media(|i| {
        with_app(|app, ui| {
            if !backend::save_media(app, ui, i.max(0) as usize, zeux_core::AfterSave::Toast) {
                features::toast(ui, "That's a demo file");
            }
        })
    });
    s.on_open_media(|i| {
        with_app(|app, ui| {
            backend::play_media(app, ui, i.max(0) as usize);
        })
    });
    s.on_finger_grabs(i_slint_core::window::finger_grabs);
    s.on_finger_bounces(i_slint_core::window::finger_bounces);
    // (the window was made before that was there to be called)
    i_slint_core::window::finger_bounces(s.get_soft_ends() > 0.0);
    // the ends of a selection a finger made (chat.slint's handles)
    let weak = ui().as_weak();
    s.on_place_handles(move || {
        let Some(ui) = weak.upgrade() else { return };
        let s = st(&ui);
        match i_slint_core::items::cross_selection::ends(ui.window()) {
            Some([a, b]) => {
                s.set_sel_a(SelEnd { x: a.origin.x, y: a.origin.y, h: a.size.height });
                s.set_sel_b(SelEnd { x: b.origin.x, y: b.origin.y, h: b.size.height });
                s.set_sel_ends(true);
            }
            None => s.set_sel_ends(false),
        }
    });
    let weak = ui().as_weak();
    s.on_handle_grab(move |first| weak.upgrade().is_some_and(|ui| i_slint_core::items::cross_selection::grab(ui.window(), first)));
    let weak = ui().as_weak();
    s.on_handle_drag(move |x, y| {
        if let Some(ui) = weak.upgrade() {
            i_slint_core::items::cross_selection::drag(ui.window(), i_slint_core::lengths::LogicalPoint::new(x, y));
        }
    });
    s.on_copy_selected(|| with_app(|app, ui| copy_selected(app, ui)));
    s.on_copy_messages(|| with_app(|app, ui| copy_messages(app, ui)));
    s.on_let_go_messages(|| with_app(|_, ui| let_go_messages(ui)));
    s.on_copy_media(|i| {
        with_app(|app, ui| {
            if !backend::save_media(app, ui, i.max(0) as usize, zeux_core::AfterSave::Copy) {
                features::toast(ui, "That's a demo file");
            }
        })
    });
    s.on_picture_seen(backend::picture_seen);
    s.on_avatar_of(|key, _rev| backend::avatar_of(&key));
    s.on_avatar_anim(|key, _rev| backend::avatar_anim(&key));
    s.on_reactors(|who, _rev| model(backend::reactors(&who)));
    s.on_avatar_tone(|key, _rev, or| if key.is_empty() { or } else { backend::avatar_tone(&key, or) });
    s.on_cloud_load(|mi| with_app(|app, _| backend::cloud_load(app, mi.max(0) as usize)));
    s.on_cloud_play(|mi| with_app(|app, ui| backend::cloud_play(app, ui, mi.max(0) as usize)));
    s.on_cloud_password(|mi| with_app(|app, ui| backend::cloud_password(app, ui, mi.max(0) as usize)));
    s.on_cloud_open(|mi, item| with_app(|app, ui| backend::cloud_open(app, ui, mi.max(0) as usize, item.max(0) as usize)));
    s.on_cloud_up(|mi| with_app(|app, _| backend::cloud_up(app, mi.max(0) as usize)));
    s.on_cloud_save(|mi, item| with_app(|app, ui| backend::cloud_save(app, ui, mi.max(0) as usize, item)));
    s.on_icon_shape(|key, _rev, frac, power| backend::icon_shape(&key, frac, power));
    s.on_player_cmd(|w, v| player::command(&ui(), &w, v));
    s.on_whole_screen(|on| player::bars(&ui(), on));
    s.on_player_key(|t, c, a, sh| player::key(&t, c, a, sh));
    s.on_player_mouse(|x, y, w| player::mouse(x, y, &w));
    s.on_player_resized(|w, h| player::set_area(w, h));
    s.on_player_in_view(|| player::in_view(&ui()));
    s.on_player_away(|on| player::away(&ui(), on));
    s.on_player_reveal(|| {
        with_app(|app, ui| {
            let s = st(ui);
            let id = s.get_player_msg_id();
            if let Some(i) = app.messages.iter().position(|m| m.id == id) {
                s.set_jump_msg(i as i32);
                s.set_jump_tick(s.get_jump_tick() + 1);
            }
        })
    });
    s.on_pick_mpv_config(|| player::pick_config_dir(&ui()));
    s.on_edit_mpv_file(|name| player::edit_config(&ui(), &name));
    s.on_import_mpv_config(|| player::import_config(&ui()));
    s.on_text_edit_save(|text| player::save_config(&ui(), &text));
    s.on_copy_link(|i| with_app(|app, ui| backend::copy_link(app, ui, i.max(0) as usize)));
    s.on_login_server_of(|u| backend::server_of_user(&u).into());
    s.on_login_preview(|u, hs| backend::login_preview(&u, &hs).into());
    s.on_add_account(|protocol, handle| {
        with_app(|app, ui| {
            let handle = if handle.is_empty() {
                match protocol.as_str() {
                    "matrix" => "@new:matrix.org",
                    _ => "new_identity",
                }
                .to_string()
            } else {
                handle.to_string()
            };
            let a = Account {
                protocol: protocol.clone(),
                handle: handle.clone().into(),
                server: match protocol.as_str() {
                    "matrix" => "matrix.org",
                    _ => "voice.example.net",
                }
                .into(),
                initials: handle.trim_start_matches('@').chars().next().unwrap_or('?').to_uppercase().to_string().into(),
                color: c(0x3bd671),
                status: "connecting".into(),
                note: "new".into(),
                in_profile: true,
                ..Default::default()
            };
            app.prof_mut().accounts.push(a.clone());
            app.accounts.push(a);
            let n = app.prof().accounts.len() as i32;
            app.prof_mut().profile.accounts = n;
            backend::show_profiles(app, ui);
            refresh_workspaces(app, ui);
            let idx = app.accounts.row_count() - 1;
            Timer::single_shot(Duration::from_millis(1400), move || {
                with_app(|app, _| {
                    if let Some(mut a) = app.accounts.row_data(idx) {
                        a.status = "connected".into();
                        app.accounts.set_row_data(idx, a);
                    }
                })
            });
        })
    });
    s.on_emoji_picked(|e| {
        with_app(|app, ui| {
            let s = st(ui);
            s.set_draft(format!("{}{}", s.get_draft(), e).into());
            remember_emoji(app, ui, e);
        })
    });
    s.on_clock_changed(|| with_app(backend::clock_changed));
    s.on_joins_changed(|| with_app(backend::joins_changed));
    s.on_full_time(|min| if min > 0 { zeux_core::time::full(min as u64 * 60_000).into() } else { SharedString::new() });
    s.on_day_label(|min| if min > 0 { zeux_core::time::day_label(min as u64 * 60_000).into() } else { SharedString::new() });
    s.on_settings_search(|q| {
        let hits = setfind::find(&q, 12);
        let hits = hits.into_iter().map(|r| SettingHit { page: r.page, place: setfind::page_name(r.page).into(), section: r.section.into(), title: r.title.into() });
        st(&ui()).set_settings_hits(model(hits.collect()));
    });
    s.on_settings_go(|i| settings_go(&ui(), i.max(0) as usize));
    s.on_mic_test_pressed(|| with_app(|app, ui| mictest::press(app, ui)));
    s.on_set_only_unread(|on| with_app(|app, ui| set_only_unread(app, ui, on)));
    s.on_find_chats(|q| with_app(|app, ui| backend::find_chats(app, ui, &q)));
    s.on_join_found(|id| with_app(|app, ui| backend::join_found(app, ui, &id)));
    s.on_strip_photos_changed(|| zeux_core::details::keep(!st(&ui()).get_strip_photos()));
    s.on_new_above_done(|go| with_app(|app, ui| backend::new_above_done(app, ui, go)));
    s.on_go_to_reply(|i| with_app(|app, ui| backend::go_to_reply(app, ui, i.max(0) as usize)));
    s.on_back_to_reply(|go| with_app(|app, ui| backend::back_to_reply(app, ui, go)));
    for ring in [false, true] {
        let list = sounds::choices(ring);
        let ids = model(list.iter().map(|c| c.0.into()).collect());
        let names = model(list.iter().map(|c| c.1.into()).collect());
        if ring {
            s.set_ring_ids(ids);
            s.set_ring_names(names);
        } else {
            s.set_sound_ids(ids);
            s.set_sound_names(names);
        }
    }
    s.on_sound_index(|picks, platform, ring| sounds::index(&picks, &platform, ring) as i32);
    s.on_sound_pick(|platform, ring, id| {
        let ui = ui();
        let s = st(&ui);
        s.set_sounds(sounds::pick(&s.get_sounds(), &platform, ring, &id).into());
        s.invoke_caret_changed();
        zeux_voice::stop_sound();
        backend::sound(&s, &id, ring);
    });
    s.on_sound_try(|id, ring| {
        zeux_voice::stop_sound();
        backend::sound(&st(&ui()), &id, ring);
    });
    s.on_quiet_means(|t| notify::quiet_means(&t).into());
    s.on_emoji_complete(|text, cursor| {
        let ui = ui();
        let s = st(&ui);
        let cursor = cursor.max(0) as usize;
        let mut hits: Vec<EmojiHit> = emoji::completing(&text, cursor)
            .map(|(_, name)| emoji::completions(&name))
            .unwrap_or_default()
            .into_iter()
            .map(|(emoji, code)| EmojiHit { emoji, code, ..Default::default() })
            .collect();
        // `@name`: the chat's people, the latest authors first, then the member list; then who
        // else `@` reaches there, as its platform has it (`@room`, `@everyone`, `@here`, roles)
        if hits.is_empty() {
            if let Some((_, q)) = emoji::mention_completing(&text, cursor) {
                let groups: Vec<(String, String)> = APP.with(|a| a.try_borrow().ok().and_then(|a| a.as_ref().map(backend::mention_groups))).unwrap_or_default().into_iter().map(|g| (g.name, g.about)).collect();
                let people = pfp::nameable(&s);
                hits = emoji::mention_completions(&q, &pfp::offered(&s), &groups)
                    .into_iter()
                    .map(|(n, about)| {
                        // (a group has no picture, also one called as somebody here)
                        let who = pfp::who(&people, &n).filter(|_| !groups.contains(&(n.clone(), about.clone())));
                        EmojiHit { emoji: "@".into(), person: who.is_some(), who: who.unwrap_or_default(), code: n.into(), about: about.into() }
                    })
                    .collect();
            }
        }
        // `/name` at the start: the commands that work in this chat
        if let Some(typed) = commands::completing(&text, cursor) {
            let list = APP.with(|a| a.try_borrow().ok().and_then(|a| a.as_ref().map(|a| commands::completions(a, typed)))).unwrap_or_default();
            hits = list.into_iter().map(|(name, about)| EmojiHit { emoji: "/".into(), code: name.into(), about: about.into(), ..Default::default() }).collect();
        }
        let old = s.get_emoji_hits();
        // (a mention's emoji is always "@": its name tells it apart)
        if old.row_count() != hits.len() || old.iter().zip(&hits).any(|(a, b)| a != *b) {
            s.set_emoji_hit(0);
            s.set_emoji_hits(model(hits));
        }
    });
    s.on_typed_char(|t| {
        let mut c = t.chars();
        matches!((c.next(), c.next()), (Some(ch), None) if !ch.is_control() && !('\u{f700}'..='\u{f8ff}').contains(&ch))
    });
    s.on_toggle_emoji(|| {
        let ui = ui();
        let s = st(&ui);
        if s.get_react_for() >= 0 {
            s.set_react_for(-1);
        } else if s.get_show_emoji() {
            s.set_show_emoji(false);
            s.set_focus_composer(s.get_focus_composer() + 1);
        } else {
            s.set_show_gif(false);
            s.set_show_emoji(true);
        }
    });
    s.on_emoji_complete_apply(|text, cursor, i| {
        with_app(|app, ui| {
            let s = st(ui);
            let hit = s.get_emoji_hits().row_data(i.max(0) as usize);
            s.set_emoji_hits(model(vec![]));
            let cursor = cursor.max(0) as usize;
            if let Some(h) = hit.as_ref().filter(|h| h.emoji == "/") {
                let (text, cursor) = commands::complete(app, &text, cursor, &h.code);
                return EmojiApplied { text: text.into(), cursor: cursor as i32 };
            }
            let mention = hit.as_ref().is_some_and(|h| h.emoji == "@");
            if mention {
                if let (Some((at, _)), Some(h)) = (emoji::mention_completing(&text, cursor), hit.as_ref()) {
                    let name = format!("@{} ", h.code);
                    let rest = text[cursor..].strip_prefix(' ').unwrap_or(&text[cursor..]);
                    return EmojiApplied { text: format!("{}{}{}", &text[..at], name, rest).into(), cursor: (at + name.len()) as i32 };
                }
                return EmojiApplied { text, cursor: cursor as i32 };
            }
            match (emoji::completing(&text, cursor), hit) {
                (Some((colon, _)), Some(h)) => {
                    let out = format!("{}{}{}", &text[..colon], h.emoji, &text[cursor..]);
                    remember_emoji(app, ui, h.emoji.clone());
                    EmojiApplied { text: out.into(), cursor: (colon + h.emoji.len()) as i32 }
                }
                _ => EmojiApplied { text, cursor: cursor as i32 },
            }
        })
    });
    s.on_open_settings(|page| open_settings(&ui(), page));

    // window (frameless, so the title bar is our own)
    use crate::winit_030::WinitWindowAccessor;
    use crate::winit_030::winit;
    s.on_window_drag(|| {
        ui().window().with_winit_window(|w: &winit::window::Window| {
            let _ = w.drag_window();
        });
    });
    s.on_cursor_now(|c| {
        use winit::window::{Cursor, CursorIcon};
        let icon = match c.as_str() {
            "grabbing" => CursorIcon::Grabbing,
            "grab" => CursorIcon::Grab,
            _ => CursorIcon::Default,
        };
        ui().window().with_winit_window(|w: &winit::window::Window| w.set_cursor(Cursor::Icon(icon)));
    });
    s.on_stay_changed(|| {
        let s = ui();
        #[cfg(target_os = "android")]
        {
            let on = st(&s).get_stay_connected();
            android::stay(on);
            // it can't without: Android cuts the connection once the phone lies still for a while
            android::limits(&s);
            if on && !st(&s).get_bg_unlimited() {
                android::limits_open("ask");
            }
        }
        st(&s).invoke_caret_changed();
    });
    #[cfg(target_os = "android")]
    s.on_bg_open(|what| android::limits_open(&what));
    s.on_leave_app(|| {
        #[cfg(target_os = "android")]
        android::home();
    });
    s.on_window_minimize(|| {
        ui().window().with_winit_window(|w: &winit::window::Window| w.set_minimized(true));
    });
    s.on_window_maximize(|| {
        let ui = ui();
        let max = ui.window().with_winit_window(|w: &winit::window::Window| {
            let m = !w.is_maximized();
            w.set_maximized(m);
            m
        });
        if let Some(m) = max {
            st(&ui).set_maximized(m);
        }
    });
    s.on_window_close(|| {
        save_look(&ui());
        closing();
        let _ = slint::quit_event_loop();
    });
    s.on_window_resize(|dir| {
        use winit::window::ResizeDirection as D;
        let d = match dir.as_str() {
            "n" => D::North,
            "s" => D::South,
            "e" => D::East,
            "w" => D::West,
            "ne" => D::NorthEast,
            "nw" => D::NorthWest,
            "se" => D::SouthEast,
            _ => D::SouthWest,
        };
        ui().window().with_winit_window(|w: &winit::window::Window| {
            let _ = w.drag_resize_window(d);
        });
    });
}

/// The search in Settings found this one: its page opens and shows it.
fn settings_go(ui: &AppWindow, i: usize) {
    let s = st(ui);
    let Some(hit) = s.get_settings_hits().row_data(i) else { return };
    s.set_settings_find(hit.title);
    s.set_settings_find_section(hit.section);
    s.set_settings_page(hit.page);
    s.set_settings_in(true);
    let later = |ms: u64, f: fn(&AppState)| {
        let w = ui.as_weak();
        Timer::single_shot(Duration::from_millis(ms), move || {
            if let Some(ui) = w.upgrade() {
                f(&st(&ui));
            }
        });
    };
    // the page is there a frame later, and its group takes a moment to open
    later(60, |s| s.set_settings_open_tick(s.get_settings_open_tick() + 1));
    later(300, |s| s.set_settings_find_tick(s.get_settings_find_tick() + 1));
}

/// When this program was built ("26 Dec, 01:33"): its file's time.
fn built() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    // (on Windows the app is in the library, main.rs)
    let file = if cfg!(windows) { exe.with_file_name("zeux_ui.dll") } else { exe };
    let t = std::fs::metadata(file).ok()?.modified().ok()?;
    Some(zeux_core::time::brief(t.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as u64))
}

fn open_settings(ui: &AppWindow, page: i32) {
    let s = st(ui);
    s.set_settings_page(page);
    // (page 1 is the first one, for whoever asks for the settings as such: a phone starts at the
    // list of pages then, every time)
    s.set_settings_in(page != 1);
    // (a search from the last time is over)
    s.set_settings_query("".into());
    s.set_settings_find("".into());
    s.set_show_settings(true);
    s.set_show_profile_menu(false);
}

fn watch_stream(ui: &AppWindow, name: &str) {
    let s = st(ui);
    let p = mock::person(name);
    s.set_stream_user(name.into());
    s.set_stream_initials(p.initials());
    s.set_stream_color(c(p.color));
    s.set_stream_title(format!("{} · {}", s.get_voice_channel(), s.get_voice_server()).into());
    s.set_stream_viewers(4);
    s.set_viewing_stream(true);
}

fn chrono_like_now() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    // local time is not needed for the mock: UTC+1 is enough
    let t = (secs + 3600) % 86400;
    format!("{:02}:{:02}", t / 3600, (t % 3600) / 60)
}

/// A voice message sent in the demo.
fn demo_voice(app: &mut App, ui: &AppWindow, ms: u64, waveform: &[f32]) {
    let mut m = mock::msg(mock::ME, &chrono_like_now(), "");
    m.media_kind = "audio".into();
    m.file_name = "Voice message.ogg".into();
    m.duration = format!("{}:{:02}", ms / 60_000, ms / 1000 % 60).into();
    m.voice = true;
    m.waveform = model(zeux_voice::bars(waveform, voicemsg::BARS));
    push_message(app, ui, m);
}

/// Messages from this one on have just come in: their rows, made in the next moment, fade in.
fn fresh_from(ui: &AppWindow, i: usize) {
    st(ui).set_fresh_from(i as i32);
    let weak = ui.as_weak();
    slint::Timer::single_shot(Duration::from_millis(200), move || {
        if let Some(ui) = weak.upgrade() {
            st(&ui).set_fresh_from(-1);
        }
    });
}

fn push_message(app: &mut App, ui: &AppWindow, mut m: Message) {
    // grouping with the previous message
    if let Some(last) = app.messages.row_data(app.messages.row_count().wrapping_sub(1)) {
        m.grouped = mock::goes_on(&last, &m);
    }
    let mut one = [m];
    app.fill_images(&mut one);
    let m = one[0].clone();
    fresh_from(ui, app.messages.row_count());
    app.messages.push(m.clone());
    // in a thread: it goes there
    if threads::demo_push(app, &m) {
        bump_scroll();
        return;
    }
    match app.dm {
        Some(i) => {
            let d = &mut app.profiles[app.p].dms[i];
            d.messages.push(m.clone());
            d.item.preview = if m.text.is_empty() { "GIF".into() } else { backend::said(&m).into() };
            d.item.time = m.time.clone();
            features::refresh_dms(app, ui);
        }
        None => {
            let (p, ws, sv, ch) = (app.p, app.ws, app.server, app.channel);
            if ws > 0 {
                app.profiles[p].workspaces[ws].servers[sv].channels[ch].messages.push(m);
            }
        }
    }
    bump_scroll();
}

fn store_message(app: &mut App, idx: usize, m: Message) {
    app.messages.set_row_data(idx, m.clone());
    if threads::demo_store(app, &m) {
        return;
    }
    match app.dm {
        Some(i) => {
            if let Some(x) = app.profiles[app.p].dms[i].messages.get_mut(idx) {
                *x = m;
            }
        }
        None => {
            let (p, ws, sv, ch) = (app.p, app.ws, app.server, app.channel);
            if ws > 0 {
                if let Some(x) = app.profiles[p].workspaces[ws].servers[sv].channels[ch].messages.get_mut(idx) {
                    *x = m;
                }
            }
        }
    }
}

/// An emoji just used goes first in the picker's recent row (nine, filled with the defaults).
fn remember_emoji(app: &mut App, ui: &AppWindow, e: SharedString) {
    recent::count(&e);
    app.recent_emoji.retain(|x| x != &e);
    app.recent_emoji.insert(0, e);
    let mut rec = app.recent_emoji.clone();
    for d in ["👍", "😂", "🔥", "❤", "🎉", "🦀", "👀", "🫡"] {
        let d = mock::emoji(d);
        if rec.len() >= 9 {
            break;
        }
        if !rec.contains(&d) {
            rec.push(d);
        }
    }
    rec.truncate(9);
    st(ui).set_recent_emoji(model(rec));
}
