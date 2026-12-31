//! What an account knows of Stoat: its servers, chats and people, and what was said. Events go
//! in, what to show comes out. No network here, so it is tested event by event.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use zeux_plugin::*;

use crate::api::percent;
use crate::model::*;

/// Messages asked for at once.
pub const PAGE: usize = 50;
/// People of a server the list shows at most.
const PEOPLE: usize = 2000;
/// Someone who types says so again every few seconds.
const TYPES: Duration = Duration::from_secs(9);
/// What came with messages and isn't in a chat's own list (link cards, found messages).
const ASIDE: usize = 600;

const KICK: u64 = 1 << 6;
const BAN: u64 = 1 << 7;
const VIEW: u64 = 1 << 20;
const HISTORY: u64 = 1 << 21;
const MENTION_EVERYONE: u64 = 1 << 37;
const MENTION_ROLES: u64 = 1 << 38;
/// Message flags: it notifies everyone, or everyone online.
const TO_ALL: u32 = 1 << 2 | 1 << 3;

/// What is kept of an account (`account.toml` in its folder).
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Saved {
    /// The server, as it was typed.
    pub server: String,
    pub token: Secret,
    /// The session is a browser's too: it isn't ours to end.
    pub shared: bool,
    pub name: String,
    pub handle: String,
    pub avatar: String,
    pub off: bool,
    /// Which presence Stoat was last told from here ("": none).
    pub told: String,
    /// Rooms that notify otherwise than Stoat has them: "all", "mentions" or "mute".
    pub notify: BTreeMap<String, String>,
}

#[derive(Debug, PartialEq)]
pub enum Turn {
    Ready,
    /// The session is over, and trying again won't change it.
    Ended(String),
}

#[derive(Default)]
struct Timeline {
    msgs: Vec<Message>,
    /// There is nothing older.
    start: bool,
    /// The connection was gone since: it's asked for again when it's opened.
    stale: bool,
    /// The last message from before that: up to it, the server's page is what counts.
    known: String,
    /// It shows older messages: what comes now doesn't belong after them.
    gap: bool,
    asked: Option<Instant>,
}

/// Which messages of a chat a page has.
#[derive(Clone, Debug, PartialEq)]
pub enum Which {
    Latest,
    Before(String),
    After(String),
    Around(String),
}

#[derive(Clone)]
struct Card {
    preview: LinkPreview,
    /// Its picture's address, "" for none.
    image: String,
}

#[derive(Default)]
pub struct World {
    pub id: String,
    pub me: String,
    pub saved: Saved,
    /// The file server, and the one for other sites' pictures.
    pub files: String,
    pub proxy: String,
    pub events: Vec<Event>,
    /// What has to be shown (or kept) again.
    pub save: bool,
    pub list: bool,
    pub timeline: bool,
    pub members: bool,
    pub people: bool,
    /// Answered messages that aren't known yet, to ask for.
    pub quotes_wanted: Vec<(String, String)>,
    /// Read up to here, since then: the server isn't told yet.
    pub ack: Option<(String, Instant)>,
    /// Cards that came after they were asked for.
    pub cards_ready: Vec<String>,
    pub viewing: Option<String>,
    pub reading: bool,
    users: HashMap<String, User>,
    servers: Vec<Server>,
    channels: HashMap<String, Channel>,
    everyone: HashMap<String, HashMap<String, Member>>,
    /// Servers whose people were asked for.
    whole: HashSet<String>,
    emoji: HashMap<String, Emoji>,
    unreads: HashMap<String, Unread>,
    /// How many came unread while we watched.
    fresh: HashMap<String, u32>,
    /// How Stoat has notifications, by server or channel id.
    settings: HashMap<String, String>,
    timelines: HashMap<String, Timeline>,
    latest: HashMap<String, Message>,
    quotes: HashMap<String, Option<Message>>,
    aside: HashMap<String, Message>,
    cards: HashMap<String, Card>,
    asked: HashSet<String>,
    typing: Vec<(String, String, Instant)>,
}

impl World {
    pub fn new(id: String, saved: Saved) -> World {
        World { id, saved, ..Default::default() }
    }

    // -------------------------------------------------------------- what comes

    fn ready(&mut self, v: &Value) {
        self.users = list::<User>(v.get("users")).into_iter().map(|u| (u.id.clone(), u)).collect();
        if let Some(u) = self.users.values().find(|u| u.relationship == "User") {
            self.me = u.id.clone();
        }
        self.servers = list(v.get("servers"));
        self.channels = list::<Channel>(v.get("channels")).into_iter().map(|c| (c.id.clone(), c)).collect();
        self.emoji = list::<Emoji>(v.get("emojis")).into_iter().map(|e| (e.id.clone(), e)).collect();
        self.everyone.clear();
        self.whole.clear();
        for m in list::<Member>(v.get("members")) {
            self.member(m);
        }
        self.settings.clear();
        for n in v.get("notification_settings").and_then(Value::as_array).into_iter().flatten() {
            let of = if text(n, "channel").is_empty() { text(n, "server") } else { text(n, "channel") };
            self.settings.insert(of.into(), text(n, "preference").into());
        }
        self.fresh.clear();
        self.typing.clear();
        self.unreads(v.get("channel_unreads"));
        for t in self.timelines.values_mut() {
            t.stale = true;
            t.asked = None;
            t.known = t.msgs.iter().rfind(|m| m.ours.is_none()).map(|m| m.id.clone()).unwrap_or_default();
        }
        self.know_me();
        (self.list, self.timeline, self.members, self.people) = (true, true, true, true);
    }

