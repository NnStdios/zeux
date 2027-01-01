//! Zeux core: what every protocol adapter and the UI agree on.
//!
//! - The model ([`AccountInfo`], [`ServerInfo`], [`ChannelInfo`], [`MessageInfo`]…): plain Rust,
//!   no Slint, so the adapters build and test without the UI.
//! - The bus: the UI sends a [`Command`] to the [`Hub`]; adapters answer with [`Event`]s. The hub
//!   runs a tokio runtime on its own thread, so the UI thread never waits on the network.
//!   Events are queued and the UI is woken once per batch (`wake`), then takes them all with
//!   [`Hub::drain`], which keeps only the newest snapshot of each room's timeline.
//! - Account folders: `<data>/accounts/<protocol>/<id>/`, one per signed-in account. What is in
//!   one is up to its adapter (session, store, certificate).

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

pub mod details;
pub mod emoji;
pub mod fold;
pub mod manifest;
pub mod media;
pub mod memory;
pub mod parts;
pub mod search;
pub mod spoiler;
pub mod split;
pub mod time;
pub mod tls;
pub mod process;
pub mod voice;
pub mod web;
pub mod wire;

// ------------------------------------------------------------------ model

/// A thread is opened, and its messages come, as a room of its own: "{room}{THREAD}{root event}".
pub const THREAD: char = '\u{1e}';

/// A room key's room and, for a thread, the event its thread hangs from.
pub fn split_thread(key: &str) -> (&str, Option<&str>) {
    match key.split_once(THREAD) {
        Some((room, root)) => (room, Some(root)),
        None => (key, None),
    }
}

/// A protocol's name ("matrix"). An alias, not `&'static str` written out: serde would take a
/// `&str` field as borrowed from the input, and the wire reads from lines that don't last.
pub type Protocol = &'static str;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Status {
    Connecting,
    Connected,
    /// Not connected; the text says why ("" when signed out on purpose).
    Offline(String),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AccountInfo {
    /// `<protocol>/<folder>`, stable across restarts.
    pub id: String,
    #[serde(deserialize_with = "wire::protocol")]
    pub protocol: Protocol,
    /// `@user:server` on Matrix, the user name on Mumble.
    pub handle: String,
    pub display_name: String,
    /// The account's own picture (Matrix: an mxc:// URI), if it has one.
    pub avatar: String,
    /// Homeserver or `host:port`.
    pub server: String,
    pub status: Status,
    /// A short line for Settings → Accounts ("E2EE · device ABCDEF").
    pub note: String,
    /// Turned off by the user (Settings → Accounts): it doesn't connect, also at the next start.
    pub off: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChannelKind {
    Category,
    #[default]
    Text,
    Voice,
}

impl ChannelKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ChannelKind::Category => "category",
            ChannelKind::Text => "text",
            ChannelKind::Voice => "voice",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VoiceUserInfo {
    pub id: String,
    pub name: String,
    /// Their picture (fetch with `AccountCommand::Avatar`), "" for none.
    pub avatar: String,
    pub muted: bool,
    pub deafened: bool,
    /// They share their screen; their camera is on (`Capabilities::watches`).
    pub live: bool,
    pub camera: bool,
    pub is_me: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChannelInfo {
    /// Room id on Matrix, channel id on Mumble. Categories get a made-up one.
    pub id: String,
    pub name: String,
    /// Its own icon's address (a Matrix room's; "" for none: its server's stands in).
    pub avatar: String,
    pub kind: ChannelKind,
    pub topic: String,
    pub unread: bool,
    /// How many messages are unread (0: not known, or none).
    pub count: u32,
    pub mentions: u32,
    /// Its latest message as "Who: what", for the inbox before it's opened ("": not known).
    pub preview: String,
    /// That message's ID ("": not known): a notification of it can show and change its reactions.
    pub last_event: String,
    /// When the last message came (0: unknown).
    pub ts_ms: u64,
    /// No unread marks or notifications (Matrix: the account's push rules).
    pub muted: bool,
    /// Notifications only for mentions (Matrix: the room's push rule).
    pub mentions_only: bool,
    /// Its messages are encrypted from one end to the other.
    pub encrypted: bool,
    pub depth: i32,
    pub users: Vec<VoiceUserInfo>,
}

/// A Matrix space, a room group ("Other rooms") or a Mumble server.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerInfo {
    pub id: String,
    pub name: String,
    /// Its icon's address (Matrix: an mxc:// URI; fetch with `AccountCommand::Avatar`).
    pub avatar: String,
    /// "Space · 14 rooms", "mumble://host · 9 online".
    pub meta: String,
    /// What it's about (a space's topic, a Mumble server's welcome text).
    pub topic: String,
    pub channels: Vec<ChannelInfo>,
    /// Channel to open first (index into `channels`).
    pub default_channel: usize,
    /// Mumble: "" while connected; otherwise what to show instead of its channels
    /// ("Not connected", "Connecting…", "Can't connect: why"). Opening it connects.
    pub offline: String,
    pub connecting: bool,
    /// Its rooms are another network's (a bridge's Telegram, WhatsApp… chats): the latest
    /// active first, unless you choose another order.
    pub bridged: bool,
    /// Mumble: its chat is kept on this computer (`AccountCommand::KeepChat`).
    pub kept: bool,
    /// Matrix: you may put rooms in it, and take them out.
    pub takes_rooms: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DmInfo {
    /// The room (Matrix) the conversation lives in.
    pub room: String,
    pub name: String,
    /// The other person's picture (an mxc:// URI), if they have one.
    pub avatar: String,
    pub user: String,
    pub preview: String,
    /// The ID of the message `preview` is ("": not known).
    pub last_event: String,
    pub ts_ms: u64,
    pub unread: u32,
    pub mentions: u32,
    pub muted: bool,
    /// Notifications only for mentions.
    pub mentions_only: bool,
    /// Its messages are encrypted from one end to the other.
    pub encrypted: bool,
    /// The other person's presence ("online", "idle", "offline"; "" when unknown) and their
    /// status message.
    pub presence: String,
    pub status: String,
    /// The other person was invited and hasn't joined yet (a request you sent).
    pub pending: bool,
    /// Who else is in its call now (`Capabilities::dm_calls`).
    pub call: Vec<VoiceUserInfo>,
    /// Who is being called there, and hasn't come yet.
    pub calls: Vec<VoiceUserInfo>,
}

/// A friend on the service you have no DM with yet (`Event::Friends`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FriendInfo {
    pub name: String,
    /// Their picture, as `DmInfo::avatar`.
    pub avatar: String,
    pub user: String,
    /// As in `DmInfo`.
    pub presence: String,
    pub status: String,
}

/// How a room you're not in lets you in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum JoinHow {
    /// Anyone, or anyone in its space.
    #[default]
    Open,
    /// You ask, and someone in it lets you in.
    Ask,
    /// Only with an invitation.
    Invite,
}

/// A room's or a space's settings (`AccountCommand::RoomSettings`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RoomSettings {
    pub room: String,
    /// The name it was given ("": none), and what it's called either way.
    pub name: String,
    pub shown: String,
    pub topic: String,
    pub avatar: String,
    pub space: bool,
    pub encrypted: bool,
    /// Who can join: "invite", "ask", "space" (its space's members) or "public".
    pub join: String,
    /// What a new member can read: "joined", "invited" (from then on), "shared" or "world"
    /// (everyone, without joining).
    pub history: String,
    /// The level each action needs, by its name ("say", "kick", "name", "roles" …).
    pub levels: Vec<(String, i64)>,
    /// Those with a level of their own, the highest first.
    pub people: Vec<RoomPerson>,
    /// Your level.
    pub level: i64,
    /// What you may change: "name", "topic", "picture", "join", "history", "encrypt", "levels",
    /// "invite", "unban", "address", "list", "delete".
    pub can: Vec<String>,
    /// Those who may not come back.
    pub banned: Vec<RoomPerson>,
    /// Its address (`#name:server`; "": none).
    pub address: String,
    /// It's in its server's list of public rooms (None: the server didn't say).
    pub listed: Option<bool>,
    /// Its messages may go in the search index (Settings → Accounts → Privacy).
    pub indexed: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RoomPerson {
    pub id: String,
    pub name: String,
    pub avatar: String,
    /// 100 an admin, 50 a moderator; `i64::MAX`: made the room, and stays above everyone.
    pub level: i64,
    pub me: bool,
}

/// A change to how others see you on an account (`AccountCommand::Profile`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ProfileChange {
    /// Your display name; empty: the user name again.
    Name(String),
    /// A picture file, or none any more.
    Picture(Option<String>),
}

/// A change to a room's settings (`AccountCommand::ChangeRoom`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum RoomChange {
    Name(String),
    Topic(String),
    /// A picture file, or none any more.
    Picture(Option<String>),
    Join(String),
    History(String),
    /// Turns encryption on (it can't be turned off).
    Encrypt,
    /// What an action needs.
    Level { what: String, level: i64 },
    /// Someone's level (`who`: their id, or the name they go by in the room).
    Role { who: String, level: i64 },
    Invite(String),
    /// Someone has to go (`who`: their id), and with `ban` can't come back.
    Remove { who: String, ban: bool, reason: String },
    Unban(String),
    /// Its address (`#name:server`, or the name alone); "": none any more.
    Address(String),
    /// In the server's list of public rooms, or not.
    Listed(bool),
    /// In the search index on this computer, or left out of it (nobody else sees that).
    Indexed(bool),
    /// A space: a room of yours (its id) goes in it, or out of it.
    AddRoom(String),
    DropRoom(String),
    Leave,
    /// Everyone is taken out of it, you last: nothing is left of it for anyone.
    Delete,
}

/// A room or space to make (`AccountCommand::CreateRoom`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NewRoom {
    pub name: String,
    pub topic: String,
    pub space: bool,
    /// The space it goes in ("": none).
    pub parent: String,
    /// "invite", "space" (its space's members) or "public".
    pub join: String,
    pub encrypted: bool,
}

impl RoomSettings {
    /// As they'll be once the change is made (what the server has to say aside).
    pub fn apply(&mut self, c: &RoomChange) {
        match c {
            RoomChange::Name(n) => {
                self.name = n.clone();
                if !n.is_empty() {
                    self.shown = n.clone();
                }
            }
            RoomChange::Topic(t) => self.topic = t.clone(),
            RoomChange::Picture(None) => self.avatar.clear(),
            RoomChange::Join(j) => self.join = j.clone(),
            RoomChange::History(h) => self.history = h.clone(),
            RoomChange::Encrypt => self.encrypted = true,
            RoomChange::Level { what, level } => {
                if let Some(l) = self.levels.iter_mut().find(|l| l.0 == *what) {
                    l.1 = *level;
                }
            }
            RoomChange::Role { who, level } => {
                if let Some(p) = self.people.iter_mut().find(|p| p.id == *who) {
                    p.level = *level;
                    if p.me {
                        self.level = *level;
                    }
                }
            }
            RoomChange::Remove { who, .. } => self.people.retain(|p| p.id != *who),
            RoomChange::Unban(who) => self.banned.retain(|p| p.id != *who),
            RoomChange::Listed(on) => self.listed = Some(*on),
            RoomChange::Indexed(on) => self.indexed = *on,
            // (what it becomes is the server's to say)
            RoomChange::Address(_) | RoomChange::Picture(Some(_)) | RoomChange::Invite(_) | RoomChange::AddRoom(_) | RoomChange::DropRoom(_) | RoomChange::Leave | RoomChange::Delete => {}
        }
    }
}

