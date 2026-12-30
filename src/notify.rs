//! System notifications: a new direct message, or a mention anywhere.
//!
//! Worked out from the accounts' room lists (each `Servers` event against the one before):
//! a DM's unread count going up, or a room's mention count. Muted rooms say nothing, and the
//! first list an account sends (on connect) is only remembered. A DM's shows its last message
//! (the room list's preview; Settings → Notifications → Message text turns that off); a mention
//! in a room shows where it was (the room list has no text for it). With "Once per chat" (on by
//! default) a chat says something only for its first new message: not again while what came
//! before still waits unread, so a busy chat can't flood you.

use slint::ComponentHandle;
use zeux_core::{DmInfo, ServerInfo};

/// One notification: its title, its text, and the room it's about.
#[derive(Clone, Default)]
pub struct Note {
    pub title: String,
    pub body: String,
    /// the chat a click on it opens: the account's room
    pub room: String,
    /// the message's ID ("": not known), for its reactions
    pub event: String,
    /// (set before it's shown)
    pub account: String,
    /// the picture's address: the person's for a DM, the server's icon for a mention
    pub avatar: String,
    /// that picture as a file, beside the text (set before it's shown, when it's here)
    pub picture: Option<std::path::PathBuf>,
    /// who or where it's from (the initials until the picture is here), and whether that's a
    /// server (a mention) rather than a person
    pub name: String,
    pub mention: bool,
    /// a pop-up says it too ("Once per chat" quiets a chat's next ones while it waits unread;
    /// the title bar's island shows every one)
    pub popup: bool,
    /// its text is the new message's: the chat's last line changed with it, or the text isn't
    /// shown. Not yet: Matrix counts a message a moment before its room's last line is it, so
    /// the text is the one before (it waits for the line: `late`)
    pub fresh: bool,
    /// no new message, but the chat's last line caught up with one counted before: what it
    /// said before (the text a note waiting for it has), and whether it may be a line of its
    /// own (a DM's; a room's last line needn't be the mention)
    pub late: Option<(String, bool)>,
}

/// How the notifications read (Settings → Notifications).
#[derive(Clone, Copy)]
pub struct Opts {
    /// a DM's or a mention's shows its text
    pub text: bool,
    /// only a chat's first new message, not more while it waits unread
    pub first_only: bool,
}

/// What's new between an account's last room list (`None`: this is its first) and this one.
pub fn changes(old: Option<(&[ServerInfo], &[DmInfo])>, servers: &[ServerInfo], dms: &[DmInfo], o: Opts) -> Vec<Note> {
    let Some((old_servers, old_dms)) = old else { return vec![] };
    let text = o.text;
    let mut v = Vec::new();
    for d in dms.iter().filter(|d| !d.muted) {
        let before = old_dms.iter().find(|o| o.room == d.room);
        let (unread, mentions, was, was_event) = before.map(|o| (o.unread, o.mentions, o.preview.trim(), o.last_event.as_str())).unwrap_or((0, 0, "", ""));
        // something it would have said something for already waits unread
        let waited = mentions > 0 || (unread > 0 && !d.mentions_only);
        let said = d.preview.trim();
        let moved = moved_on(said, was, &d.last_event, was_event);
        // "Only @mentions": the rest wait in the list without a notification
        let new = d.mentions > mentions || (d.unread > unread && !d.mentions_only);
        // its last line caught up with a message counted before, while it waits unread
        if !new && text && moved && before.is_some() && (d.mentions > 0 || (d.unread > 0 && !d.mentions_only)) {
            v.push(Note {
                title: d.name.clone(),
                body: short(said, 300),
                room: d.room.clone(),
                event: d.last_event.clone(),
                avatar: d.avatar.clone(),
                account: String::new(),
                picture: None,
                name: d.name.clone(),
                mention: false,
                popup: false,
                fresh: true,
                late: Some((short(was, 300), !d.mentions_only)),
            });
        }
        if new {
            let n = d.unread.max(1);
            let count = if n == 1 { "New message".to_string() } else { format!("{n} new messages") };
            v.push(Note {
                // with its text: the count beside the name once there are several
                title: if text && !said.is_empty() && n > 1 { format!("{} ({n})", d.name) } else { d.name.clone() },
                body: if text && !said.is_empty() { short(said, 300) } else { count },
                room: d.room.clone(),
                // (the message before's, until its last line catches up)
                event: if moved { d.last_event.clone() } else { String::new() },
                avatar: d.avatar.clone(),
                account: String::new(),
                picture: None,
                name: d.name.clone(),
                mention: false,
                popup: !(o.first_only && waited),
                fresh: !text || said.is_empty() || moved,
                late: None,
            });
        }
    }
    for s in servers {
        // a mention, or (the bell's "All messages") any message
        for ch in s.channels.iter().filter(|c| !c.muted && (c.mentions > 0 || (c.unread && !c.mentions_only))) {
            let old = old_servers.iter().flat_map(|o| o.channels.iter()).find(|o| o.id == ch.id);
            let (before, was_unread, was_ts, was, was_event) =
                old.map(|o| (o.mentions, o.unread, o.ts_ms, o.preview.trim(), o.last_event.as_str())).unwrap_or((0, false, 0, "", ""));
            let said = ch.preview.trim();
            let moved = moved_on(said, was, &ch.last_event, was_event);
            // a message since, in a room every message of which notifies (its time moved on
            // while it's unread: a count it hasn't)
            let message = !ch.mentions_only && ch.unread && old.is_some() && ch.ts_ms > was_ts;
            let new = ch.mentions > before || message;
            let waited = before > 0 || (was_unread && !ch.mentions_only);
            let title = format!("{} · {}", ch.name, s.name);
            if !new && text && moved && old.is_some() {
                v.push(Note {
                    title: title.clone(),
                    body: short(said, 300),
                    room: ch.id.clone(),
                    event: ch.last_event.clone(),
                    avatar: s.avatar.clone(),
                    account: String::new(),
                    picture: None,
                    name: s.name.clone(),
                    mention: true,
                    popup: false,
                    fresh: true,
                    late: Some((short(was, 300), !ch.mentions_only)),
                });
            }
            if new {
                v.push(Note {
                    title,
                    body: if text && !said.is_empty() {
                        short(said, 300)
                    } else if ch.mentions > before {
                        if ch.mentions == 1 { "You were mentioned".into() } else { format!("{} mentions", ch.mentions) }
                    } else {
                        "New message".into()
                    },
                    room: ch.id.clone(),
                    event: if moved { ch.last_event.clone() } else { String::new() },
                    avatar: s.avatar.clone(),
                    account: String::new(),
                    picture: None,
                    name: s.name.clone(),
                    mention: true,
                    popup: !(o.first_only && waited),
                    fresh: !text || said.is_empty() || moved,
                    late: None,
                });
            }
        }
    }
    v
}