    pub fn unreads(&mut self, v: Option<&Value>) {
        self.unreads = v
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|u| {
                let of = u.pointer("/_id/channel").and_then(Value::as_str).unwrap_or("");
                let mentions = u.get("mentions").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
                (of.to_string(), Unread { last: text(u, "last_id").into(), mentions })
            })
            .collect();
        self.list = true;
    }

    /// Your own order of the servers, from the client's settings (`["…", "{\"servers\":[…]}"]`).
    pub fn ordering(&mut self, v: &Value) {
        let Some(o) = v.pointer("/ordering/1").and_then(Value::as_str).and_then(|t| serde_json::from_str::<Value>(t).ok()) else { return };
        let items: Vec<OrderItem> = o.get("servers").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).filter(|s| self.server(s).is_some()).map(|s| OrderItem::Server(s.into())).collect();
        if !items.is_empty() {
            self.events.push(Event::ServerOrder { account: self.id.clone(), items });
        }
    }

    /// Your own user, as it's shown for the account.
    fn know_me(&mut self) {
        let Some(u) = self.users.get(&self.me) else { return };
        let (name, handle, avatar) = (u.name().to_string(), u.handle(), self.picture("avatars", u.avatar.as_ref()));
        let s = &mut self.saved;
        if (&s.name, &s.handle, &s.avatar) != (&name, &handle, &avatar) {
            (s.name, s.handle, s.avatar) = (name, handle, avatar);
            self.save = true;
        }
    }

    pub fn user(&mut self, u: User) {
        if u.id.is_empty() {
            return;
        }
        let me = u.id == self.me;
        self.users.insert(u.id.clone(), u);
        if me {
            self.know_me();
        }
    }

    fn member(&mut self, m: Member) {
        self.everyone.entry(m.id.server.clone()).or_default().insert(m.id.user.clone(), m);
    }

    /// The people that came with an answer.
    pub fn came_with(&mut self, v: &Value) {
        list::<User>(v.get("users")).into_iter().for_each(|u| self.user(u));
        list::<Member>(v.get("members")).into_iter().for_each(|m| self.member(m));
    }

    pub fn event(&mut self, v: &Value) -> Option<Turn> {
        let s = |k: &str| text(v, k);
        let id = s("id");
        let (data, clear) = (v.get("data").unwrap_or(&Value::Null), v.get("clear"));
        match s("type") {
            "Bulk" => {
                let mut turn = None;
                for e in v.get("v").and_then(Value::as_array).into_iter().flatten() {
                    turn = self.event(e).or(turn);
                }
                return turn;
            }
            "Ready" => {
                self.ready(v);
                return Some(Turn::Ready);
            }
            "Error" => {
                let kind = [text(data, "type"), s("error")].concat();
                return match kind.as_str() {
                    "InvalidSession" => Some(Turn::Ended("signed out: Stoat ended this session. Sign in again".into())),
                    "OnboardingNotFinished" => Some(Turn::Ended("the account has no username yet: finish setting it up in Stoat".into())),
                    _ => None,
                };
            }
            "Logout" => return Some(Turn::Ended("signed out from another of your sessions. Sign in again".into())),
            "Message" => {
                if let Some(u) = v.get("user").and_then(|u| read::<User>(u.clone())) {
                    // (it doesn't say what they are to us)
                    let known = self.users.get(&u.id).map(|k| k.relationship.clone());
                    self.user(User { relationship: known.unwrap_or(u.relationship.clone()), ..u });
                }
                if let Some(m) = v.get("member").and_then(|m| read::<Member>(m.clone())) {
                    self.member(m);
                }
                if let Some(m) = read::<Message>(v.clone()) {
                    self.said(m);
                }
            }
            "MessageUpdate" => self.change(s("channel"), id, |m| patch(m, data, clear)),
            "MessageAppend" => {
                let more = v.pointer("/append/embeds").and_then(Value::as_array).cloned().unwrap_or_default();
                self.change(s("channel"), id, |m| m.embeds.extend(more.clone()));
                let m = self.find(s("channel"), id).cloned();
                if let Some(m) = m {
                    self.note_cards(&m);
                }
            }
            "MessageDelete" => self.deleted(s("channel"), &[id]),
            "BulkMessageDelete" => {
                let ids: Vec<&str> = v.get("ids").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
                self.deleted(s("channel"), &ids);
            }
            "MessageReact" => self.reacted(s("channel_id"), id, s("emoji_id"), s("user_id"), true),
            "MessageUnreact" => self.reacted(s("channel_id"), id, s("emoji_id"), s("user_id"), false),
            "MessageRemoveReaction" => self.change(s("channel_id"), id, |m| {
                m.reactions.shift_remove(s("emoji_id"));
            }),
            "ChannelCreate" => {
                if let Some(c) = read::<Channel>(v.clone()) {
                    self.channel(c);
                }
            }
            "ChannelUpdate" => {
                if let Some(c) = self.channels.get_mut(id) {
                    patch(c, data, clear);
                }
                (self.list, self.members) = (true, true);
            }
            "ChannelDelete" => self.gone(id),
            "ChannelGroupJoin" => {
                if let Some(c) = self.channels.get_mut(id).filter(|c| !c.recipients.iter().any(|r| r == s("user"))) {
                    c.recipients.push(s("user").into());
                }
                (self.list, self.members) = (true, true);
            }
            "ChannelGroupLeave" => {
                if s("user") == self.me {
                    self.gone(id);
                } else if let Some(c) = self.channels.get_mut(id) {
                    c.recipients.retain(|r| r != s("user"));
                }
                (self.list, self.members) = (true, true);
            }
            "ChannelStartTyping" if s("user") != self.me => {
                self.typing.retain(|t| (t.0.as_str(), t.1.as_str()) != (id, s("user")));
                self.typing.push((id.into(), s("user").into(), Instant::now()));
                self.show_typing(id);
            }
            "ChannelStopTyping" => self.stopped_typing(id, s("user")),
            "ChannelAck" => self.seen(id, s("message_id")),
            "ServerCreate" => {
                if let Some(server) = v.get("server").and_then(|x| read::<Server>(x.clone())) {
                    self.server_came(server, v);
                }
            }
            "ServerUpdate" => {
                if let Some(x) = self.servers.iter_mut().find(|x| x.id == id) {
                    patch(x, data, clear);
                }
                (self.list, self.members) = (true, true);
            }
            "ServerDelete" => self.server_gone(id),
            "ServerMemberUpdate" => {
                let (server, user) = (v.pointer("/id/server").and_then(Value::as_str).unwrap_or(""), v.pointer("/id/user").and_then(Value::as_str).unwrap_or(""));
                if let Some(m) = self.everyone.get_mut(server).and_then(|e| e.get_mut(user)) {
                    patch(m, data, clear);
                }
                (self.members, self.timeline) = (true, true);
                self.list |= user == self.me;
            }
            "ServerMemberJoin" => {
                if let Some(m) = v.get("member").and_then(|m| read::<Member>(m.clone())) {
                    self.member(m);
                    self.members = true;
                }
            }
            "ServerMemberLeave" => {
                if s("user") == self.me {
                    self.server_gone(id);
                } else if let Some(e) = self.everyone.get_mut(id) {
                    e.remove(s("user"));
                    self.members = true;
                }
            }
            "ServerRoleUpdate" => {
                if let Some(x) = self.servers.iter_mut().find(|x| x.id == id) {
                    patch(x.roles.entry(s("role_id").into()).or_default(), data, clear);
                }
                (self.list, self.members) = (true, true);
            }
            "ServerRoleDelete" => {
                if let Some(x) = self.servers.iter_mut().find(|x| x.id == id) {
                    x.roles.remove(s("role_id"));
                }
                (self.list, self.members) = (true, true);
            }
            "ServerRoleRanksUpdate" => {
                if let Some(x) = self.servers.iter_mut().find(|x| x.id == id) {
                    for (i, r) in v.get("ranks").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).enumerate() {
                        x.roles.entry(r.into()).or_default().rank = i as i64;
                    }
                }
                self.members = true;
            }
            "UserUpdate" => {
                if let Some(u) = self.users.get_mut(id) {
                    let before = (u.name().to_string(), u.avatar.clone());
                    patch(u, data, clear);
                    self.timeline |= before != (u.name().to_string(), u.avatar.clone());
                    let known = matches!(u.relationship.as_str(), "Friend" | "Incoming" | "User");
                    self.list |= known || self.channels.values().any(|c| c.direct() && c.recipients.iter().any(|r| r == id));
                    self.people |= known;
                    self.members = true;
                }
                if id == self.me {
                    self.know_me();
                }
            }
            "UserRelationship" => {
                if let Some(u) = v.get("user").and_then(|u| read::<User>(u.clone())) {
                    self.user(u);
                }
                (self.people, self.list) = (true, true);
            }
            "UserPlatformWipe" => {
                let who = s("user_id");
                self.users.remove(who);
                self.everyone.values_mut().for_each(|e| {
                    e.remove(who);
                });
                self.channels.retain(|_, c| c.channel_type != "DirectMessage" || !c.recipients.iter().any(|r| r == who));
                self.timelines.values_mut().for_each(|t| t.msgs.retain(|m| m.author != who));
                (self.list, self.timeline, self.members, self.people) = (true, true, true, true);
            }
            "EmojiCreate" => {
                if let Some(e) = read::<Emoji>(v.clone()) {
                    self.emoji.insert(e.id.clone(), e);
                }
            }
            "EmojiUpdate" => {
                if let Some(e) = self.emoji.get_mut(id) {
                    patch(e, data, None);
                }
            }
            "EmojiDelete" => {
                self.emoji.remove(id);
            }
            _ => {}
        }
        None
    }

    pub fn channel(&mut self, c: Channel) {
        self.channels.insert(c.id.clone(), c);
        (self.list, self.people) = (true, true);
    }

    /// A server you're in now, with its channels.
    pub fn server_came(&mut self, server: Server, v: &Value) {
        self.servers.retain(|x| x.id != server.id);
        list::<Channel>(v.get("channels")).into_iter().for_each(|c| self.channel(c));
        for e in list::<Emoji>(v.get("emojis")) {
            self.emoji.insert(e.id.clone(), e);
        }
        self.servers.push(server);
        self.list = true;
    }

    fn gone(&mut self, channel: &str) {
        self.channels.remove(channel);
        self.timelines.remove(channel);
        if self.viewing.as_deref() == Some(channel) {
            self.viewing = None;
        }
        (self.list, self.people) = (true, true);
    }

    fn server_gone(&mut self, id: &str) {
        self.servers.retain(|s| s.id != id);
        self.everyone.remove(id);
        self.whole.remove(id);
        let of: Vec<String> = self.channels.values().filter(|c| c.server == id).map(|c| c.id.clone()).collect();
        of.iter().for_each(|c| self.gone(c));
        self.list = true;
    }

    // -------------------------------------------------------------- messages

    pub fn viewed(&self, channel: &str) -> bool {
        self.viewing.as_deref() == Some(channel)
    }

    /// A message just now: someone's, or the server's copy of ours.
    pub fn said(&mut self, m: Message) {
        let c = m.channel.clone();
        self.stopped_typing(&c, &m.author);
        self.note_cards(&m);
        if let Some(ch) = self.channels.get_mut(&c) {
            if m.id > ch.last_message_id {
                ch.last_message_id = m.id.clone();
            }
            ch.active = true;
        }
        let read = self.reading && self.viewed(&c) && !self.timelines.get(&c).is_some_and(|t| t.gap);
        if m.author == self.me {
            self.seen(&c, &m.id);
        } else if read {
            self.seen(&c, &m.id);
            self.ack.get_or_insert((c.clone(), Instant::now()));
        } else if self.unreads.get(&c).is_none_or(|u| u.last < m.id) {
            *self.fresh.entry(c.clone()).or_default() += 1;
            if self.to_me(&m) {
                self.unreads.entry(c.clone()).or_default().mentions.push(m.id.clone());
            }
        }
        if self.latest.get(&c).is_none_or(|l| l.id <= m.id) {
            self.latest.insert(c.clone(), m.clone());
        }
        if let Some(t) = self.timelines.get_mut(&c) {
            t.msgs.retain(|o| o.id != m.id && !(o.ours.is_some() && !m.nonce.is_empty() && o.id == m.nonce));
            if !t.gap {
                t.put(m);
            }
            self.timeline |= self.viewed(&c);
        }
        self.list = true;
    }

    /// Read up to here, also on another of your devices.
    fn seen(&mut self, channel: &str, message: &str) {
        let u = self.unreads.entry(channel.into()).or_default();
        if u.last.as_str() < message {
            u.last = message.into();
        }
        u.mentions.retain(|m| m.as_str() > message);
        self.fresh.remove(channel);
        self.list = true;
    }

    pub fn read_to(&self, channel: &str) -> Option<String> {
        self.unreads.get(channel).map(|u| u.last.clone()).filter(|l| !l.is_empty())
    }

    /// People these messages name who aren't known yet.
    pub fn strangers(&self, msgs: &[Message]) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for m in msgs {
            let author = (m.webhook.is_none() && m.system.is_none()).then_some(m.author.as_str());
            let named = m.system.iter().flat_map(|s| ["id", "by", "from", "to"].map(|k| (text(s, "type"), k, text(s, k)))).filter(|(t, k, _)| !(t.starts_with("message_") && *k == "id")).map(|x| x.2);
            for id in author.into_iter().chain(named).filter(|id| is_id(id) && !self.users.contains_key(*id)) {
                if !out.iter().any(|o| o == id) && !id.starts_with("0000000000") {
                    out.push(id.into());
                }
            }
        }
        out
    }

    /// Everything in a chat is read: the message to tell the server, if it doesn't know.
    pub fn read_all(&mut self, channel: &str) -> Option<String> {
        let last = self.channels.get(channel)?.last_message_id.clone();
        if last.is_empty() || !(self.unread(self.channels.get(channel)?) || self.unreads.get(channel).is_some_and(|u| !u.mentions.is_empty())) {
            return None;
        }
        self.seen(channel, &last);
        Some(last)
    }

    /// Which of these chats are everything unread in a server: one request reads them all.
    pub fn whole_servers(&self, rooms: &[String]) -> Vec<(String, Vec<String>)> {
        let of = |s: &Server| self.channels.values().filter(|c| c.server == s.id && self.unread(c)).map(|c| c.id.clone()).collect::<Vec<_>>();
        self.servers.iter().map(|s| (s.id.clone(), of(s))).filter(|(_, c)| c.len() > 3 && c.iter().all(|c| rooms.contains(c))).collect()
    }

    /// Whether it's to you: your name, a role of yours, or everyone.
    fn to_me(&self, m: &Message) -> bool {
        let roles = || self.channels.get(&m.channel).and_then(|c| self.everyone.get(&c.server)).and_then(|e| e.get(&self.me)).map(|m| m.roles.as_slice()).unwrap_or_default();
        m.author != self.me && (m.mentions.contains(&self.me) || m.flags & TO_ALL != 0 || (!m.role_mentions.is_empty() && m.role_mentions.iter().any(|r| roles().contains(r))))
    }

    fn change(&mut self, channel: &str, id: &str, f: impl Fn(&mut Message)) {
        let in_list = self.timelines.get_mut(channel).and_then(|t| t.msgs.iter_mut().find(|m| m.id == id));
        self.timeline |= in_list.is_some() && self.viewing.as_deref() == Some(channel);
        let latest = self.latest.get_mut(channel).filter(|m| m.id == id);
        self.list |= latest.is_some();
        for m in [in_list, latest, self.aside.get_mut(id), self.quotes.get_mut(id).and_then(Option::as_mut)].into_iter().flatten() {
            f(m);
        }
    }

    fn deleted(&mut self, channel: &str, ids: &[&str]) {
        if let Some(t) = self.timelines.get_mut(channel) {
            t.msgs.retain(|m| !ids.contains(&m.id.as_str()));
            self.timeline |= self.viewing.as_deref() == Some(channel);
        }
        self.latest.retain(|_, m| !ids.contains(&m.id.as_str()));
        for id in ids {
            self.aside.remove(*id);
            if let Some(q) = self.quotes.get_mut(*id) {
                *q = None;
            }
            if let Some(u) = self.unreads.get_mut(channel) {
                u.mentions.retain(|m| m != id);
            }
        }
        self.list = true;
    }

    fn reacted(&mut self, channel: &str, id: &str, emoji: &str, user: &str, on: bool) {
        self.change(channel, id, |m| {
            let who = m.reactions.entry(emoji).or_insert_with(|| json!([]));
            let Value::Array(who) = who else { return };
            who.retain(|w| w.as_str() != Some(user));
            if on {
                who.push(user.into());
            } else if who.is_empty() {
                m.reactions.shift_remove(emoji);
            }
        });
    }

    pub fn find(&self, channel: &str, id: &str) -> Option<&Message> {
        self.timelines.get(channel).and_then(|t| t.msgs.iter().find(|m| m.id == id)).or_else(|| self.latest.get(channel).filter(|m| m.id == id)).or_else(|| self.aside.get(id))
    }

    /// Which messages to ask for as a chat is opened, if any.
    pub fn open(&mut self, channel: &str, read: bool) -> Option<Which> {
        self.viewing = Some(channel.into());
        self.reading = read;
        (self.timeline, self.members) = (true, true);
        self.channels.get(channel)?;
        if self.timelines.get(channel).is_some_and(|t| t.gap) {
            self.timelines.remove(channel);
        }
        let t = self.timelines.entry(channel.into()).or_insert_with(|| Timeline { stale: true, ..Default::default() });
        (t.stale && t.ask()).then_some(Which::Latest)
    }

    pub fn older(&mut self, channel: &str) -> Option<Which> {
        let t = self.timelines.get_mut(channel).filter(|t| !t.start && !t.stale)?;
        let first = t.msgs.iter().find(|m| m.ours.is_none())?.id.clone();
        t.ask().then_some(Which::Before(first))
    }

    pub fn newer(&mut self, channel: &str) -> Option<Which> {
        let t = self.timelines.get_mut(channel).filter(|t| t.gap)?;
        let last = t.msgs.iter().rfind(|m| m.ours.is_none())?.id.clone();
        t.ask().then_some(Which::After(last))
    }

    /// A page of messages came (`None`: it didn't).
    pub fn page(&mut self, channel: &str, which: &Which, msgs: Option<Vec<Message>>) {
        let Some(t) = self.timelines.get_mut(channel) else { return };
        t.asked = None;
        let Some(mut msgs) = msgs else { return };
        msgs.sort_by(|a, b| a.id.cmp(&b.id));
        let few = msgs.len() < PAGE;
        match which {
            Which::Latest => {
                // what came while it was asked for stays, and ours that didn't go yet
                let last = msgs.last().map(|m| m.id.clone()).unwrap_or_default().max(std::mem::take(&mut t.known));
                t.msgs.retain(|m| m.ours.is_some() || m.id > last);
                (t.start, t.stale, t.gap) = (few, false, false);
            }
            Which::Before(_) => t.start |= few,
            Which::After(_) => {
                if few {
                    t.gap = false;
                    self.events.push(Event::AtLatest { account: self.id.clone(), room: channel.into() });
                }
            }
            Which::Around(_) => {
                t.msgs.retain(|m| m.ours.is_some());
                (t.start, t.stale, t.gap) = (false, false, true);
            }
        }
        for m in msgs.iter().filter(|m| m.id.as_str() > "") {
            if !t.msgs.iter().any(|o| o.id == m.id) {
                t.put(m.clone());
            }
        }
        for m in &msgs {
            self.note_cards(m);
        }
        if let (Which::Latest, Some(m)) = (which, msgs.last()) {
            self.latest.insert(channel.into(), m.clone());
            self.list = true;
        }
        self.timeline |= self.viewed(channel);
    }

    /// A chat where most messages are the server's own words (who joined, who left).
    pub fn mostly_told(&self, channel: &str) -> bool {
        self.timelines.get(channel).is_some_and(|t| t.msgs.iter().filter(|m| m.system.is_some()).count() * 2 > t.msgs.len())
    }

    /// Messages that aren't in a chat's list: pinned, or found by a search.
    pub fn keep(&mut self, msgs: &[Message]) {
        if self.aside.len() + msgs.len() > ASIDE {
            self.aside.clear();
        }
        for m in msgs {
            self.note_cards(m);
            self.aside.insert(m.id.clone(), m.clone());
        }
    }

    /// The last message of a chat that nobody opened yet.
    pub fn last_said(&mut self, m: Message) {
        self.latest.entry(m.channel.clone()).or_insert(m);
        self.list = true;
    }

    /// Chats with people whose last message isn't known, the latest first.
    pub fn without_last(&self, most: usize) -> Vec<(String, String)> {
        let mut v: Vec<&Channel> = self.channels.values().filter(|c| c.direct() && !c.last_message_id.is_empty() && !self.latest.contains_key(&c.id)).collect();
        v.sort_by(|a, b| b.last_message_id.cmp(&a.last_message_id));
        v.into_iter().take(most).map(|c| (c.id.clone(), c.last_message_id.clone())).collect()
    }

    pub fn quoted(&mut self, id: String, m: Option<Message>) {
        self.quotes.insert(id, m);
        self.timeline = true;
    }

    /// One of ours on its way: its id until the server gives it one.
    pub fn sending(&mut self, channel: &str, content: String, replies: Vec<String>, path: String) -> String {
        let id = ulid(time::now_ms());
        let size = std::fs::metadata(&path).map_or(0, |m| m.len());
        let name = std::path::Path::new(&path).file_name().map(|n| n.to_string_lossy().into_owned());
        let attachments = name.map(|filename| File { content_type: media::mime_of_name(&filename).into(), filename, size, ..Default::default() }).into_iter().collect();
        let m = Message { id: id.clone(), channel: channel.into(), author: self.me.clone(), content, replies, attachments, ours: Some(Ours { path, ..Default::default() }), ..Default::default() };
        self.timelines.entry(channel.into()).or_insert_with(|| Timeline { stale: true, ..Default::default() }).msgs.push(m);
        self.timeline |= self.viewed(channel);
        id
    }

    pub fn not_sent(&mut self, channel: &str, id: &str, why: &str) {
        self.change(channel, id, |m| {
            if let Some(o) = &mut m.ours {
                o.failed = Some(why.into());
            }
        });
    }

    /// How far its file has gone up is told there.
    pub fn going_up(&mut self, channel: &str, id: &str) -> upload::Progress {
        let up = upload::Progress::default();
        self.change(channel, id, |m| m.ours.iter_mut().for_each(|o| o.up = up.clone()));
        up
    }

    pub fn recorded(&mut self, channel: &str, id: &str, sound: std::sync::Arc<Vec<u8>>) {
        self.change(channel, id, |m| m.ours.iter_mut().for_each(|o| o.recorded = Some(sound.clone())));
    }

    /// Takes back one that didn't go.
    pub fn take_failed(&mut self, channel: &str, id: &str) -> Option<Message> {
        let t = self.timelines.get_mut(channel)?;
        let i = t.msgs.iter().position(|m| m.id == id && m.ours.as_ref().is_some_and(|o| o.failed.is_some()))?;
        self.timeline = true;
        Some(t.msgs.remove(i))
    }

    // -------------------------------------------------------------- names

    pub fn server(&self, id: &str) -> Option<&Server> {
        self.servers.iter().find(|s| s.id == id)
    }

    pub fn get_channel(&self, id: &str) -> Option<&Channel> {
        self.channels.get(id)
    }

    pub fn get_user(&self, id: &str) -> Option<&User> {
        self.users.get(id)
    }

    fn picture(&self, tag: &str, f: Option<&File>) -> String {
        // (the server's small copy of one that moves stands still: those come as they are)
        let moves = |f: &File| matches!(f.content_type.as_str(), "image/gif" | "image/webp");
        f.filter(|f| is_id(&f.id) || !f.id.contains('/')).map(|f| format!("{}/{tag}/{}{}", self.files, f.id, if moves(f) { "/original" } else { "" })).unwrap_or_default()
    }

    /// Another site's picture, through the server's proxy: that site doesn't see us.
    fn through(&self, url: &str) -> String {
        if url.is_empty() || self.proxy.is_empty() { String::new() } else { format!("{}/proxy?url={}", self.proxy, percent(url)) }
    }

    fn as_member(&self, user: &str, server: &str) -> Option<&Member> {
        self.everyone.get(server).and_then(|e| e.get(user))
    }

    fn name(&self, user: &str, server: &str) -> String {
        if user == "00000000000000000000000000" {
            return "Stoat".into();
        }
        let nick = self.as_member(user, server).map(|m| m.nickname.clone()).filter(|n| !n.is_empty());
        nick.or_else(|| self.users.get(user).map(|u| u.name().to_string())).filter(|n| !n.is_empty()).unwrap_or_else(|| "Someone".into())
    }

    fn face(&self, user: &str, server: &str) -> String {
        let own = self.as_member(user, server).and_then(|m| m.avatar.as_ref());
        self.picture("avatars", own.or_else(|| self.users.get(user).and_then(|u| u.avatar.as_ref())))
    }

    /// Someone by "name#1234", or by a name only one has.
    pub fn who(&self, target: &str) -> Option<String> {
        let t = target.trim().trim_start_matches('@').to_lowercase();
        let mut found = self.users.values().filter(|u| u.id != self.me && (u.handle().to_lowercase() == t || u.username.to_lowercase() == t));
        match (found.next(), found.next()) {
            (Some(u), None) => Some(u.id.clone()),
            _ => None,
        }
    }

    // -------------------------------------------------------------- what may be done

    /// What someone may do in a server, or in a channel of it.
    fn may(&self, server: &Server, channel: Option<&Channel>, who: &Member) -> u64 {
        if server.owner == who.id.user {
            return u64::MAX;
        }
        let mut p = server.default_permissions as u64;
        let mut apply = |r: &Rule| p = (p | r.a as u64) & !(r.d as u64);
        if let Some(c) = channel {
            apply(&c.default_permissions);
        }
        // (the highest role has the last word)
        let mut roles: Vec<(&String, &Role)> = who.roles.iter().filter_map(|r| server.roles.get_key_value(r)).collect();
        roles.sort_by_key(|r| std::cmp::Reverse(r.1.rank));
        roles.iter().for_each(|(_, r)| apply(&r.permissions));
        if let Some(c) = channel {
            roles.iter().filter_map(|(id, _)| c.role_permissions.get(*id)).for_each(apply);
        }
        if when(&who.timeout) > time::now_ms() {
            p &= VIEW | HISTORY;
        }
        if channel.is_some() && p & VIEW == 0 { 0 } else { p }
    }

    fn i_may(&self, channel: &Channel) -> u64 {
        let Some((s, me)) = self.server(&channel.server).zip(self.as_member(&self.me, &channel.server)) else { return 0 };
        self.may(s, Some(channel), me)
    }

    fn rank(server: &Server, who: &Member) -> i64 {
        if server.owner == who.id.user {
            return i64::MIN;
        }
        who.roles.iter().filter_map(|r| server.roles.get(r)).map(|r| r.rank).min().unwrap_or(i64::MAX)
    }

    // -------------------------------------------------------------- shown

    fn unread(&self, c: &Channel) -> bool {
        if c.last_message_id.is_empty() || c.channel_type == "SavedMessages" {
            return false;
        }
        match self.unreads.get(&c.id) {
            Some(u) => u.last < c.last_message_id,
            // never opened: what was said before you came isn't news
            None => c.server.is_empty() || self.as_member(&self.me, &c.server).is_some_and(|m| made(&c.last_message_id) > when(&m.joined_at)),
        }
    }

    /// What's new in a chat (`AccountCommand::News`), if its latest messages are here.
    pub fn news(&self, channel: &str, most: u32) -> Option<Vec<MessageInfo>> {
        let last = &self.channels.get(channel)?.last_message_id;
        let t = self.timelines.get(channel).filter(|t| !t.stale && !t.gap)?;
        t.msgs.iter().any(|m| m.id == *last).then(|| self.news_of(channel, &t.msgs, most))
    }

    /// Those of a chat's messages (the oldest first) that are new.
    pub fn news_of(&self, channel: &str, msgs: &[Message], most: u32) -> Vec<MessageInfo> {
        let read = self.unreads.get(channel).map_or("", |u| &u.last);
        let shown: Vec<MessageInfo> = msgs.iter().map(|m| self.show(m)).collect();
        zeux_plugin::news(&shown, most as usize, |m| m.id.as_str() <= read)
    }

    /// (muted, only for mentions)
    fn notifies(&self, c: &Channel) -> (bool, bool) {
        let own = self.saved.notify.get(&c.id).map(String::as_str);
        let stoats = || [&c.id, &c.server].into_iter().find_map(|k| self.settings.get(k)).map(String::as_str);
        match own.or_else(stoats) {
            Some("mute" | "None") => (true, false),
            Some("all" | "AllMessages") => (false, false),
            Some("mentions" | "Mentions") => (false, true),
            // Stoat's own way: a server only tells you when it's to you
            _ => (false, !c.server.is_empty()),
        }
    }

    fn preview(&self, c: &Channel) -> (String, String) {
        let Some(m) = self.latest.get(&c.id) else { return Default::default() };
        let i = self.show(m);
        let what = i.said();
        let who = i.kind != MsgKind::System && (c.channel_type != "DirectMessage" || i.own);
        (if who { format!("{}: {what}", if i.own { "You" } else { &i.sender }) } else { what }, i.id)
    }

    fn room(&self, c: &Channel) -> ChannelInfo {
        let (muted, mentions_only) = self.notifies(c);
        let (preview, last_event) = self.preview(c);
        let mentions = self.unreads.get(&c.id).map_or(0, |u| u.mentions.len() as u32);
        ChannelInfo {
            id: c.id.clone(),
            name: c.name.clone(),
            avatar: self.picture("icons", c.icon.as_ref()),
            topic: c.description.clone(),
            unread: self.unread(c),
            mentions,
            preview,
            last_event,
            ts_ms: made(&c.last_message_id),
            muted,
            mentions_only,
            ..Default::default()
        }
    }

    fn server_info(&self, s: &Server) -> ServerInfo {
        let known = |ids: &[String]| ids.iter().filter_map(|c| self.channels.get(c)).map(|c| self.room(c)).collect::<Vec<_>>();
        let grouped: HashSet<&String> = s.categories.iter().flat_map(|c| &c.channels).collect();
        let loose: Vec<String> = s.channels.iter().filter(|c| !grouped.contains(c)).cloned().collect();
        let mut channels = known(&loose);
        for c in &s.categories {
            let of = known(&c.channels);
            if !of.is_empty() {
                channels.push(ChannelInfo { id: format!("{}/{}", s.id, c.id), name: c.title.clone(), kind: ChannelKind::Category, ..Default::default() });
                channels.extend(of);
            }
        }
        let default_channel = channels.iter().position(|c| c.kind != ChannelKind::Category).unwrap_or(0);
        let n = s.approximate_member_count;
        let meta = if n > 0 { format!("{n} {}", if n == 1 { "member" } else { "members" }) } else { "Server".into() };
        ServerInfo { id: s.id.clone(), name: s.name.clone(), avatar: self.picture("icons", s.icon.as_ref()), meta, topic: s.description.clone(), channels, default_channel, ..Default::default() }
    }

    fn dm(&self, c: &Channel) -> DmInfo {
        let r = self.room(c);
        let other = c.recipients.iter().find(|r| **r != self.me).filter(|_| c.channel_type == "DirectMessage");
        let u = other.and_then(|o| self.users.get(o));
        let name = match c.channel_type.as_str() {
            "SavedMessages" => "Saved notes".into(),
            "DirectMessage" => other.map(|o| self.name(o, "")).unwrap_or_else(|| "Someone".into()),
            _ => c.name.clone(),
        };
        DmInfo {
            room: c.id.clone(),
            name,
            avatar: other.map(|o| self.face(o, "")).unwrap_or(r.avatar),
            user: other.cloned().unwrap_or_default(),
            preview: r.preview,
            last_event: r.last_event,
            ts_ms: r.ts_ms,
            unread: if r.unread { self.fresh.get(&c.id).copied().unwrap_or(1).max(1) } else { 0 },
            mentions: r.mentions,
            muted: r.muted,
            mentions_only: r.mentions_only,
            presence: u.map(|u| u.presence().into()).unwrap_or_default(),
            status: u.map(|u| u.status.text.clone()).unwrap_or_default(),
            ..Default::default()
        }
    }

    pub fn lists(&self) -> Event {
        let mut dms: Vec<DmInfo> = self.channels.values().filter(|c| c.direct()).map(|c| self.dm(c)).collect();
        dms.sort_by_key(|d| std::cmp::Reverse(d.ts_ms));
        Event::Servers { account: self.id.clone(), servers: self.servers.iter().map(|s| self.server_info(s)).collect(), dms }
    }

    /// Friends you have no chat with, and those who ask to be one.
    pub fn friends(&self) -> [Event; 2] {
        let chats: HashSet<&String> = self.channels.values().filter(|c| c.channel_type == "DirectMessage" && c.active).flat_map(|c| &c.recipients).collect();
        let mut of: Vec<&User> = self.users.values().collect();
        of.sort_by(|a, b| a.name().to_lowercase().cmp(&b.name().to_lowercase()));
        let friends = of.iter().filter(|u| u.relationship == "Friend" && !chats.contains(&u.id));
        let friends = friends.map(|u| FriendInfo { name: u.name().into(), avatar: self.face(&u.id, ""), user: u.id.clone(), presence: u.presence().into(), status: u.status.text.clone() }).collect();
        let asking = of.iter().filter(|u| u.relationship == "Incoming");
        let invites = asking.map(|u| InviteInfo { room: format!("{FRIEND}{}", u.id), name: u.name().into(), inviter: u.handle(), inviter_name: u.name().into(), is_direct: true }).collect();
        [Event::Friends { account: self.id.clone(), friends }, Event::Invites { account: self.id.clone(), invites }]
    }

    pub fn shown(&mut self) -> Option<Event> {
        let room = self.viewing.clone()?;
        let t = self.timelines.get(&room)?;
        if t.stale && t.msgs.is_empty() {
            return None;
        }
        let messages = t.msgs.iter().map(|m| self.show(m)).collect();
        let e = Event::Timeline { account: self.id.clone(), room: room.clone(), messages, at_start: t.start };
        // the messages answered to that aren't among these
        let missing = t.msgs.iter().filter_map(|m| m.replies.first()).filter(|r| !self.quotes.contains_key(*r) && self.find(&room, r).is_none());
        let missing: Vec<(String, String)> = missing.filter(|r| is_id(r)).map(|r| (room.clone(), r.clone())).collect();
        for m in missing.into_iter().rev().take(20) {
            if !self.quotes_wanted.contains(&m) {
                self.quotes_wanted.push(m);
            }
        }
        Some(e)
    }

    /// The open chat's people, and the server whose people should be asked for first.
    pub fn crowd(&mut self) -> (Option<Event>, Option<(String, bool)>) {
        let Some(c) = self.viewing.as_ref().and_then(|v| self.channels.get(v)) else { return (None, None) };
        let info = |id: &String, server: &str| {
            let u = self.users.get(id);
            MemberInfo { id: id.clone(), name: self.name(id, server), avatar: self.face(id, server), presence: u.map(|u| u.presence().into()).unwrap_or_default(), status: u.map(|u| u.status.text.clone()).unwrap_or_default(), ..Default::default() }
        };
        let (mut members, mut groups, mut want) = (Vec::new(), Vec::new(), None);
        if let Some(s) = self.server(&c.server) {
            let mine = self.i_may(c);
            let my_rank = self.as_member(&self.me, &s.id).map_or(i64::MAX, |m| Self::rank(s, m));
            for m in self.everyone.get(&s.id).into_iter().flat_map(|e| e.values()) {
                let theirs = self.may(s, Some(c), m);
                if theirs & VIEW == 0 || !self.users.contains_key(&m.id.user) {
                    continue;
                }
                let below = m.id.user != self.me && my_rank < Self::rank(s, m);
                members.push(MemberInfo { admin: s.owner == m.id.user, may_remove: below && mine & KICK != 0, may_ban: below && mine & BAN != 0, ..info(&m.id.user, &s.id) });
            }
            if mine & MENTION_EVERYONE != 0 {
                groups.push(GroupMention { name: "everyone".into(), about: "Notifies everyone who can see the channel".into() });
                groups.push(GroupMention { name: "online".into(), about: "Notifies everyone online who can see it".into() });
            }
            if mine & MENTION_ROLES != 0 {
                let mut roles: Vec<&Role> = s.roles.values().collect();
                roles.sort_by_key(|r| r.rank);
                groups.extend(roles.into_iter().map(|r| GroupMention { name: r.name.clone(), about: "Notifies everyone with this role".into() }));
            }
            if !self.whole.contains(&s.id) {
                want = Some((s.id.clone(), s.approximate_member_count > 1000));
            }
        } else {
            members.extend(c.recipients.iter().map(|r| MemberInfo { admin: c.owner == *r, ..info(r, "") }));
        }
        members.sort_by_cached_key(|m| (matches!(m.presence.as_str(), "offline" | ""), m.name.to_lowercase()));
        members.truncate(PEOPLE);
        let e = Event::Members { account: self.id.clone(), room: c.id.clone(), members, groups, many: Default::default() };
        if let Some((s, _)) = &want {
            self.whole.insert(s.clone());
        }
        (Some(e), want)
    }

    /// Its people couldn't be had: they're asked for again next time.
    pub fn no_crowd(&mut self, server: &str) {
        self.whole.remove(server);
    }

    fn stopped_typing(&mut self, channel: &str, user: &str) {
        let n = self.typing.len();
        self.typing.retain(|t| (t.0.as_str(), t.1.as_str()) != (channel, user));
        if n != self.typing.len() {
            self.show_typing(channel);
        }
    }

    fn show_typing(&mut self, channel: &str) {
        if self.viewed(channel) {
            let server = self.channels.get(channel).map(|c| c.server.clone()).unwrap_or_default();
            let names = self.typing.iter().filter(|t| t.0 == channel).map(|t| self.name(&t.1, &server)).collect();
            self.events.push(Event::Typing { account: self.id.clone(), room: channel.into(), names });
        }
    }

    pub fn tick(&mut self) {
        let late: Vec<(String, String)> = self.typing.iter().filter(|t| t.2.elapsed() > TYPES).map(|t| (t.0.clone(), t.1.clone())).collect();
        late.iter().for_each(|(c, u)| self.stopped_typing(c, u));
        let open = self.viewing.as_ref().and_then(|v| self.timelines.get(v));
        self.timeline |= open.is_some_and(|t| t.msgs.iter().filter_map(|m| m.ours.as_ref()).any(|o| o.failed.is_none() && o.up.done() > 0.0));
    }

    // -------------------------------------------------------------- a message

    pub fn show(&self, m: &Message) -> MessageInfo {
        let server = self.channels.get(&m.channel).map(|c| c.server.as_str()).unwrap_or("");
        let mask = m.masquerade.as_ref();
        let named = [mask, m.webhook.as_ref()].into_iter().flatten().map(|m| m.name.clone()).find(|n| !n.is_empty());
        let faced = mask.map(|k| self.through(&k.avatar)).filter(|a| !a.is_empty());
        let hooked = m.webhook.as_ref().map(|w| if w.avatar.is_empty() { String::new() } else { format!("{}/avatars/{}", self.files, w.avatar) });
        let mut i = MessageInfo {
            id: m.id.clone(),
            sender_id: m.author.clone(),
            sender: named.unwrap_or_else(|| self.name(&m.author, server)),
            sender_avatar: faced.or(hooked).unwrap_or_else(|| self.face(&m.author, server)),
            ts_ms: made(&m.id),
            own: m.author == self.me,
            edited: !m.edited.is_empty(),
            pinned: m.pinned,
            mentions_me: self.to_me(m),
            ..Default::default()
        };
        if let Some(s) = &m.system {
            i.kind = MsgKind::System;
            i.join_leave = matches!(text(s, "type"), "user_joined" | "user_left");
            i.text = self.told(s, server);
            return i;
        }
        i.text = self.render(&m.content, server);
        i.mentions = self.named(&m.content, server);
        i.emoji_pics = self.only_emoji(&m.content);
        // what bots and web hooks say in boxes
        for e in m.embeds.iter().filter(|e| text(e, "type") == "Text") {
            let title = match (text(e, "title"), text(e, "url")) {
                ("", _) => String::new(),
                (t, "") => format!("**{t}**"),
                (t, u) => format!("**[{t}]({u})**"),
            };
            for part in [title, self.render(text(e, "description"), server)].into_iter().filter(|p| !p.is_empty()) {
                i.text += if i.text.is_empty() { "" } else { "\n" };
                i.text += &part;
            }
        }
        if let Some(f) = m.attachments.first() {
            i.file_name = f.filename.clone();
            i.file_size = if f.size > 0 { media::size_text(f.size) } else { String::new() };
            let kind = match f.content_type.split('/').next().unwrap_or("") {
                "image" if media::can_decode(&f.content_type) => MediaKind::Image,
                "video" => MediaKind::Video,
                "audio" => MediaKind::Audio,
                _ => MediaKind::File,
            };
            i.media = Some(MediaInfo { kind, mime: f.content_type.clone(), width: f.metadata.width, height: f.metadata.height, has_picture: kind == MediaKind::Image && m.ours.is_none(), ..Default::default() });
            // (one file has a place in a message here: the others are links)
            for f in &m.attachments[1..] {
                i.text += if i.text.is_empty() { "" } else { "\n" };
                i.text += &format!("[{}]({}/attachments/{}/original)", f.filename.replace(['[', ']', '\n'], "_"), self.files, f.id);
            }
        }
        i.link = preview_link(&i.text).unwrap_or_default();
        i.reactions = m.reactions.iter().map(|(e, who)| self.reaction(e, who, server)).filter(|r| r.count > 0).collect();
        if let Some(r) = m.replies.first() {
            (i.reply_author, i.reply_text) = match self.find(&m.channel, r).or_else(|| self.quotes.get(r).and_then(Option::as_ref)) {
                Some(q) => {
                    i.reply_id = r.clone();
                    // (not what that one answers in turn)
                    let q = self.show(&Message { replies: Vec::new(), ..q.clone() });
                    (q.sender.clone(), q.said().chars().take(200).collect())
                }
                None if self.quotes.contains_key(r) => ("Unknown".into(), "Original message was deleted".into()),
                None => Default::default(),
            };
        }
        if let Some(o) = &m.ours {
            i.pending = o.failed.is_none();
            i.uploaded = o.up.done();
            i.failed = o.failed.is_some();
            i.send_error = o.failed.clone().unwrap_or_default();
        }
        i
    }

    fn emoji_name(&self, id: &str) -> String {
        format!(":{}:", self.emoji.get(id).map_or(id, |e| &e.name))
    }

    fn reaction(&self, emoji: &str, who: &Value, server: &str) -> ReactionInfo {
        let who: Vec<&str> = who.as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        let custom = is_id(emoji);
        ReactionInfo {
            key: if custom { self.emoji_name(emoji) } else { emoji.into() },
            count: who.len() as u32,
            mine: who.contains(&self.me.as_str()),
            senders: who.iter().map(|w| self.name(w, server)).collect(),
            image: if custom { format!("{}/emojis/{emoji}", self.files) } else { String::new() },
        }
    }

    /// A reaction as the server knows it, from what it's shown as: one on the message, or a
    /// custom emoji of the server it's in. And whether you've reacted with it.
    pub fn reacting(&self, channel: &str, event: &str, key: &str) -> Option<(String, bool)> {
        let m = self.find(channel, event);
        let on = m.into_iter().flat_map(|m| &m.reactions).find(|(e, _)| *e == key || (is_id(e) && self.emoji_name(e) == key));
        if let Some((e, who)) = on {
            return Some((e.clone(), who.as_array().is_some_and(|w| w.iter().any(|w| w.as_str() == Some(&self.me)))));
        }
        if !(key.len() > 2 && key.starts_with(':') && key.ends_with(':')) {
            return Some((key.into(), false));
        }
        self.custom(key.trim_matches(':'), channel).map(|id| (id, false))
    }

    /// A custom emoji by name, this server's own first.
    fn custom(&self, name: &str, channel: &str) -> Option<String> {
        let server = self.channels.get(channel).map(|c| c.server.as_str()).unwrap_or("");
        self.emoji.values().filter(|e| e.name == name).min_by_key(|e| (e.parent.id != server, &e.id)).map(|e| e.id.clone())
    }

    fn told(&self, s: &Value, server: &str) -> String {
        let (who, by) = (self.name(text(s, "id"), server), self.name(text(s, "by"), server));
        match text(s, "type") {
            "text" => text(s, "content").into(),
            "user_added" => format!("{by} added {who}."),
            "user_remove" => format!("{by} removed {who}."),
            "user_joined" => format!("{who} joined."),
            "user_left" => format!("{who} left."),
            "user_kicked" => format!("{who} was removed."),
            "user_banned" => format!("{who} was banned."),
            "channel_renamed" => format!("{by} renamed the group to {}.", text(s, "name")),
            "channel_description_changed" => format!("{by} changed the group's description."),
            "channel_icon_changed" => format!("{by} changed the group's picture."),
            "channel_ownership_changed" => format!("{} made {} the group's owner.", self.name(text(s, "from"), server), self.name(text(s, "to"), server)),
            "message_pinned" => format!("{by} pinned a message."),
            "message_unpinned" => format!("{by} unpinned a message."),
            "call_started" => format!("{by} started a call. Zeux can't join Stoat's calls yet."),
            _ => "Something Zeux doesn't show yet: open it in Stoat.".into(),
        }
    }

    /// One of the marks Stoat has in its texts, as it's read ("<@01…>" as "@Ana").
    fn mark(&self, mark: &str, server: &str) -> Option<String> {
        if let Some(id) = mark.strip_prefix(':').and_then(|m| m.strip_suffix(':')) {
            return is_id(id).then(|| self.emoji.get(id).map(|_| self.emoji_name(id))).flatten();
        }
        let inside = mark.strip_prefix('<')?.strip_suffix('>')?;
        if let Some(t) = inside.strip_prefix("t:") {
            return t.split(':').next()?.parse::<u64>().ok().map(|s| time::short(s.saturating_mul(1000)));
        }
        let id = inside.get(1..).filter(|i| is_id(i))?;
        match inside.as_bytes()[0] {
            b'@' => Some(format!("@{}", self.name(id, server))),
            b'#' => Some(format!("#{}", self.channels.get(id).map_or("hidden-channel", |c| &c.name))),
            b'%' => Some(format!("@{}", self.server(server).and_then(|s| s.roles.get(id)).map_or("someone", |r| &r.name))),
            _ => None,
        }
    }

    /// The marks in a text: where each starts and ends, and how it reads.
    fn marks(&self, t: &str, server: &str) -> Vec<(usize, usize, String)> {
        let mut out = Vec::new();
        let mut at = 0;
        while let Some(i) = t[at..].find(['<', ':']).map(|i| i + at) {
            let close = if t.as_bytes()[i] == b'<' { '>' } else { ':' };
            let end = t[i + 1..].find(close).map(|e| i + 1 + e + 1).filter(|e| e - i <= 40);
            match end.and_then(|e| self.mark(&t[i..e], server).map(|s| (e, s))) {
                Some((e, s)) => {
                    out.push((i, e, s));
                    at = e;
                }
                None => at = i + 1,
            }
        }
        out
    }

    fn render(&self, t: &str, server: &str) -> String {
        let mut out = String::with_capacity(t.len());
        let mut at = 0;
        for (i, e, s) in self.marks(t, server) {
            out += &t[at..i];
            out += &s;
            at = e;
        }
        out + &t[at..]
    }

    /// The people a text names, as [`Self::render`] writes them.
    fn named(&self, t: &str, server: &str) -> Vec<Mention> {
        let of = |(i, e, s): (usize, usize, String)| Some(Mention { id: t[i..e].strip_prefix("<@")?.strip_suffix('>')?.into(), name: s.strip_prefix('@')?.into() });
        self.marks(t, server).into_iter().filter_map(of).collect()
    }

    /// A text of nothing but custom emoji: their pictures.
    fn only_emoji(&self, t: &str) -> Vec<String> {
        let mut out = Vec::new();
        for w in t.replace("::", ": :").split_whitespace() {
            match w.strip_prefix(':').and_then(|w| w.strip_suffix(':')).filter(|w| is_id(w)) {
                Some(id) => out.push(format!("{}/emojis/{id}", self.files)),
                None => return Vec::new(),
            }
        }
        if out.len() > 30 { Vec::new() } else { out }
    }

    /// What you typed as Stoat has it: `@name`, `#channel`, `@role` and `:emoji:` become its
    /// marks. A name two people have stays as typed, and so does code. `before`: the text of the
    /// message that is being changed, whose own marks are put back where they still read so.
    pub fn encode(&self, channel: &str, typed: &str, before: &str) -> String {
        let c = self.channels.get(channel);
        let server = c.map(|c| c.server.as_str()).unwrap_or("");
        let mut pairs: Vec<(String, String)> = Vec::new();
        for (i, e, s) in self.marks(before, server) {
            if !pairs.iter().any(|p| p.0 == s.to_lowercase()) {
                pairs.push((s.to_lowercase(), before[i..e].into()));
            }
        }
        let own = pairs.len();
        let mut add = |shown: String, mark: String| {
            let shown = shown.to_lowercase();
            match pairs.iter_mut().position(|p| p.0 == shown) {
                Some(i) if i < own => {}
                // two of one name: neither is meant for sure
                Some(i) if pairs[i].1 != mark => pairs[i].1.clear(),
                Some(_) => {}
                None => pairs.push((shown, mark)),
            }
        };
        if typed.contains('@') {
            let mut people: HashSet<&String> = c.map(|c| c.recipients.iter().collect()).unwrap_or_default();
            people.extend(self.everyone.get(server).into_iter().flat_map(|e| e.keys()));
            for id in people {
                let u = self.users.get(id);
                let names: HashSet<String> = [Some(self.name(id, server)), u.map(|u| u.username.clone()), u.map(|u| u.name().into()), u.map(User::handle)].into_iter().flatten().filter(|n| !n.is_empty()).collect();
                names.into_iter().for_each(|n| add(format!("@{n}"), format!("<@{id}>")));
            }
            if c.is_some_and(|c| self.i_may(c) & MENTION_ROLES != 0) {
                self.server(server).into_iter().flat_map(|s| &s.roles).for_each(|(id, r)| add(format!("@{}", r.name), format!("<%{id}>")));
            }
        }
        if typed.contains('#') {
            self.channels.values().filter(|x| !server.is_empty() && x.server == server).for_each(|x| add(format!("#{}", x.name), format!("<#{}>", x.id)));
        }
        pairs.retain(|p| !p.1.is_empty() && p.0.len() > 1 && !matches!(p.0.as_str(), "@everyone" | "@online"));
        pairs.sort_by_key(|p| std::cmp::Reverse(p.0.len()));
        let parts = typed.split('`').enumerate().map(|(i, part)| if i % 2 == 1 { part.to_string() } else { self.encode_part(part, &pairs, channel) });
        parts.collect::<Vec<_>>().join("`")
    }

    fn encode_part(&self, t: &str, pairs: &[(String, String)], channel: &str) -> String {
        let word = |c: char| c.is_alphanumeric() || c == '_';
        let mut out = String::with_capacity(t.len());
        let mut at = 0;
        while let Some(c) = t[at..].chars().next() {
            let rest = &t[at..];
            let starts = t[..at].chars().next_back().is_none_or(|c| !word(c));
            let mut took = None;
            if starts && matches!(c, '@' | '#' | ':') {
                took = pairs.iter().find_map(|(shown, mark)| {
                    // (as many characters: a lower case letter can take more or fewer bytes)
                    let end = rest.char_indices().nth(shown.chars().count()).map_or(rest.len(), |x| x.0);
                    let ends = shown.ends_with(':') || rest[end..].chars().next().is_none_or(|c| !word(c));
                    (ends && rest[..end].to_lowercase() == *shown).then(|| (end, mark.clone()))
                });
            }
            if took.is_none() && c == ':' {
                took = rest[1..].split_once(':').filter(|(n, _)| !n.is_empty() && n.chars().all(|c| word(c) || c == '-')).and_then(|(n, _)| self.custom(n, channel).map(|id| (n.len() + 2, format!(":{id}:"))));
            }
            let (n, s) = took.unwrap_or_else(|| (c.len_utf8(), c.into()));
            out += &s;
            at += n;
        }
        out
    }

    // -------------------------------------------------------------- link cards

    fn note_cards(&mut self, m: &Message) {
        let shown = m.embeds.iter().filter(|e| matches!(text(e, "type"), "Website" | "Image" | "Video"));
        // (the cards of the links Stoat wrote another way: by the address each card has)
        let mut found: Vec<(String, Card)> = Vec::new();
        let mut cards: Vec<Card> = Vec::new();
        let mut at: Vec<String> = Vec::new();
        for e in shown {
            let of = |k: &str| text(e, k).to_string();
            let image = match text(e, "type") {
                "Image" => of("url"),
                _ => e.pointer("/image/url").and_then(Value::as_str).unwrap_or("").into(),
            };
            let card = |image| Card { preview: LinkPreview { site: of("site_name"), title: of("title"), description: of("description"), image: None, ..Default::default() }, image };
            let image = self.through(&image);
            if image.is_empty() && of("title").is_empty() && of("description").is_empty() {
                continue;
            }
            for link in [of("original_url"), of("url")].into_iter().filter(|l| !l.is_empty()) {
                found.push((link, card(image.clone())));
            }
            at.push([of("original_url"), of("url")].into_iter().find(|l| !l.is_empty()).unwrap_or_default());
            cards.push(card(image));
        }
        for (link, i) in links_of_cards(&preview_links(&m.content), &at.iter().map(String::as_str).collect::<Vec<_>>()) {
            found.push((link, cards[i].clone()));
        }
        if self.cards.len() + found.len() > ASIDE {
            self.cards.clear();
        }
        for (link, card) in found {
            if self.asked.remove(&link) {
                self.cards_ready.push(link.clone());
            }
            self.cards.insert(link, card);
        }
    }

    /// A link's card and its picture's address; without one, it's told when it comes.
    pub fn card(&mut self, link: &str) -> Option<(LinkPreview, String)> {
        if let Some(c) = self.cards.get(link) {
            return Some((c.preview.clone(), c.image.clone()));
        }
        if self.asked.len() > ASIDE {
            self.asked.clear();
        }
        self.asked.insert(link.into());
        None
    }
}

