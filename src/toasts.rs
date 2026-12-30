//! Windows' notifications: never a pile of them to close one by one.
//!
//! A chat has one, however many messages come: the next one takes its place, with how many there
//! are and the last few. At most `AT_ONCE` chats have their own; with more there's a single one
//! for all of them. They come at least `GAP` apart. All of them go once you're back in Zeux, and
//! one you close starts anew with the chat's next message. A call that comes in has its own,
//! gone when it stops ringing.

use crate::notify::Note;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows::Data::Xml::Dom::XmlDocument;
use windows::Foundation::TypedEventHandler;
use windows::UI::Notifications::{ToastDismissalReason, ToastDismissedEventArgs, ToastNotification, ToastNotificationManager};
use windows::core::HSTRING;

const AT_ONCE: usize = 2;
const GAP: Duration = Duration::from_millis(1500);
/// How many of a chat's messages it shows.
const LINES: usize = 3;

type Key = (String, String);

struct Chat {
    key: Key,
    title: String,
    name: String,
    lines: Vec<String>,
    count: usize,
    picture: Option<std::path::PathBuf>,
    /// something came since it was shown
    new: bool,
}

/// What a notification shows, and the chat a click opens.
#[derive(Clone, Debug, PartialEq)]
struct Toast {
    tag: String,
    title: String,
    text: String,
    picture: Option<std::path::PathBuf>,
    opens: Key,
}

/// The chats with something new since you were last in Zeux, the latest last.
#[derive(Default)]
struct Pile {
    chats: Vec<Chat>,
    /// one notification stands for all of them
    folded: bool,
}

const ALL: &str = "all";
const CALL: &str = "call";

/// A name for the chat's notification: Windows takes 64 characters.
fn tag((account, room): &Key) -> String {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    (account, room).hash(&mut h);
    format!("{:016x}", h.finish())
}

impl Pile {
    fn add(&mut self, n: Note) {
        let key = (n.account, n.room);
        let mut c = match self.chats.iter().position(|c| c.key == key) {
            Some(i) => self.chats.remove(i),
            None => Chat { key, title: String::new(), name: String::new(), lines: vec![], count: 0, picture: None, new: true },
        };
        (c.title, c.name, c.new) = (n.title, n.name, true);
        c.count += 1;
        c.picture = n.picture.or(c.picture);
        // ("New message", when the text isn't shown, once)
        if c.lines.last() != Some(&n.body) {
            c.lines.push(n.body);
        }
        if c.lines.len() > LINES {
            c.lines.remove(0);
        }
        self.chats.push(c);
    }

    /// What to show now, and which to take away first.
    fn plan(&mut self) -> (Vec<Toast>, Vec<String>) {
        if !self.chats.iter().any(|c| c.new) {
            return (vec![], vec![]);
        }
        let mut gone = vec![];
        if self.chats.len() > AT_ONCE && !self.folded {
            gone = self.chats.iter().map(|c| tag(&c.key)).collect();
            self.folded = true;
        }
        let show = if self.folded { vec![self.of_all()] } else { self.chats.iter().filter(|c| c.new).map(of_one).collect() };
        self.chats.iter_mut().for_each(|c| c.new = false);
        (show, gone)
    }

    fn of_all(&self) -> Toast {
        let n: usize = self.chats.iter().map(|c| c.count).sum();
        let named = |c: &Chat| if c.count > 1 { format!("{} ({})", c.name, c.count) } else { c.name.clone() };
        let mut text = self.chats.iter().rev().take(4).map(named).collect::<Vec<_>>().join(", ");
        if self.chats.len() > 4 {
            text.push_str(&format!(" and {} more", self.chats.len() - 4));
        }
        let title = format!("{n} new messages in {} chats", self.chats.len());
        Toast { tag: ALL.into(), title, text, picture: None, opens: self.chats.last().map(|c| c.key.clone()).unwrap_or_default() }
    }

    /// The user closed one.
    fn closed(&mut self, t: &str) {
        if t == ALL {
            *self = Pile::default();
        } else {
            self.chats.retain(|c| tag(&c.key) != t);
        }
    }
}

fn of_one(c: &Chat) -> Toast {
    let title = if c.count > 1 { format!("{} · {} new", c.title, c.count) } else { c.title.clone() };
    Toast { tag: tag(&c.key), title, text: c.lines.join("\n"), picture: c.picture.clone(), opens: c.key.clone() }
}