/// The typed words, apart and in lower case.
pub fn words_of(typed: &str) -> Vec<String> {
    typed.split(',').map(|w| w.trim().to_lowercase()).filter(|w| !w.is_empty()).collect()
}

/// `text` has the word on its own ("ana" is in "Ana, come" and not in "banana").
fn has_word(text: &str, word: &str) -> bool {
    let text = text.to_lowercase();
    text.match_indices(word).any(|(i, w)| {
        let part = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
        !part(text[..i].chars().next_back()) && !part(text[i + w.len()..].chars().next())
    })
}

/// New messages in rooms with one of `words` in them, where nothing else (`already`) says so.
/// A room's last line is "who: text": the words are looked for in the text.
pub fn with_words(old: Option<&[ServerInfo]>, servers: &[ServerInfo], words: &[String], text: bool, already: &[Note]) -> Vec<Note> {
    let Some(old) = old.filter(|_| !words.is_empty()) else { return vec![] };
    let mut v = Vec::new();
    for s in servers {
        for ch in s.channels.iter().filter(|c| c.unread && !c.muted) {
            let Some(was) = old.iter().flat_map(|o| o.channels.iter()).find(|o| o.id == ch.id) else { continue };
            let line = ch.preview.trim();
            let said = line.split_once(": ").map_or(line, |x| x.1);
            if !moved_on(line, was.preview.trim(), &ch.last_event, &was.last_event) || already.iter().any(|n| n.room == ch.id) {
                continue;
            }
            let Some(word) = words.iter().find(|w| has_word(said, w)) else { continue };
            v.push(Note {
                title: format!("{} · {}", ch.name, s.name),
                body: if text { short(line, 300) } else { format!("Someone wrote \u{201c}{word}\u{201d}") },
                room: ch.id.clone(),
                event: ch.last_event.clone(),
                avatar: s.avatar.clone(),
                account: String::new(),
                picture: None,
                name: s.name.clone(),
                mention: true,
                popup: true,
                fresh: true,
                late: None,
            });
        }
    }
    v
}

/// A typed pair of times ("22:00-8:00", "22 - 8.30") in minutes since midnight.
pub fn quiet_hours(text: &str) -> Option<(u32, u32)> {
    let time = |t: &str| {
        let (h, m) = t.trim().split_once([':', '.']).unwrap_or((t.trim(), "0"));
        let (h, m) = (h.parse::<u32>().ok()?, m.parse::<u32>().ok()?);
        (h < 24 && m < 60).then_some(h * 60 + m)
    };
    let (from, to) = text.split_once(['-', '–', '—'])?;
    Some((time(from)?, time(to)?)).filter(|(a, b)| a != b)
}

/// `now` (minutes since midnight) is between the two, over midnight too.
pub fn is_quiet((from, to): (u32, u32), now: u32) -> bool {
    if from < to { (from..to).contains(&now) } else { now >= from || now < to }
}

/// The two times as Settings says them back: "From 22:00 to 08:00 the next day".
pub fn quiet_means(text: &str) -> String {
    let Some((a, b)) = quiet_hours(text) else { return String::new() };
    let t = |m: u32| format!("{:02}:{:02}", m / 60, m % 60);
    format!("From {} to {}{}", t(a), t(b), if a > b { " the next day" } else { "" })
}

/// The chat's last line is another message: by its ID where there is one (the same text twice
/// is two messages), else by its text.
fn moved_on(said: &str, was: &str, event: &str, was_event: &str) -> bool {
    if event.is_empty() && was_event.is_empty() {
        return !said.is_empty() && said != was;
    }
    !event.is_empty() && event != was_event
}

/// A picture as a round PNG for a notification, in Zeux's cache (one file per picture,
/// written once): `None` if it can't be written.
pub fn picture_file(key: &str, px: &slint::SharedPixelBuffer<slint::Rgba8Pixel>) -> Option<std::path::PathBuf> {
    let dir = crate::prefs::config_dir()?.join("cache").join("notify");
    std::fs::create_dir_all(&dir).ok()?;
    let h = key.bytes().fold(5381u64, |h, b| h.wrapping_mul(33) ^ u64::from(b));
    let path = dir.join(format!("{h:016x}.png"));
    if path.exists() {
        return Some(path);
    }
    let (w, h) = (px.width(), px.height());
    let mut rgba = px.as_bytes().to_vec();
    round(&mut rgba, w, h);
    let tmp = path.with_extension("tmp");
    let f = std::fs::File::create(&tmp).ok()?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(f), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().ok()?.write_image_data(&rgba).ok()?;
    std::fs::rename(&tmp, &path).ok()?;
    Some(path)
}

/// Cuts a picture to a circle (a soft edge a pixel wide), as Zeux shows profile pictures.
fn round(rgba: &mut [u8], w: u32, h: u32) {
    let r = w.min(h) as f32 / 2.0;
    let (cx, cy) = (w as f32 / 2.0, h as f32 / 2.0);
    for y in 0..h {
        for x in 0..w {
            let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
            let k = (r - d + 0.5).clamp(0.0, 1.0);
            let a = &mut rgba[((y * w + x) * 4 + 3) as usize];
            *a = (f32::from(*a) * k).round() as u8;
        }
    }
}

/// At most `max` characters of `t`, with … when cut.
fn short(t: &str, max: usize) -> String {
    match t.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", t[..i].trim_end()),
        None => t.to_string(),
    }
}

