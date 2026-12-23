//! What Fluxer sends, as far as Zeux needs it, and small readers for it.

use std::collections::HashMap;
use std::fmt;

use serde::de::{DeserializeOwned, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::Value;

/// Fluxer's ids count from here (2015-01-01, in ms).
const EPOCH: u64 = 1_420_070_400_000;

pub fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

pub fn id(v: &Value, key: &str) -> Id {
    v.get(key).and_then(|v| read(v.clone())).unwrap_or_default()
}

/// Takes out what is null: the same as not there, everywhere.
pub fn clean(v: &mut Value) {
    match v {
        Value::Object(m) => {
            m.retain(|_, v| !v.is_null());
            m.values_mut().for_each(clean);
        }
        Value::Array(a) => a.iter_mut().for_each(clean),
        _ => {}
    }
}

/// One of the server's things, or none if it isn't what it should be.
pub fn read<T: DeserializeOwned>(v: Value) -> Option<T> {
    serde_json::from_value(v).ok()
}

pub fn list<T: DeserializeOwned>(v: Option<&Value>) -> Vec<T> {
    v.and_then(Value::as_array).into_iter().flatten().filter_map(|v| read(v.clone())).collect()
}

/// An id: a number with the time it was made in it, written as text. 0 is none.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Id(pub u64);

impl Id {
    /// "" or anything else that isn't an id: none.
    pub fn of(s: &str) -> Id {
        Id(if s.bytes().all(|b| b.is_ascii_digit()) { s.parse().unwrap_or(0) } else { 0 })
    }

    /// The first one made at this moment.
    pub fn at(ms: u64) -> Id {
        Id(ms.saturating_sub(EPOCH) << 22)
    }

    pub fn some(self) -> Option<Id> {
        (self.0 != 0).then_some(self)
    }

    /// When it was made (0: none).
    pub fn made(self) -> u64 {
        if self.0 == 0 { 0 } else { (self.0 >> 22) + EPOCH }
    }
}

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0 == 0 { Ok(()) } else { write!(f, "{}", self.0) }
    }
}

impl<'de> Deserialize<'de> for Id {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Id, D::Error> {
        struct V;
        impl Visitor<'_> for V {
            type Value = Id;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("an id")
            }
            fn visit_str<E>(self, s: &str) -> Result<Id, E> {
                Ok(Id::of(s))
            }
            fn visit_u64<E>(self, n: u64) -> Result<Id, E> {
                Ok(Id(n))
            }
        }
        d.deserialize_any(V)
    }
}

/// Permissions: a number written as text.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Bits(pub u64);

impl<'de> Deserialize<'de> for Bits {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Bits, D::Error> {
        Id::deserialize(d).map(|i| Bits(i.0))
    }
}

pub fn when(iso: &str) -> u64 {
    chrono::DateTime::parse_from_rfc3339(iso).map_or(0, |t| t.timestamp_millis().max(0) as u64)
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct User {
    pub id: Id,
    pub username: String,
    pub discriminator: String,
    pub global_name: String,
    pub avatar: String,
    pub bot: bool,
}

impl User {
    pub fn name(&self) -> &str {
        if self.global_name.is_empty() { &self.username } else { &self.global_name }
    }

    /// (a server without tags gives everyone 0000)
    pub fn handle(&self) -> String {
        if matches!(self.discriminator.as_str(), "" | "0" | "0000") { self.username.clone() } else { format!("{}#{}", self.username, self.discriminator) }
    }
}

/// How someone is: "online", "idle", "dnd" or "offline", and what they say about it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Seen {
    pub state: String,
    pub text: String,
}