enum Say {
    New(Vec<Note>),
    Call(Note),
    CallOver,
    /// You're back in Zeux.
    Seen,
    Closed(String),
}

static TO: OnceLock<Mutex<Sender<Say>>> = OnceLock::new();

fn say(s: Say) {
    let to = TO.get_or_init(|| {
        let (tx, rx) = channel();
        let _ = std::thread::Builder::new().name("zeux-toasts".into()).spawn(move || work(rx));
        Mutex::new(tx)
    });
    let _ = to.lock().unwrap().send(s);
}

pub fn show(notes: Vec<Note>) {
    if !notes.is_empty() {
        say(Say::New(notes));
    }
}

pub fn call(note: Note) {
    say(Say::Call(note));
}

pub fn call_over() {
    if TO.get().is_some() {
        say(Say::CallOver);
    }
}

pub fn seen() {
    if TO.get().is_some() {
        say(Say::Seen);
    }
}

/// Zeux closes: a click on one couldn't open anything any longer.
pub fn quit() {
    if TO.get().is_some() {
        clear();
    }
}

fn clear() {
    let _ = ToastNotificationManager::History().and_then(|h| h.ClearWithId(&HSTRING::from(crate::notify::WINDOWS_ID)));
}

/// Its own thread: Windows can take a moment for each.
fn work(rx: Receiver<Say>) {
    crate::notify::introduce();
    // (what one that crashed left)
    clear();
    let mut pile = Pile::default();
    let mut last: Option<Instant> = None;
    let mut waits = false;
    loop {
        let left = last.map_or(Duration::ZERO, |l| GAP.saturating_sub(l.elapsed()));
        let next = if waits { rx.recv_timeout(left) } else { rx.recv().map_err(|_| RecvTimeoutError::Disconnected) };
        match next {
            Ok(Say::New(notes)) => {
                notes.into_iter().for_each(|n| pile.add(n));
                waits = true;
                if last.is_some_and(|l| l.elapsed() < GAP) {
                    continue;
                }
            }
            Ok(Say::Call(n)) => {
                put(&Toast { tag: CALL.into(), title: n.title, text: n.body, picture: n.picture, opens: (n.account, n.room) });
                continue;
            }
            Ok(Say::CallOver) => {
                take(CALL);
                continue;
            }
            Ok(Say::Seen) => {
                if !pile.chats.is_empty() {
                    clear();
                }
                (pile, waits) = (Pile::default(), false);
                continue;
            }
            Ok(Say::Closed(t)) => {
                pile.closed(&t);
                continue;
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        waits = false;
        let (show, gone) = pile.plan();
        gone.iter().for_each(|t| take(t));
        if !show.is_empty() {
            show.iter().for_each(put);
            last = Some(Instant::now());
        }
    }
}

const GROUP: &str = "zeux";

fn take(tag: &str) {
    let _ = ToastNotificationManager::History().and_then(|h| h.RemoveGroupedTagWithId(&tag.into(), &GROUP.into(), &crate::notify::WINDOWS_ID.into()));
}

fn put(t: &Toast) {
    if let Err(e) = try_put(t) {
        eprintln!("zeux: couldn't show a notification: {e}");
    }
}

fn try_put(t: &Toast) -> windows::core::Result<()> {
    let xml = XmlDocument::new()?;
    xml.LoadXml(&HSTRING::from(xml_of(t)))?;
    let toast = ToastNotification::CreateToastNotification(&xml)?;
    toast.SetTag(&HSTRING::from(&t.tag))?;
    toast.SetGroup(&HSTRING::from(GROUP))?;
    let opens = t.opens.clone();
    toast.Activated(&TypedEventHandler::new(move |_, _| {
        let (account, room) = opens.clone();
        let _ = slint::invoke_from_event_loop(move || crate::open_room(&account, &room));
        Ok(())
    }))?;
    let tag = t.tag.clone();
    toast.Dismissed(&TypedEventHandler::new(move |_, e: windows::core::Ref<ToastDismissedEventArgs>| {
        // (not when its time is up: it's still in Windows' list then)
        if e.as_ref().is_some_and(|e| e.Reason().is_ok_and(|r| r == ToastDismissalReason::UserCanceled)) {
            say(Say::Closed(tag.clone()));
        }
        Ok(())
    }))?;
    ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(crate::notify::WINDOWS_ID))?.Show(&toast)
}

/// As Windows wants it. The sound is the app's own (Settings → Notifications).
fn xml_of(t: &Toast) -> String {
    let e = |s: &str| crate::notify::plain(s).replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;");
    let picture = t.picture.as_ref().map(|p| format!(r#"<image placement="appLogoOverride" hint-crop="circle" src="{}"/>"#, e(&p.display().to_string()))).unwrap_or_default();
    format!(
        r#"<toast><visual><binding template="ToastGeneric">{picture}<text hint-maxLines="1">{}</text><text>{}</text></binding></visual><audio silent="true"/></toast>"#,
        e(&t.title),
        e(&t.text)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(room: &str, body: &str) -> Note {
        Note { title: room.to_uppercase(), name: room.to_uppercase(), body: body.into(), room: room.into(), account: "matrix/me".into(), ..Default::default() }
    }

    #[test]
    fn a_chat_has_one_and_many_chats_have_one() {
        let mut p = Pile::default();
        p.add(note("ana", "hi"));
        let (show, gone) = p.plan();
        assert_eq!((show.len(), gone.len()), (1, 0));
        assert_eq!((show[0].title.as_str(), show[0].text.as_str()), ("ANA", "hi"));
        let ana = show[0].tag.clone();
        // more from the same chat: in the same one's place, with the last few
        for i in 1..=5 {
            p.add(note("ana", &format!("m{i}")));
        }
        let (show, _) = p.plan();
        assert_eq!(show.len(), 1);
        assert_eq!((show[0].tag.as_str(), show[0].title.as_str(), show[0].text.as_str()), (ana.as_str(), "ANA · 6 new", "m3\nm4\nm5"));
        assert_eq!(p.plan().0, []);
        // a second chat has its own, a third makes it one for all
        p.add(note("bane", "yo"));
        let (show, gone) = p.plan();
        assert_eq!((show.len(), gone.len(), show[0].title.as_str()), (1, 0, "BANE"));
        p.add(note("cveta", "hey"));
        let (show, gone) = p.plan();
        assert_eq!(gone.len(), 3);
        assert_eq!(show.len(), 1);
        assert_eq!((show[0].title.as_str(), show[0].text.as_str()), ("8 new messages in 3 chats", "CVETA, BANE, ANA (6)"));
        assert_eq!(show[0].opens.1, "cveta");
        // and it stays that one
        p.add(note("ana", "again"));
        let (show, gone) = p.plan();
        assert_eq!((show.len(), gone.len(), show[0].tag.as_str(), show[0].opens.1.as_str()), (1, 0, ALL, "ana"));
        // closed: from the start
        p.closed(ALL);
        p.add(note("ana", "new"));
        assert_eq!(p.plan().0[0].title, "ANA");
    }

    #[test]
    fn closing_a_chats_own_starts_its_count_anew() {
        let mut p = Pile::default();
        for _ in 0..3 {
            p.add(note("ana", "New message"));
        }
        let t = p.plan().0.remove(0);
        assert_eq!((t.title.as_str(), t.text.as_str()), ("ANA · 3 new", "New message"));
        p.closed(&t.tag);
        p.add(note("ana", "hi"));
        assert_eq!(p.plan().0[0].title, "ANA");
    }

    #[test]
    fn what_windows_reads() {
        let t = Toast { tag: "a".into(), title: "A & <B>".into(), text: "x\u{1f}\ny".into(), picture: Some("C:\\a\\\u{161}.png".into()), opens: Key::default() };
        let xml = xml_of(&t);
        assert!(xml.contains("A &amp; &lt;B&gt;") && xml.contains("<text>x\ny</text>"));
        XmlDocument::new().unwrap().LoadXml(&HSTRING::from(xml)).unwrap();
    }

    /// Shows real ones on this computer: `cargo test … -- --ignored windows_has_two_at_most`.
    #[test]
    #[ignore]
    fn windows_has_two_at_most() {
        let there = || ToastNotificationManager::History().unwrap().GetHistoryWithId(&HSTRING::from(crate::notify::WINDOWS_ID)).unwrap().Size().unwrap();
        for i in 0..12 {
            show(vec![note(["ana", "bane"][i % 2], &format!("try {i}"))]);
            std::thread::sleep(Duration::from_millis(100));
        }
        std::thread::sleep(GAP * 2);
        assert_eq!(there(), 2);
        show(vec![note("cveta", "try"), note("dule", "try")]);
        std::thread::sleep(GAP * 2);
        assert_eq!(there(), 1);
        seen();
        std::thread::sleep(GAP);
        assert_eq!(there(), 0);
    }
}