/// A room of a space that the account isn't in (`AccountCommand::Browse`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct JoinableRoom {
    pub id: String,
    pub name: String,
    pub topic: String,
    /// Its icon's address (an mxc:// URI), "" for none.
    pub avatar: String,
    pub members: u32,
    pub how: JoinHow,
    /// Servers to join it through, as its space says.
    pub via: Vec<String>,
}

/// A place an account is signed in.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SessionInfo {
    pub id: String,
    pub name: String,
    /// From where it was last used, and when (0: the server doesn't say).
    pub ip: String,
    pub seen_ms: u64,
    pub verified: bool,
    /// Zeux's own, this one.
    pub this: bool,
}

/// Someone found by name in the server's list of people.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FoundPerson {
    pub id: String,
    pub name: String,
    pub avatar: String,
}

/// An invitation to a room or a DM the account hasn't answered yet.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InviteInfo {
    pub room: String,
    /// The room's name, or for a DM the inviter's.
    pub name: String,
    /// Who sent it (user id) and their display name.
    pub inviter: String,
    pub inviter_name: String,
    pub is_direct: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReactionInfo {
    pub key: String,
    pub count: u32,
    pub mine: bool,
    /// Who reacted (user ids), first to react first.
    pub senders: Vec<String>,
    /// A custom emoji's picture, fetched as an avatar is (`AccountCommand::Avatar`); empty for
    /// a Unicode one.
    pub image: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum MsgKind {
    #[default]
    Text,
    Emote,
    Notice,
    /// Membership changes, topic changes…
    System,
    /// Encrypted and we have no key (yet).
    Undecryptable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum MediaKind {
    #[default]
    Image,
    Sticker,
    Video,
    Audio,
    File,
}

/// An attachment without a word to it, as a line in a chat list, the inbox or a notification:
/// what it is, or its name when that says more.
pub fn attachment_line(kind: MediaKind, gif: bool, voice: bool, name: &str) -> String {
    match kind {
        MediaKind::Image if gif => "GIF".into(),
        MediaKind::Image => "Picture".into(),
        MediaKind::Sticker => "Sticker".into(),
        MediaKind::Video => "Video".into(),
        MediaKind::Audio if voice || name.is_empty() => "Voice message".into(),
        MediaKind::File if name.is_empty() => "File".into(),
        MediaKind::Audio | MediaKind::File => name.into(),
    }
}

/// What a message's attachment is, so the UI can lay it out before it is downloaded.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MediaInfo {
    pub kind: MediaKind,
    pub mime: String,
    /// Pixels; 0 when the sender didn't say.
    pub width: u32,
    pub height: u32,
    pub duration_ms: u64,
    pub blurhash: String,
    /// Images: a picture can be fetched (a thumbnail, or the image itself). Videos: a poster.
    pub has_picture: bool,
    /// Audio: it was recorded as a voice message.
    pub voice: bool,
    /// Audio: how loud it is over its length, each 0 to 1 (empty when the sender didn't say).
    pub waveform: Vec<f32>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MessageInfo {
    /// Event id, or a local id while it is being sent.
    pub id: String,
    pub sender_id: String,
    pub sender: String,
    /// The sender's picture (an mxc:// URI), if known.
    pub sender_avatar: String,
    pub ts_ms: u64,
    pub text: String,
    pub kind: MsgKind,
    /// Someone joined or left (a `System` line): left out with the setting that hides them.
    pub join_leave: bool,
    pub own: bool,
    /// The first one you hadn't read when the chat was opened (Matrix).
    pub first_new: bool,
    /// Someone else's, and your role lets you delete it (Matrix).
    pub may_delete: bool,
    /// Who has read up to here and no further (user ids), without you and its sender (Matrix).
    pub seen: Vec<String>,
    pub edited: bool,
    pub pending: bool,
    /// While it's sent with a file: how much of it is up (0 to 1).
    pub uploaded: f32,
    /// It couldn't be sent, and won't be by itself: why, if known, in `send_error`.
    pub failed: bool,
    pub send_error: String,
    /// The server can't be reached: it goes out once it can (still `pending`).
    pub waiting: bool,
    pub mentions_me: bool,
    pub reply_author: String,
    pub reply_text: String,
    /// The message it answers (its id), when it is a reply.
    pub reply_id: String,
    pub reactions: Vec<ReactionInfo>,
    /// An attachment: file name and size ("2.4 MB").
    pub file_name: String,
    pub file_size: String,
    pub media: Option<MediaInfo>,
    /// The first web link in the text, for its preview.
    pub link: String,
    /// Pinned in its room (Matrix).
    pub pinned: bool,
    /// The start of a thread: how many replies it has, the latest one ("name: text") and when.
    pub thread_count: u32,
    pub thread_latest: String,
    pub thread_ts_ms: u64,
    /// The text is only custom emoji (Discord): their pictures in order, fetched as avatars
    /// are, drawn large in the text's place.
    pub emoji_pics: Vec<String>,
    /// A poll to vote in (`text` says it too, for a preview, a copy and the search).
    pub poll: Option<PollInfo>,
    /// Who the text names, each as it's written there.
    pub mentions: Vec<Mention>,
}

/// Someone a message names: a click on the name shows who it is.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Mention {
    pub id: String,
    /// As the text has it, without the `@` before it.
    pub name: String,
}

impl MessageInfo {
    /// Its text, else what its attachment is ([`attachment_line`]): for a chat list or a quote.
    pub fn said(&self) -> String {
        match &self.media {
            _ if !self.text.is_empty() => self.text.clone(),
            Some(m) => attachment_line(m.kind, m.mime == "image/gif", m.voice, &self.file_name),
            None => self.file_name.clone(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PollInfo {
    pub question: String,
    pub answers: Vec<PollAnswer>,
    /// How many answers one may pick.
    pub max: u32,
    /// How many people voted.
    pub voters: u32,
    /// The votes may be shown (else whoever started it keeps them to its end).
    pub shown: bool,
    pub ended: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PollAnswer {
    pub id: String,
    pub text: String,
    pub votes: u32,
    /// You picked it.
    pub mine: bool,
}

/// What a web page says about itself (Open Graph), for the card under a message with a link.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LinkPreview {
    pub site: String,
    pub title: String,
    pub description: String,
    pub image: Option<media::Picture>,
    /// The picture's frames, when it moves.
    pub animation: Option<media::Animation>,
    /// The link is to a picture or a GIF: that is all there is to show of it, without a card round it.
    pub bare: bool,
}

/// A GIF that was found ([`AccountCommand::Gifs`]): a message with its address shows it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Gif {
    pub url: String,
    pub title: String,
    pub width: u32,
    pub height: u32,
}

/// The first of [`preview_links`].
pub fn preview_link(text: &str) -> Option<String> {
    preview_links(text).into_iter().next()
}

/// The links a message gets preview cards for, each once, in its order: those outside code (a
/// fenced block, also one left open at the end, or an inline code span) and outside quoted
/// lines (a reply's fallback quotes the message it answers), as Element and Discord do.
pub fn preview_links(text: &str) -> Vec<String> {
    // (nor a hidden one's: its card would tell)
    let text = outside_code(&spoiler::masked(text));
    let (mut rest, mut out) = (text.as_str(), Vec::new());
    while let Some(at) = rest.find("http").filter(|_| out.len() < MAX_CARDS) {
        rest = &rest[at..];
        let link = (rest.starts_with("https://") || rest.starts_with("http://")).then(|| first_link(rest)).flatten();
        rest = &rest[link.as_ref().map_or(4, String::len)..];
        out.extend(link.filter(|l| !out.contains(l)));
    }
    out
}

/// How many preview cards one message has at most.
const MAX_CARDS: usize = 10;

/// Which of a message's `links` its `cards` are of, by the addresses the platform gave them: it
/// may write one another way (youtu.be → youtube.com). Those that aren't there as written, each
/// with a card nobody has: in order when there are as many of both, else only the first link.
pub fn links_of_cards(links: &[String], cards: &[&str]) -> Vec<(String, usize)> {
    let left: Vec<&String> = links.iter().filter(|l| !cards.contains(&l.as_str())).collect();
    let free: Vec<usize> = (0..cards.len()).filter(|&i| !links.iter().any(|l| l == cards[i])).collect();
    match (left.first(), free.first().or((links.len() == 1 && !cards.is_empty()).then_some(&0))) {
        _ if left.len() == free.len() => left.into_iter().cloned().zip(free).collect(),
        (Some(&l), Some(&c)) if links.first() == Some(l) => vec![(l.clone(), c)],
        _ => Vec::new(),
    }
}

/// The text with code and quoted lines blanked out (each left as a space, so words around
/// them stay apart).
fn outside_code(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    // the fence a block was opened with (``` or ~~~, at least three), while inside one
    let mut fence: Option<(char, usize)> = None;
    for line in text.split_inclusive('\n') {
        let t = line.trim_start();
        let run = |c: char| t.chars().take_while(|&x| x == c).count();
        if let Some((c, n)) = fence {
            if run(c) >= n && t[run(c) * c.len_utf8()..].trim().is_empty() {
                fence = None;
            }
            out.push('\n');
            continue;
        }
        if let Some(c) = ['`', '~'].into_iter().find(|&c| run(c) >= 3) {
            // ```code``` on one line: a span that ends on the line it starts
            let n = run(c);
            if c == '`' && t[n..].contains(&"`".repeat(n)) {
                out.push_str(&without_code_spans(line));
                continue;
            }
            fence = Some((c, n));
            out.push('\n');
            continue;
        }
        if t.starts_with('>') {
            out.push('\n');
            continue;
        }
        out.push_str(&without_code_spans(line));
    }
    out
}

/// A line with its `code spans` blanked out: a run of backticks opens one, and the next run as
/// long closes it; a run that nothing closes is plain text (as in CommonMark).
fn without_code_spans(line: &str) -> String {
    let b = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    let mut copied = 0;
    while i < b.len() {
        if b[i] != b'`' {
            i += 1;
            continue;
        }
        let n = b[i..].iter().take_while(|&&c| c == b'`').count();
        // the closing run: exactly n backticks
        let mut j = i + n;
        let mut close = None;
        while j < b.len() {
            if b[j] == b'`' {
                let m = b[j..].iter().take_while(|&&c| c == b'`').count();
                if m == n {
                    close = Some(j + m);
                    break;
                }
                j += m;
            } else {
                j += 1;
            }
        }
        match close {
            Some(end) => {
                out.push_str(&line[copied..i]);
                out.push(' ');
                copied = end;
                i = end;
            }
            None => i += n,
        }
    }
    out.push_str(&line[copied..]);
    out
}

/// The first http(s) link in a text, without the punctuation that ends a sentence around it.
pub fn first_link(text: &str) -> Option<String> {
    let start = [text.find("https://"), text.find("http://")].into_iter().flatten().min()?;
    let rest = &text[start..];
    let end = rest.find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '`')).unwrap_or(rest.len());
    let mut url = &rest[..end];
    loop {
        let before = url.len();
        url = url.trim_end_matches(['.', ',', ';', ':', '!', '?', '\'', '*', '_']);
        // a closing bracket that doesn't close one in the link
        if url.ends_with(')') && url.matches('(').count() < url.matches(')').count() {
            url = &url[..url.len() - 1];
        }
        if url.ends_with(']') && !url.contains('[') {
            url = &url[..url.len() - 1];
        }
        if url.len() == before {
            break;
        }
    }
    let host = url.split("://").nth(1)?.split(['/', '?', '#']).next()?;
    (host.contains('.') || host.starts_with("localhost")).then(|| url.to_string())
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MemberInfo {
    pub id: String,
    pub name: String,
    pub avatar: String,
    pub admin: bool,
    /// "online", "idle", "offline", or "" when the server doesn't say
    pub presence: String,
    /// what they set as their status, if anything
    pub status: String,
    /// You may remove them from the room, or ban them.
    pub may_remove: bool,
    pub may_ban: bool,
}

/// How many people a room has, as its server says (0: it doesn't): the list may come in pieces.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MemberCount {
    pub all: u32,
    /// Those of them that are online.
    pub online: u32,
}

/// Who else `@` reaches in a room, beside its people: the whole room (Matrix `@room`), everyone
/// or everyone online (Discord `@everyone`, `@here`), or a role (Discord). Only those the
/// account may notify there.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GroupMention {
    /// As typed after the `@`: "room", "everyone", a role's name.
    pub name: String,
    /// Who it notifies, as the completion popup says it.
    pub about: String,
}

/// Where `@name` is written in `text` for one of `names` (without their `@`), as a mention: at
/// the start or after a space or an opening bracket or quote, and ending where the word does,
/// outside code. The longest name wins where two start alike ("@Ana Maria" over "@Ana").
/// Each as its place in the text (the `@` with it) and the name's index.
pub fn mention_spots(text: &str, names: &[&str]) -> Vec<(std::ops::Range<usize>, usize)> {
    let mut order: Vec<(usize, String, usize)> = names.iter().enumerate().filter(|(_, n)| !n.is_empty()).map(|(i, n)| (i, n.to_lowercase(), n.chars().count())).collect();
    order.sort_by_key(|(_, _, long)| std::cmp::Reverse(*long));
    let mut out = Vec::new();
    // code (between backticks) says nothing
    let (mut code, mut next, mut before) = (false, 0, None);
    for (at, c) in text.char_indices() {
        let starts = before.is_none_or(|c: char| c.is_whitespace() || matches!(c, '(' | '[' | '{' | '"' | '\''));
        before = Some(c);
        code ^= c == '`';
        if c != '@' || code || !starts || at < next {
            continue;
        }
        let rest = &text[at + 1..];
        let found = order.iter().find_map(|(i, name, long)| {
            // (as many characters: a lower case letter can take more or fewer bytes)
            let end = rest.char_indices().nth(*long).map_or(rest.len(), |x| x.0);
            let mut after = rest[end..].chars();
            let ends = match after.next() {
                None => true,
                // (the server of somebody's address: "@ana:example.org" isn't the Ana here)
                Some(':') => !after.next().is_some_and(char::is_alphanumeric),
                Some(c) => !(c.is_alphanumeric() || c == '_'),
            };
            (ends && rest[..end].to_lowercase() == *name).then_some((at..at + 1 + end, *i))
        });
        if let Some(f) = found {
            next = f.0.end;
            out.push(f);
        }
    }
    out
}

/// A place in an account's own order of its servers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum OrderItem {
    Server(String),
    Folder { name: String, servers: Vec<String> },
}