/// One chat in the title bar's island: what it is, and its newest messages (the latest last),
/// each with when its time is up.
struct Group {
    account: String,
    room: String,
    title: String,
    avatar: String,
    name: String,
    mention: bool,
    lines: Vec<Line>,
}

/// One message of a chat in the island.
struct Line {
    text: String,
    /// the message's ID ("": not known)
    event: String,
    /// when its time is up
    until: std::time::Instant,
    /// its text may be the message before's (its chat's last line didn't catch up in time):
    /// the line, when it does, takes its place
    stale: bool,
}

/// What the title bar's island shows: its chats, in the order they came.
#[derive(Default)]
struct Island {
    groups: Vec<Group>,
    /// it's closing (shrinking back into the search): a new one starts afresh
    closing: bool,
    /// the pointer is on it: it stays
    held: bool,
    /// the messages it shows, as their chats have them now (their reactions), by account and ID
    msgs: std::collections::HashMap<(String, String), crate::Message>,
}

thread_local! {
    static ISLAND: std::cell::RefCell<Island> = std::cell::RefCell::new(Island::default());
    /// when its time is up (Slint's Timer element restarts only when its interval changes,
    /// not when it's turned off and on again: a new one just before the end went with it)
    static CLOCK: slint::Timer = slint::Timer::default();
}

/// How long a notification takes to read: a moment plus a little per character, within the
/// range set (Settings → Notifications).
fn read_time(text: &str, min_ms: u64, max_ms: u64) -> std::time::Duration {
    let chars = text.chars().count() as u64;
    std::time::Duration::from_millis((2000 + 60 * chars).clamp(min_ms, max_ms.max(min_ms)))
}

/// How long a message stays where it shows by itself.
pub fn time_for(s: &crate::AppState, text: &str) -> std::time::Duration {
    let (min, max) = range(s);
    read_time(text, min, max)
}

fn range(s: &crate::AppState) -> (u64, u64) {
    (s.get_notify_min_ms().max(0) as u64, s.get_notify_max_ms().max(0) as u64)
}

impl Island {
    /// A new one: under its chat's other messages (the newest `per_chat` kept; only the
    /// latest without the text, whose lines only count), or a chat of its own under the
    /// others. A chat keeps its place: past `chats`, the one longest without a new one goes.
    /// (A line's `until` is when it came plus its reading time: the latest still says it.)
    fn add(&mut self, n: Note, until: std::time::Instant, chats: usize, per_chat: usize) {
        let stale = !n.fresh;
        let at = self.groups.iter().position(|g| g.account == n.account && g.room == n.room);
        let g = match at {
            Some(i) => &mut self.groups[i],
            None => {
                self.groups.push(Group {
                account: n.account.clone(),
                room: n.room.clone(),
                title: String::new(),
                avatar: String::new(),
                name: String::new(),
                    mention: n.mention,
                    lines: Vec::new(),
                });
                self.groups.last_mut().unwrap()
            }
        };
        // (a DM's title has its count: its messages are under it here)
        g.title = if n.mention { n.title } else { n.name.clone() };
        (g.avatar, g.name, g.mention) = (n.avatar, n.name, n.mention);
        g.lines.push(Line { text: n.body, event: n.event, until, stale });
        let keep = per_chat.max(1);
        if g.lines.len() > keep {
            g.lines.drain(..g.lines.len() - keep);
        }
        while self.groups.len() > chats.max(1) {
            let last = |g: &Group| g.lines.iter().map(|l| l.until).max();
            let Some(old) = (0..self.groups.len()).min_by_key(|&i| last(&self.groups[i])) else { break };
            self.groups.remove(old);
        }
    }

    /// When the last of those it shows has had its time.
    fn until(&self) -> Option<std::time::Instant> {
        self.groups.iter().flat_map(|g| g.lines.iter().map(|l| l.until)).max()
    }

    /// The chat's last line caught up (`n.late`): it puts right the line shown with the text
    /// before, or (a DM's) is a message of its own, unless it's shown already. `false`: it
    /// changes nothing here.
    fn late(&mut self, n: Note, until: std::time::Instant, chats: usize, per_chat: usize) -> bool {
        let Some((was, adds)) = n.late.clone() else { return false };
        let g = self.groups.iter_mut().find(|g| g.account == n.account && g.room == n.room);
        if let Some(g) = g {
            // (by its ID where there is one: the same text twice is two messages)
            let shown = |l: &Line| if n.event.is_empty() { l.text == n.body } else { l.event == n.event };
            if g.lines.iter().any(|l| shown(l) && !l.stale) {
                return false;
            }
            if let Some(l) = g.lines.iter_mut().rev().find(|l| l.stale && l.text == was) {
                l.text = n.body;
                l.event = n.event;
                l.stale = false;
                l.until = l.until.max(until);
                return true;
            }
        }
        if !adds {
            return false;
        }
        self.add(n, until, chats, per_chat);
        true
    }
}

/// With Zeux in front: they show in the title bar's search island, by chat, the first to come on
/// top, as many as Settings says. It stays until the longest of those shown has had its time: a
/// short one after a long one adds nothing, but has its own at least.
pub fn island(ui: &crate::AppWindow, notes: Vec<Note>) {
    if notes.is_empty() {
        return;
    }
    let s = crate::st(ui);
    let (min, max) = range(&s);
    let chats = s.get_notify_rows().clamp(1, 8) as usize;
    // without their text, a chat's messages say only how many: the latest is all of it
    let per_chat = if s.get_notify_text() { s.get_notify_per_chat().clamp(1, 6) as usize } else { 1 };
    let now = std::time::Instant::now();
    let changed = ISLAND.with(|i| {
        let mut i = i.borrow_mut();
        if i.closing && notes.iter().any(|n| n.late.is_none()) {
            i.groups.clear();
            i.closing = false;
        }
        let mut changed = false;
        for n in notes {
            let t = now + read_time(&format!("{}{}", n.title, n.body), min, max);
            if n.late.is_some() {
                changed |= i.late(n, t, chats, per_chat);
            } else {
                i.add(n, t, chats, per_chat);
                changed = true;
            }
        }
        changed
    });
    if changed {
        put(ui);
    }
}

