//! What a platform's plugin and the browser's (`crates/zeux-web`) say to each other
//! (docs/PLAN.md §9.2). The browser is a part ([`crate::parts`]): one program for all the
//! platforms that need it, and Zeux passes on what they say. A plugin has it as
//! `zeux_plugin::web`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The browser's name, as `needs` in a manifest has it.
pub const PART: &str = "web";

/// What a page got, and what became of it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Seen {
    /// The page is at this address now.
    Address(String),
    Title(String),
    /// A WebSocket was opened.
    Socket { id: String, url: String },
    /// Something came over it (text as its bytes).
    Frame {
        id: String,
        #[serde(with = "crate::wire::base64")]
        data: Vec<u8>,
    },
    SocketClosed { id: String },
    /// A request was answered, and the answer is all there ([`Ask::Body`] reads it).
    Answer { id: String, url: String, status: u16 },
    /// The page itself couldn't be loaded.
    Failed { url: String, error: String },
    /// It has the microphone now, or no more: only in a call can it ([`Ask::Call`]).
    Microphone(bool),
    /// Its process ended (a crash, or no memory left).
    Crashed(String),
    /// There is no browser: it isn't installed, can't start, or stopped. Why.
    NoBrowser(String),
    /// It's gone: closed by us, or its window by the user.
    Closed,
}

/// A page to open.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Open {
    /// The name of its profile (cookies, storage): a folder in the browser's own.
    pub profile: String,
    pub url: String,
    /// A window, for signing in or for the user themself. Otherwise the page is never on screen.
    pub shown: bool,
    /// (with `shown`) The user's own window, not one to sign in with: in a call there the site may
    /// ask them for the camera and for a screen to share, which the browser itself does.
    #[serde(default)]
    pub own: bool,
    /// The sites the page itself may go to, with what's under them ("discord.com").
    pub hosts: Vec<String>,
    /// What its window is called; the site's address goes with it.
    pub title: String,
}

/// Which of the computer's sound goes along with a shared screen. A program is its number in the
/// system, and what it started is of it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Sound {
    #[default]
    None,
    /// What these programs play.
    Of(Vec<u32>),
    /// What all the others play: one of these is Zeux, as the others in the call would hear themselves.
    Without(Vec<u32>),
}