/// Before the id of someone who asks to be your friend, as an invitation's room.
pub const FRIEND: &str = "friend:";

impl Timeline {
    /// Whether to ask the server now: not while an answer is on its way.
    fn ask(&mut self) -> bool {
        let busy = self.asked.is_some_and(|t| t.elapsed() < Duration::from_secs(30));
        if !busy {
            self.asked = Some(Instant::now());
        }
        !busy
    }

    /// In its place by time; ours that aren't there yet stay last.
    fn put(&mut self, m: Message) {
        let at = self.msgs.partition_point(|o| o.ours.is_none() && o.id < m.id);
        self.msgs.insert(at, m);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: &str = "01AAAAAAAAAAAAAAAAAAAAAAAA";
    const ANA: &str = "01BBBBBBBBBBBBBBBBBBBBBBBB";
    const BOB: &str = "01CCCCCCCCCCCCCCCCCCCCCCCC";
    const DEN: &str = "01DDDDDDDDDDDDDDDDDDDDDDDD";
    const MODS: &str = "01EEEEEEEEEEEEEEEEEEEEEEEE";
    const DM: &str = "01FFFFFFFFFFFFFFFFFFFFFFFF";
    const ROLE: &str = "01GGGGGGGGGGGGGGGGGGGGGGGG";
    const CAT: &str = "01HHHHHHHHHHHHHHHHHHHHHHHH";

    fn world() -> World {
        let mut w = World { files: "https://f".into(), proxy: "https://p".into(), id: "stoat/a".into(), ..Default::default() };
        let turn = w.event(&json!({"type": "Ready",
            "users": [
                {"_id": ME, "username": "nn", "discriminator": "0001", "relationship": "User", "online": true},
                {"_id": ANA, "username": "ana", "discriminator": "0002", "display_name": "Ana Maria", "relationship": "Friend", "online": true, "status": {"presence": "Busy", "text": "hey"}},
                {"_id": BOB, "username": "bob", "discriminator": "0003", "relationship": "Incoming", "online": false}],
            "servers": [{"_id": "s", "owner": ANA, "name": "Den", "channels": [DEN, MODS], "categories": [{"id": "c", "title": "Staff", "channels": [MODS]}], "default_permissions": (VIEW | HISTORY) as i64,
                "roles": {ROLE: {"name": "mods", "permissions": {"a": (KICK | MENTION_ROLES) as i64, "d": 0}, "rank": 1}}}],
            "channels": [
                {"_id": DEN, "channel_type": "TextChannel", "server": "s", "name": "general", "last_message_id": "01M0000000000000000000000A"},
                {"_id": MODS, "channel_type": "TextChannel", "server": "s", "name": "mods", "default_permissions": {"a": 0, "d": VIEW as i64}, "role_permissions": {ROLE: {"a": VIEW as i64, "d": 0}}},
                {"_id": DM, "channel_type": "DirectMessage", "active": true, "recipients": [ME, ANA], "last_message_id": "01M0000000000000000000000B"}],
            "members": [{"_id": {"server": "s", "user": ME}, "joined_at": "2020-01-01T00:00:00Z", "roles": [ROLE]}],
            "emojis": [{"_id": CAT, "name": "cat", "parent": {"type": "Server", "id": "s"}}],
            "channel_unreads": [{"_id": {"channel": DEN, "user": ME}, "last_id": "01M0000000000000000000000A"}],
        }));
        assert_eq!(turn, Some(Turn::Ready));
        w.came_with(&json!({"members": [{"_id": {"server": "s", "user": ANA}}, {"_id": {"server": "s", "user": BOB}, "nickname": "Bobby"}]}));
        w
    }

    fn said(w: &mut World, id: &str, channel: &str, author: &str, more: Value) {
        let mut v = json!({"type": "Message", "_id": id, "channel": channel, "author": author, "content": "hi"});
        v.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        w.event(&v);
    }

    fn lists(w: &World) -> (Vec<ServerInfo>, Vec<DmInfo>) {
        match w.lists() {
            Event::Servers { servers, dms, .. } => (servers, dms),
            _ => unreachable!(),
        }
    }

    fn messages(w: &mut World) -> Vec<MessageInfo> {
        match w.shown() {
            Some(Event::Timeline { messages, .. }) => messages,
            _ => Vec::new(),
        }
    }

    #[test]
    fn what_there_is() {
        let w = world();
        let (servers, dms) = lists(&w);
        let names: Vec<&str> = servers[0].channels.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["general", "Staff", "mods"]);
        assert!(!servers[0].channels[0].unread && servers[0].channels[0].mentions_only);
        assert_eq!((dms[0].name.as_str(), dms[0].presence.as_str(), dms[0].status.as_str(), dms[0].unread), ("Ana Maria", "dnd", "hey", 1));
        let [Event::Friends { friends, .. }, Event::Invites { invites, .. }] = w.friends() else { panic!() };
        assert!(friends.is_empty());
        assert_eq!((invites[0].room.as_str(), invites[0].inviter.as_str()), (format!("{FRIEND}{BOB}").as_str(), "bob#0003"));
        assert_eq!((w.saved.name.as_str(), w.saved.handle.as_str()), ("nn", "nn#0001"));
    }