/// The island as it stands: shown, and closing when its longest has had its time (not while
/// the pointer holds it).
fn put(ui: &crate::AppWindow) {
    let s = crate::st(ui);
    let (rows, until, held) = ISLAND.with(|i| {
        let i = i.borrow();
        let rows: Vec<crate::Notice> = i
            .groups
            .iter()
            .map(|g| crate::Notice {
                title: g.title.clone().into(),
                lines: crate::mock::model(
                    g.lines
                        .iter()
                        .map(|l| crate::NoticeLine {
                            text: l.text.as_str().into(),
                            reactions: i.msgs.get(&(g.account.clone(), l.event.clone())).map(|m| m.reactions.clone()).unwrap_or_default(),
                            social: !l.event.is_empty(),
                            event: l.event.as_str().into(),
                        })
                        .collect(),
                ),
                avatar: crate::backend::avatar_key(&g.account, &g.avatar),
                initials: crate::backend::initials(&g.name),
                tone: crate::backend::person_color(&g.room),
                square: g.mention,
            })
            .collect();
        (rows, i.until(), i.held)
    });
    let Some(until) = until else {
        away(ui);
        return;
    };
    show_rows(&s, rows);
    s.set_notice_on(true);
    watch();
    if held {
        CLOCK.with(|c| c.stop());
    } else {
        let w = ui.as_weak();
        let left = until.saturating_duration_since(std::time::Instant::now());
        CLOCK.with(|c| {
            c.start(slint::TimerMode::SingleShot, left, move || {
                if let Some(ui) = w.upgrade() {
                    time_up(&ui);
                }
            })
        });
    }
}

/// Its chats on screen: what's there changed in place when they're as many (and a chat's
/// messages too), so what the pointer is on keeps its hover (its quick reactions).
fn show_rows(s: &crate::AppState, rows: Vec<crate::Notice>) {
    use slint::Model;
    let old = s.get_notices();
    let Some(vm) = old.as_any().downcast_ref::<slint::VecModel<crate::Notice>>().filter(|vm| vm.row_count() == rows.len()) else {
        s.set_notices(std::rc::Rc::new(slint::VecModel::from(rows)).into());
        return;
    };
    for (i, mut n) in rows.into_iter().enumerate() {
        let Some(was) = vm.row_data(i) else { continue };
        if let Some(lm) = was.lines.as_any().downcast_ref::<slint::VecModel<crate::NoticeLine>>().filter(|lm| lm.row_count() == n.lines.row_count()) {
            for (j, l) in n.lines.iter().enumerate() {
                let same = lm.row_data(j).is_some_and(|o| o.text == l.text && o.social == l.social && same_reactions(&o.reactions, &l.reactions));
                if !same {
                    lm.set_row_data(j, l);
                }
            }
            n.lines = was.lines.clone();
        }
        if was != n {
            vm.set_row_data(i, n);
        }
    }
}

fn same_reactions(a: &slint::ModelRc<crate::Reaction>, b: &slint::ModelRc<crate::Reaction>) -> bool {
    use slint::Model;
    a.row_count() == b.row_count() && a.iter().zip(b.iter()).all(|(x, y)| x == y)
}

/// The pointer is on the island (it holds it), or left it: then it stays at least the
/// shortest time more.
pub fn hover(ui: &crate::AppWindow, on: bool) {
    let s = crate::st(ui);
    let min = std::time::Duration::from_millis(range(&s).0);
    let live = ISLAND.with(|i| {
        let mut i = i.borrow_mut();
        i.held = on;
        if !on {
            let at = std::time::Instant::now() + min;
            for l in i.groups.iter_mut().flat_map(|g| g.lines.iter_mut()) {
                l.until = l.until.max(at);
            }
        }
        !i.closing && !i.groups.is_empty()
    });
    if live && s.get_notice_on() {
        put(ui);
    }
}

/// Its time is up, or it was put away: it shrinks back into the search, and what it showed
/// goes once it has.
pub fn away(ui: &crate::AppWindow) {
    CLOCK.with(|c| c.stop());
    let s = crate::st(ui);
    if !s.get_notice_on() {
        return;
    }
    s.set_notice_on(false);
    ISLAND.with(|i| i.borrow_mut().closing = true);
    let w = ui.as_weak();
    slint::Timer::single_shot(std::time::Duration::from_millis(480), move || {
        let Some(ui) = w.upgrade() else { return };
        let gone = ISLAND.with(|i| {
            let mut i = i.borrow_mut();
            let c = i.closing;
            if c {
                i.groups.clear();
                i.closing = false;
            }
            c
        });
        if gone {
            crate::st(&ui).set_notices(slint::ModelRc::default());
            watch();
        }
    });
}

/// Its time is up: it goes, unless a menu or the reaction picker for one of its messages is
/// open (then it waits for them, and stays the shortest time more).
fn time_up(ui: &crate::AppWindow) {
    let s = crate::st(ui);
    let busy = PICKED.with(|p| p.borrow().as_ref().is_some_and(|p| p.island)) && (s.get_react_for() == crate::NOTICE_REACT || s.get_show_ctx_menu());
    if !busy {
        away(ui);
        return;
    }
    let w = ui.as_weak();
    let min = std::time::Duration::from_millis(range(&s).0.max(1000));
    CLOCK.with(|c| {
        c.start(slint::TimerMode::SingleShot, min, move || {
            if let Some(ui) = w.upgrade() {
                time_up(&ui);
            }
        })
    });
}

thread_local! {
    /// The messages followed for the island, by (account, room): what the accounts were told.
    static WATCHING: RefCell<std::collections::HashMap<(String, String), Vec<String>>> = RefCell::new(Default::default());
    /// The message a menu or the reaction picker opened from the island (or Home's inbox) is
    /// about.
    static PICKED: RefCell<Option<Picked>> = const { RefCell::new(None) };
    /// Home's inbox, while it's on screen: the messages of its first rows, (account, room,
    /// ID), followed as the island's are; and those messages as their chats have them now.
    static INBOX: RefCell<(Vec<(String, String, String)>, std::collections::HashMap<(String, String), crate::Message>)> = RefCell::new(Default::default());
}
use std::cell::RefCell;

