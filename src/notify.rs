//! System notifications: a new direct message, or a mention anywhere.
//!
//! Worked out from the accounts' room lists (each `Servers` event against the one before):
//! a DM's unread count going up, or a room's mention count. Muted rooms say nothing, and the
//! first list an account sends (on connect) is only remembered. A DM's shows its last message
//! (the room list's preview; Settings → Notifications → Message text turns that off); a mention
//! in a room shows where it was (the room list has no text for it). With "Once per chat" (on by
//! default) a chat says something only for its first new message: not again while what came
//! before still waits unread, so a busy chat can't flood you.

use zeux_core::{DmInfo, ServerInfo};

/// One notification: its title, its text, and the room it's about.
pub struct Note {
    pub title: String,
    pub body: String,
    /// the chat a click on it opens: the account's room
    pub room: String,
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
        let (unread, mentions) = before.map(|o| (o.unread, o.mentions)).unwrap_or((0, 0));
        // something it would have said something for already waits unread
        let waited = mentions > 0 || (unread > 0 && !d.mentions_only);
        // "Only @mentions": the rest wait in the list without a notification
        if (d.mentions > mentions || (d.unread > unread && !d.mentions_only)) && !(o.first_only && waited) {
            let n = d.unread.max(1);
            let count = if n == 1 { "New message".to_string() } else { format!("{n} new messages") };
            let said = d.preview.trim();
            v.push(Note {
                // with its text: the count beside the name once there are several
                title: if text && !said.is_empty() && n > 1 { format!("{} ({n})", d.name) } else { d.name.clone() },
                body: if text && !said.is_empty() { short(said, 300) } else { count },
                room: d.room.clone(),
                avatar: d.avatar.clone(),
                account: String::new(),
                picture: None,
                name: d.name.clone(),
                mention: false,
            });
        }
    }
    for s in servers {
        for ch in s.channels.iter().filter(|c| !c.muted && c.mentions > 0) {
            let before = old_servers.iter().flat_map(|o| o.channels.iter()).find(|o| o.id == ch.id).map(|o| o.mentions).unwrap_or(0);
            if ch.mentions > before && !(o.first_only && before > 0) {
                let said = ch.preview.trim();
                v.push(Note {
                    title: format!("{} · {}", ch.name, s.name),
                    body: if text && !said.is_empty() {
                        short(said, 300)
                    } else if ch.mentions == 1 {
                        "You were mentioned".into()
                    } else {
                        format!("{} mentions", ch.mentions)
                    },
                    room: ch.id.clone(),
                    avatar: s.avatar.clone(),
                    account: String::new(),
                    picture: None,
                    name: s.name.clone(),
                    mention: true,
                });
            }
        }
    }
    v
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

thread_local! {
    /// Those waiting for the title bar's island (it shows one at a time), and the chat of the
    /// one it shows
    static WAITING: std::cell::RefCell<std::collections::VecDeque<Note>> = const { std::cell::RefCell::new(std::collections::VecDeque::new()) };
    static SHOWN: std::cell::RefCell<Option<(String, String)>> = const { std::cell::RefCell::new(None) };
}

/// The most that wait for the island: older ones beyond it are dropped (they wait unread in
/// their chats anyway).
const WAIT_MAX: usize = 6;

/// With Zeux in front: they show in the title bar's search island, one after another.
pub fn island(ui: &crate::AppWindow, notes: Vec<Note>) {
    if notes.is_empty() {
        return;
    }
    WAITING.with(|w| {
        let mut w = w.borrow_mut();
        w.extend(notes);
        while w.len() > WAIT_MAX {
            w.pop_front();
        }
    });
    if !crate::st(ui).get_notice_on() {
        island_next(ui);
    }
}