/// A platform's program, when it's one of its own (`process`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProgramState {
    /// It has no accounts, so it isn't running.
    Idle,
    Running,
    /// It stopped by itself (`why`), and is started again in `secs`.
    Stopped { why: String, secs: u64 },
    /// It can't be started: its accounts are offline until it's asked for again.
    Failed { why: String },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Event {
    /// An account appeared or its status changed.
    Account(AccountInfo),
    /// Signed out or its login failed: forget it.
    AccountGone(String),
    /// A sign-in began, as this account: signing out of it (`AccountCommand::Logout`) gives the
    /// sign-in up. The hub says it, for every platform.
    LoginStarted { account: String },
    LoginFailed {
        #[serde(deserialize_with = "wire::protocol")]
        protocol: Protocol,
        error: String,
    },
    /// A login that takes steps moved on.
    LoginProgress {
        account: String,
        #[serde(deserialize_with = "wire::protocol")]
        protocol: Protocol,
        step: LoginStep,
    },
    /// Everything an account shows in the sidebar, replacing what it showed before.
    Servers { account: String, servers: Vec<ServerInfo>, dms: Vec<DmInfo> },
    /// The account's friends without a DM (the others are in `Servers`), replacing the ones
    /// before.
    Friends { account: String, friends: Vec<FriendInfo> },
    /// The account's unanswered invitations, replacing the ones before.
    Invites { account: String, invites: Vec<InviteInfo> },
    /// How the account's own client orders its servers (Matrix: Cinny's sidebar with its
    /// folders, else Element's space order). Server ids as in `ServerInfo::id`.
    ServerOrder { account: String, items: Vec<OrderItem> },
    /// Matrix: the whole rail as another Zeux of yours left it with this account (its JSON,
    /// src/rail.rs); empty: none did.
    RailOrder { account: String, doc: String },
    /// An account signed in for the first time gets its rooms bit by bit (`coming`), up to
    /// here (false): what's unread in them isn't news.
    FirstRooms { account: String, coming: bool },
    /// The newest messages of an open room, oldest first, replacing what was there.
    /// `at_start`: there is nothing older.
    Timeline { account: String, room: String, messages: Vec<MessageInfo>, at_start: bool },
    /// A room's people, and who else `@` reaches there (`groups`). `many`: how many there are, if
    /// `members` are only the first of them.
    Members {
        account: String,
        room: String,
        members: Vec<MemberInfo>,
        groups: Vec<GroupMention>,
        #[serde(default)]
        many: MemberCount,
    },
    /// A room's pinned messages, the latest first (`AccountCommand::Pins`); sent again as more
    /// of them load (`loading`: some are still on the way).
    Pins { account: String, room: String, messages: Vec<MessageInfo>, loading: bool },
    /// The answer to `AccountCommand::News`, the oldest first.
    News { account: String, room: String, messages: Vec<MessageInfo> },
    /// The first message of a room from a time on (`AccountCommand::AtDate`).
    Dated { account: String, room: String, event: String },
    /// Everyone the account has blocked.
    Blocked { account: String, users: Vec<String> },
    /// Every version of an edited message, the latest first (`AccountCommand::Edits`).
    Edits { account: String, room: String, messages: Vec<MessageInfo> },
    /// The people and public rooms found by a name (`AccountCommand::Directory`); `error`: what
    /// went wrong with the rooms, to show.
    Directory { account: String, query: String, people: Vec<FoundPerson>, rooms: Vec<JoinableRoom>, error: String },
    /// Where the account is signed in, the latest used first (`AccountCommand::Sessions`).
    Sessions { account: String, sessions: Vec<SessionInfo>, error: String },
    /// The rooms you share with someone (`AccountCommand::Common`).
    Common { account: String, user: String, rooms: Vec<String> },
    /// A room's threads, each as its first message, the latest active first
    /// (`AccountCommand::Threads`); `loading`: more are on the way.
    Threads { account: String, room: String, messages: Vec<MessageInfo>, loading: bool },
    /// Messages a search found (`AccountCommand::Search`, its `id`), the latest first, after
    /// the ones already sent. `note`: how far it looked, for the user. `more`: what to pass as
    /// `from` to look further back ("": the start of the chat was reached). `done`: it stopped.
    /// `room` "": every chat was searched, and `rooms` says where each message is.
    Found { account: String, room: String, id: u32, messages: Vec<MessageInfo>, rooms: Vec<String>, note: String, more: String, done: bool },
    /// How the account's search index is doing (`set_indexing`).
    SearchIndex { account: String, state: IndexState },
    /// The answer to `AccountCommand::RoomSettings`.
    RoomSettings { account: String, settings: RoomSettings },
    /// A change was made, or why it wasn't. `person`: who got a role.
    RoomChanged { account: String, room: String, change: RoomChange, error: Option<String>, person: Option<RoomPerson> },
    /// Mumble: the server showed another certificate than the last time, and no CA vouches for it,
    /// so Zeux didn't connect. SHA-256 fingerprints, in hex. `AccountCommand::TrustCert` accepts it.
    CertChanged { account: String, server: String, old: String, new: String },
    /// `AccountCommand::LoadNewer` came to the latest message.
    AtLatest { account: String, room: String },
    /// Messages followed for a notification (`AccountCommand::See`): as they are now (their
    /// reactions), sent again as they change. Only those found.
    Watched { account: String, room: String, messages: Vec<MessageInfo> },
    /// The account's program stopped and is running again (`process`): it knows nothing of what
    /// it was asked before, so the open room is opened again and what never came asked for again.
    /// Zeux's own, not a plugin's to send.
    Restarted { account: String },
    /// What a platform's program is doing (`process`). Zeux's own, not a plugin's to send.
    Platform {
        #[serde(deserialize_with = "wire::protocol")]
        protocol: Protocol,
        state: ProgramState,
    },
    /// A short note for the user (a toast).
    Notice { account: String, text: String },
    /// Where an account's encryption stands, or a step of setting it up / verifying.
    /// `with`: somebody else being verified, by name ("": the account's own sessions). `check`:
    /// which comparing of emojis the step is of, as there may be several ("": of none). Both
    /// sides of one have the same.
    E2ee {
        account: String,
        status: E2eeStatus,
        step: E2eeStep,
        #[serde(default)]
        with: String,
        #[serde(default)]
        check: String,
        /// The id of whoever `with` is (the account's own: another session of it).
        #[serde(default)]
        who: String,
        /// What that other session calls itself.
        #[serde(default)]
        session: String,
    },
    /// Whether somebody is who they say (`E2eeAction::TrustOf`; again once they were verified).
    Trust { account: String, user: String, trust: Trust },
    /// The account was just added (login worked): the UI can close its login dialog.
    LoggedIn { account: String },
    /// A chat the user asked for is ready: open it (once it is in the sidebar).
    ChatReady { account: String, room: String },
    ChatFailed { account: String, error: String },
    /// A space's rooms the account isn't in, in the space's order (`AccountCommand::Browse`);
    /// None: they couldn't be had just now.
    Joinable { account: String, server: String, rooms: Option<Vec<JoinableRoom>> },
    /// `AccountCommand::JoinRoom` ended without being in the room: it failed, or it was asked
    /// for (`text` says which, to show). Joined, it's `ChatReady`.
    JoinAnswer { account: String, room: String, text: String },
    /// The picture of a message's attachment (`full`: the whole image, for the viewer; else
    /// the size the timeline shows). `None`: it couldn't be had (`error` says why). A moving
    /// one comes in two (`media::in_steps`): its still with `more` (and maybe a one-frame
    /// animation, the still at its frames' likely size, to show until they come), then its
    /// frames alone.
    Media { account: String, event: String, full: bool, picture: Option<media::Picture>, animation: Option<media::Animation>, more: bool, error: String },
    /// A picture asked for with `AccountCommand::Avatar` (`None`: there's none to be had).
    /// `animation`: its frames, when it moves (a GIF or animated WebP).
    Avatar { account: String, url: String, picture: Option<media::Picture>, animation: Option<media::Animation> },
    /// An attachment was saved to a file or opened (or that failed).
    Saved { account: String, text: String, path: String, then: AfterSave },
    /// A link's preview (`None`: the page has none).
    Preview { account: String, url: String, preview: Option<LinkPreview> },
    /// Where an attachment can be streamed from (`url` empty: it can't, e.g. it's encrypted;
    /// fetch it whole). `header` is an HTTP header line the request needs.
    StreamUrl { account: String, event: String, url: String, header: String },
    /// Who is talking on an account right now (user ids, as in `VoiceUserInfo`; `me`: we are).
    Talking { account: String, users: Vec<String>, me: bool },
    /// Who is typing in the open room (their names; not us). Empty: nobody now.
    Typing { account: String, room: String, names: Vec<String> },
    /// The account's voice connection changed.
    Voice { account: String, status: VoiceStatus },
    /// Somebody calls the user in a DM (`on`), or doesn't any longer: they gave up, or it was
    /// answered or declined, here or elsewhere (`Capabilities::dm_calls`).
    Ring { account: String, room: String, on: bool },
    /// The GIFs found for these words, or why there are none (`AccountCommand::Gifs`). Their pictures
    /// come after them, one by one.
    Gifs { account: String, query: String, gifs: Vec<Gif>, error: String },
    /// How one of them looks (`url`: its address), small.
    GifPicture { account: String, url: String, animation: media::Animation },
    /// The cameras there are, by their names (asked for with `AccountCommand::Cameras`).
    Cameras { account: String, names: Vec<String> },
    /// The next picture (a JPEG) of what somebody in the call shows, their screen or their camera
    /// (`AccountCommand::See`), or of our own camera while it's on (`user` is empty
    /// then). An empty picture: it's over.
    Video {
        account: String,
        user: String,
        camera: bool,
        #[serde(with = "wire::base64")]
        picture: Vec<u8>,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VoiceStatus {
    /// Microphone and speakers are connected.
    pub on: bool,
    /// Voice goes over UDP (else it's tunnelled through the control connection).
    pub udp: bool,
    pub ping_ms: u32,
    /// Why voice couldn't start or stopped ("" when fine).
    pub error: String,
    /// The connection dropped: voice comes back with it, in the channel you were in.
    pub waiting: bool,
    /// We share a screen or a window in the call (`AccountCommand::Share`).
    pub sharing: bool,
    /// Our camera is on in it (`AccountCommand::Camera`).
    pub camera: bool,
    /// The most the picture of a shared screen may have in this call, for this account
    /// (`Capabilities::share_quality`), and why not more, for the user ("": nothing to say).
    pub share_most: ShareQuality,
    pub share_note: String,
}

/// How high the picture of a shared screen is at most, in pixels (it's as wide as 16:9 has it), and
/// how many there are a second. 0: as the platform has it by itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShareQuality {
    pub height: u32,
    pub fps: u32,
}

impl ShareQuality {
    /// The same, but nothing of it over `most`.
    pub fn within(self, most: ShareQuality) -> ShareQuality {
        let least = |a: u32, b: u32| if b == 0 { a } else { a.min(b) };
        ShareQuality { height: least(self.height, most.height), fps: least(self.fps, most.fps) }
    }
}

/// How voice behaves; the same for every account.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VoiceConfig {
    pub ptt: bool,
    /// 0 (only loud speech opens the mic) – 1 (almost anything does).
    pub sensitivity: f32,
    pub noise_suppression: bool,
    /// The kind of it: 0 normal, 1 stronger (hardly anything between words), 2 the network that
    /// cleans under the words too. 1 and 2: 30 ms later.
    pub noise: u8,
    /// Brings your voice to about the same loudness (in Zeux only: the system's microphone volume
    /// stays as it is).
    pub auto_gain: bool,
    /// Device names, "" for the system's default.
    pub input: String,
    pub output: String,
}