/// The accounts follow the messages the island and Home's inbox show (their reactions), and
/// stop following those they don't any more.
fn watch() {
    let mut want: std::collections::HashMap<(String, String), Vec<String>> = ISLAND.with(|i| {
        let i = i.borrow();
        let mut w = std::collections::HashMap::new();
        for g in i.groups.iter().filter(|_| !i.closing) {
            let ev: Vec<String> = g.lines.iter().map(|l| l.event.clone()).filter(|e| !e.is_empty()).collect();
            if !ev.is_empty() {
                w.insert((g.account.clone(), g.room.clone()), ev);
            }
        }
        w
    });
    INBOX.with(|x| {
        for (account, room, event) in &x.borrow().0 {
            let ev = want.entry((account.clone(), room.clone())).or_default();
            if !ev.contains(event) {
                ev.push(event.clone());
            }
        }
    });
    WATCHING.with(|w| {
        let mut w = w.borrow_mut();
        for (k, _) in w.iter().filter(|(k, _)| !want.contains_key(*k)) {
            crate::backend::watch(&k.0, &k.1, vec![]);
        }
        for (k, ev) in &want {
            if w.get(k) != Some(ev) {
                crate::backend::watch(&k.0, &k.1, ev.clone());
            }
        }
        *w = want;
    });
    // what is no longer shown is forgotten
    ISLAND.with(|i| {
        let mut i = i.borrow_mut();
        let keep: std::collections::HashSet<(String, String)> = i.groups.iter().flat_map(|g| g.lines.iter().map(|l| (g.account.clone(), l.event.clone()))).collect();
        i.msgs.retain(|k, _| keep.contains(k));
    });
}

/// The account's followed messages in `room`, as they are now (`Event::Watched`): the island
/// shows their reactions.
/// `true`: Home's inbox shows one of them (it's shown again).
pub fn watched(ui: &crate::AppWindow, account: &str, msgs: Vec<crate::Message>) -> bool {
    let inbox = INBOX.with(|x| {
        let mut x = x.borrow_mut();
        let mut changed = false;
        for m in &msgs {
            if x.0.iter().any(|w| w.0 == account && w.2 == m.id.as_str()) {
                x.1.insert((account.to_string(), m.id.to_string()), m.clone());
                changed = true;
            }
        }
        changed
    });
    let changed = ISLAND.with(|i| {
        let mut i = i.borrow_mut();
        let shown = |i: &Island, id: &str| i.groups.iter().any(|g| g.account == account && g.lines.iter().any(|l| l.event == id));
        let mut changed = false;
        for m in msgs {
            if shown(&i, m.id.as_str()) {
                i.msgs.insert((account.to_string(), m.id.to_string()), m);
                changed = true;
            }
        }
        changed && !i.closing
    });
    if changed && crate::st(ui).get_notice_on() {
        put(ui);
    }
    inbox
}

/// Home's inbox on screen follows these messages (account, room, ID); none: it isn't.
pub fn inbox_watch(want: Vec<(String, String, String)>) {
    let same = INBOX.with(|x| {
        let mut x = x.borrow_mut();
        if x.0 == want {
            return true;
        }
        x.1.retain(|k, _| want.iter().any(|w| w.0 == k.0 && w.2 == k.1));
        x.0 = want;
        false
    });
    if !same {
        watch();
    }
}

/// An inbox message as its chat has it now, if it's followed and its account said.
pub fn inbox_msg(account: &str, event: &str) -> Option<crate::Message> {
    INBOX.with(|x| x.borrow().1.get(&(account.to_string(), event.to_string())).cloned())
}

/// A message the island shows: where it is, its ID and text, and the message itself once its
/// account has said what it is (`watched`).
#[derive(Clone)]
pub struct Picked {
    /// the island's (not Home's inbox's): its menu can put it away
    pub island: bool,
    pub account: String,
    pub room: String,
    pub event: String,
    pub text: String,
    pub msg: Option<crate::Message>,
}

/// The island's `chat`-th chat's `line`-th message (-1: its latest).
pub fn line_at(chat: i32, line: i32) -> Option<Picked> {
    ISLAND.with(|i| {
        let i = i.borrow();
        let g = i.groups.get(usize::try_from(chat).ok()?)?;
        let l = if line < 0 { g.lines.last()? } else { g.lines.get(line as usize)? };
        Some(Picked {
            island: true,
            account: g.account.clone(),
            room: g.room.clone(),
            event: l.event.clone(),
            text: l.text.clone(),
            msg: i.msgs.get(&(g.account.clone(), l.event.clone())).cloned(),
        })
    })
}

/// A menu or the reaction picker opens for this message (`None`: they closed).
pub fn pick(p: Option<Picked>) {
    PICKED.with(|x| *x.borrow_mut() = p);
}

pub fn picked() -> Option<Picked> {
    PICKED.with(|x| x.borrow().clone())
}

/// Whether the message has your reaction `key`.
pub fn reacted(p: &Picked, key: &str) -> bool {
    p.msg.as_ref().is_some_and(|m| slint::Model::iter(&m.reactions).any(|r| r.emoji == key && r.mine))
}

/// The island's `i`-th chat was clicked: it opens (and with it, its notifications go:
/// `seen`).
pub fn island_open(i: i32) {
    let at = ISLAND.with(|x| x.borrow().groups.get(i.max(0) as usize).map(|g| (g.account.clone(), g.room.clone())));
    if let Some((account, room)) = at {
        crate::open_room(&account, &room);
    }
}

/// The island's `i`-th chat was dismissed (a middle click): it goes, the others stay (the
/// island closes if it was all it showed).
pub fn island_dismiss(ui: &crate::AppWindow, i: i32) {
    let gone = ISLAND.with(|x| {
        let mut x = x.borrow_mut();
        let at = i.max(0) as usize;
        if x.closing || at >= x.groups.len() {
            return false;
        }
        x.groups.remove(at);
        true
    });
    if gone {
        put(ui);
    }
}

