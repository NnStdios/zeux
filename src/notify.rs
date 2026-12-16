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
    /// for opening the chat from a click on the notification (not wired up yet)
    #[allow(dead_code)]
    pub room: String,
}

/// How the notifications read (Settings → Notifications).
#[derive(Clone, Copy)]
pub struct Opts {
    /// a DM's shows its text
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
            });
        }
    }
    for s in servers {
        for ch in s.channels.iter().filter(|c| !c.muted && c.mentions > 0) {
            let before = old_servers.iter().flat_map(|o| o.channels.iter()).find(|o| o.id == ch.id).map(|o| o.mentions).unwrap_or(0);
            if ch.mentions > before && !(o.first_only && before > 0) {
                v.push(Note {
                    title: format!("{} · {}", ch.name, s.name),
                    body: if ch.mentions == 1 { "You were mentioned".into() } else { format!("{} mentions", ch.mentions) },
                    room: ch.id.clone(),
                });
            }
        }
    }
    v
}

/// At most `max` characters of `t`, with … when cut.
fn short(t: &str, max: usize) -> String {
    match t.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", t[..i].trim_end()),
        None => t.to_string(),
    }
}

/// Shows them (off the UI thread: the desktop's notification service can take a moment).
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
            if let Err(e) = x.show() {
                eprintln!("zeux: couldn't show a notification: {e}");
                return;
            }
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
}