impl Default for VoiceConfig {
    fn default() -> Self {
        VoiceConfig { ptt: false, sensitivity: 0.42, noise_suppression: true, noise: 0, auto_gain: true, input: String::new(), output: String::new() }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct E2eeStatus {
    /// This device is signed by the account's cross-signing key.
    pub verified: bool,
    /// Secret storage and key backup are set up (a recovery key exists).
    pub recovery: bool,
    /// The account has a cross-signing identity at all.
    pub identity: bool,
}

/// What happens to a downloaded attachment.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AfterSave {
    /// "Saved to …"
    Toast,
    /// The system's app opens it.
    Open,
    /// It goes on the clipboard (a picture as a picture, anything else as a file).
    Copy,
    /// Zeux's own player plays it.
    Play,
    /// Zeux's picture viewer shows it.
    View,
}

/// What an account knows of somebody else's encryption identity.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Trust {
    /// They have none, or it isn't known: nothing to verify.
    #[default]
    Unknown,
    /// Never compared.
    New,
    Verified,
    /// They were verified, and have another one now.
    Changed,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum E2eeStep {
    /// Nothing going on: just the status.
    Idle,
    /// The status changed; whatever the dialog shows stays.
    Status,
    /// A fresh account: offer to make a recovery key.
    Setup,
    /// This device isn't verified yet: recovery key or another session.
    Verify,
    /// Show this recovery key once, so the user can keep it.
    Key(String),
    /// Another session asks to verify this one; the text says which.
    Incoming(String),
    Waiting(String),
    /// Compare these emojis ("🐶 Dog") with the other session.
    Sas(Vec<String>),
    Done(String),
    Error(String),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum E2eeAction {
    /// Send the current status.
    Status,
    SetupRecovery,
    NewRecoveryKey,
    Recover(String),
    /// Ask the account's other sessions to verify this one.
    VerifyWithDevice,
    /// Ask somebody else to compare emojis (in the direct chat with them).
    VerifyUser(String),
    /// Whether somebody else is verified (`Event::Trust`).
    TrustOf(String),
    /// An answer to one check (`Event::E2ee`'s `check`).
    AcceptIncoming(String),
    SasConfirm(String),
    SasMismatch(String),
    Cancel(String),
    ExportKeys { path: String, passphrase: String },
    ImportKeys { path: String, passphrase: String },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum LoginRequest {
    Matrix { homeserver: String, user: String, password: String, recovery_key: String },
    /// `cert`: a certificate to use (.p12 / .pfx / .pem), "" to make a new one. `host` ""
    /// makes only the identity; servers are added to it later (`AccountCommand::AddServer`).
    Mumble { host: String, port: u16, user: String, password: String, cert: String, cert_password: String },
    /// A plugin's protocol: the way to sign in that was picked and what was filled in, both by
    /// their ids in its manifest (`manifest::LoginMethod`).
    Plugin {
        #[serde(deserialize_with = "wire::protocol")]
        protocol: Protocol,
        method: String,
        fields: std::collections::BTreeMap<String, Secret>,
    },
}

impl LoginRequest {
    pub fn protocol(&self) -> Protocol {
        match self {
            LoginRequest::Matrix { .. } => "matrix",
            LoginRequest::Mumble { .. } => "mumble",
            LoginRequest::Plugin { protocol, .. } => protocol,
        }
    }
}

/// A string that must never reach a log: its `Debug` shows only that it is there.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[serde(transparent)]
pub struct Secret(pub String);

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_empty() { "Secret(\"\")" } else { "Secret(***)" })
    }
}