/// The account's chat `room` was dismissed from its menu: it goes, the others stay.
pub fn dismiss_chat(ui: &crate::AppWindow, account: &str, room: &str) {
    let at = ISLAND.with(|x| x.borrow().groups.iter().position(|g| g.account == account && g.room == room));
    if let Some(i) = at {
        island_dismiss(ui, i as i32);
    }
}

/// The account's chat `room` is on screen: its notifications leave the island (and the island
/// closes if they were all it showed).
pub fn seen(ui: &crate::AppWindow, account: &str, room: &str) {
    let base = |r: &str| zeux_core::split_thread(r).0.to_string();
    let room = base(room);
    let changed = ISLAND.with(|i| {
        let mut i = i.borrow_mut();
        if i.closing {
            return false;
        }
        let before = i.groups.len();
        i.groups.retain(|g| !(g.account == account && base(&g.room) == room));
        i.groups.len() != before
    });
    if changed {
        put(ui);
    }
}

/// Zeux's own picture as a file, for the desktop's notifications.
#[cfg_attr(target_os = "android", allow(dead_code))]
fn logo() -> Option<std::path::PathBuf> {
    let dir = crate::prefs::config_dir()?.join("cache").join("notify");
    let path = dir.join("zeux.png");
    if !path.exists() {
        std::fs::create_dir_all(&dir).ok()?;
        std::fs::write(&path, include_bytes!("../ui/icons/zeux.png")).ok()?;
    }
    Some(path)
}

/// Shows them (off the UI thread: the desktop's notification service can take a moment).
/// A click on one opens its chat and brings the window up; one whose message is known has
/// `reactions` as actions too (dunst lists them in its context menu), each putting that
/// reaction on it. Each waits for that on a thread of its own, until it's used or goes away.
#[cfg(not(any(windows, target_os = "android")))]
pub fn show(notes: Vec<Note>, reactions: Vec<String>) {
    if notes.is_empty() {
        return;
    }
    // (actions are Linux's and the BSDs' only)
    let _ = &reactions;
    std::thread::spawn(move || {
        let logo = logo().and_then(|p| Some(p.to_str()?.to_string())).unwrap_or_else(|| "zeux".into());
        for n in notes {
            let mut x = notify_rust::Notification::new();
            x.appname("Zeux").summary(&n.title).body(&n.body);
            #[cfg(not(target_os = "macos"))]
            // the sound is the app's own (Settings → Notifications → Sound), not the desktop's
            x.icon(&logo).hint(notify_rust::Hint::Category("im.received".into())).hint(notify_rust::Hint::SuppressSound(true));
            #[cfg(target_os = "macos")]
            let _ = &logo;
            #[cfg(not(target_os = "macos"))]
            if let Some(p) = n.picture.as_ref().and_then(|p| p.to_str()) {
                // a file:// URI, as the notification spec asks
                x.image_path(&format!("file://{p}"));
            }
            #[cfg(not(target_os = "macos"))]
            x.action("default", "Open");
            #[cfg(not(target_os = "macos"))]
            if !n.event.is_empty() {
                for k in &reactions {
                    x.action(&format!("react:{k}"), k);
                }
            }
            let shown = match x.show() {
                Ok(h) => h,
                Err(e) => {
                    eprintln!("zeux: couldn't show a notification: {e}");
                    return;
                }
            };
            #[cfg(not(target_os = "macos"))]
            {
                let (account, room, event) = (n.account, n.room, n.event);
                std::thread::spawn(move || {
                    shown.wait_for_action(|action| {
                        // (a click, not "__closed")
                        if action == "default" {
                            let _ = slint::invoke_from_event_loop(move || crate::open_room(&account, &room));
                        } else if let Some(k) = action.strip_prefix("react:") {
                            let k = k.to_string();
                            let _ = slint::invoke_from_event_loop(move || crate::react_from_popup(&account, &room, &event, &k));
                        }
                    });
                });
            }
            #[cfg(target_os = "macos")]
            let _ = shown;
        }
    });
}

/// Shows them: one for each chat, its newest. A tap opens the chat; read in Zeux, it goes.
#[cfg(target_os = "android")]
pub fn show(notes: Vec<Note>, _reactions: Vec<String>) {
    for n in notes {
        let picture = n.picture.as_ref().map(|p| p.to_string_lossy()).unwrap_or_default();
        crate::android::note(&n.account, &n.room, &n.title, &n.body, &picture);
    }
}

/// Shows them (off the UI thread: Windows can take a moment). A click on one opens its chat and
/// brings the window up.
#[cfg(windows)]
pub fn show(notes: Vec<Note>, _reactions: Vec<String>) {
    use tauri_winrt_notification::{IconCrop, Toast};
    if notes.is_empty() {
        return;
    }
    std::thread::spawn(move || {
        static KNOWN: std::sync::Once = std::sync::Once::new();
        KNOWN.call_once(introduce);
        for n in notes {
            let (account, room) = (n.account, n.room);
            // (the sound is the app's own: Settings → Notifications → Sound)
            let mut t = Toast::new(WINDOWS_ID).title(&plain(&n.title)).text1(&plain(&n.body)).sound(None).on_activated(move |_| {
                let (account, room) = (account.clone(), room.clone());
                let _ = slint::invoke_from_event_loop(move || crate::open_room(&account, &room));
                Ok(())
            });
            if let Some(p) = &n.picture {
                t = t.icon(p, IconCrop::Circular, &plain(&n.name));
            }
            if let Err(e) = t.show() {
                eprintln!("zeux: couldn't show a notification: {e}");
                return;
            }
        }
    });
}

/// Who Zeux is to Windows' notifications.
#[cfg(windows)]
const WINDOWS_ID: &str = "Zeux";