    #[test]
    fn who_sees_a_channel() {
        let mut w = world();
        let names = |w: &mut World, room: &str| {
            w.open(room, true);
            match w.crowd().0 {
                Some(Event::Members { members, .. }) => members.iter().map(|m| (m.name.clone(), m.may_remove)).collect::<Vec<_>>(),
                _ => Vec::new(),
            }
        };
        assert_eq!(names(&mut w, DEN), [("Ana Maria".into(), false), ("nn".into(), false), ("Bobby".into(), true)]);
        // hidden from everyone but its role, and the owner
        assert_eq!(names(&mut w, MODS), [("Ana Maria".into(), false), ("nn".into(), false)]);
    }

    #[test]
    fn reading_and_not() {
        let mut w = world();
        assert_eq!(w.open(DEN, true), Some(Which::Latest));
        assert_eq!(w.open(DEN, true), None, "it's on its way");
        w.page(DEN, &Which::Latest, Some(vec![]));
        said(&mut w, "01M0000000000000000000000C", DEN, ANA, json!({}));
        assert!(!lists(&w).0[0].channels[0].unread && w.ack.is_some());
        w.reading = false;
        said(&mut w, "01M0000000000000000000000D", DEN, ANA, json!({"mentions": [ME]}));
        said(&mut w, "01M0000000000000000000000E", DEN, ANA, json!({"role_mentions": [ROLE]}));
        said(&mut w, "01M0000000000000000000000F", DEN, ANA, json!({"flags": 2}));
        let c = lists(&w).0[0].channels[0].clone();
        assert_eq!((c.unread, c.mentions, c.preview.as_str()), (true, 2, "Ana Maria: hi"));
        // what's new in it, after the one that was read
        let new = |most| w.news(DEN, most).unwrap().into_iter().map(|m| m.id.chars().last().unwrap()).collect::<String>();
        assert_eq!((new(9), new(2)), ("DEF".to_string(), "EF".to_string()));
        // read on another device
        w.event(&json!({"type": "ChannelAck", "id": DEN, "user": ME, "message_id": "01M0000000000000000000000D"}));
        assert_eq!(lists(&w).0[0].channels[0].mentions, 1);
        assert_eq!(w.read_all(DEN).as_deref(), Some("01M0000000000000000000000F"));
        assert_eq!(w.read_all(DEN), None);
        assert_eq!(messages(&mut w).iter().map(|m| m.mentions_me).collect::<Vec<_>>(), [false, true, true, false]);
    }