/// The words of a custom status that still counts.
pub fn status_text(v: Option<&Value>) -> String {
    let Some(v) = v.filter(|v| when(text(v, "expires_at")) == 0 || when(text(v, "expires_at")) > zeux_plugin::time::now_ms()) else { return String::new() };
    let emoji = if id(v, "emoji_id").0 == 0 { text(v, "emoji_name") } else { "" };
    [emoji, text(v, "text")].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ")
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Overwrite {
    pub id: Id,
    /// 0: a role's, 1: a member's.
    #[serde(rename = "type")]
    pub kind: u32,
    pub allow: Bits,
    pub deny: Bits,
}

pub const DM: u32 = 1;
pub const VOICE: u32 = 2;
pub const GROUP: u32 = 3;
pub const CATEGORY: u32 = 4;
pub const NOTES: u32 = 999;

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Channel {
    pub id: Id,
    #[serde(rename = "type")]
    pub kind: u32,
    pub guild_id: Id,
    pub name: String,
    pub topic: String,
    pub icon: String,
    pub owner_id: Id,
    pub position: i64,
    pub parent_id: Id,
    pub last_message_id: Id,
    pub permission_overwrites: Vec<Overwrite>,
    /// (the others, not yourself)
    pub recipients: Vec<User>,
    pub nicks: HashMap<String, String>,
}

impl Channel {
    /// A chat outside any server.
    pub fn direct(&self) -> bool {
        matches!(self.kind, DM | GROUP | NOTES)
    }

    /// One with messages that Zeux shows: text, announcements, and a voice channel's chat.
    pub fn talks(&self) -> bool {
        self.direct() || matches!(self.kind, 0 | VOICE | 5)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Role {
    pub id: Id,
    pub name: String,
    /// The higher, the higher it stands.
    pub position: i64,
    pub permissions: Bits,
    pub mentionable: bool,
}

/// A server's own record; its roles and channels come beside it.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Guild {
    pub id: Id,
    pub name: String,
    pub icon: String,
    pub owner_id: Id,
    /// 0: every message, 1: only mentions.
    pub default_message_notifications: u32,
    #[serde(skip)]
    pub roles: Vec<Role>,
    #[serde(skip)]
    pub members: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Member {
    pub nick: String,
    pub avatar: String,
    pub roles: Vec<Id>,
    pub joined_at: String,
    pub communication_disabled_until: String,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Emoji {
    pub id: Id,
    pub name: String,
    pub animated: bool,
    #[serde(skip)]
    pub guild: Id,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct File {
    pub id: Id,
    pub filename: String,
    pub content_type: String,
    pub size: u64,
    pub url: String,
    pub width: u32,
    pub height: u32,
    /// Seconds.
    pub duration: f64,
    pub waveform: String,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Reaction {
    pub emoji: Emoji,
    pub count: u32,
    pub me: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Reference {
    pub message_id: Id,
    /// 1: a forwarded one.
    #[serde(rename = "type")]
    pub kind: u32,
}

pub const REPLY: u32 = 19;
pub const VOICE_MESSAGE: u32 = 1 << 13;

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Message {
    pub id: Id,
    pub nonce: String,
    pub channel_id: Id,
    pub author: User,
    pub webhook_id: Id,
    #[serde(rename = "type")]
    pub kind: u32,
    pub flags: u32,
    pub content: String,
    pub edited_timestamp: String,
    pub pinned: bool,
    pub mention_everyone: bool,
    pub mention_here: bool,
    pub mentions: Vec<User>,
    pub mention_roles: Vec<Id>,
    pub embeds: Vec<Value>,
    pub poll: Option<Value>,
    pub attachments: Vec<File>,
    pub stickers: Vec<Emoji>,
    pub reactions: Vec<Reaction>,
    pub message_reference: Option<Reference>,
    pub message_snapshots: Vec<Value>,
    pub referenced_message: Option<Box<Message>>,
    /// One of ours that the server doesn't have (yet).
    #[serde(skip)]
    pub ours: Option<Ours>,
}

impl Message {
    /// The message it answers.
    pub fn answers(&self) -> Option<Id> {
        self.message_reference.as_ref().filter(|r| r.kind == 0 && matches!(self.kind, 0 | REPLY)).and_then(|r| r.message_id.some())
    }

    /// Something the server says (who joined, what was pinned).
    pub fn told(&self) -> bool {
        !matches!(self.kind, 0 | REPLY)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Ours {
    /// It didn't go: why.
    pub failed: Option<String>,
    /// The file it's sent with.
    pub path: String,
    /// A recording, kept until the server has it: its sound, how long it is (ms) and its shape.
    pub recorded: Option<std::sync::Arc<(Vec<u8>, u64, Vec<f32>)>>,
    /// How much of its file has gone up.
    pub up: zeux_plugin::upload::Progress,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Unread {
    pub id: Id,
    /// The last message that was read.
    pub last_message_id: Id,
    pub mention_count: u32,
}

/// How a server's chats notify (or, without a server, those with people).
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Notify {
    pub guild_id: Id,
    pub message_notifications: Level,
    pub muted: bool,
    pub mute_config: Option<Value>,
    pub suppress_everyone: bool,
    pub suppress_roles: bool,
    /// By chat, kept whole: a change sends all of them back.
    pub channel_overrides: serde_json::Map<String, Value>,
    pub version: u64,
}

/// 0: every message, 1: mentions, 2: none, 3: as what is above it.
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(transparent)]
pub struct Level(pub u32);

impl Default for Level {
    fn default() -> Level {
        Level(3)
    }
}

/// Muted now: a mute can have an end.
pub fn muted(muted: bool, config: Option<&Value>) -> bool {
    let end = config.map_or(0, |c| when(text(c, "end_time")));
    muted && (end == 0 || end > zeux_plugin::time::now_ms())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ids_have_their_time() {
        assert_eq!(Id::of("1501320000000000000").made(), (1501320000000000000u64 >> 22) + EPOCH);
        assert!(Id::of("999") < Id::of("1000"), "by number, not by letter");
        assert_eq!((Id::of("x1"), Id::of(""), Id(0).made(), Id(0).to_string()), (Id(0), Id(0), 0, String::new()));
        assert_eq!(Id::at(1_700_000_000_000).made(), 1_700_000_000_000);
        assert_eq!(read::<Vec<Id>>(json!(["12", 13])).unwrap(), [Id(12), Id(13)]);
    }

    #[test]
    fn what_is_missing_is_empty() {
        let mut v = json!({"id": "5", "type": 1, "name": null, "recipients": [{"id": "7", "username": "ana", "discriminator": "0042", "global_name": null}]});
        clean(&mut v);
        let c: Channel = read(v).unwrap();
        assert!(c.direct() && c.name.is_empty());
        assert_eq!((c.recipients[0].name(), c.recipients[0].handle().as_str()), ("ana", "ana#0042"));
        assert_eq!(status_text(Some(&json!({"text": "away", "emoji_name": "🌴"}))), "🌴 away");
        assert_eq!(status_text(Some(&json!({"text": "away", "expires_at": "2020-01-01T00:00:00Z"}))), "");
        assert!(muted(true, None) && !muted(true, Some(&json!({"end_time": "2020-01-01T00:00:00Z"}))) && !muted(false, None));
    }
}