/// A step of a login that takes several (a QR code, a code to enter in a browser), for
/// its dialog.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum LoginStep {
    /// Waiting on the server (connecting, or a fresh code after the last one ran out).
    Waiting(String),
    /// Show this address as a QR code for the phone to scan.
    Qr(String),
    /// Show this code, to be entered where `about` says.
    Code { code: String, about: String },
    /// Scanned on a phone signed in as this user; waiting for them to confirm there.
    /// `avatar`: their picture's address ("" for none).
    Scanned { name: String, avatar: String },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum AccountCommand {
    /// The room is on screen: follow its timeline (and stop following the one before). `read`:
    /// it's in front of you, so what is in it is read, and what comes, until `Close`.
    Open { room: String, read: bool },
    /// The open room isn't in front of you any more (another account's chat, Home, a server's
    /// page, or Zeux lost the focus): its new messages stay unread until it's opened again
    /// (`Open`, the same room: read up to the end then).
    Close,
    Send { room: String, text: String, reply_to: Option<String> },
    /// You're typing in a room (true, again every few seconds while you are) or stopped.
    Typing { room: String, typing: bool },
    React { room: String, event: String, key: String },
    /// Your vote in a poll: every answer you pick, in place of those before (none: no vote).
    Vote { room: String, event: String, answers: Vec<String> },
    /// Matrix: a new poll; `max` answers each may pick, `hidden`: the votes show when it ends.
    NewPoll { room: String, question: String, answers: Vec<String>, max: u32, hidden: bool },
    /// Ends a poll of yours.
    EndPoll { room: String, event: String },
    /// Delete a message (yours, or anyone's where you moderate).
    Redact { room: String, event: String },
    /// Matrix: tell the server's admins about a message, and why ("": no reason given).
    Report { room: String, event: String, reason: String },
    /// Try a message that `failed` again (`Redact` takes one that wasn't sent back).
    Resend { room: String, event: String },
    /// Change the text of one of your messages.
    Edit { room: String, event: String, text: String },
    /// Matrix: every version of an edited message (answered with `Event::Edits`).
    Edits { room: String, event: String },
    /// Matrix: people the server knows by `query`, and public rooms with it, of `server`'s
    /// directory ("": the account's own). Answered with `Event::Directory`.
    Directory { query: String, server: String },
    /// Matrix: where the account is signed in (answered with `Event::Sessions`).
    Sessions,
    /// Matrix: signs one of those out; the server wants the password for it. The list comes
    /// again after it.
    EndSession { id: String, password: String },
    /// Pin a message in its room, or unpin it (Matrix: the room's pinned events).
    Pin { room: String, event: String, pin: bool },
    /// The room's pinned messages (answered with `Event::Pins`).
    Pins { room: String },
    /// Follow these messages of a room (a notification shows them): `Event::Watched` says
    /// what they are and their reactions, again as those change, and `React` finds them
    /// without the room open. Replaces what was followed in the room; none: stop.
    Watch { room: String, events: Vec<String> },
    /// Matrix: block someone (nothing they write or send comes in any more), or stop that.
    Block { user: String, on: bool },
    /// Matrix: the joined rooms someone is in too, as far as this device knows them
    /// (`Event::Common`).
    Common { user: String },
    /// The room's threads (answered with `Event::Threads`). A thread itself opens as a room:
    /// `Open` with its key (see [`THREAD`]), and what is sent there goes into the thread.
    Threads { room: String },
    /// Send a copy of a message (its text, picture or file) to other rooms of the account, each
    /// followed by `comment` if there is one.
    Forward { room: String, event: String, to: Vec<String>, comment: String },
    LoadOlder { room: String },
    /// The open room's member list is scrolled to the end of the `have` people there are of it: more of
    /// them (`Event::Members`, all of them), if there are (`Capabilities::long_lists`).
    MoreMembers { room: String, have: u32 },
    /// Show the open room around this message, however old (`Event::Timeline`, as an
    /// open room's always are). `Open` goes back to its latest ones.
    OpenAt { room: String, event: String },
    /// Matrix: which message the room has first at or after this time (`Event::Dated`).
    AtDate { room: String, ts_ms: u64 },
    /// What's new to you in a chat that isn't open (`Event::News`), for Home's inbox: its latest
    /// messages after what you've read, none of them yours, at most `most`. Nothing is read by
    /// it. Not answered: the chat's `preview` is shown.
    News { room: String, most: u32 },
    /// The room shown that way: a few newer messages.
    LoadNewer { room: String },
    /// Search a room's whole history (`Event::Found` with this `id`; it replaces the
    /// search before). `from`: "" for the latest, else where one before stopped. `room` "":
    /// every chat, the encrypted ones as far as the search index has them.
    Search { room: String, query: search::Search, id: u32, from: String },
    /// Nobody looks at the results any more.
    StopSearch,
    /// Mumble: move into a channel.
    Join { channel: String },
    /// Matrix: a DM with `@user:server` (the existing one, else a new one), or join `#alias` / `!id`.
    StartChat { target: String },
    /// Matrix: a room's or space's settings (`Event::RoomSettings`), and changing one of them
    /// (`Event::RoomChanged`).
    RoomSettings { room: String },
    ChangeRoom { room: String, change: RoomChange },
    /// Matrix: makes a room or a space (`Event::ChatReady` / `ChatFailed`).
    CreateRoom(NewRoom),
    /// Your own name (Matrix) or picture (Matrix, Mumble); the account says the new one with
    /// `Event::Account`.
    Profile(ProfileChange),
    /// Matrix: how you ordered the account's servers here, for your other clients (the other way
    /// of `Event::ServerOrder`).
    TellOrder { items: Vec<OrderItem> },
    /// Matrix: the whole rail, kept with the account for your other devices' Zeux (the other way
    /// of `Event::RailOrder`). `first`: only when there is none yet.
    TellRail { doc: String, first: bool },
    /// Matrix: which rooms of a space (`ServerInfo::id`) aren't joined (`Event::Joinable`).
    Browse { server: String },
    /// Matrix: join one of them, or ask to be let in (`JoinHow::Ask`).
    JoinRoom { room: String, via: Vec<String>, ask: bool },
    /// Matrix: join an invited room (answered with `Event::ChatReady`) or turn it down.
    AnswerInvite { room: String, accept: bool },
    /// The picture of an event's attachment, at most `max_side` pixels on its longer side.
    Media { room: String, event: String, full: bool, max_side: u32 },
    /// A profile picture or room icon, small (answered with `Event::Avatar`).
    Avatar { url: String },
    /// Download an event's attachment to `path` (`open`: then open it with the system's app).
    SaveMedia { room: String, event: String, path: String, then: AfterSave },
    /// Download a profile picture or room icon (an mxc:// address), the original file, to `path`.
    SaveAvatar { url: String, path: String, then: AfterSave },
    /// Upload a file to a room (as an image, video, audio or file, by what it is).
    SendFile { room: String, path: String, reply_to: Option<String> },
    /// A voice message: an OGG/Opus file, its length, and how loud it is over it (each 0 to 1).
    /// Only where the protocol has them (Matrix).
    SendVoice {
        room: String,
        /// (over the wire: the path of a file with it, which the reader deletes)
        #[serde(with = "wire::bytes")]
        file: Vec<u8>,
        duration_ms: u64,
        waveform: Vec<f32>,
        reply_to: Option<String>,
    },
    /// A link's preview, fetched by the server (Matrix: the homeserver's URL previews).
    Preview { url: String },
    /// An attachment's address for streaming it (answered with `Event::StreamUrl`). An
    /// encrypted one is fetched into `path` as it downloads, decrypted on the way, and the
    /// answer comes once there's enough of it to start.
    StreamUrl { room: String, event: String, path: String },
    E2ee(E2eeAction),
    /// Mumble: save the certificate and key (PEM) to a file.
    ExportIdentity { path: String },
    /// Mumble: use this certificate from now on (.p12 / .pfx / .pem).
    ImportIdentity { path: String, password: String },
    /// Mumble: save a server for this identity and connect to it.
    AddServer { host: String, port: u16, password: String },
    /// Mumble: connect to a saved server (`server`: its `ServerInfo::id`) or leave it. It is
    /// remembered: a server left stays unconnected at the next start. `server` "*": the whole
    /// account, on every protocol (Matrix stops and starts syncing).
    Connect { server: String, on: bool },
    /// Mumble: this certificate of the server is its own (`Event::CertChanged`'s `new`): keep it
    /// and connect.
    TrustCert { server: String, fingerprint: String },
    /// Mumble: forget a saved server.
    RemoveServer { server: String },
    /// Mumble: keep a server's chat on this computer from now on, or stop and delete what was
    /// kept.
    KeepChat { server: String, on: bool },
    /// Voice: connect the microphone and speakers in the current channel, or go back to
    /// text only (answered with `Event::Voice`).
    Voice { on: bool },
    /// Voice: mute or deafen ourselves.
    SelfState { mute: bool, deaf: bool },
    /// Voice: a call in a DM isn't taken (`Event::Ring`).
    Decline { room: String },
    /// Voice: share what the user picked in the call, or stop (`Capabilities::shares_screen`). A
    /// screen is "screen:<its number>:0", a window "window:<its handle>:0"; "" is everything there is
    /// (on Linux whatever the system then asks for). `sound` goes along with it
    /// (`Capabilities::shares_sound`), and the picture is as good as `quality`
    /// (`Capabilities::share_quality`).
    Share {
        what: Option<String>,
        #[serde(default)]
        sound: web::Sound,
        #[serde(default)]
        quality: ShareQuality,
    },
    /// GIFs to send in this room are looked for (`Capabilities::gifs`, answered with `Event::Gifs`).
    Gifs { room: String, query: String },
    /// Voice: our camera, on or off in the call (`Capabilities::camera`). `name`: which one, of those
    /// there are (`Cameras`; "": the usual one). With one on already, another takes its place.
    Camera {
        on: bool,
        #[serde(default)]
        name: String,
    },
    /// Voice: which cameras there are, for the call the user is in (`Event::Cameras`).
    Cameras,
    /// Voice: what somebody in the call shows is on screen now, or no longer (`Event::Video`,
    /// `Capabilities::watches`). One at a time: another takes the place of the one before.
    See { user: String, camera: bool, on: bool },
    /// Voice: how loud somebody in the call is for us (0 to 2, 1: as they are), or not heard at all, where
    /// the platform's calls have the sound themselves (`Capabilities::person_volumes`). Elsewhere Zeux
    /// does that ([`person_gain`]).
    PersonVolume { user: String, volume: f32, muted: bool },
    /// Voice: the push-to-talk key went down or up. This and `VoiceConfig` stay in Zeux, which
    /// has the microphone (`voice`; but see `Capabilities::own_sound`): an account isn't sent them.
    Ptt(bool),
    VoiceConfig(VoiceConfig),
    /// Everything in these rooms (channels) has been seen.
    MarkRead { rooms: Vec<String> },
    /// Matrix: rooms to come back to: unread until they're opened again.
    MarkUnread { rooms: Vec<String> },
    /// Mute or unmute rooms (Matrix: a push rule, so every client sees it).
    Mute { rooms: Vec<String>, muted: bool },
    /// Mute or unmute a server (`ServerInfo::id`) whole, with what is added to it later
    /// (`Capabilities::server_mutes`; elsewhere each of its rooms is muted).
    MuteServer { server: String, muted: bool },
    /// Notify for every message in these rooms, or only for mentions (Matrix: the room's push
    /// rule; either one replaces a mute).
    Notify { rooms: Vec<String>, mentions_only: bool },
    /// The user wants the platform's own site, in a window and signed in as this account
    /// (`Capabilities::own_page`), at this chat ("": wherever it begins).
    OwnPage { room: String },
    Logout,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Command {
    Login(LoginRequest),
    Account { account: String, cmd: AccountCommand },
    /// Settings → Plugins, for a protocol.
    Platform { protocol: String, change: PlatformChange },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlatformChange {
    /// Its accounts connect (again).
    On,
    /// Its accounts stop, and nobody can sign in; what they saved stays.
    Off,
    /// Its program ends and starts again, also one that couldn't be started before.
    Restart,
}

/// The end of a chat that is new to you (`AccountCommand::News`), of its messages with the
/// oldest first: at most `most`, none of yours or before one, nor what's `read` or before that.
pub fn news(msgs: &[MessageInfo], most: usize, read: impl Fn(&MessageInfo) -> bool) -> Vec<MessageInfo> {
    let mut v: Vec<MessageInfo> = msgs.iter().rev().filter(|m| m.kind != MsgKind::System).take_while(|m| !m.own && !read(m)).take(most).cloned().collect();
    v.reverse();
    v
}

// ------------------------------------------------------------------ bus

/// The adapter side of the event queue.
#[derive(Clone)]
pub struct Events {
    shared: Arc<Shared>,
}

struct Shared {
    queue: Mutex<Vec<Event>>,
    pending: AtomicBool,
    wake: Box<dyn Fn() + Send + Sync>,
}

impl Events {
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> Self {
        Events { shared: Arc::new(Shared { queue: Mutex::new(Vec::new()), pending: AtomicBool::new(false), wake: Box::new(wake) }) }
    }

    pub fn send(&self, e: Event) {
        let mut queue = self.shared.queue.lock().unwrap();
        // (thirty a second, and large: they don't pile up while Zeux is busy)
        if let Event::Video { account, user, camera, .. } = &e {
            queue.retain(|q| !matches!(q, Event::Video { account: a, user: u, camera: c, .. } if (a, u, c) == (account, user, camera)));
        }
        queue.push(e);
        drop(queue);
        if !self.shared.pending.swap(true, Ordering::AcqRel) {
            (self.shared.wake)();
        }
    }

    /// Everything queued so far; of several snapshots of one thing only the newest is kept.
    pub fn drain(&self) -> Vec<Event> {
        self.shared.pending.store(false, Ordering::Release);
        let v = std::mem::take(&mut *self.shared.queue.lock().unwrap());
        coalesce(v)
    }
}

fn coalesce(v: Vec<Event>) -> Vec<Event> {
    use std::collections::HashSet;
    let mut seen: HashSet<(u8, String, String)> = HashSet::new();
    let mut out: Vec<Event> = Vec::with_capacity(v.len());
    for e in v.into_iter().rev() {
        let key = match &e {
            Event::Timeline { account, room, .. } => Some((0, account.clone(), room.clone())),
            Event::Servers { account, .. } => Some((1, account.clone(), String::new())),
            Event::Members { account, room, .. } => Some((2, account.clone(), room.clone())),
            Event::Invites { account, .. } => Some((3, account.clone(), String::new())),
            Event::Talking { account, .. } => Some((4, account.clone(), String::new())),
            Event::Voice { account, .. } => Some((5, account.clone(), String::new())),
            Event::Ring { account, room, .. } => Some((7, account.clone(), room.clone())),
            Event::Typing { account, room, .. } => Some((6, account.clone(), room.clone())),
            Event::Video { account, user, camera, .. } => Some((8 + u8::from(*camera), account.clone(), user.clone())),
            _ => None,
        };
        if let Some(k) = key {
            if !seen.insert(k) {
                continue;
            }
        }
        out.push(e);
    }
    out.reverse();
    out
}

// ------------------------------------------------------------------ presence

/// What others are told about you (Settings → Accounts → Privacy). Adapters read it when they
/// start and follow it as it changes; each goes by what is said `of` its account.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Presence {
    /// "online", "idle", "dnd" (no notifications here; the network sees you online if it has
    /// no such state) or "invisible" (others see you offline).
    pub state: String,
    /// Your status message ("" for none).
    pub status: String,
    /// Read receipts that only your own sessions see.
    pub private_receipts: bool,
    /// Others see when you're typing.
    pub typing: bool,
    /// The accounts with a state and a message of their own.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub own: Vec<PresenceOf>,
}

/// What others are told about you on one account.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PresenceOf {
    pub account: String,
    pub state: String,
    pub status: String,
}