    #[test]
    fn texts_there_and_back() {
        let w = world();
        let typed = "hi @ana maria and @Bobby, @mods see #general :cat: `@bob` a@bob @nobody @everyone";
        let sent = w.encode(DEN, typed, "");
        assert_eq!(sent, format!("hi <@{ANA}> and <@{BOB}>, <%{ROLE}> see <#{DEN}> :{CAT}: `@bob` a@bob @nobody @everyone"));
        assert_eq!(w.render(&sent, "s"), "hi @Ana Maria and @Bobby, @mods see #general :cat: `@bob` a@bob @nobody @everyone");
        assert_eq!(w.encode(DEN, "Šta @ŠTA: 12:30:45", ""), "Šta @ŠTA: 12:30:45");
        // someone who isn't here any more keeps their mark when the text around it changes
        let gone = "<@01ZZZZZZZZZZZZZZZZZZZZZZZZ> hi";
        assert_eq!(w.encode(DEN, "@Someone hello", gone), "<@01ZZZZZZZZZZZZZZZZZZZZZZZZ> hello");
        assert_eq!(w.only_emoji(&format!(":{CAT}::{CAT}:")).len(), 2);
        assert!(w.only_emoji(&format!(":{CAT}: hi")).is_empty() && w.only_emoji("::").is_empty());
    }