/// What a platform tells the browser. Its pages and questions have numbers it gives them, each
/// used once, also by the runs of the platform's program before it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Ask {
    Open { page: u64, open: Open },
    Close { page: u64 },
    /// Whether the page is in front of the user: what Zeux shows of it is. Otherwise it's a tab in
    /// the background, which draws nothing.
    Front { page: u64, front: bool },
    /// The user is in a call in the page, or left it. Only that long may it have the microphone, and
    /// is it heard; one that keeps the microphone after it is closed.
    Call { page: u64, on: bool },
    /// The user picked something of their screen to share in the page's call: the page may begin to
    /// capture it once, now. Only the picture: its sound is asked for with [`Ask::Sound`].
    Share { page: u64 },
    /// The user turned their camera on in the page's call, or off: only that long may it have it.
    Camera { page: u64, on: bool },
    /// What the computer plays is to go along with it: a track of that sound is made in the page's
    /// call, for [`Ask::RunWithSound`], and lasts until the page stops it, the call ends, or this is
    /// asked again. (No page can ask for it itself: what a browser has is everything at once, with
    /// the others in the call.)
    Sound { page: u64, ask: u64, sound: Sound },
    /// The page's call has no microphone, or isn't heard, whatever the page itself does: the system
    /// keeps it from the browser. For where a page doesn't do it. Lifted by asking for neither, and
    /// when the call ends.
    Silence { page: u64, ask: u64, microphone: bool, sound: bool },
    /// As [`Ask::Run`], but it's a function, which gets that track.
    RunWithSound { page: u64, ask: u64, script: String },
    /// What a request was answered with ([`Seen::Answer`]).
    Body { page: u64, ask: u64, request: String },
    /// Runs a line of script in the page, for what the user does in Zeux.
    Run { page: u64, ask: u64, script: String },
    /// Types a text where the page's cursor is.
    Type { page: u64, ask: u64, text: String },
    /// Presses a key and lets go of it, by its name on the web, with what's held down before it:
    /// "Enter", "r", "Shift+Enter". A letter pressed is a shortcut: it isn't typed.
    Press { page: u64, ask: u64, keys: String },
    /// Clicks there, in the page's own pixels from its corner. `menu`: with the right button.
    Click {
        page: u64,
        ask: u64,
        x: f64,
        y: f64,
        #[serde(default)]
        menu: bool,
    },
    /// A video in the page is looked at from now on, for [`Ask::Picture`], or no longer (`None`).
    /// `which`: a function, which gives the `<video>`, or null while there is none; a new one
    /// takes the place of the one before. `view`: a number of the asker's, for each looked at.
    View { page: u64, ask: u64, view: u32, which: Option<String> },
    /// The next picture of it, a JPEG no larger than `width`; empty: there's none just now. (They're
    /// asked for one by one, so that no more come than can be shown.)
    Picture { page: u64, ask: u64, view: u32, width: u32 },
    /// Puts files into the page's own field for them (`into`: which, as a CSS selector).
    Put { page: u64, ask: u64, into: String, files: Vec<String> },
    /// Gets a file as the page would, but without its cookies.
    Get { page: u64, ask: u64, url: String },
    /// Deletes a profile, with the sign-in. Its pages are closed.
    Forget { ask: u64, profile: String },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Answer {
    /// To [`Ask::Body`] and [`Ask::Picture`].
    Body(#[serde(with = "crate::wire::base64")] Vec<u8>),
    /// To [`Ask::Run`] and [`Ask::RunWithSound`]: what the script came to.
    Value(Value),
    /// To [`Ask::Type`], [`Ask::Press`], [`Ask::Click`], [`Ask::View`], [`Ask::Put`], [`Ask::Sound`],
    /// [`Ask::Silence`] and [`Ask::Forget`].
    Done,
    /// To [`Ask::Get`]. (Large ones: they go by file.)
    File(#[serde(with = "crate::wire::bytes")] Vec<u8>),
}

/// What the browser tells a platform.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Told {
    Seen { page: u64, seen: Seen },
    /// To the question with this number.
    Answer { ask: u64, answer: Result<Answer, String> },
}

/// "https://discord.com/login?x" → "discord.com"
pub fn host_of(url: &str) -> Option<&str> {
    let rest = url.split_once("://")?.1;
    let host = rest.split(['/', '?', '#']).next()?;
    // (no "user@", which hides where it goes)
    (!host.contains('@')).then(|| host.split(':').next().unwrap_or(host))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn goes_there_and_back() {
        let there = |t: &Told| serde_json::from_str::<Told>(&serde_json::to_string(t).unwrap()).unwrap();
        for t in [
            Told::Seen { page: 1, seen: Seen::Frame { id: "1.2".into(), data: vec![0, 159, 146, 150] } },
            Told::Seen { page: 1, seen: Seen::Closed },
            Told::Seen { page: 1, seen: Seen::Microphone(true) },
            Told::Answer { ask: 3, answer: Ok(Answer::Body(b"[]".to_vec())) },
            Told::Answer { ask: 4, answer: Ok(Answer::Value(json!({"a": [1, null]}))) },
            Told::Answer { ask: 5, answer: Ok(Answer::File(vec![7; 100])) },
            Told::Answer { ask: 7, answer: Ok(Answer::Done) },
            Told::Answer { ask: 6, answer: Err("HTTP 404".into()) },
        ] {
            assert_eq!(there(&t), t);
        }
    }

    #[test]
    fn hosts() {
        assert_eq!(host_of("https://discord.com/login?x"), Some("discord.com"));
        assert_eq!(host_of("wss://gateway.discord.gg:443?v=9"), Some("gateway.discord.gg"));
        assert_eq!(host_of("https://discord.com@example.org/"), None);
        assert_eq!(host_of("about:blank"), None);
    }
}