impl Presence {
    /// What goes for one account.
    pub fn of(&self, account: &str) -> Presence {
        let (state, status) = self.own.iter().find(|p| p.account == account).map_or((&self.state, &self.status), |p| (&p.state, &p.status));
        Presence { state: state.clone(), status: status.clone(), own: vec![], ..*self }
    }
}

impl Default for Presence {
    fn default() -> Self {
        Presence { state: "online".into(), status: String::new(), private_receipts: false, typing: true, own: vec![] }
    }
}

static PRESENCE: std::sync::OnceLock<tokio::sync::watch::Sender<Presence>> = std::sync::OnceLock::new();

fn presence_tx() -> &'static tokio::sync::watch::Sender<Presence> {
    PRESENCE.get_or_init(|| tokio::sync::watch::channel(Presence::default()).0)
}

/// Set before the accounts start (so none says "online" first), and whenever it changes.
pub fn set_presence(p: Presence) {
    presence_tx().send_if_modified(|old| {
        let changed = *old != p;
        *old = p;
        changed
    });
}

pub fn presence() -> Presence {
    presence_tx().borrow().clone()
}

/// Wakes when the presence changes.
pub fn watch_presence() -> tokio::sync::watch::Receiver<Presence> {
    presence_tx().subscribe()
}

/// Whether encrypted chats are kept in an index on this computer, to search them (Settings →
/// Accounts → Privacy). Off keeps what there is, for when it's turned on again.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Indexing {
    #[default]
    Off,
    On,
    /// Off, and what was kept is deleted.
    Deleted,
}

/// How big an account's index is and how far it goes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct IndexState {
    pub messages: u64,
    pub bytes: u64,
    /// Chats not read to their start yet, and about where the reading is (0: nowhere).
    pub waiting: u32,
    pub back_to_ms: u64,
    /// It waits: the network is metered (`metered`).
    pub held: bool,
}

static METERED: std::sync::OnceLock<fn() -> bool> = std::sync::OnceLock::new();

/// The app's way to ask the system whether what's downloaded now is counted or paid for (it may
/// take a moment: not on the UI's thread).
/// How a file is opened with the system's app for it, where that isn't a program to start
/// (Android: src/android/mod.rs).
static OPEN: std::sync::OnceLock<fn(&str)> = std::sync::OnceLock::new();

pub fn set_opener(open: fn(&str)) {
    let _ = OPEN.set(open);
}

/// `false`: it's up to the caller.
pub fn opened(path: &str) -> bool {
    OPEN.get().map(|open| open(path)).is_some()
}

pub fn set_metered_check(f: fn() -> bool) {
    let _ = METERED.set(f);
}

/// The network is metered (a phone's hotspot, a mobile plan): what can wait, waits.
pub fn metered() -> bool {
    METERED.get().is_some_and(|f| f())
}

static INDEXING: std::sync::OnceLock<tokio::sync::watch::Sender<Indexing>> = std::sync::OnceLock::new();

fn indexing_tx() -> &'static tokio::sync::watch::Sender<Indexing> {
    INDEXING.get_or_init(|| tokio::sync::watch::channel(Indexing::default()).0)
}

/// Set before the accounts start, and when it changes.
pub fn set_indexing(to: Indexing) {
    indexing_tx().send_if_modified(|old| std::mem::replace(old, to) != to);
}

/// Wakes when it changes.
pub fn watch_indexing() -> tokio::sync::watch::Receiver<Indexing> {
    indexing_tx().subscribe()
}

/// Settings that every platform goes by, in Zeux or in a process of its own.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Habits {
    /// Times are written "2:05 PM", not "14:05" (`time::set_twelve`).
    pub twelve: bool,
    /// Photos are sent with where and when they were taken (`details::keep`).
    pub photo_details: bool,
}

static HABITS: std::sync::OnceLock<tokio::sync::watch::Sender<Habits>> = std::sync::OnceLock::new();

fn habits_tx() -> &'static tokio::sync::watch::Sender<Habits> {
    HABITS.get_or_init(|| tokio::sync::watch::channel(Habits::default()).0)
}

pub fn habits() -> Habits {
    *habits_tx().borrow()
}

/// Changes them; `true`: that's a change.
pub fn change_habits(f: impl FnOnce(&mut Habits)) -> bool {
    habits_tx().send_if_modified(|h| {
        let before = *h;
        f(h);
        *h != before
    })
}

/// Wakes when they change.
pub fn watch_habits() -> tokio::sync::watch::Receiver<Habits> {
    habits_tx().subscribe()
}

static WRITING: std::sync::OnceLock<tokio::sync::watch::Sender<bool>> = std::sync::OnceLock::new();

fn writing_tx() -> &'static tokio::sync::watch::Sender<bool> {
    WRITING.get_or_init(|| tokio::sync::watch::channel(false).0)
}

/// Whether Zeux may write to Discord (Settings → Write to Discord). Set before the accounts
/// start, and when it changes; off until then.
pub fn set_discord_writing(on: bool) {
    writing_tx().send_if_modified(|old| std::mem::replace(old, on) != on);
}

pub fn discord_writing() -> bool {
    *writing_tx().borrow()
}

/// Wakes when it changes.
pub fn watch_discord_writing() -> tokio::sync::watch::Receiver<bool> {
    writing_tx().subscribe()
}

/// How loud each person is for you (0..2, 1 = as sent; muted: 0), by the name voice shows
/// them under. Set by the app whenever one changes; the voice engine follows it.
static VOLUMES: std::sync::RwLock<Option<std::collections::HashMap<String, f32>>> = std::sync::RwLock::new(None);

pub fn set_person_volumes(v: std::collections::HashMap<String, f32>) {
    *VOLUMES.write().unwrap_or_else(|e| e.into_inner()) = Some(v);
}

/// Someone's volume for you (1 unless it was changed).
pub fn person_volume(name: &str) -> f32 {
    VOLUMES.read().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|m| m.get(name).copied()).unwrap_or(1.0)
}

/// What an adapter gets to run one account.
#[derive(Clone)]
pub struct Ctx {
    pub id: String,
    pub dir: PathBuf,
    pub events: Events,
}

impl Ctx {
    pub fn send(&self, e: Event) {
        self.events.send(e);
    }
    pub fn notice(&self, text: impl Into<String>) {
        self.send(Event::Notice { account: self.id.clone(), text: text.into() });
    }
    /// The account is gone for good: delete its folder and tell the UI.
    pub fn forget(&self) {
        let _ = std::fs::remove_dir_all(&self.dir);
        self.send(Event::AccountGone(self.id.clone()));
    }

    /// The same, for when files in the folder may still be open for a moment (a database
    /// that is closing): tries again for a few seconds.
    pub async fn forget_soon(&self) {
        for _ in 0..30 {
            if !self.dir.exists() || std::fs::remove_dir_all(&self.dir).is_ok() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        }
        self.send(Event::AccountGone(self.id.clone()));
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Start {
    /// The account folder exists: sign in with what is saved there.
    Restore,
    Login(LoginRequest),
}

pub type BoxFuture = Pin<Box<dyn Future<Output = ()> + Send>>;

/// What a protocol can do, so the UI offers only that (not by the protocol's name). A plugin
/// says it in its manifest; a field it leaves out is false.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Capabilities {
    /// The name the user sees ("Matrix").
    pub name: String,
    /// Its chats are only read: nothing can be sent there, and Zeux doesn't offer to.
    pub read_only: bool,
    /// They are, until the user turns on Settings → Accounts → Write to Discord
    /// ([`discord_writing`]).
    pub reads_first: bool,
    /// Zeux by itself (to find a message, for a search) asks for a few pages of older messages at
    /// most: the platform's own client never asks for a long run of them, and one that does
    /// stands out.
    pub few_pages: bool,
    pub reactions: bool,
    pub replies: bool,
    /// Your own messages can be changed after they're sent.
    pub edits: bool,
    pub redactions: bool,
    /// One of yours that couldn't be sent can be tried again (`Resend`).
    pub resend: bool,
    /// A room's pinned messages can be listed (`Pins`); `pinning`: and changed (`Pin`).
    pub pins: bool,
    pub pinning: bool,
    /// Threads can be opened; `new_threads`: and started from any message.
    pub threads: bool,
    pub new_threads: bool,
    /// A copy of a message can be sent to other rooms with its file or picture (else only its
    /// text goes).
    pub forward: bool,
    /// A room's whole history can be searched, and shown around any message of it (`Search`,
    /// `OpenAt`, `LoadNewer`); else only the messages that are loaded are.
    pub search: bool,
    /// What the composer can attach.
    pub uploads: Uploads,
    /// Voice messages can be recorded and sent (`SendVoice`).
    pub voice_messages: bool,
    /// Who has read a message is known (`MessageInfo::seen`).
    pub receipts: bool,
    /// Polls can be asked and voted in (`NewPoll`, `Vote`, `EndPoll`).
    pub polls: bool,
    /// GIFs can be searched for there (`Gifs`), and sent by their address.
    pub gifs: bool,
    /// What is typed is Markdown there too: `*waves*`, and `\_` for a plain `_`.
    pub markdown: bool,
    /// `||this||` is hidden until it's clicked.
    pub spoilers: bool,
    /// People can be removed and banned (`RoomChange::Remove`).
    pub moderation: bool,
    /// Notifications can be only for mentions (else all or nothing).
    pub mentions_only: bool,
    /// A server can be muted whole (`MuteServer`), not only the rooms it has now.
    pub server_mutes: bool,
    /// A long member list comes piece by piece, as it's scrolled (`MoreMembers`).
    pub long_lists: bool,
    /// A chat with someone, or a room, can be started from its address (`StartChat`).
    pub start_chat: bool,
    /// Voice in Zeux's own calls (`AccountCommand::Voice`, `Ctx::call`).
    pub voice: bool,
    /// Its calls have the microphone and the speakers themselves (a page in the browser does), not
    /// Zeux through `Ctx::call`: there is no push-to-talk in them, none of Zeux's voice settings
    /// apply, and one that ended by a crash isn't joined again by itself.
    pub own_sound: bool,
    /// And somebody in such a call can be made louder or quieter for us, or muted (`PersonVolume`).
    pub person_volumes: bool,
    /// A DM can be called (`AccountCommand::Join` with its room), and rings (`Event::Ring`).
    pub dm_calls: bool,
    /// A screen or a window can be shared in its calls (`AccountCommand::Share`).
    pub shares_screen: bool,
    /// And it can be one of the screens, or a window: else it's all there is on them.
    pub picks_screen: bool,
    /// And what the computer plays goes along, all or one program's.
    pub shares_sound: bool,
    /// And how good the picture is can be picked, up to `VoiceStatus::share_most`.
    pub share_quality: bool,
    /// What others in its calls show, their screens and cameras, can be watched
    /// (`AccountCommand::See`).
    pub watches: bool,
    /// And our camera can be on there (`AccountCommand::Camera`).
    pub camera: bool,
    /// Its own site can be opened in a window, signed in as the account, for what Zeux doesn't do
    /// itself (`AccountCommand::OwnPage`).
    pub own_page: bool,
    /// Every channel is a voice channel and a text chat at once (Mumble).
    pub voice_in_every_channel: bool,
    /// Channels are shown in the server's own order (else the latest active first).
    pub channel_order: bool,
    /// The account saves servers of its own, each connected or not (`AddServer`, `Connect`).
    pub saved_servers: bool,
    /// End-to-end encryption, with its dialog (`AccountCommand::E2ee`).
    pub e2ee: bool,
    /// An account has a profile of its own (a display name, a picture), not only a name.
    pub profile: bool,
    /// User ids mean something to a reader (`@ana:matrix.org`), so they're shown beside names.
    pub readable_ids: bool,
}

impl Capabilities {
    /// What's left of it as long as Zeux only reads there.
    pub fn only_read(self) -> Self {
        Self {
            read_only: true,
            reactions: false,
            replies: false,
            edits: false,
            redactions: false,
            resend: false,
            pinning: false,
            new_threads: false,
            forward: false,
            uploads: Uploads::None,
            voice_messages: false,
            polls: false,
            moderation: false,
            start_chat: false,
            ..self
        }
    }
}

/// What can be sent as a file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Uploads {
    #[default]
    None,
    /// Pictures only, inside the message.
    Pictures,
    Any,
}