    #[test]
    fn ours_until_the_server_has_it() {
        let mut w = world();
        w.open(DEN, true);
        w.page(DEN, &Which::Latest, Some(vec![]));
        let a = w.sending(DEN, "one".into(), vec![], String::new());
        let b = w.sending(DEN, "two".into(), vec![], "/x/cat.png".into());
        w.not_sent(DEN, &b, "slow mode");
        let new = ulid(time::now_ms());
        said(&mut w, &new, DEN, ME, json!({"nonce": a, "content": "one"}));
        // (the answer to the request says it once more)
        said(&mut w, &new, DEN, ME, json!({"nonce": a, "content": "one"}));
        let m = messages(&mut w);
        assert_eq!(m.iter().map(|m| (m.text.as_str(), m.pending, m.failed, m.file_name.as_str())).collect::<Vec<_>>(), [("one", false, false, ""), ("two", false, true, "cat.png")]);
        assert!(w.take_failed(DEN, &new).is_none());
        assert_eq!(w.take_failed(DEN, &b).unwrap().ours.unwrap().path, "/x/cat.png");
    }

    #[test]
    fn pages_join_up() {
        let id = |n: usize| format!("01M00000000000000000000{n:03}");
        let page = |r: std::ops::Range<usize>| Some(r.rev().map(|n| Message { id: id(n), channel: DEN.into(), author: ANA.into(), content: n.to_string(), ..Default::default() }).collect::<Vec<_>>());
        let mut w = world();
        w.open(DEN, true);
        // one comes before the page does
        said(&mut w, &id(300), DEN, ANA, json!({"content": "300"}));
        w.page(DEN, &Which::Latest, page(250..300));
        assert_eq!(w.older(DEN), Some(Which::Before(id(250))));
        w.page(DEN, &Which::Before(id(250)), page(200..250));
        let m = messages(&mut w);
        assert_eq!((m.len(), m[0].text.as_str(), m[100].text.as_str()), (101, "200", "300"));
        // around an old one, and back to the latest
        w.page(DEN, &Which::Around(id(50)), page(25..75));
        said(&mut w, &id(301), DEN, ANA, json!({}));
        assert_eq!(messages(&mut w).len(), 50);
        assert_eq!(w.newer(DEN), Some(Which::After(id(74))));
        w.page(DEN, &Which::After(id(74)), page(75..80));
        assert!(w.events.iter().any(|e| matches!(e, Event::AtLatest { .. })));
        assert_eq!(w.newer(DEN), None);
        // a page that starts after a lost connection replaces what was there, also one that
        // was deleted meanwhile
        said(&mut w, &id(400), DEN, ANA, json!({}));
        let t = w.timelines.get_mut(DEN).unwrap();
        (t.stale, t.known) = (true, id(400));
        assert_eq!(w.open(DEN, true), Some(Which::Latest));
        w.page(DEN, &Which::Latest, page(300..302));
        assert_eq!(messages(&mut w).len(), 2);
    }

