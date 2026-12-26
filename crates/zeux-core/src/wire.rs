//! The wire a protocol plugin speaks (PLAN §9.1): the same commands and events the built-in
//! connectors use, as JSON, one message a line, over the plugin's stdin (to it) and stdout
//! (from it). Every line carries the wire version (`{"v":1,"m":…}`); a line of another
//! version is refused, not guessed at.
//!
//! Pictures don't go through the pipe: a [`Picture`](crate::media::Picture) is written as a
//! file of raw pixels in the wire folder and sent as its path; the side that reads it deletes
//! it. A plugin may instead send the path of an image file it has (`{"file":"…"}`, a PNG,
//! JPEG, GIF, WebP or JPEG XL), and Zeux decodes it. A voice message to send goes as a file
//! too. A call's sound does go through it: a packet of Opus each 20 ms, in base64
//! (`Voice`, see [`crate::voice`]). The folder and what is in it are only yours to read: the pictures of encrypted chats
//! pass through it.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
pub use serde_json::value::RawValue;

use crate::voice::{Hear, Say};
use crate::{AccountCommand, Event, Habits, Indexing, Presence, Start};

/// The version of the wire. A change that an older side would misread raises it.
pub const VERSION: u32 = 1;

/// What Zeux tells a plugin.
#[derive(Debug, Serialize, Deserialize)]
pub enum ToPlugin {
    /// Run an account: its folder (the plugin's own, to keep its session in) and whether to
    /// sign in with what is saved there or log in anew.
    Start { account: String, dir: PathBuf, start: Start },
    Command { account: String, cmd: AccountCommand },
    /// What others are told about you, for every account; sent before the first `Start` and
    /// whenever it changes.
    Presence(Presence),
    /// Whether encrypted chats are kept in a search index, told as `Presence` is.
    Indexing(Indexing),
    /// Whether Zeux may write to Discord, told as `Presence` is.
    DiscordWriting(bool),
    /// Settings every platform goes by, told as `Presence` is.
    Habits(Habits),
    /// About a call it started (`FromPlugin::Voice`), by the number it gave it.
    Voice { account: String, call: u32, hear: Hear },
    /// Are you there? Answered with `FromPlugin::Alive` and its number before the next line is
    /// read. Only one that has said `Alive` is asked.
    Ping(u64),
    /// From another plugin (see [`crate::parts`]): from the part `peer` to a platform that needs
    /// it, or from the platform `peer` to a part.
    Peer { peer: String, say: Between },
}

/// What a plugin tells Zeux.
#[derive(Debug, Serialize, Deserialize)]
pub enum FromPlugin {
    Event(Event),
    /// A call: `Say::Start` opens one, with a number of the plugin's choosing that the account
    /// didn't use before.
    Voice { account: String, call: u32, say: Say },
    /// It's there: said once at the start, with 0, and then to each `Ping`. One that has said
    /// it and then stops answering is ended and started again. `stuck`: something in it has
    /// got nowhere since the last `Ping`, though this much of it still answers.
    Alive { ping: u64, stuck: bool },
    /// An account's `run` returned (signed out, its login failed): it gets no more commands.
    Ended { account: String },
    /// To another plugin, as [`ToPlugin::Peer`]: `peer` is who it's for.
    Peer { peer: String, say: Between },
}

/// What a platform and a part say to each other through Zeux ([`crate::parts`]).
#[derive(Debug, Serialize, Deserialize)]
pub enum Between {
    /// Theirs to understand.
    Said(Box<RawValue>),
    /// The other one isn't there (any more), and why. A platform that is told so answers with the
    /// same, and what it says next is for the next run of the part; said by itself, it means that
    /// it doesn't need the part any more.
    Gone(String),
}

#[derive(Serialize, Deserialize)]
struct Line<T> {
    v: u32,
    m: T,
}

/// A message as one line (without its newline).
pub fn encode<T: Serialize>(m: &T) -> Result<String, String> {
    serde_json::to_string(&Line { v: VERSION, m }).map_err(|e| e.to_string())
}

/// A line back into its message; an error for a line of another wire version.
pub fn decode<T: DeserializeOwned>(line: &str) -> Result<T, String> {
    #[derive(Deserialize)]
    struct V {
        v: u32,
    }
    let v: V = serde_json::from_str(line).map_err(|e| e.to_string())?;
    if v.v != VERSION {
        return Err(format!("wire version {} (Zeux speaks {VERSION})", v.v));
    }
    serde_json::from_str::<Line<T>>(line).map(|l| l.m).map_err(|e| e.to_string())
}