/// What Zeux asks of an account, as it comes.
pub type Commands = mpsc::UnboundedReceiver<AccountCommand>;

/// One protocol. `run` lives as long as the account: it returns after a logout, a failed
/// login, or when the hub shuts down (the runtime drops it).
pub trait Connector: Send + Sync + 'static {
    fn protocol(&self) -> &'static str;
    fn capabilities(&self) -> Capabilities;
    fn run(&self, ctx: Ctx, start: Start, rx: Commands) -> BoxFuture;
    /// Zeux is closing, and the accounts' commands have ended: done once nothing needs the
    /// runtime any more. It isn't waited for longer than [`CLOSING`].
    fn close(&self) -> BoxFuture {
        Box::pin(async {})
    }
    /// It runs as a program of its own, which `restart` ends and starts again.
    fn apart(&self) -> bool {
        false
    }
    fn restart(&self) {}
}

/// How long closing Zeux waits for its connectors: a little more than a plugin's accounts have
/// to say goodbye.
pub const CLOSING: std::time::Duration = std::time::Duration::from_millis(1500);

/// What the hub's thread is told.
enum Told {
    Command(Command),
    /// A platform that wasn't there when it started.
    New(Box<dyn Connector>),
}

pub struct Hub {
    tx: mpsc::UnboundedSender<Told>,
    events: Events,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Hub {
    /// Starts the runtime and every account saved under `data_dir/accounts`, but for the
    /// protocols that are `off` (`PlatformChange`).
    /// `wake` is called (from any thread) when events are waiting; call [`Hub::drain`] then.
    pub fn start(data_dir: Option<PathBuf>, connectors: Vec<Box<dyn Connector>>, off: Vec<String>, wake: impl Fn() + Send + Sync + 'static) -> Hub {
        let events = Events::new(wake);
        let (tx, rx) = mpsc::unbounded_channel();
        let ev = events.clone();
        let thread = std::thread::Builder::new()
            .name("zeux-net".into())
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_multi_thread().worker_threads(2).thread_name("zeux-net").enable_all().build() {
                    Ok(rt) => rt,
                    Err(e) => {
                        ev.send(Event::Notice { account: String::new(), text: format!("network runtime failed: {e}") });
                        return;
                    }
                };
                rt.block_on(dispatch(data_dir, connectors, off, ev, rx));
                rt.shutdown_timeout(std::time::Duration::from_millis(500));
            })
            .ok();
        Hub { tx, events, thread }
    }

    pub fn send(&self, cmd: Command) {
        let _ = self.tx.send(Told::Command(cmd));
    }

    /// One more platform, as if it had been there from the start: its saved accounts start,
    /// unless it's off. Nothing happens if there is one with its protocol.
    pub fn add(&self, c: Box<dyn Connector>) {
        let _ = self.tx.send(Told::New(c));
    }

    pub fn drain(&self) -> Vec<Event> {
        self.events.drain()
    }
}

impl Drop for Hub {
    fn drop(&mut self) {
        // closing the channel ends `dispatch`, which ends the runtime
        let (tx, _) = mpsc::unbounded_channel();
        drop(std::mem::replace(&mut self.tx, tx));
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

pub fn accounts_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("accounts")
}

/// Saved accounts of one protocol: (id, folder), oldest first.
pub fn saved_accounts(data_dir: &Path, protocol: &str) -> Vec<(String, PathBuf)> {
    let dir = accounts_dir(data_dir).join(protocol);
    let mut v: Vec<(String, PathBuf)> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
        .map(|e| (format!("{protocol}/{}", e.file_name().to_string_lossy()), e.path()))
        .collect();
    v.sort();
    v
}

/// A new account folder name: time based, so the list sorts by when it was added.
fn new_folder(base: &Path) -> PathBuf {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let mut n = 0;
    loop {
        let p = base.join(format!("a{t:013}{}", if n == 0 { String::new() } else { format!("-{n}") }));
        if !p.exists() {
            return p;
        }
        n += 1;
    }
}

/// The accounts that run, and what stops them.
struct Accounts {
    events: Events,
    data_dir: Option<PathBuf>,
    running: std::collections::HashMap<String, (mpsc::UnboundedSender<AccountCommand>, tokio::task::JoinHandle<()>)>,
    /// Told to stop, and maybe still at it.
    ending: std::collections::HashMap<String, tokio::task::JoinHandle<()>>,
}

impl Accounts {
    fn spawn(&mut self, c: &dyn Connector, id: String, dir: PathBuf, start: Start) {
        let (tx, rx) = mpsc::unbounded_channel();
        let run = c.run(Ctx { id: id.clone(), dir, events: self.events.clone() }, start, rx);
        // turned off and on again at once: one at a time has its folder
        let before = self.ending.remove(&id);
        let task = tokio::spawn(async move {
            if let Some(b) = before {
                let _ = tokio::time::timeout(std::time::Duration::from_secs(5), b).await;
            }
            run.await
        });
        self.running.insert(id, (tx, task));
    }

    /// Starts the saved accounts of a protocol that aren't running.
    fn restore(&mut self, c: &dyn Connector) {
        let Some(d) = &self.data_dir else { return };
        for (id, dir) in saved_accounts(d, c.protocol()) {
            if self.running.get(&id).is_none_or(|(tx, _)| tx.is_closed()) {
                self.spawn(c, id, dir, Start::Restore);
            }
        }
    }