    #[test]
    fn a_message_changes() {
        let mut w = world();
        w.open(DEN, true);
        w.page(DEN, &Which::Latest, Some(vec![]));
        let (a, b) = ("01M0000000000000000000000C", "01M0000000000000000000000D");
        said(&mut w, a, DEN, ANA, json!({"attachments": [{"_id": "f1", "filename": "a.png", "content_type": "image/png", "size": 2048, "metadata": {"type": "Image", "width": 4, "height": 3}}, {"_id": "f2", "filename": "b.zip"}]}));
        said(&mut w, b, DEN, BOB, json!({"replies": [a], "content": "see https://x.org/p"}));
        for (kind, user, emoji) in [("MessageReact", ANA, CAT), ("MessageReact", ME, CAT), ("MessageReact", ANA, "👍"), ("MessageUnreact", ANA, "👍")] {
            w.event(&json!({"type": kind, "id": a, "channel_id": DEN, "user_id": user, "emoji_id": emoji}));
        }
        w.event(&json!({"type": "MessageUpdate", "id": a, "channel": DEN, "data": {"content": "bye", "edited": "2026-01-01T00:00:00Z", "pinned": true}}));
        let m = messages(&mut w);
        assert_eq!((m[0].edited, m[0].pinned, m[0].file_name.as_str(), m[0].media.as_ref().unwrap().width), (true, true, "a.png", 4));
        assert_eq!(m[0].text, "bye\n[b.zip](https://f/attachments/f2/original)");
        let r = &m[0].reactions;
        assert_eq!((r.len(), r[0].key.as_str(), r[0].count, r[0].mine, r[0].image.as_str()), (1, ":cat:", 2, true, format!("https://f/emojis/{CAT}").as_str()));
        assert_eq!(w.reacting(DEN, a, ":cat:"), Some((CAT.into(), true)));
        assert_eq!(w.reacting(DEN, b, ":cat:"), Some((CAT.into(), false)));
        assert_eq!((w.reacting(DEN, b, "👍"), w.reacting(DEN, b, ":dog:")), (Some(("👍".into(), false)), None));
        assert_eq!((m[1].reply_author.as_str(), m[1].reply_id.as_str(), m[1].link.as_str()), ("Ana Maria", a, "https://x.org/p"));
        // its card comes a moment later, its picture through the proxy
        assert!(w.card("https://x.org/p").is_none());
        w.event(&json!({"type": "MessageAppend", "id": b, "channel": DEN, "append": {"embeds": [{"type": "Website", "url": "https://x.org/p", "title": "X", "image": {"url": "https://x.org/i.png"}}]}}));
        assert_eq!(w.cards_ready, ["https://x.org/p"]);
        assert_eq!(w.card("https://x.org/p").unwrap().1, "https://p/proxy?url=https%3A%2F%2Fx.org%2Fi.png");
        w.event(&json!({"type": "MessageDelete", "id": a, "channel": DEN}));
        assert_eq!(messages(&mut w)[0].reply_author, "");
        assert_eq!(w.quotes_wanted, [(DEN.to_string(), a.to_string())]);
        w.quoted(a.into(), None);
        let m = messages(&mut w).remove(0);
        assert_eq!((m.reply_text.as_str(), m.reply_id.as_str()), ("Original message was deleted", ""));
    }

