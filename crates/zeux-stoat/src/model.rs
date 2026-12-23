//! What Stoat sends, as far as Zeux needs it, and small readers for it.

use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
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

/// An `…Update`: new values for some fields, and fields to empty.
pub fn patch<T: Serialize + DeserializeOwned>(t: &mut T, data: &Value, clear: Option<&Value>) {
    let Ok(Value::Object(mut m)) = serde_json::to_value(&*t) else { return };
    for c in clear.and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
        match c {
            "StatusText" | "StatusPresence" => {
                if let Some(Value::Object(s)) = m.get_mut("status") {
                    s.remove(if c == "StatusText" { "text" } else { "presence" });
                }
            }
            _ => {
                m.remove(&snake(c));
            }
        }
    }
    if let Value::Object(d) = data {
        m.extend(d.iter().map(|(k, v)| (k.clone(), v.clone())));
    }
    if let Some(n) = read(Value::Object(m)) {
        *t = n;
    }
}

/// "DisplayName" as "display_name".
fn snake(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_uppercase() && !out.is_empty() {
            out.push('_');
        }
        out.extend(c.to_lowercase());
    }
    out
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct File {
    #[serde(rename = "_id")]
    pub id: String,
    pub filename: String,
    pub metadata: Metadata,
    pub content_type: String,
    pub size: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Metadata {
    #[serde(rename = "type")]
    pub kind: String,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct User {
    #[serde(rename = "_id")]
    pub id: String,
    pub username: String,
    pub discriminator: String,
    pub display_name: String,
    pub avatar: Option<File>,
    pub status: UserStatus,
    pub relationship: String,
    pub online: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UserStatus {
    pub text: String,
    pub presence: String,
}

impl User {
    pub fn name(&self) -> &str {
        if self.display_name.is_empty() { &self.username } else { &self.display_name }
    }

    pub fn handle(&self) -> String {
        if self.discriminator.is_empty() { self.username.clone() } else { format!("{}#{}", self.username, self.discriminator) }
    }

    /// As Zeux calls it.
    pub fn presence(&self) -> &'static str {
        match self.status.presence.as_str() {
            _ if !self.online => "offline",
            "Idle" => "idle",
            "Focus" | "Busy" => "dnd",
            "Invisible" => "offline",
            _ => "online",
        }
    }
}

/// What a role or a channel allows and takes away.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rule {
    pub a: i64,
    pub d: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Channel {
    #[serde(rename = "_id")]
    pub id: String,
    pub channel_type: String,
    pub server: String,
    pub name: String,
    pub description: String,
    pub icon: Option<File>,
    pub last_message_id: String,
    pub recipients: Vec<String>,
    pub active: bool,
    pub owner: String,
    pub default_permissions: Rule,
    pub role_permissions: HashMap<String, Rule>,
}

impl Channel {
    /// A chat outside any server that the list shows.
    pub fn direct(&self) -> bool {
        match self.channel_type.as_str() {
            "DirectMessage" => self.active,
            "Group" | "SavedMessages" => true,
            _ => false,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Category {
    pub id: String,
    pub title: String,
    pub channels: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Role {
    pub name: String,
    pub permissions: Rule,
    /// The lower, the higher it stands.
    pub rank: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Server {
    #[serde(rename = "_id")]
    pub id: String,
    pub owner: String,
    pub name: String,
    pub description: String,
    pub channels: Vec<String>,
    pub categories: Vec<Category>,
    pub roles: HashMap<String, Role>,
    pub default_permissions: i64,
    pub icon: Option<File>,
    pub approximate_member_count: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MemberId {
    pub server: String,
    pub user: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Member {
    #[serde(rename = "_id")]
    pub id: MemberId,
    pub joined_at: String,
    pub nickname: String,
    pub avatar: Option<File>,
    pub roles: Vec<String>,
    pub timeout: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Emoji {
    #[serde(rename = "_id")]
    pub id: String,
    pub name: String,
    pub parent: Parent,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Parent {
    pub id: String,
}

/// Who a message says it's from, when that isn't its author's own name.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Mask {
    pub name: String,
    pub avatar: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Message {
    #[serde(rename = "_id")]
    pub id: String,
    pub nonce: String,
    pub channel: String,
    pub author: String,
    pub webhook: Option<Mask>,
    pub masquerade: Option<Mask>,
    pub content: String,
    pub system: Option<Value>,
    pub attachments: Vec<File>,
    pub edited: String,
    pub embeds: Vec<Value>,
    pub mentions: Vec<String>,
    pub role_mentions: Vec<String>,
    pub replies: Vec<String>,
    /// An emoji (or a custom one's id), and who reacted with it.
    pub reactions: Map<String, Value>,
    pub pinned: bool,
    pub flags: u32,
    /// One of ours that the server doesn't have (yet).
    #[serde(skip)]
    pub ours: Option<Ours>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Ours {
    /// It didn't go: why.
    pub failed: Option<String>,
    /// The file it's sent with.
    pub path: String,
    /// A recording, kept until the server has it.
    pub recorded: Option<std::sync::Arc<Vec<u8>>>,
    /// How much of its file has gone up.
    pub up: zeux_plugin::upload::Progress,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Unread {
    /// The last message that was read.
    pub last: String,
    pub mentions: Vec<String>,
}

const DIGITS: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// An id as Stoat makes them: they sort by the time in them.
pub fn ulid(ms: u64) -> String {
    let random = || std::collections::hash_map::RandomState::new().build_hasher().finish() as u128;
    let n = ((ms as u128 & 0xffff_ffff_ffff) << 80) | (((random() << 64) | random()) & ((1 << 80) - 1));
    (0..26).rev().map(|i| DIGITS[(n >> (i * 5)) as usize & 31] as char).collect()
}

/// Before every id made from this moment on.
pub fn id_at(ms: u64) -> String {
    format!("{}{}", &ulid(ms)[..10], "0".repeat(16))
}

pub fn is_id(s: &str) -> bool {
    s.len() == 26 && s.bytes().all(|b| DIGITS.contains(&b))
}

/// When the thing with this id was made (0: it isn't one).
pub fn made(id: &str) -> u64 {
    if !is_id(id) {
        return 0;
    }
    id.bytes().take(10).fold(0, |n, b| (n << 5) | DIGITS.iter().position(|d| *d == b).unwrap_or(0) as u64)
}

pub fn when(iso: &str) -> u64 {
    chrono::DateTime::parse_from_rfc3339(iso).map_or(0, |t| t.timestamp_millis().max(0) as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ids_have_their_time() {
        assert_eq!(made("01ARZ3NDEKTSV4RRFFQ69G5FAV"), 1469922850259);
        let (a, b) = (ulid(1_700_000_000_000), ulid(1_700_000_000_001));
        assert!(is_id(&a) && a < b);
        assert_eq!(made(&a), 1_700_000_000_000);
        assert_ne!(ulid(5), ulid(5));
        assert_eq!(made("general"), 0);
        assert!(id_at(5) <= ulid(5) && id_at(5) > ulid(4) && is_id(&id_at(5)));
    }

    #[test]
    fn updates_change_and_empty_fields() {
        let mut u: User = read(json!({"_id": "u", "username": "ana", "display_name": "Ana", "status": {"text": "hi", "presence": "Idle"}, "online": true})).unwrap();
        patch(&mut u, &json!({"username": "ana2"}), Some(&json!(["DisplayName", "StatusText"])));
        assert_eq!((u.name(), u.status.text.as_str(), u.presence()), ("ana2", "", "idle"));
        let mut v = json!({"a": null, "b": [{"c": null, "d": 1}]});
        clean(&mut v);
        assert_eq!(v, json!({"b": [{"d": 1}]}));
    }
}