/// The island's notification is gone: the next one, if any waits.
pub fn island_next(ui: &crate::AppWindow) {
    let Some(n) = WAITING.with(|w| w.borrow_mut().pop_front()) else {
        SHOWN.with(|s| *s.borrow_mut() = None);
        return;
    };
    let s = crate::st(ui);
    s.set_notice_title(n.title.into());
    s.set_notice_body(n.body.into());
    s.set_notice_avatar(crate::backend::avatar_key(&n.account, &n.avatar));
    s.set_notice_initials(crate::backend::initials(&n.name));
    s.set_notice_tone(crate::backend::person_color(&n.room));
    s.set_notice_square(n.mention);
    SHOWN.with(|x| *x.borrow_mut() = Some((n.account, n.room)));
    s.set_notice_on(true);
    s.set_notice_tick(s.get_notice_tick() + 1);
}

/// The island's notification was clicked: its chat opens.
pub fn island_open() {
    if let Some((account, room)) = SHOWN.with(|s| s.borrow().clone()) {
        crate::open_room(&account, &room);
    }
}

/// Shows them (off the UI thread: the desktop's notification service can take a moment).
/// A click on one opens its chat and brings the window up: each waits for that on a thread
/// of its own, until it's clicked or goes away.
pub fn show(notes: Vec<Note>) {
    if notes.is_empty() {
        return;
    }
    std::thread::spawn(move || {
        for n in notes {
            let mut x = notify_rust::Notification::new();
            x.appname("Zeux").summary(&n.title).body(&n.body);
            #[cfg(all(unix, not(target_os = "macos")))]
            // the sound is the app's own (Settings → Notifications → Sound), not the desktop's
            x.icon("zeux").hint(notify_rust::Hint::Category("im.received".into())).hint(notify_rust::Hint::SuppressSound(true));
            #[cfg(all(unix, not(target_os = "macos")))]
            if let Some(p) = n.picture.as_ref().and_then(|p| p.to_str()) {
                // a file:// URI, as the notification spec asks
                x.image_path(&format!("file://{p}"));
            }
            #[cfg(all(unix, not(target_os = "macos")))]
            x.action("default", "Open");
            let shown = match x.show() {
                Ok(h) => h,
                Err(e) => {
                    eprintln!("zeux: couldn't show a notification: {e}");
                    return;
                }
            };
            #[cfg(all(unix, not(target_os = "macos")))]
            {
                let (account, room) = (n.account, n.room);
                std::thread::spawn(move || {
                    shown.wait_for_action(|action| {
                        // (a click, not "__closed")
                        if action == "default" {
                            let _ = slint::invoke_from_event_loop(move || crate::open_room(&account, &room));
                        }
                    });
                });
            }
            #[cfg(not(all(unix, not(target_os = "macos"))))]
            drop(shown);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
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
    fn first_list_is_quiet() {
        assert!(changes(None, &[server(3)], &[dm("a", 2, false)], ALL).is_empty());
    }

    #[test]
    fn once_per_chat_until_read() {
        let (s1, d1) = (vec![server(1)], vec![dm("a", 1, false)]);
        let (s2, d2) = (vec![server(2)], vec![dm("a", 2, false)]);
        // the second message while the first waits: quiet; every one without the setting
        assert!(changes(Some((&s1, &d1)), &s2, &d2, FIRST).is_empty());
        assert_eq!(changes(Some((&s1, &d1)), &s2, &d2, ALL).len(), 2);
        // read, then a new one: it says so again
        let (s0, d0) = (vec![server(0)], vec![dm("a", 0, false)]);
        assert_eq!(changes(Some((&s0, &d0)), &s1, &d1, FIRST).len(), 2);
    }

    #[test]
    fn new_dm_and_mention() {
        let (s0, d0) = (vec![server(0)], vec![dm("a", 0, false), dm("b", 0, true)]);
        let notes = changes(Some((&s0, &d0)), &[server(1)], &[dm("a", 1, false), dm("b", 5, true)], ALL);
        let titles: Vec<&str> = notes.iter().map(|n| n.title.as_str()).collect();
        assert_eq!(titles, ["A", "general · Space"]);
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