/// Where pictures wait to be read: `ZEUX_WIRE_DIR` (Zeux sets it for its plugins), else a
/// folder in the user's runtime one (Linux: in memory, gone at logout), or the temporary one.
pub fn dir() -> PathBuf {
    std::env::var_os("ZEUX_WIRE_DIR").map(PathBuf::from).unwrap_or_else(|| {
        let own = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|d| d.is_dir());
        own.unwrap_or_else(std::env::temp_dir).join("zeux-wire")
    })
}

/// Deletes what a side that ended left unread (what is read is read at once).
pub(crate) fn sweep() {
    let old = |e: &std::fs::DirEntry| e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|t| t.as_secs() > 600);
    for e in std::fs::read_dir(dir()).into_iter().flatten().flatten().filter(old) {
        if e.path().extension().is_some_and(|x| x == "rgba" || x == "bytes") {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Writes them to a new file in the wire folder; its path.
pub(crate) fn put(bytes: &[u8], kind: &str) -> std::io::Result<PathBuf> {
    static N: AtomicU64 = AtomicU64::new(0);
    let d = dir();
    let mut folder = std::fs::DirBuilder::new();
    folder.recursive(true);
    let mut file = std::fs::OpenOptions::new();
    file.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        folder.mode(0o700);
        file.mode(0o600);
    }
    folder.create(&d)?;
    // (a name left by a process with the same id: the next one)
    let (p, mut f) = loop {
        let p = d.join(format!("{}-{}.{kind}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        match file.open(&p) {
            Ok(f) => break (p, f),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    };
    if let Err(e) = std::io::Write::write_all(&mut f, bytes) {
        // (full: not half a file)
        let _ = std::fs::remove_file(&p);
        return Err(e);
    }
    Ok(p)
}

/// Bytes in the line itself, for `#[serde(with)]`: small ones, that can't wait for a file.
pub(crate) mod base64 {
    use super::*;
    use ::base64::{Engine, engine::general_purpose::STANDARD};

    pub fn serialize<S: serde::Serializer>(b: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&STANDARD.encode(b))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        STANDARD.decode(String::deserialize(d)?).map_err(serde::de::Error::custom)
    }
}

/// Bytes that go by file, for `#[serde(with)]`.
pub(crate) mod bytes {
    use super::*;

    pub fn serialize<S: serde::Serializer>(b: &[u8], s: S) -> Result<S::Ok, S::Error> {
        put(b, "bytes").map_err(serde::ser::Error::custom)?.serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let path = String::deserialize(d)?;
        take(&path).map_err(|e| serde::de::Error::custom(format!("{path}: {e}")))
    }
}

/// The file's bytes, and the file gone.
pub(crate) fn take(path: &str) -> std::io::Result<Vec<u8>> {
    let b = std::fs::read(path)?;
    let _ = std::fs::remove_file(path);
    Ok(b)
}

/// A name kept for the rest of the run (the model holds protocols as `&'static str`): each
/// distinct one is kept once.
pub fn intern(s: &str) -> &'static str {
    static NAMES: std::sync::Mutex<Vec<&'static str>> = std::sync::Mutex::new(Vec::new());
    let mut names = NAMES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(n) = names.iter().find(|n| **n == s) {
        return n;
    }
    let n: &'static str = Box::leak(s.to_string().into_boxed_str());
    names.push(n);
    n
}

/// A protocol name read off the wire.
pub(crate) fn protocol<'de, D: Deserializer<'de>>(d: D) -> Result<&'static str, D::Error> {
    String::deserialize(d).map(|s| intern(&s))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::Picture;
    use crate::{AccountInfo, MessageInfo, Status};
    use std::sync::Arc;

    #[test]
    fn commands_and_events_round_trip() {
        let line = encode(&ToPlugin::Command { account: "irc/a1".into(), cmd: AccountCommand::Send { room: "#zeux".into(), text: "hi\nthere".into(), reply_to: None } }).unwrap();
        assert!(!line.contains('\n'), "{line}");
        assert!(line.starts_with("{\"v\":1,"), "{line}");
        match decode::<ToPlugin>(&line).unwrap() {
            ToPlugin::Command { account, cmd: AccountCommand::Send { room, text, reply_to } } => {
                assert_eq!((account.as_str(), room.as_str(), text.as_str(), reply_to), ("irc/a1", "#zeux", "hi\nthere", None));
            }
            m => panic!("{m:?}"),
        }
        let info = AccountInfo {
            id: "irc/a1".into(),
            protocol: "irc",
            handle: "nn".into(),
            display_name: "nn".into(),
            avatar: String::new(),
            server: "irc.libera.chat".into(),
            status: Status::Offline("gone".into()),
            note: String::new(),
            off: false,
        };
        let line = encode(&FromPlugin::Event(Event::Account(info.clone()))).unwrap();
        match decode::<FromPlugin>(&line).unwrap() {
            FromPlugin::Event(Event::Account(a)) => assert_eq!(a, info),
            m => panic!("{m:?}"),
        }
    }

    #[test]
    fn missing_fields_take_their_defaults() {
        let line = r##"{"v":1,"m":{"Event":{"Timeline":{"account":"irc/a1","room":"#z","messages":[{"id":"1","text":"hi"}],"at_start":true}}}}"##;
        match decode::<FromPlugin>(line).unwrap() {
            FromPlugin::Event(Event::Timeline { messages, .. }) => assert_eq!(messages, vec![MessageInfo { id: "1".into(), text: "hi".into(), ..Default::default() }]),
            m => panic!("{m:?}"),
        }
    }

    #[test]
    fn other_versions_are_refused() {
        assert!(decode::<FromPlugin>(r#"{"v":2,"m":{"Ended":{"account":"a"}}}"#).unwrap_err().contains("version 2"));
    }

    #[test]
    fn pictures_go_by_file() {
        let pic = Picture { width: 2, height: 1, rgba: Arc::new(vec![1, 2, 3, 4, 5, 6, 7, 8]) };
        let json = serde_json::to_string(&pic).unwrap();
        assert!(!json.contains("[1,2"), "{json}");
        let back: Picture = serde_json::from_str(&json).unwrap();
        assert_eq!((back.width, back.height, back.rgba.as_slice()), (2, 1, &[1u8, 2, 3, 4, 5, 6, 7, 8][..]));
        // read once: the file is gone
        assert!(serde_json::from_str::<Picture>(&json).is_err());
    }

    #[test]
    fn a_call_as_it_is_written() {
        let m = FromPlugin::Voice { account: "p/a".into(), call: 3, say: Say::Frame { user: "u".into(), seq: 7, opus: vec![0xfc, 0xff, 0xfe], last: false } };
        let line = encode(&m).unwrap();
        assert_eq!(line, r#"{"v":1,"m":{"Voice":{"account":"p/a","call":3,"say":{"Frame":{"user":"u","seq":7,"opus":"/P/+","last":false}}}}}"#);
        assert!(matches!(decode(&line).unwrap(), FromPlugin::Voice { call: 3, say: Say::Frame { opus, .. }, .. } if opus == [0xfc, 0xff, 0xfe]));
        // `last` can be left out
        let to: ToPlugin = decode(r#"{"v":1,"m":{"Voice":{"account":"p/a","call":3,"hear":{"Frame":{"opus":"AA=="}}}}}"#).unwrap();
        assert!(matches!(to, ToPlugin::Voice { hear: Hear::Frame { opus, last: false }, .. } if opus == [0]));
        assert!(decode::<ToPlugin>(r#"{"v":1,"m":{"Voice":{"account":"p/a","call":3,"hear":{"Frame":{"opus":"not base64"}}}}}"#).is_err());
    }

    #[test]
    fn what_plugins_say_to_each_other_is_passed_on_as_it_is() {
        let line = r#"{"v":1,"m":{"Peer":{"peer":"web","say":{"Said":{"b": [1.0, "\u017e"], "a":null}}}}}"#;
        let FromPlugin::Peer { peer, say } = decode(line).unwrap() else { panic!() };
        assert_eq!(encode(&ToPlugin::Peer { peer, say }).unwrap(), line);
    }

    #[test]
    fn a_voice_message_goes_by_a_file_only_we_can_read() {
        let cmd = AccountCommand::SendVoice { room: "r".into(), file: vec![7; 5000], duration_ms: 20, waveform: vec![0.5], reply_to: None };
        let json = serde_json::to_string(&cmd).unwrap();
        assert!(json.len() < 1000, "{json}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let v: serde_json::Value = serde_json::from_str(&json).unwrap();
            let mode = std::fs::metadata(v["SendVoice"]["file"].as_str().unwrap()).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0, "{mode:o}");
        }
        match serde_json::from_str(&json).unwrap() {
            AccountCommand::SendVoice { file, .. } => assert_eq!(file, vec![7; 5000]),
            m => panic!("{m:?}"),
        }
    }
}