/// Windows shows a notification only from a program it knows, by the name and with the picture
/// that are written down here (there's no installer that would have done it).
#[cfg(windows)]
fn introduce() {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegSetKeyValueW};
    let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let key = wide(&format!("Software\\Classes\\AppUserModelId\\{WINDOWS_ID}"));
    let logo = logo().map(|p| p.display().to_string()).unwrap_or_default();
    for (name, value) in [("DisplayName", "Zeux"), ("IconUri", logo.as_str())] {
        let (name, value) = (wide(name), wide(value));
        // SAFETY: the strings end with a zero, and the length is the value's in bytes
        let r = unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), REG_SZ, value.as_ptr().cast(), (value.len() * 2) as u32) };
        if r != 0 {
            eprintln!("zeux: Windows didn't take who its notifications are from (error {r})");
        }
    }
}

/// A text without what XML can't have (control characters: Windows would show nothing at all).
#[cfg_attr(not(windows), allow(dead_code))]
fn plain(t: &str) -> String {
    t.chars().filter(|c| !c.is_control() || *c == '\n').collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_windows_takes() {
        assert_eq!(plain("hi\u{1f} there\nyou\0 & <b>"), "hi there\nyou & <b>");
    }
    use zeux_core::{ChannelInfo, ChannelKind};

    fn dm(room: &str, unread: u32, muted: bool) -> DmInfo {
        DmInfo { room: room.into(), name: room.to_uppercase(), unread, muted, ..Default::default() }
    }

    fn server(mentions: u32) -> ServerInfo {
        let ch = ChannelInfo { id: "!r".into(), name: "general".into(), kind: ChannelKind::Text, mentions, ..Default::default() };
        ServerInfo { id: "s".into(), name: "Space".into(), channels: vec![ch], ..Default::default() }
    }

    const ALL: Opts = Opts { text: true, first_only: false };
    const FIRST: Opts = Opts { text: true, first_only: true };

    #[test]
    fn a_word_notifies_where_only_mentions_do() {
        let room = |said: &str, event: &str, muted: bool| {
            let mut s = server(0);
            let c = &mut s.channels[0];
            (c.preview, c.last_event, c.unread, c.mentions_only, c.muted) = (said.into(), event.into(), true, true, muted);
            vec![s]
        };
        let words = words_of(" Zeux, ana ,");
        assert_eq!(words, ["zeux", "ana"]);
        let n = |now: &[ServerInfo]| with_words(Some(&room("Luka: hi", "$1", false)), now, &words, true, &[]);
        assert_eq!(n(&room("Luka: is ZEUX out?", "$2", false)).len(), 1);
        // part of another word, who wrote it, a muted room, and a message seen before
        assert!(n(&room("Luka: a banana", "$2", false)).is_empty());
        assert!(n(&room("Ana: hello", "$2", false)).is_empty());
        assert!(n(&room("Luka: zeux", "$2", true)).is_empty());
        assert!(n(&room("Luka: zeux", "$1", false)).is_empty());
        // no list before: nothing is news
        assert!(with_words(None, &room("Luka: zeux", "$2", false), &words, true, &[]).is_empty());
    }

    #[test]
    fn quiet_hours_go_over_midnight() {
        assert_eq!(quiet_hours("22:00-8:00"), Some((1320, 480)));
        assert_eq!(quiet_hours(" 22 – 8.30 "), Some((1320, 510)));
        assert_eq!(quiet_hours("25-8"), None);
        assert_eq!(quiet_hours("8-8"), None);
        assert_eq!(quiet_hours("night"), None);
        let q = |t: &str, now: u32| is_quiet(quiet_hours(t).unwrap(), now);
        assert!(q("22-8", 23 * 60) && q("22-8", 0) && q("22-8", 479) && !q("22-8", 480));
        assert!(q("13-14", 13 * 60) && !q("13-14", 14 * 60));
        assert_eq!(quiet_means("22-8"), "From 22:00 to 08:00 the next day");
        assert_eq!(quiet_means("x"), "");
    }

    #[test]
    fn first_list_is_quiet() {
        assert!(changes(None, &[server(3)], &[dm("a", 2, false)], ALL).is_empty());
    }

    #[test]
    fn once_per_chat_until_read() {
        let (s1, d1) = (vec![server(1)], vec![dm("a", 1, false)]);
        let (s2, d2) = (vec![server(2)], vec![dm("a", 2, false)]);
        let popups = |n: Vec<Note>| n.iter().filter(|n| n.popup).count();
        // the second message while the first waits: no pop-up (the island has it); every one
        // without the setting
        assert_eq!(changes(Some((&s1, &d1)), &s2, &d2, FIRST).len(), 2);
        assert_eq!(popups(changes(Some((&s1, &d1)), &s2, &d2, FIRST)), 0);
        assert_eq!(popups(changes(Some((&s1, &d1)), &s2, &d2, ALL)), 2);
        // read, then a new one: it says so again
        let (s0, d0) = (vec![server(0)], vec![dm("a", 0, false)]);
        assert_eq!(popups(changes(Some((&s0, &d0)), &s1, &d1, FIRST)), 2);
    }

    #[test]
    fn new_dm_and_mention() {
        let (s0, d0) = (vec![server(0)], vec![dm("a", 0, false), dm("b", 0, true)]);
        let notes = changes(Some((&s0, &d0)), &[server(1)], &[dm("a", 1, false), dm("b", 5, true)], ALL);
        let titles: Vec<&str> = notes.iter().map(|n| n.title.as_str()).collect();
        assert_eq!(titles, ["A", "general · Space"]);
    }

    #[test]
    fn room_on_all_messages() {
        let room = |unread: bool, ts_ms: u64, mentions_only: bool| {
            let mut s = server(0);
            s.channels[0].unread = unread;
            s.channels[0].ts_ms = ts_ms;
            s.channels[0].mentions_only = mentions_only;
            vec![s]
        };
        // every message, the second too while the first waits
        assert_eq!(changes(Some((&room(false, 1, false), &[])), &room(true, 2, false), &[], ALL).len(), 1);
        assert_eq!(changes(Some((&room(true, 2, false), &[])), &room(true, 3, false), &[], ALL).len(), 1);
        assert!(changes(Some((&room(true, 2, false), &[])), &room(true, 3, false), &[], FIRST).iter().all(|n| !n.popup));
        // only mentions: the rest wait unread
        assert!(changes(Some((&room(false, 1, true), &[])), &room(true, 2, true), &[], ALL).is_empty());
    }

    #[test]
    fn the_same_text_twice_is_two_messages() {
        let mut d1 = dm("a", 1, false);
        (d1.preview, d1.last_event) = ("e".into(), "$1".into());
        let mut d2 = dm("a", 2, false);
        (d2.preview, d2.last_event) = ("e".into(), "$2".into());
        let n = changes(Some((&[], std::slice::from_ref(&d1))), &[], std::slice::from_ref(&d2), ALL);
        assert!(n.len() == 1 && n[0].fresh && n[0].event == "$2");
        // counted first, its line after: the line still catches up
        let mut d3 = d1.clone();
        d3.unread = 2;
        let n = changes(Some((&[], std::slice::from_ref(&d3))), &[], std::slice::from_ref(&d2), ALL);
        assert!(n.len() == 1 && n[0].late.is_some() && n[0].event == "$2");
    }

    #[test]
    fn read_is_quiet() {
        let (s0, d0) = (vec![server(2)], vec![dm("a", 3, false)]);
        assert!(changes(Some((&s0, &d0)), &[server(0)], &[dm("a", 0, false)], ALL).is_empty());
    }

    #[test]
    fn dm_text_or_not() {
        let d0 = vec![dm("a", 0, false)];
        let mut d1 = dm("a", 2, false);
        d1.preview = "hey, are you there?".into();
        let n = changes(Some((&[], &d0)), &[], std::slice::from_ref(&d1), ALL);
        assert_eq!((n[0].title.as_str(), n[0].body.as_str()), ("A (2)", "hey, are you there?"));
        let n = changes(Some((&[], &d0)), &[], &[d1], Opts { text: false, first_only: false });
        assert_eq!((n[0].title.as_str(), n[0].body.as_str()), ("A", "2 new messages"));
        assert_eq!(short("abcdef", 3), "abc…");
    }

    fn note(account: &str, room: &str, body: &str) -> Note {
        Note {
            title: room.to_uppercase(),
            body: body.into(),
            room: room.into(),
            event: String::new(),
            account: account.into(),
            avatar: String::new(),
            picture: None,
            name: room.to_uppercase(),
            mention: false,
            popup: true,
            fresh: true,
            late: None,
        }
    }

    #[test]
    fn read_time_follows_the_text() {
        let ms = |t: &str| read_time(t, 4000, 10000).as_millis();
        assert_eq!(ms("hi"), 4000);
        assert_eq!(ms(&"word ".repeat(200)), 10000);
        let mid = ms(&"x".repeat(80));
        assert!(mid > 4000 && mid < 10000);
    }

    #[test]
    fn island_groups_by_chat() {
        let t = std::time::Instant::now();
        let mut i = Island::default();
        let at = |s: u64| t + std::time::Duration::from_secs(s);
        for (s, (room, body)) in [("a", "1"), ("a", "2"), ("b", "x"), ("a", "3"), ("a", "4")].into_iter().enumerate() {
            i.add(note("acc", room, body), at(s as u64), 3, 3);
        }
        let shown: Vec<(&str, Vec<&str>)> = i.groups.iter().map(|g| (g.room.as_str(), g.lines.iter().map(|l| l.text.as_str()).collect())).collect();
        // the first chat on top, its newest three; the next under it, where it came
        assert_eq!(shown, [("a", vec!["2", "3", "4"]), ("b", vec!["x"])]);
        // as many chats as set: the one longest without a new message goes
        i.add(note("acc", "c", "y"), at(10), 2, 3);
        assert_eq!(i.groups.iter().map(|g| g.room.as_str()).collect::<Vec<_>>(), ["a", "c"]);
        // another account's chat of the same name is another chat
        i.add(note("other", "c", "z"), t, 3, 3);
        assert_eq!(i.groups.len(), 3);
    }

    #[test]
    fn a_late_last_line_puts_its_message_right() {
        let mut d0 = dm("a", 0, false);
        d0.preview = "before".into();
        // counted, its last line still the one before: not fresh
        let mut d1 = dm("a", 1, false);
        d1.preview = "before".into();
        let n = changes(Some((&[], std::slice::from_ref(&d0))), &[], std::slice::from_ref(&d1), ALL);
        assert!(n.len() == 1 && !n[0].fresh && n[0].late.is_none());
        // the line catches up: a late one, with what it said before
        let mut d2 = dm("a", 1, false);
        d2.preview = "hello".into();
        let late = changes(Some((&[], std::slice::from_ref(&d1))), &[], std::slice::from_ref(&d2), ALL);
        assert!(late.len() == 1 && late[0].late == Some(("before".into(), true)) && !late[0].popup);
        // in the island: the stale line takes it
        let t = std::time::Instant::now();
        let mut i = Island::default();
        let mut stale = note("", "a", "before");
        stale.fresh = false;
        i.add(stale, t, 3, 3);
        let mut l = note("", "a", "hello");
        l.late = Some(("before".into(), true));
        assert!(i.late(l, t, 3, 3));
        assert_eq!(i.groups[0].lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(), ["hello"]);
        // again: shown already, nothing; a newer one counted with an older line: its own
        let mut l = note("", "a", "hello");
        l.late = Some(("before".into(), true));
        assert!(!i.late(l, t, 3, 3));
        let mut l = note("", "a", "third");
        l.late = Some(("hello".into(), true));
        assert!(i.late(l, t, 3, 3));
        assert_eq!(i.groups[0].lines.len(), 2);
        // a room's line that isn't a mention: nothing
        let mut l = note("", "r", "chatter");
        l.late = Some(("x".into(), false));
        assert!(!i.late(l, t, 3, 3));
    }

    #[test]
    fn mention_text_or_not() {
        let mut s1 = server(1);
        s1.channels[0].preview = "Ana: @me look at this".into();
        let n = changes(Some((&[server(0)], &[])), std::slice::from_ref(&s1), &[], ALL);
        assert_eq!(n[0].body, "Ana: @me look at this");
        let n = changes(Some((&[server(0)], &[])), &[s1], &[], Opts { text: false, first_only: false });
        assert_eq!(n[0].body, "You were mentioned");
    }
}