    #[test]
    fn coming_and_going() {
        let mut w = world();
        w.open(DEN, true);
        w.event(&json!({"type": "Bulk", "v": [{"type": "ChannelStartTyping", "id": DEN, "user": ANA}, {"type": "ServerUpdate", "id": "s", "data": {"name": "Lair"}, "clear": ["Icon"]}]}));
        assert!(matches!(w.events.last(), Some(Event::Typing { names, .. }) if names == &["Ana Maria"]));
        assert_eq!(lists(&w).0[0].name, "Lair");
        w.event(&json!({"type": "ServerMemberLeave", "id": "s", "user": ME}));
        assert!(lists(&w).0.is_empty() && w.viewing.is_none() && w.get_channel(DEN).is_none());
        w.event(&json!({"type": "ServerCreate", "id": "s", "server": {"_id": "s", "name": "Den", "channels": [DEN]}, "channels": [{"_id": DEN, "channel_type": "TextChannel", "server": "s", "name": "general"}]}));
        assert_eq!(lists(&w).0[0].channels.len(), 1);
        assert!(matches!(w.event(&json!({"type": "Error", "data": {"type": "InvalidSession"}})), Some(Turn::Ended(_))));
        assert_eq!(w.event(&json!({"type": "Error", "data": {"type": "InternalError"}})), None);
    }
}