    fn stop(&mut self, protocol: &str) {
        self.ending.retain(|_, t| !t.is_finished());
        let ids: Vec<String> = self.running.keys().filter(|id| id.split('/').next() == Some(protocol)).cloned().collect();
        for id in ids {
            // (its commands end here)
            if let Some((_, task)) = self.running.remove(&id) {
                self.ending.insert(id, task);
            }
        }
    }
}

async fn dispatch(data_dir: Option<PathBuf>, mut connectors: Vec<Box<dyn Connector>>, off: Vec<String>, events: Events, mut rx: mpsc::UnboundedReceiver<Told>) {
    let mut off: std::collections::HashSet<String> = off.into_iter().collect();
    let mut accounts = Accounts { events: events.clone(), data_dir: data_dir.clone(), running: Default::default(), ending: Default::default() };
    for c in connectors.iter().filter(|c| !off.contains(c.protocol())) {
        accounts.restore(c.as_ref());
    }
    while let Some(told) = rx.recv().await {
        let cmd = match told {
            Told::Command(cmd) => cmd,
            Told::New(c) => {
                if !connectors.iter().any(|o| o.protocol() == c.protocol()) {
                    if !off.contains(c.protocol()) {
                        accounts.restore(c.as_ref());
                    }
                    connectors.push(c);
                }
                continue;
            }
        };
        match cmd {
            Command::Login(req) => {
                let protocol = req.protocol();
                let Some(c) = connectors.iter().find(|c| c.protocol() == protocol) else {
                    events.send(Event::LoginFailed { protocol, error: format!("{protocol} is not supported yet") });
                    continue;
                };
                if off.contains(protocol) {
                    events.send(Event::LoginFailed { protocol, error: "it's turned off (Settings → Plugins)".into() });
                    continue;
                }
                let Some(d) = &data_dir else {
                    events.send(Event::LoginFailed { protocol, error: "no folder to keep the account in".into() });
                    continue;
                };
                let base = accounts_dir(d).join(protocol);
                let dir = new_folder(&base);
                if let Err(e) = std::fs::create_dir_all(&dir) {
                    events.send(Event::LoginFailed { protocol, error: format!("can't create {}: {e}", dir.display()) });
                    continue;
                }
                let id = format!("{protocol}/{}", dir.file_name().unwrap_or_default().to_string_lossy());
                // (first: whatever the account itself says comes after it)
                events.send(Event::LoginStarted { account: id.clone() });
                accounts.spawn(c.as_ref(), id, dir, Start::Login(req));
            }
            Command::Account { account, cmd } => {
                if !voice::asked(&account, &cmd) {
                    continue;
                }
                if let Some((tx, _)) = accounts.running.get(&account) {
                    if tx.send(cmd).is_err() {
                        accounts.running.remove(&account);
                    }
                }
            }
            Command::Platform { protocol, change } => {
                let Some(c) = connectors.iter().find(|c| c.protocol() == protocol) else { continue };
                match change {
                    PlatformChange::Off => {
                        off.insert(protocol.clone());
                        accounts.stop(&protocol);
                    }
                    PlatformChange::On => {
                        off.remove(&protocol);
                        accounts.restore(c.as_ref());
                    }
                    PlatformChange::Restart if off.contains(&protocol) => {}
                    PlatformChange::Restart => {
                        c.restart();
                        accounts.restore(c.as_ref());
                    }
                }
            }
        }
    }
    drop(accounts);
    let _ = tokio::time::timeout(CLOSING, async {
        // (all at once)
        let left: Vec<_> = connectors.iter().map(|c| tokio::spawn(c.close())).collect();
        for c in left {
            let _ = c.await;
        }
    })
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn news_is_what_others_said_since() {
        let m = |id: &str, own: bool, kind: MsgKind| MessageInfo { id: id.into(), own, kind, ..Default::default() };
        let t = |id: &str| m(id, false, MsgKind::Text);
        let ids = |v: Vec<MessageInfo>| v.into_iter().map(|m| m.id).collect::<String>();
        let all = [t("a"), t("b"), m("s", false, MsgKind::System), t("c"), t("d"), t("e")];
        assert_eq!(ids(news(&all, 3, |_| false)), "cde");
        assert_eq!(ids(news(&all, 9, |m| m.id == "b")), "cde");
        assert_eq!(ids(news(&all, 9, |m| m.id == "e")), "");
        assert_eq!(ids(news(&[t("a"), m("b", true, MsgKind::Text), t("c")], 3, |_| false)), "c");
        assert_eq!(ids(news(&[t("a"), m("b", true, MsgKind::Text)], 3, |_| false)), "");
    }

    #[test]
    fn mentions_found_as_written() {
        let names = ["room", "Ana", "Ana Maria", "bob"];
        let at = |t: &str| mention_spots(t, &names).into_iter().map(|(r, i)| (t[r].to_string(), i)).collect::<Vec<_>>();
        let is = |t: &str, want: &[(&str, usize)]| assert_eq!(at(t), want.iter().map(|(s, i)| (s.to_string(), *i)).collect::<Vec<_>>(), "{t}");
        is("@room look", &[("@room", 0)]);
        is("hi @Ana Maria and (@BOB)", &[("@Ana Maria", 2), ("@BOB", 3)]);
        is("@Ana, @Ana Maria: @ana", &[("@Ana", 1), ("@Ana Maria", 2), ("@ana", 1)]);
        // in a word, a longer word, code or somebody else's address: not a mention
        is("a@room @roomy `@bob` @Anabel @ana:x.org", &[]);
        assert_eq!(mention_spots("Šta @ŠTA", &["Šta"]), [(5..10, 0)]);
    }

    #[test]
    fn links() {
        assert_eq!(first_link("see https://example.org/a."), Some("https://example.org/a".into()));
        assert_eq!(first_link("(https://en.wikipedia.org/wiki/Rust_(programming_language))"), Some("https://en.wikipedia.org/wiki/Rust_(programming_language)".into()));
        assert_eq!(first_link("<https://x.org/?q=1>, ok"), Some("https://x.org/?q=1".into()));
        assert_eq!(first_link("no link here"), None);
        assert_eq!(first_link("https://nodot"), None);
        let all = |t: &str| preview_links(t).join(" ");
        assert_eq!(all("http://a.org and https://b.org/x, https://nodot\nhttps://a.org/https://c.org. `https://d.org` http://a.org"), "http://a.org https://b.org/x https://a.org/https://c.org");
        assert_eq!(all("no http here"), "");
        // the cards a platform sends, by links it wrote another way
        let of = |links: &[&str], cards: &[&str]| links_of_cards(&links.iter().map(|l| l.to_string()).collect::<Vec<_>>(), cards);
        assert_eq!(of(&["a", "b"], &["a", "b"]), []);
        assert_eq!(of(&["a", "b"], &["b", "A"]), [("a".to_string(), 1)]);
        assert_eq!(of(&["a", "b"], &["A", "B"]), [("a".to_string(), 0), ("b".to_string(), 1)]);
        assert_eq!(of(&["a", "b", "c"], &["A"]), [("a".to_string(), 0)]);
        assert_eq!(of(&["a", "b", "c"], &["a", "C"]), []);
    }

    #[test]
    fn previews_skip_code_and_quotes() {
        assert_eq!(preview_link("```\nhttps://a.org\n```"), None);
        assert_eq!(preview_link("~~~sh\ncurl https://a.org\n~~~"), None);
        // a block left open runs to the end
        assert_eq!(preview_link("look\n```\nhttps://a.org"), None);
        assert_eq!(preview_link("run `curl https://a.org` now"), None);
        assert_eq!(preview_link("``a ` https://a.org``"), None);
        assert_eq!(preview_link("`x` https://b.org"), Some("https://b.org".into()));
        assert_eq!(preview_link("```\nhttps://a.org\n```\nsee https://b.org"), Some("https://b.org".into()));
        assert_eq!(preview_link("```https://a.org``` https://b.org"), Some("https://b.org".into()));
        assert_eq!(preview_link("> <@a:x.org> https://a.org\n\nthanks"), None);
        assert_eq!(preview_link("> quoted https://a.org\nmine https://b.org"), Some("https://b.org".into()));
        // a backtick nothing closes is text
        assert_eq!(preview_link("it`s https://b.org"), Some("https://b.org".into()));
        assert_eq!(preview_link("plain https://b.org."), Some("https://b.org".into()));
    }

    #[test]
    fn coalesce_keeps_newest_snapshot_in_place() {
        let tl = |room: &str, n: usize| Event::Timeline {
            account: "matrix/a".into(),
            room: room.into(),
            messages: vec![MessageInfo::default(); n],
            at_start: false,
        };
        let out = coalesce(vec![tl("!a", 1), Event::Notice { account: String::new(), text: "x".into() }, tl("!b", 1), tl("!a", 3)]);
        assert_eq!(out.len(), 3);
        match &out[2] {
            Event::Timeline { room, messages, .. } => {
                assert_eq!(room, "!a");
                assert_eq!(messages.len(), 3);
            }
            e => panic!("{e:?}"),
        }
    }

    #[test]
    fn wake_once_per_batch() {
        use std::sync::atomic::AtomicUsize;
        let n = Arc::new(AtomicUsize::new(0));
        let n2 = n.clone();
        let ev = Events::new(move || {
            n2.fetch_add(1, Ordering::SeqCst);
        });
        ev.send(Event::AccountGone("a".into()));
        ev.send(Event::AccountGone("b".into()));
        assert_eq!(n.load(Ordering::SeqCst), 1);
        assert_eq!(ev.drain().len(), 2);
        ev.send(Event::AccountGone("c".into()));
        assert_eq!(n.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn secrets_stay_out_of_debug() {
        let shown = format!("{:?}", Secret("mfa.abc123".into()));
        assert!(!shown.contains("abc123"), "{shown}");
    }

    /// A platform whose accounts take a moment to stop, and say when they start and have.
    struct Slow;

    impl Connector for Slow {
        fn protocol(&self) -> &'static str {
            "slow"
        }
        fn capabilities(&self) -> Capabilities {
            Capabilities::default()
        }
        fn run(&self, ctx: Ctx, _: Start, mut rx: mpsc::UnboundedReceiver<AccountCommand>) -> BoxFuture {
            Box::pin(async move {
                ctx.notice("start");
                while rx.recv().await.is_some() {}
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                ctx.notice("end");
            })
        }
    }

    #[test]
    fn a_platform_goes_off_and_on() {
        let data = std::env::temp_dir().join(format!("zeux-off-test-{}", std::process::id()));
        std::fs::create_dir_all(accounts_dir(&data).join("slow/a1")).unwrap();
        let hub = Hub::start(Some(data.clone()), vec![Box::new(Slow)], vec!["slow".into()], || {});
        let mut seen: Vec<String> = Vec::new();
        let mut until = |n: usize| {
            for _ in 0..100 {
                seen.extend(hub.drain().into_iter().filter_map(|e| match e {
                    Event::Notice { text, .. } => Some(text),
                    Event::LoginFailed { error, .. } => Some(error),
                    _ => None,
                }));
                if seen.len() >= n {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            seen.clone()
        };
        let set = |change| hub.send(Command::Platform { protocol: "slow".into(), change });
        // off from the start: no accounts, and no signing in
        set(PlatformChange::Restart);
        hub.send(Command::Login(LoginRequest::Plugin { protocol: "slow", method: String::new(), fields: Default::default() }));
        let s = until(1);
        assert!(s.len() == 1 && s[0].contains("turned off"), "{s:?}");
        set(PlatformChange::On);
        // on already: nothing starts twice
        set(PlatformChange::On);
        assert_eq!(until(2)[1..], ["start"]);
        // off and on at once: the old one ends first
        set(PlatformChange::Off);
        set(PlatformChange::On);
        assert_eq!(until(4)[1..], ["start", "end", "start"]);
        // one there is already isn't added again
        hub.add(Box::new(Slow));
        set(PlatformChange::Restart);
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert_eq!(until(4).len(), 4);
        drop(hub);
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn a_platform_comes_later() {
        let data = std::env::temp_dir().join(format!("zeux-later-test-{}", std::process::id()));
        std::fs::create_dir_all(accounts_dir(&data).join("slow/a1")).unwrap();
        let heard = |hub: &Hub| {
            for _ in 0..100 {
                if let Some(e) = hub.drain().into_iter().next() {
                    return format!("{e:?}");
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            String::new()
        };
        let login = || Command::Login(LoginRequest::Plugin { protocol: "slow", method: String::new(), fields: Default::default() });
        let hub = Hub::start(Some(data.clone()), vec![], vec![], || {});
        hub.send(login());
        assert!(heard(&hub).contains("not supported yet"));
        // its account from before starts by itself
        hub.add(Box::new(Slow));
        assert!(heard(&hub).contains("start"));
        drop(hub);
        // off: it stays so
        let hub = Hub::start(Some(data.clone()), vec![], vec!["slow".into()], || {});
        hub.add(Box::new(Slow));
        hub.send(login());
        assert!(heard(&hub).contains("turned off"));
        drop(hub);
        let _ = std::fs::remove_dir_all(&data);
    }

    /// A platform that only connects, for as long as it's let.
    struct Silent;

    impl Connector for Silent {
        fn protocol(&self) -> &'static str {
            "silent"
        }
        fn capabilities(&self) -> Capabilities {
            Capabilities::default()
        }
        fn run(&self, ctx: Ctx, _: Start, mut rx: mpsc::UnboundedReceiver<AccountCommand>) -> BoxFuture {
            Box::pin(async move {
                while let Some(cmd) = rx.recv().await {
                    if let AccountCommand::Logout = cmd {
                        return ctx.forget();
                    }
                }
            })
        }
    }

    #[test]
    fn a_sign_in_can_be_given_up_before_it_says_anything() {
        let data = std::env::temp_dir().join(format!("zeux-give-up-test-{}", std::process::id()));
        let hub = Hub::start(Some(data.clone()), vec![Box::new(Silent)], Vec::new(), || {});
        let next = || {
            for _ in 0..100 {
                if let Some(e) = hub.drain().into_iter().next() {
                    return e;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            panic!("nothing came");
        };
        hub.send(Command::Login(LoginRequest::Plugin { protocol: "silent", method: String::new(), fields: Default::default() }));
        let Event::LoginStarted { account } = next() else { panic!("not told which account it is") };
        assert_eq!(saved_accounts(&data, "silent").len(), 1);
        hub.send(Command::Account { account: account.clone(), cmd: AccountCommand::Logout });
        assert!(matches!(next(), Event::AccountGone(a) if a == account));
        assert!(saved_accounts(&data, "silent").is_empty());
        drop(hub);
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn folders_sort_by_age() {
        let base = std::env::temp_dir().join(format!("zeux-core-test-{}", std::process::id()));
        let a = new_folder(&base);
        std::fs::create_dir_all(&a).unwrap();
        let b = new_folder(&base);
        assert_ne!(a, b);
        assert!(b > a);
        let _ = std::fs::remove_dir_all(&base);
    }
}
