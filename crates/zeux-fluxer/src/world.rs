//! What an account knows of Fluxer: its servers, chats and people, and what was said. Events go
//! in, what to show comes out. No network here, so it is tested event by event.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant};

use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use zeux_plugin::*;

use crate::api::with;
use crate::model::*;

/// Messages asked for at once.
pub const PAGE: usize = 50;
/// People of a server the list shows at most (as many as one subscription can have).
const PEOPLE: usize = 1000;
/// Someone who types says so again every few seconds.
const TYPES: Duration = Duration::from_secs(10);
/// What came with messages and isn't in a chat's own list (link cards, found messages).
const ASIDE: usize = 600;

const KICK: u64 = 1 << 1;
const BAN: u64 = 1 << 2;
const ADMIN: u64 = 1 << 3;
const VIEW: u64 = 1 << 10;
const MENTION_EVERYONE: u64 = 1 << 17;

/// What people are to you.
const FRIEND_OF: u32 = 1;
const ASKS: u32 = 3;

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
    /// Which presence Fluxer was last told from here ("": none).
    pub told: String,
}

#[derive(Default)]
struct Timeline {
    msgs: Vec<Message>,
    /// There is nothing older.
    start: bool,
    /// The connection was gone since: it's asked for again when it's opened.
    stale: bool,
    /// The last message from before that: up to it, the server's page is what counts.
    known: Id,
    /// It shows older messages: what comes now doesn't belong after them.
    gap: bool,
    asked: Option<Instant>,
}

/// Which messages of a chat a page has.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Which {
    Latest,
    Before(Id),
    After(Id),
    Around(Id),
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
    pub me: Id,
    pub saved: Saved,
    /// Where pictures are.
    pub media: String,
    pub events: Vec<Event>,
    /// What has to be shown (or kept) again.
    pub save: bool,
    pub list: bool,
    pub timeline: bool,
    pub members: bool,
    pub people: bool,
    /// Read up to here, since then: the server isn't told yet.
    pub ack: Option<(Id, Instant)>,
    /// Cards that came after they were asked for.
    pub cards_ready: Vec<String>,
    /// People whose names here aren't known, by server.
    pub strangers: Vec<(Id, Id)>,
    /// A chat that came with an invitation, until its server is here.
    pub joining: Option<Id>,
    /// The open chat has messages that never came: it's asked for again.
    pub behind: bool,
    pub viewing: Option<Id>,
    pub reading: bool,
    users: HashMap<Id, User>,
    seen: HashMap<Id, Seen>,
    relations: HashMap<Id, u32>,
    guilds: Vec<Guild>,
    channels: HashMap<Id, Channel>,
    everyone: HashMap<Id, HashMap<Id, Member>>,
    /// The server's own list of who is in a channel, by place in it (None: a heading).
    rosters: HashMap<Id, BTreeMap<u64, Option<Id>>>,
    emoji: HashMap<Id, Emoji>,
    unreads: HashMap<Id, Unread>,
    /// How many came unread while we watched.
    fresh: HashMap<Id, u32>,
    /// By server; those with people under none.
    notify: HashMap<Id, Notify>,
    order: Vec<OrderItem>,
    timelines: HashMap<Id, Timeline>,
    latest: HashMap<Id, Message>,
    aside: HashMap<Id, Message>,
    cards: HashMap<String, Card>,
    asked: HashSet<String>,
    asked_for: HashSet<(Id, Id)>,
    typing: Vec<(Id, Id, Instant)>,
    /// Ours that were sent since the start.
    sent: u64,
}

impl World {
    pub fn new(id: String, saved: Saved) -> World {
        World { id, saved, ..Default::default() }
    }

    // -------------------------------------------------------------- what comes

    fn ready(&mut self, v: &Value) {
        self.users.clear();
        self.seen.clear();
        self.guilds.clear();
        self.channels.clear();
        self.everyone.clear();
        self.rosters.clear();
        self.emoji.clear();
        self.fresh.clear();
        self.typing.clear();
        self.asked_for.clear();
        if let Some(u) = v.get("user").and_then(|u| read::<User>(u.clone())) {
            self.me = u.id;
            self.user(u);
        }
        list::<User>(v.get("users")).into_iter().for_each(|u| self.user(u));
        self.relations = v.get("relationships").and_then(Value::as_array).into_iter().flatten().map(|r| (id(r, "id"), r.get("type").and_then(Value::as_u64).unwrap_or(0) as u32)).collect();
        for p in v.get("presences").and_then(Value::as_array).into_iter().flatten() {
            self.presence(p);
        }
        for c in list::<Channel>(v.get("private_channels")) {
            self.channel(c);
        }
        for g in v.get("guilds").and_then(Value::as_array).into_iter().flatten() {
            self.guild(g);
        }
        self.unreads = list::<Unread>(v.get("read_states")).into_iter().map(|u| (u.id, u)).collect();
        self.notify = list::<Notify>(v.get("user_guild_settings")).into_iter().map(|n| (n.guild_id, n)).collect();
        self.order.clear();
        if let Some(s) = v.get("user_settings") {
            self.ordering(s);
        }
        for t in self.timelines.values_mut() {
            t.stale = true;
            t.asked = None;
            t.known = t.msgs.iter().rfind(|m| m.ours.is_none()).map(|m| m.id).unwrap_or_default();
        }
        // (the open chat is asked for anyway)
        self.behind = false;
        (self.list, self.timeline, self.members, self.people) = (true, true, true, true);
    }

    /// Your own order of the servers, with its folders.
    fn ordering(&mut self, settings: &Value) {
        let mut items = Vec::new();
        for f in settings.get("guild_folders").and_then(Value::as_array).into_iter().flatten() {
            let servers: Vec<String> = list::<Id>(f.get("guild_ids")).into_iter().filter(|g| self.get_guild(*g).is_some()).map(|g| g.to_string()).collect();
            // (-1: those in no folder)
            if f.get("id").and_then(Value::as_i64).unwrap_or(-1) == -1 {
                items.extend(servers.into_iter().map(OrderItem::Server));
            } else if !servers.is_empty() {
                items.push(OrderItem::Folder { name: text(f, "name").into(), servers });
            }
        }
        if !items.is_empty() && items != self.order {
            self.order = items.clone();
            self.events.push(Event::ServerOrder { account: self.id.clone(), items });
        }
    }

    pub fn user(&mut self, u: User) {
        if u.id.0 == 0 || u.username.is_empty() {
            return;
        }
        if u.id == self.me {
            let (name, handle, avatar) = (u.name().to_string(), u.handle(), self.picture("avatars", u.id, &u.avatar));
            let s = &mut self.saved;
            if (&s.name, &s.handle, &s.avatar) != (&name, &handle, &avatar) {
                (s.name, s.handle, s.avatar) = (name, handle, avatar);
                self.save = true;
            }
        }
        self.users.insert(u.id, u);
    }

    /// Someone in a server; who, when it says.
    fn member(&mut self, guild: Id, v: &Value, who: Id) -> Id {
        let user = v.get("user").and_then(|u| read::<User>(u.clone())).unwrap_or_default();
        let who = who.some().unwrap_or(user.id);
        self.user(user);
        if who.0 != 0 && guild.0 != 0 {
            if let Some(m) = read::<Member>(v.clone()) {
                self.everyone.entry(guild).or_default().insert(who, m);
            }
        }
        who
    }

    fn presence(&mut self, v: &Value) {
        if let Some(u) = v.get("user").and_then(|u| read::<User>(u.clone())) {
            let who = u.id;
            self.user(u);
            self.is(who, v);
        }
    }

    /// How someone is, from a presence.
    fn is(&mut self, who: Id, v: &Value) {
        let state = match text(v, "status") {
            "" | "invisible" => "offline",
            // (nobody looks at any of their devices)
            "online" if v.get("afk").and_then(Value::as_bool) == Some(true) => "idle",
            s => s,
        };
        let new = Seen { state: state.into(), text: if state == "offline" { String::new() } else { status_text(v.get("custom_status")) } };
        if self.seen.get(&who) != Some(&new) {
            self.seen.insert(who, new);
            self.members = true;
            let known = matches!(self.relations.get(&who), Some(&FRIEND_OF));
            self.people |= known;
            self.list |= known || self.channels.values().any(|c| c.kind == DM && c.recipients.iter().any(|r| r.id == who));
        }
    }

    fn channel(&mut self, c: Channel) {
        if c.id.0 == 0 {
            return;
        }
        c.recipients.iter().for_each(|u| self.user(u.clone()));
        self.channels.insert(c.id, c);
        (self.list, self.people, self.members) = (true, true, true);
    }

    /// A chat you opened.
    pub fn opened(&mut self, c: Channel) {
        self.channel(c);
    }

    /// All there is of a server: one you're in now, or one that's told again.
    fn guild(&mut self, v: &Value) {
        let gid = id(v, "id");
        let Some(mut g) = v.get("properties").and_then(|p| read::<Guild>(p.clone())).filter(|_| gid.0 != 0) else { return };
        g.id = gid;
        g.roles = list(v.get("roles"));
        g.members = v.get("member_count").and_then(Value::as_u64).unwrap_or(0);
        let channels: Vec<Channel> = list(v.get("channels"));
        self.channels.retain(|i, c| c.guild_id != gid || channels.iter().any(|n| n.id == *i));
        for mut c in channels {
            c.guild_id = gid;
            self.channel(c);
        }
        self.emojis(gid, v.get("emojis"));
        for m in v.get("members").and_then(Value::as_array).into_iter().flatten() {
            self.member(gid, m, Id(0));
        }
        match self.guilds.iter_mut().find(|x| x.id == gid) {
            Some(x) => *x = g,
            None => self.guilds.push(g),
        }
        // (while a big server wasn't followed, only word of its messages came)
        if let Some(c) = self.viewing.and_then(|c| self.channels.get(&c)).filter(|c| c.guild_id == gid) {
            self.behind |= self.timelines.get(&c.id).is_some_and(|t| !t.stale && !t.gap && t.msgs.iter().rfind(|m| m.ours.is_none()).is_none_or(|m| m.id < c.last_message_id));
        }
        (self.list, self.members, self.timeline) = (true, true, true);
    }

    fn emojis(&mut self, guild: Id, v: Option<&Value>) {
        self.emoji.retain(|_, e| e.guild != guild);
        for e in list::<Emoji>(v) {
            self.emoji.insert(e.id, Emoji { guild, ..e });
        }
    }

    /// What an event says. Whether it's everything there is, at the start.
    pub fn event(&mut self, name: &str, v: &Value) -> bool {
        let channel = id(v, "channel_id");
        let guild = id(v, "guild_id");
        let mid = id(v, "message_id");
        match name {
            "READY" => {
                self.ready(v);
                return true;
            }
            "MESSAGE_CREATE" => {
                if let Some(m) = read::<Message>(v.clone()) {
                    if let Some(member) = v.get("member").filter(|_| m.webhook_id.0 == 0) {
                        self.member(guild, member, m.author.id);
                    }
                    self.said(m);
                }
            }
            "MESSAGE_UPDATE" => {
                if let Some(new) = read::<Message>(v.clone()) {
                    self.note_cards(&new);
                    self.change(channel, new.id, |m| {
                        // (what it doesn't say again stays)
                        let (reactions, quote) = (std::mem::take(&mut m.reactions), m.referenced_message.take());
                        *m = new.clone();
                        if v.get("reactions").is_none() {
                            m.reactions = reactions;
                        }
                        m.referenced_message = m.referenced_message.take().or(quote);
                    });
                }
            }
            "MESSAGE_DELETE" => self.deleted(channel, &[id(v, "id")]),
            "MESSAGE_DELETE_BULK" => self.deleted(channel, &list::<Id>(v.get("ids"))),
            "MESSAGE_REACTION_ADD" => self.reacted(channel, mid, v, true),
            "MESSAGE_REACTION_REMOVE" => self.reacted(channel, mid, v, false),
            "MESSAGE_REACTION_REMOVE_ALL" => self.change(channel, mid, |m| m.reactions.clear()),
            "MESSAGE_REACTION_REMOVE_EMOJI" => {
                let e: Emoji = v.get("emoji").and_then(|e| read(e.clone())).unwrap_or_default();
                self.change(channel, mid, |m| m.reactions.retain(|r| !same(&r.emoji, &e)));
            }
            "MESSAGE_ACK" => {
                let left = v.get("mention_count").and_then(Value::as_u64).unwrap_or(0) as u32;
                // (by hand it can also go back: marked unread)
                if v.get("manual").and_then(Value::as_bool) == Some(true) {
                    self.unreads.entry(channel).or_default().last_message_id = mid;
                }
                self.read_up_to(channel, mid);
                self.unreads.entry(channel).or_default().mention_count = left;
            }
            "CHANNEL_CREATE" | "CHANNEL_UPDATE" => {
                if let Some(mut c) = read::<Channel>(v.clone()) {
                    if let Some(old) = self.channels.get(&c.id) {
                        c.last_message_id = c.last_message_id.max(old.last_message_id);
                        if c.recipients.is_empty() {
                            c.recipients = old.recipients.clone();
                        }
                    }
                    self.channel(c);
                }
            }
            "CHANNEL_UPDATE_BULK" => {
                for mut c in list::<Channel>(v.get("channels")) {
                    c.guild_id = guild;
                    c.last_message_id = c.last_message_id.max(self.channels.get(&c.id).map(|c| c.last_message_id).unwrap_or_default());
                    self.channel(c);
                }
            }
            "CHANNEL_DELETE" => self.gone(id(v, "id")),
            "CHANNEL_RECIPIENT_ADD" => {
                if let (Some(c), Some(u)) = (self.channels.get_mut(&channel), v.get("user").and_then(|u| read::<User>(u.clone()))) {
                    c.recipients.retain(|r| r.id != u.id);
                    c.recipients.push(u.clone());
                    self.user(u);
                }
                (self.list, self.members) = (true, true);
            }
            "CHANNEL_RECIPIENT_REMOVE" => {
                let who = v.get("user").map(|u| id(u, "id")).unwrap_or_default();
                if who == self.me {
                    self.gone(channel);
                } else if let Some(c) = self.channels.get_mut(&channel) {
                    c.recipients.retain(|r| r.id != who);
                }
                (self.list, self.members) = (true, true);
            }
            "TYPING_START" => {
                let who = id(v, "user_id");
                if let Some(m) = v.get("member") {
                    self.member(guild, m, who);
                }
                if who != self.me {
                    self.typing.retain(|t| (t.0, t.1) != (channel, who));
                    self.typing.push((channel, who, Instant::now()));
                    self.show_typing(channel);
                }
            }
            "GUILD_CREATE" | "GUILD_SYNC" => self.guild(v),
            "GUILD_UPDATE" => {
                if let (Some(x), Some(new)) = (self.guilds.iter_mut().find(|g| g.id == id(v, "id")), read::<Guild>(v.clone())) {
                    *x = Guild { roles: std::mem::take(&mut x.roles), members: x.members, ..new };
                }
                (self.list, self.members) = (true, true);
            }
            "GUILD_DELETE" => {
                // (one that can't be reached just now comes back by itself)
                if v.get("unavailable").and_then(Value::as_bool) != Some(true) {
                    self.guild_gone(id(v, "id"));
                }
            }
            "GUILD_ROLE_CREATE" | "GUILD_ROLE_UPDATE" | "GUILD_ROLE_UPDATE_BULK" => {
                let mut roles: Vec<Role> = list(v.get("roles"));
                roles.extend(v.get("role").and_then(|r| read::<Role>(r.clone())));
                if let Some(g) = self.guilds.iter_mut().find(|g| g.id == guild) {
                    g.roles.retain(|r| !roles.iter().any(|n| n.id == r.id));
                    g.roles.extend(roles);
                }
                (self.list, self.members) = (true, true);
            }
            "GUILD_ROLE_DELETE" => {
                let role = id(v, "role_id");
                if let Some(g) = self.guilds.iter_mut().find(|g| g.id == guild) {
                    g.roles.retain(|r| r.id != role);
                }
                (self.list, self.members) = (true, true);
            }
            "GUILD_EMOJIS_UPDATE" => self.emojis(guild, v.get("emojis")),
            "GUILD_MEMBER_ADD" | "GUILD_MEMBER_UPDATE" => {
                let who = self.member(guild, v, Id(0));
                if name == "GUILD_MEMBER_ADD" {
                    self.count(guild, 1);
                }
                (self.members, self.timeline) = (true, true);
                self.list |= who == self.me;
            }
            "GUILD_MEMBER_REMOVE" => {
                let who = v.get("user").map(|u| id(u, "id")).unwrap_or_default();
                if who == self.me {
                    self.guild_gone(guild);
                } else {
                    self.everyone.entry(guild).or_default().remove(&who);
                    self.count(guild, -1);
                    self.members = true;
                }
            }
            "GUILD_MEMBERS_CHUNK" => {
                for m in v.get("members").and_then(Value::as_array).into_iter().flatten() {
                    self.member(guild, m, Id(0));
                }
                (self.members, self.timeline) = (true, true);
            }
            "GUILD_MEMBER_LIST_UPDATE" => self.roster(guild, channel, v),
            "PRESENCE_UPDATE" => self.presence(v),
            "PASSIVE_UPDATES" => {
                for (c, m) in v.get("channels").and_then(Value::as_object).into_iter().flatten() {
                    let last = Id::of(m.as_str().unwrap_or(""));
                    if let Some(c) = self.channels.get_mut(&Id::of(c)) {
                        c.last_message_id = c.last_message_id.max(last);
                    }
                }
                self.list = true;
            }
            "RELATIONSHIP_ADD" | "RELATIONSHIP_UPDATE" => {
                if let Some(u) = v.get("user").and_then(|u| read::<User>(u.clone())) {
                    self.user(u);
                }
                self.relations.insert(id(v, "id"), v.get("type").and_then(Value::as_u64).unwrap_or(0) as u32);
                self.people = true;
            }
            "RELATIONSHIP_REMOVE" => {
                self.relations.remove(&id(v, "id"));
                self.people = true;
            }
            "USER_UPDATE" => {
                if let Some(u) = read(v.clone()) {
                    self.user(u);
                }
                self.timeline = true;
            }
            "USER_SETTINGS_UPDATE" => self.ordering(v),
            "USER_GUILD_SETTINGS_UPDATE" => self.notifies_now(v),
            _ => {}
        }
        false
    }

    pub fn notifies_now(&mut self, v: &Value) {
        if let Some(n) = read::<Notify>(v.clone()).filter(|n| self.notify.get(&n.guild_id).is_none_or(|o| o.version <= n.version)) {
            self.notify.insert(n.guild_id, n);
            self.list = true;
        }
    }

    fn count(&mut self, guild: Id, by: i64) {
        if let Some(g) = self.guilds.iter_mut().find(|g| g.id == guild) {
            g.members = g.members.saturating_add_signed(by);
            self.list = true;
        }
    }

    fn roster(&mut self, guild: Id, channel: Id, v: &Value) {
        let mut found: Vec<(u64, u64, Vec<Option<Id>>)> = Vec::new();
        for op in v.get("ops").and_then(Value::as_array).into_iter().flatten() {
            let Some([from, to]) = op.get("range").and_then(|r| read::<[u64; 2]>(r.clone())) else { continue };
            let items = op.get("items").and_then(Value::as_array).into_iter().flatten().map(|i| {
                let m = i.get("member")?;
                let who = self.member(guild, m, Id(0));
                self.is(who, m.get("presence").unwrap_or(&Value::Null));
                who.some()
            });
            found.push((from, to, items.collect()));
        }
        let groups = v.get("groups").and_then(Value::as_array);
        let all: Option<u64> = groups.map(|g| g.iter().map(|g| 1 + g.get("count").and_then(Value::as_u64).unwrap_or(0)).sum());
        let r = self.rosters.entry(channel).or_default();
        for (from, to, items) in found {
            r.retain(|at, _| *at < from || *at > to);
            r.extend(items.into_iter().enumerate().map(|(i, m)| (from + i as u64, m)));
        }
        if let Some(all) = all {
            r.retain(|at, _| *at < all);
        }
        self.members |= self.viewing == Some(channel);
    }

    fn gone(&mut self, channel: Id) {
        self.channels.remove(&channel);
        self.timelines.remove(&channel);
        self.rosters.remove(&channel);
        if self.viewing == Some(channel) {
            self.viewing = None;
        }
        (self.list, self.people) = (true, true);
    }

    fn guild_gone(&mut self, guild: Id) {
        self.guilds.retain(|g| g.id != guild);
        self.everyone.remove(&guild);
        self.emoji.retain(|_, e| e.guild != guild);
        let of: Vec<Id> = self.channels.values().filter(|c| c.guild_id == guild).map(|c| c.id).collect();
        of.into_iter().for_each(|c| self.gone(c));
        self.list = true;
    }

    // -------------------------------------------------------------- messages

    pub fn viewed(&self, channel: Id) -> bool {
        self.viewing == Some(channel)
    }

    /// The people that came with a message, and whoever's name in this server isn't known.
    fn meet(&mut self, m: &Message) {
        let guild = self.guild_of(m.channel_id);
        if m.webhook_id.0 == 0 {
            self.user(m.author.clone());
            if guild.0 != 0 && self.as_member(m.author.id, guild).is_none() && self.asked_for.insert((guild, m.author.id)) {
                self.strangers.push((guild, m.author.id));
            }
        }
        m.mentions.iter().for_each(|u| self.user(u.clone()));
        if let Some(q) = &m.referenced_message {
            self.meet(q);
        }
    }

    /// A message just now: someone's, or the server's copy of ours.
    pub fn said(&mut self, m: Message) {
        let c = m.channel_id;
        self.stopped_typing(c, m.author.id);
        self.meet(&m);
        self.note_cards(&m);
        if let Some(ch) = self.channels.get_mut(&c) {
            ch.last_message_id = ch.last_message_id.max(m.id);
        }
        let read = self.reading && self.viewed(c) && !self.timelines.get(&c).is_some_and(|t| t.gap);
        if m.author.id == self.me {
            self.read_up_to(c, m.id);
        } else if read {
            self.read_up_to(c, m.id);
            self.ack.get_or_insert((c, Instant::now()));
        } else if self.unreads.get(&c).is_none_or(|u| u.last_message_id < m.id) {
            // (the server's copy of one already counted isn't another)
            if self.latest.get(&c).is_none_or(|l| l.id < m.id) {
                *self.fresh.entry(c).or_default() += 1;
                if self.to_me(&m) {
                    self.unreads.entry(c).or_default().mention_count += 1;
                }
            }
        }
        if self.latest.get(&c).is_none_or(|l| l.id <= m.id) {
            self.latest.insert(c, m.clone());
        }
        if let Some(t) = self.timelines.get_mut(&c) {
            let nonce = Id::of(&m.nonce);
            t.msgs.retain(|o| o.id != m.id && !(o.ours.is_some() && nonce.0 != 0 && o.id == nonce));
            if !t.gap {
                t.put(m);
            }
            self.timeline |= self.viewed(c);
        }
        self.list = true;
    }

    /// Read up to here, also on another of your devices.
    fn read_up_to(&mut self, channel: Id, message: Id) {
        let last = self.channels.get(&channel).map(|c| c.last_message_id).unwrap_or_default();
        let u = self.unreads.entry(channel).or_default();
        u.last_message_id = u.last_message_id.max(message);
        if message >= last {
            u.mention_count = 0;
        }
        self.fresh.remove(&channel);
        self.list = true;
    }

    pub fn read_to(&self, channel: Id) -> Option<Id> {
        self.unreads.get(&channel).and_then(|u| u.last_message_id.some())
    }

    /// Everything in a chat is read: the message to tell the server, if it doesn't know.
    pub fn read_all(&mut self, channel: Id) -> Option<Id> {
        let c = self.channels.get(&channel)?;
        let last = c.last_message_id.some()?;
        if !(self.unread(c) || self.unreads.get(&channel).is_some_and(|u| u.mention_count > 0)) {
            return None;
        }
        self.read_up_to(channel, last);
        Some(last)
    }

    /// Whether it's to you: your name, a role of yours, or everyone.
    fn to_me(&self, m: &Message) -> bool {
        let guild = self.guild_of(m.channel_id);
        let n = self.notify.get(&guild);
        let (no_all, no_roles) = n.map_or((false, false), |n| (n.suppress_everyone, n.suppress_roles));
        let roles = self.as_member(self.me, guild).map(|m| m.roles.as_slice()).unwrap_or_default();
        m.author.id != self.me && (m.mentions.iter().any(|u| u.id == self.me) || ((m.mention_everyone || m.mention_here) && !no_all) || (!no_roles && m.mention_roles.iter().any(|r| roles.contains(r))))
    }

    fn change(&mut self, channel: Id, id: Id, f: impl Fn(&mut Message)) {
        let in_list = self.timelines.get_mut(&channel).and_then(|t| t.msgs.iter_mut().find(|m| m.id == id));
        self.timeline |= in_list.is_some() && self.viewing == Some(channel);
        let latest = self.latest.get_mut(&channel).filter(|m| m.id == id);
        self.list |= latest.is_some();
        for m in [in_list, latest, self.aside.get_mut(&id)].into_iter().flatten() {
            f(m);
        }
    }

    fn deleted(&mut self, channel: Id, ids: &[Id]) {
        if let Some(t) = self.timelines.get_mut(&channel) {
            t.msgs.retain(|m| !ids.contains(&m.id));
            for m in t.msgs.iter_mut().filter(|m| m.answers().is_some_and(|a| ids.contains(&a))) {
                m.referenced_message = None;
            }
            self.timeline |= self.viewing == Some(channel);
        }
        self.latest.retain(|_, m| !ids.contains(&m.id));
        ids.iter().for_each(|i| {
            self.aside.remove(i);
        });
        self.list = true;
    }

    fn reacted(&mut self, channel: Id, message: Id, v: &Value, on: bool) {
        let e: Emoji = v.get("emoji").and_then(|e| read(e.clone())).unwrap_or_default();
        let mine = id(v, "user_id") == self.me;
        self.change(channel, message, |m| {
            let at = m.reactions.iter().position(|r| same(&r.emoji, &e)).unwrap_or_else(|| {
                m.reactions.push(Reaction { emoji: e.clone(), ..Default::default() });
                m.reactions.len() - 1
            });
            let r = &mut m.reactions[at];
            r.count = if on { r.count + 1 } else { r.count.saturating_sub(1) };
            if mine {
                r.me = on;
            }
            m.reactions.retain(|r| r.count > 0);
        });
    }

    pub fn find(&self, channel: Id, id: Id) -> Option<&Message> {
        self.timelines.get(&channel).and_then(|t| t.msgs.iter().find(|m| m.id == id)).or_else(|| self.latest.get(&channel).filter(|m| m.id == id)).or_else(|| self.aside.get(&id))
    }

    /// Which messages to ask for as a chat is opened, if any.
    pub fn open(&mut self, channel: Id, read: bool) -> Option<Which> {
        self.viewing = Some(channel);
        self.reading = read;
        (self.timeline, self.members) = (true, true);
        let last = self.channels.get(&channel)?.last_message_id;
        if self.timelines.get(&channel).is_some_and(|t| t.gap) {
            self.timelines.remove(&channel);
        }
        let t = self.timelines.entry(channel).or_insert_with(|| Timeline { stale: true, ..Default::default() });
        // (a big server that isn't followed only says that there is more)
        if !t.stale && t.msgs.iter().rfind(|m| m.ours.is_none()).is_none_or(|m| m.id < last) {
            t.known = t.msgs.iter().rfind(|m| m.ours.is_none()).map(|m| m.id).unwrap_or_default();
            t.stale = true;
        }
        (t.stale && t.ask()).then_some(Which::Latest)
    }

    /// The open chat's latest page again, whatever it has.
    pub fn again(&mut self) -> Option<(Id, Which)> {
        if !std::mem::take(&mut self.behind) {
            return None;
        }
        let c = self.viewing?;
        self.timelines.get_mut(&c)?.ask().then_some((c, Which::Latest))
    }

    pub fn older(&mut self, channel: Id) -> Option<Which> {
        let t = self.timelines.get_mut(&channel).filter(|t| !t.start && !t.stale)?;
        let first = t.msgs.iter().find(|m| m.ours.is_none())?.id;
        t.ask().then_some(Which::Before(first))
    }

    pub fn newer(&mut self, channel: Id) -> Option<Which> {
        let t = self.timelines.get_mut(&channel).filter(|t| t.gap)?;
        let last = t.msgs.iter().rfind(|m| m.ours.is_none())?.id;
        t.ask().then_some(Which::After(last))
    }

    /// A page of messages came (`None`: it didn't).
    pub fn page(&mut self, channel: Id, which: Which, msgs: Option<Vec<Message>>) {
        let Some(mut msgs) = msgs else {
            if let Some(t) = self.timelines.get_mut(&channel) {
                t.asked = None;
            }
            return;
        };
        msgs.retain(|m| m.id.0 != 0);
        msgs.sort_by_key(|m| m.id);
        for m in &msgs {
            self.meet(m);
            self.note_cards(m);
        }
        let Some(t) = self.timelines.get_mut(&channel) else { return };
        t.asked = None;
        // (the server can leave some of a page out: only an empty one is the end for sure)
        let (few, none) = (msgs.len() < PAGE, msgs.is_empty());
        match which {
            Which::Latest => {
                // what came while it was asked for stays, and ours that didn't go yet; and what
                // is older, when the page reaches back to it
                let last = msgs.last().map(|m| m.id).unwrap_or_default().max(std::mem::take(&mut t.known));
                t.msgs.retain(|m| m.ours.is_some() || m.id > last);
                (t.start, t.stale, t.gap) = (none, false, false);
            }
            Which::Before(_) => t.start |= none,
            Which::After(_) => {
                if few {
                    t.gap = false;
                    self.events.push(Event::AtLatest { account: self.id.clone(), room: channel.to_string() });
                }
            }
            Which::Around(_) => {
                t.msgs.retain(|m| m.ours.is_some());
                (t.start, t.stale, t.gap) = (false, false, true);
            }
        }
        if let (Which::Latest, Some(m)) = (which, msgs.last()) {
            self.latest.insert(channel, m.clone());
            self.list = true;
        }
        for m in msgs {
            if !t.msgs.iter().any(|o| o.id == m.id) {
                t.put(m);
            }
        }
        self.timeline |= self.viewed(channel);
    }

    /// Messages that aren't in a chat's list: pinned, or found by a search.
    pub fn keep(&mut self, msgs: &[Message]) {
        if self.aside.len() + msgs.len() > ASIDE {
            self.aside.clear();
        }
        for m in msgs {
            self.meet(m);
            self.note_cards(m);
            self.aside.insert(m.id, m.clone());
        }
    }

    /// The last message of a chat that nobody opened yet.
    pub fn last_said(&mut self, m: Message) {
        self.meet(&m);
        self.latest.entry(m.channel_id).or_insert(m);
        self.list = true;
    }

    /// Chats with people whose last message isn't known, the latest first.
    pub fn without_last(&self, most: usize) -> Vec<Id> {
        let mut v: Vec<&Channel> = self.channels.values().filter(|c| c.direct() && c.last_message_id.0 != 0 && !self.latest.contains_key(&c.id)).collect();
        v.sort_by_key(|c| std::cmp::Reverse(c.last_message_id));
        v.into_iter().take(most).map(|c| c.id).collect()
    }

    /// One of ours on its way: its id until the server gives it one.
    pub fn sending(&mut self, channel: Id, content: String, reply: Option<Id>, path: String) -> Id {
        self.sent += 1;
        let id = Id(Id::at(time::now_ms()).0 | (self.sent & 0x3f_ffff));
        let size = std::fs::metadata(&path).map_or(0, |m| m.len());
        let name = std::path::Path::new(&path).file_name().map(|n| n.to_string_lossy().into_owned());
        let attachments = name.map(|filename| File { content_type: media::mime_of_name(&filename).into(), filename, size, ..Default::default() }).into_iter().collect();
        let author = self.users.get(&self.me).cloned().unwrap_or_default();
        let referenced_message = reply.and_then(|r| self.find(channel, r)).cloned().map(|m| Box::new(Message { referenced_message: None, ..m }));
        let m = Message { id, channel_id: channel, author, content, attachments, referenced_message, message_reference: reply.map(|message_id| Reference { message_id, kind: 0 }), ours: Some(Ours { path, ..Default::default() }), ..Default::default() };
        self.timelines.entry(channel).or_insert_with(|| Timeline { stale: true, ..Default::default() }).msgs.push(m);
        self.timeline |= self.viewed(channel);
        id
    }

    pub fn not_sent(&mut self, channel: Id, id: Id, why: &str) {
        self.change(channel, id, |m| {
            if let Some(o) = &mut m.ours {
                o.failed = Some(why.into());
            }
        });
    }

    /// How far its file has gone up is told there.
    pub fn going_up(&mut self, channel: Id, id: Id) -> upload::Progress {
        let up = upload::Progress::default();
        self.change(channel, id, |m| m.ours.iter_mut().for_each(|o| o.up = up.clone()));
        up
    }

    pub fn recorded(&mut self, channel: Id, id: Id, sound: std::sync::Arc<(Vec<u8>, u64, Vec<f32>)>) {
        self.change(channel, id, |m| m.ours.iter_mut().for_each(|o| o.recorded = Some(sound.clone())));
    }

    /// Takes back one that didn't go.
    pub fn take_failed(&mut self, channel: Id, id: Id) -> Option<Message> {
        let t = self.timelines.get_mut(&channel)?;
        let i = t.msgs.iter().position(|m| m.id == id && m.ours.as_ref().is_some_and(|o| o.failed.is_some()))?;
        self.timeline = true;
        Some(t.msgs.remove(i))
    }

    // -------------------------------------------------------------- names

    pub fn get_guild(&self, id: Id) -> Option<&Guild> {
        self.guilds.iter().find(|g| g.id == id)
    }

    pub fn get_channel(&self, id: Id) -> Option<&Channel> {
        self.channels.get(&id)
    }

    fn guild_of(&self, channel: Id) -> Id {
        self.channels.get(&channel).map(|c| c.guild_id).unwrap_or_default()
    }

    /// The server of the open chat, and how many are in it.
    pub fn around(&self) -> Option<(Id, Id, u64)> {
        let c = self.channels.get(&self.viewing?)?;
        self.get_guild(c.guild_id).map(|g| (g.id, c.id, g.members))
    }

    fn picture(&self, tag: &str, of: Id, hash: &str) -> String {
        if hash.is_empty() || self.media.is_empty() { String::new() } else { format!("{}/{tag}/{of}/{hash}.webp?size=128", self.media) }
    }

    fn emoji_picture(&self, e: &Emoji) -> String {
        if self.media.is_empty() { String::new() } else { format!("{}/emojis/{}.webp?size=96{}", self.media, e.id, if e.animated { "&animated=true" } else { "" }) }
    }

    fn as_member(&self, user: Id, guild: Id) -> Option<&Member> {
        self.everyone.get(&guild).and_then(|e| e.get(&user))
    }

    pub fn name(&self, user: Id, guild: Id) -> String {
        let nick = self.as_member(user, guild).map(|m| m.nick.clone()).filter(|n| !n.is_empty());
        nick.or_else(|| self.users.get(&user).map(|u| u.name().to_string())).filter(|n| !n.is_empty()).unwrap_or_else(|| "Someone".into())
    }

    fn face(&self, user: Id, guild: Id) -> String {
        match self.as_member(user, guild).map(|m| m.avatar.as_str()).filter(|a| !a.is_empty() && !self.media.is_empty()) {
            Some(own) => format!("{}/guilds/{guild}/users/{user}/avatars/{own}.webp?size=128", self.media),
            None => self.picture("avatars", user, self.users.get(&user).map_or("", |u| &u.avatar)),
        }
    }

    /// Someone by "name#1234", or by a name only one has.
    pub fn who(&self, target: &str) -> Option<Id> {
        let t = target.trim().trim_start_matches('@').to_lowercase();
        let mut found = self.users.values().filter(|u| u.id != self.me && (u.handle().to_lowercase() == t || u.username.to_lowercase() == t));
        match (found.next(), found.next()) {
            (Some(u), None) => Some(u.id),
            _ => None,
        }
    }

    // -------------------------------------------------------------- what may be done

    /// What someone may do in a server, or in a channel of it.
    fn may(&self, guild: &Guild, channel: Option<&Channel>, who: Id, member: &Member) -> u64 {
        if guild.owner_id == who {
            return u64::MAX;
        }
        // (everyone has the role with the server's own id)
        let mut p = guild.roles.iter().filter(|r| r.id == guild.id || member.roles.contains(&r.id)).fold(0, |p, r| p | r.permissions.0);
        if p & ADMIN != 0 {
            return u64::MAX;
        }
        if let Some(c) = channel {
            let rules = || c.permission_overwrites.iter();
            let mut apply = |allow: u64, deny: u64| p = (p & !deny) | allow;
            rules().filter(|o| o.kind == 0 && o.id == guild.id).for_each(|o| apply(o.allow.0, o.deny.0));
            let (a, d) = rules().filter(|o| o.kind == 0 && member.roles.contains(&o.id)).fold((0, 0), |(a, d), o| (a | o.allow.0, d | o.deny.0));
            apply(a, d);
            rules().filter(|o| o.kind == 1 && o.id == who).for_each(|o| apply(o.allow.0, o.deny.0));
        }
        if channel.is_some() && p & VIEW == 0 { 0 } else { p }
    }

    fn i_may(&self, channel: &Channel) -> u64 {
        let Some((g, me)) = self.get_guild(channel.guild_id).zip(self.as_member(self.me, channel.guild_id)) else { return 0 };
        self.may(g, Some(channel), self.me, me)
    }

    fn rank(guild: &Guild, who: Id, m: Option<&Member>) -> i64 {
        if guild.owner_id == who {
            return i64::MAX;
        }
        let of = m.map(|m| m.roles.as_slice()).unwrap_or_default();
        guild.roles.iter().filter(|r| of.contains(&r.id)).map(|r| r.position).max().unwrap_or(0)
    }

    // -------------------------------------------------------------- shown

    fn unread(&self, c: &Channel) -> bool {
        if c.last_message_id.0 == 0 || c.kind == NOTES {
            return false;
        }
        match self.unreads.get(&c.id).and_then(|u| u.last_message_id.some()) {
            Some(last) => last < c.last_message_id,
            // never opened: what was said before you came isn't news
            None => c.direct() || self.as_member(self.me, c.guild_id).is_some_and(|m| c.last_message_id.made() > when(&m.joined_at)),
        }
    }

    /// What's new in a chat (`AccountCommand::News`), if its latest messages are here.
    pub fn news(&self, channel: Id, most: u32) -> Option<Vec<MessageInfo>> {
        let last = self.channels.get(&channel)?.last_message_id;
        let t = self.timelines.get(&channel).filter(|t| !t.stale && !t.gap)?;
        t.msgs.iter().any(|m| m.id == last).then(|| self.news_of(channel, &t.msgs, most))
    }

    /// Those of a chat's messages (the oldest first) that are new.
    pub fn news_of(&self, channel: Id, msgs: &[Message], most: u32) -> Vec<MessageInfo> {
        let read = self.unreads.get(&channel).map(|u| u.last_message_id).unwrap_or_default();
        let shown: Vec<MessageInfo> = msgs.iter().map(|m| self.show(m)).collect();
        zeux_plugin::news(&shown, most as usize, |m| Id::of(&m.id) <= read)
    }

    /// (muted, 0 every message, 1 mentions, 2 none)
    fn level(&self, c: &Channel) -> (bool, u32) {
        let n = self.notify.get(&c.guild_id);
        let over = |of: Id| n.and_then(|n| n.channel_overrides.get(&of.to_string()));
        let mutes = |v: Option<&Value>| v.is_some_and(|v| muted(v.get("muted").and_then(Value::as_bool) == Some(true), v.get("mute_config")));
        let level = |v: Option<&Value>| v.and_then(|v| v.get("message_notifications")).and_then(Value::as_u64).map(|l| l as u32).filter(|l| *l < 3);
        let (own, above) = (over(c.id), c.parent_id.some().and_then(over));
        let whole = n.map(|n| n.message_notifications.0).filter(|l| *l < 3);
        let usual = if c.direct() { 0 } else { self.get_guild(c.guild_id).map_or(0, |g| g.default_message_notifications) };
        (mutes(own) || mutes(above) || n.is_some_and(|n| muted(n.muted, n.mute_config.as_ref())), level(own).or(level(above)).or(whole).unwrap_or(usual))
    }

    /// (muted, only for mentions)
    fn notifies(&self, c: &Channel) -> (bool, bool) {
        let (muted, level) = self.level(c);
        (muted || level == 2, level == 1)
    }

    /// Changes how chats notify: for each server (none: the chats with people) what to tell it.
    pub fn notify(&self, rooms: &[Id], change: Change) -> Vec<(Id, Value)> {
        let mut guilds: Vec<Id> = rooms.iter().filter_map(|r| self.channels.get(r)).map(|c| c.guild_id).collect();
        guilds.sort();
        guilds.dedup();
        guilds.into_iter().map(|g| (g, self.notify_in(g, rooms, change))).collect()
    }

    fn notify_in(&self, guild: Id, rooms: &[Id], change: Change) -> Value {
        let now = self.notify.get(&guild).cloned().unwrap_or_default();
        let mut all: Map<String, Value> = now.channel_overrides.clone();
        let mut body = json!({});
        let mut set = |c: Id, muted: bool, level: Option<u32>| {
            let o = all.entry(c.to_string()).or_insert_with(|| json!({}));
            let had = o.get("message_notifications").and_then(Value::as_u64).unwrap_or(3);
            if !o.get("collapsed").is_some_and(Value::is_boolean) {
                o["collapsed"] = json!(false);
            }
            o["message_notifications"] = json!(level.map_or(had, u64::from));
            o["muted"] = json!(muted);
            o["mute_config"] = Value::Null;
        };
        // one chat is heard again in a server that's muted whole: the others each keep quiet
        let whole = muted(now.muted, now.mute_config.as_ref()) && change != Change::Mute;
        if whole {
            (body["muted"], body["mute_config"]) = (json!(false), Value::Null);
            self.channels.values().filter(|c| c.guild_id == guild && c.talks() && !rooms.contains(&c.id)).for_each(|c| set(c.id, true, None));
        }
        for c in rooms.iter().filter_map(|r| self.channels.get(r)).filter(|c| c.guild_id == guild) {
            let level = match change {
                Change::Mute => None,
                // (one that notified of nothing at all is heard again too)
                Change::Unmute => (self.level(c).1 == 2).then_some(0),
                Change::All => Some(0),
                Change::Mentions => Some(1),
            };
            set(c.id, change == Change::Mute, level);
        }
        body["channel_overrides"] = Value::Object(all);
        body
    }

    fn preview(&self, c: &Channel) -> (String, String) {
        let Some(m) = self.latest.get(&c.id) else { return Default::default() };
        let i = self.show(m);
        let what = i.said();
        let who = i.kind != MsgKind::System && (c.kind != DM || i.own);
        (if who { format!("{}: {what}", if i.own { "You" } else { &i.sender }) } else { what }, i.id)
    }

    fn room(&self, c: &Channel) -> ChannelInfo {
        let (muted, mentions_only) = self.notifies(c);
        let (preview, last_event) = self.preview(c);
        let topic = match c.kind {
            VOICE if c.topic.is_empty() => "The chat of a voice channel. Zeux can't join Fluxer's calls yet".into(),
            _ => c.topic.clone(),
        };
        ChannelInfo {
            id: c.id.to_string(),
            name: c.name.clone(),
            topic,
            unread: self.unread(c),
            mentions: self.unreads.get(&c.id).map_or(0, |u| u.mention_count),
            preview,
            last_event,
            ts_ms: c.last_message_id.made(),
            muted,
            mentions_only,
            ..Default::default()
        }
    }

    /// A server's channels as it orders them: those in no category, then each category's.
    fn in_order(&self, guild: Id) -> Vec<&Channel> {
        let mut of: Vec<&Channel> = self.channels.values().filter(|c| c.guild_id == guild).collect();
        // (voice channels come after the text ones beside them)
        of.sort_by_key(|c| (c.kind == VOICE, c.position, c.id));
        let shown = |parent: Id| of.iter().filter(move |c| c.talks() && c.parent_id == parent).copied();
        let mut heads: Vec<&Channel> = of.iter().filter(|c| c.kind == CATEGORY).copied().collect();
        heads.sort_by_key(|c| (c.position, c.id));
        let loose = of.iter().filter(|c| c.talks() && !heads.iter().any(|h| h.id == c.parent_id)).copied();
        let mut out: Vec<&Channel> = loose.collect();
        for h in &heads {
            let mut inside = shown(h.id).peekable();
            if inside.peek().is_some() {
                out.push(h);
                out.extend(inside);
            }
        }
        out
    }

    fn server_info(&self, g: &Guild) -> ServerInfo {
        let head = |c: &Channel| ChannelInfo { id: c.id.to_string(), name: c.name.clone(), kind: ChannelKind::Category, ..Default::default() };
        let channels: Vec<ChannelInfo> = self.in_order(g.id).into_iter().map(|c| if c.kind == CATEGORY { head(c) } else { self.room(c) }).collect();
        let default_channel = channels.iter().position(|c| c.kind != ChannelKind::Category).unwrap_or(0);
        let n = g.members;
        let meta = if n > 0 { format!("{n} {}", if n == 1 { "member" } else { "members" }) } else { "Server".into() };
        ServerInfo { id: g.id.to_string(), name: g.name.clone(), avatar: self.picture("icons", g.id, &g.icon), meta, channels, default_channel, ..Default::default() }
    }

    fn dm(&self, c: &Channel) -> DmInfo {
        let r = self.room(c);
        let other = c.recipients.first().map(|u| u.id).filter(|_| c.kind == DM);
        let seen = other.and_then(|o| self.seen.get(&o));
        let others = || c.recipients.iter().map(|u| self.name(u.id, Id(0))).collect::<Vec<_>>().join(", ");
        let name = match c.kind {
            NOTES => "Personal notes".into(),
            DM => other.map(|o| self.name(o, Id(0))).unwrap_or_else(|| "Someone".into()),
            _ if c.name.is_empty() => Some(others()).filter(|n| !n.is_empty()).unwrap_or_else(|| "Group".into()),
            _ => c.name.clone(),
        };
        let own = if c.icon.is_empty() || self.media.is_empty() { String::new() } else { self.picture("icons", c.id, &c.icon) };
        DmInfo {
            room: c.id.to_string(),
            name,
            avatar: other.map(|o| self.face(o, Id(0))).unwrap_or(own),
            user: other.map(|o| o.to_string()).unwrap_or_default(),
            preview: r.preview,
            last_event: r.last_event,
            ts_ms: r.ts_ms,
            unread: if r.unread { self.fresh.get(&c.id).copied().unwrap_or(1).max(1) } else { 0 },
            mentions: r.mentions,
            muted: r.muted,
            mentions_only: r.mentions_only,
            presence: seen.map(|s| s.state.clone()).unwrap_or_default(),
            status: seen.map(|s| s.text.clone()).unwrap_or_default(),
            ..Default::default()
        }
    }

    pub fn lists(&self) -> Event {
        let mut dms: Vec<DmInfo> = self.channels.values().filter(|c| c.direct()).map(|c| self.dm(c)).collect();
        dms.sort_by_key(|d| std::cmp::Reverse(d.ts_ms));
        Event::Servers { account: self.id.clone(), servers: self.guilds.iter().map(|g| self.server_info(g)).collect(), dms }
    }

    /// Friends you have no chat with, and those who ask to be one.
    pub fn friends(&self) -> [Event; 2] {
        let chats: HashSet<Id> = self.channels.values().filter(|c| c.kind == DM).flat_map(|c| &c.recipients).map(|u| u.id).collect();
        let mut of: Vec<(&User, u32)> = self.relations.iter().filter_map(|(id, r)| self.users.get(id).map(|u| (u, *r))).collect();
        of.sort_by_key(|(u, _)| (u.name().to_lowercase(), u.id));
        let friends = of.iter().filter(|(u, r)| *r == FRIEND_OF && !chats.contains(&u.id)).map(|(u, _)| {
            let seen = self.seen.get(&u.id).cloned().unwrap_or_default();
            FriendInfo { name: u.name().into(), avatar: self.face(u.id, Id(0)), user: u.id.to_string(), presence: seen.state, status: seen.text }
        });
        let asking = of.iter().filter(|(_, r)| *r == ASKS).map(|(u, _)| InviteInfo { room: format!("{FRIEND}{}", u.id), name: u.name().into(), inviter: u.handle(), inviter_name: u.name().into(), is_direct: true });
        [Event::Friends { account: self.id.clone(), friends: friends.collect() }, Event::Invites { account: self.id.clone(), invites: asking.collect() }]
    }

    pub fn shown(&self) -> Option<Event> {
        let room = self.viewing?;
        let t = self.timelines.get(&room)?;
        if t.stale && t.msgs.is_empty() {
            return None;
        }
        Some(Event::Timeline { account: self.id.clone(), room: room.to_string(), messages: t.msgs.iter().map(|m| self.show(m)).collect(), at_start: t.start })
    }

    /// The open chat's people.
    pub fn crowd(&self) -> Option<Event> {
        let c = self.channels.get(&self.viewing?)?;
        let info = |id: Id, guild: Id| {
            let seen = self.seen.get(&id).cloned().unwrap_or_default();
            MemberInfo { id: id.to_string(), name: self.name(id, guild), avatar: self.face(id, guild), presence: seen.state, status: seen.text, ..Default::default() }
        };
        let (mut members, mut groups) = (Vec::new(), Vec::new());
        if let Some(g) = self.get_guild(c.guild_id) {
            let mine = self.i_may(c);
            let my_rank = Self::rank(g, self.me, self.as_member(self.me, g.id));
            let known = self.everyone.get(&g.id);
            // the server's own list; without one, whoever is known and can see it
            let listed: Vec<Id> = self.rosters.get(&c.id).into_iter().flat_map(|r| r.values().flatten().copied()).collect();
            let who: Vec<Id> = if listed.is_empty() { known.into_iter().flatten().filter(|(id, m)| self.may(g, Some(c), **id, m) & VIEW != 0).map(|(id, _)| *id).collect() } else { listed };
            for id in who.into_iter().filter(|id| self.users.contains_key(id)) {
                let below = id != self.me && my_rank > Self::rank(g, id, known.and_then(|k| k.get(&id)));
                members.push(MemberInfo { admin: g.owner_id == id, may_remove: below && mine & KICK != 0, may_ban: below && mine & BAN != 0, ..info(id, g.id) });
            }
            let everyone = mine & MENTION_EVERYONE != 0;
            if everyone {
                groups.push(GroupMention { name: "everyone".into(), about: "Notifies everyone who can see the channel".into() });
                groups.push(GroupMention { name: "here".into(), about: "Notifies everyone online who can see it".into() });
            }
            let mut roles: Vec<&Role> = g.roles.iter().filter(|r| r.id != g.id && (everyone || r.mentionable)).collect();
            roles.sort_by_key(|r| std::cmp::Reverse(r.position));
            groups.extend(roles.into_iter().map(|r| GroupMention { name: r.name.clone(), about: "Notifies everyone with this role".into() }));
        } else {
            let mine = c.kind == GROUP && c.owner_id == self.me;
            members.extend(c.recipients.iter().map(|r| MemberInfo { admin: c.owner_id == r.id, may_remove: mine, ..info(r.id, Id(0)) }));
            let me = MemberInfo { admin: mine, ..info(self.me, Id(0)) };
            members.push(MemberInfo { presence: if me.presence.is_empty() { "online".into() } else { me.presence.clone() }, ..me });
        }
        members.sort_by_cached_key(|m| (matches!(m.presence.as_str(), "offline" | ""), m.name.to_lowercase()));
        members.dedup_by(|a, b| a.id == b.id);
        members.truncate(PEOPLE);
        Some(Event::Members { account: self.id.clone(), room: c.id.to_string(), members, groups, many: Default::default() })
    }

    fn stopped_typing(&mut self, channel: Id, user: Id) {
        let n = self.typing.len();
        self.typing.retain(|t| (t.0, t.1) != (channel, user));
        if n != self.typing.len() {
            self.show_typing(channel);
        }
    }

    fn show_typing(&mut self, channel: Id) {
        if self.viewed(channel) {
            let guild = self.guild_of(channel);
            let names = self.typing.iter().filter(|t| t.0 == channel).map(|t| self.name(t.1, guild)).collect();
            self.events.push(Event::Typing { account: self.id.clone(), room: channel.to_string(), names });
        }
    }

    pub fn tick(&mut self) {
        let late: Vec<(Id, Id)> = self.typing.iter().filter(|t| t.2.elapsed() > TYPES).map(|t| (t.0, t.1)).collect();
        late.into_iter().for_each(|(c, u)| self.stopped_typing(c, u));
        let open = self.viewing.and_then(|v| self.timelines.get(&v));
        self.timeline |= open.is_some_and(|t| t.msgs.iter().filter_map(|m| m.ours.as_ref()).any(|o| o.failed.is_none() && o.up.done() > 0.0));
    }

    // -------------------------------------------------------------- a message

    pub fn show(&self, m: &Message) -> MessageInfo {
        let guild = self.guild_of(m.channel_id);
        let hook = m.webhook_id.0 != 0;
        let mut i = MessageInfo {
            id: m.id.to_string(),
            sender_id: m.author.id.to_string(),
            sender: if hook { m.author.name().into() } else { self.name(m.author.id, guild) },
            sender_avatar: if hook { self.picture("avatars", m.author.id, &m.author.avatar) } else { self.face(m.author.id, guild) },
            ts_ms: m.id.made(),
            own: m.author.id == self.me && !hook,
            edited: !m.edited_timestamp.is_empty(),
            pinned: m.pinned,
            mentions_me: self.to_me(m),
            ..Default::default()
        };
        if m.told() {
            i.kind = MsgKind::System;
            i.join_leave = m.kind == 7 || (m.kind == 2 && m.mentions.first().is_none_or(|u| u.id == m.author.id));
            i.text = self.told(m, guild);
            return i;
        }
        i.text = self.render(&m.content, guild);
        i.mentions = self.named(&m.content, guild);
        i.emoji_pics = self.only_emoji(&m.content);
        if m.content.is_empty() && !m.stickers.is_empty() && !self.media.is_empty() {
            i.text = m.stickers.iter().map(|s| format!(":{}:", s.name)).collect::<Vec<_>>().join(" ");
            i.emoji_pics = m.stickers.iter().map(|s| format!("{}/stickers/{}.webp?size=160{}", self.media, s.id, if s.animated { "&animated=true" } else { "" })).collect();
        }
        let mut files: Vec<File> = m.attachments.clone();
        let mut add = |part: String| {
            if !part.is_empty() {
                i.text += if i.text.is_empty() { "" } else { "\n" };
                i.text += &part;
            }
        };
        for s in &m.message_snapshots {
            let quoted: String = self.render(text(s, "content"), guild).lines().map(|l| format!("> {l}")).collect::<Vec<_>>().join("\n");
            add(format!("*Forwarded*{}{quoted}", if quoted.is_empty() { "" } else { "\n" }));
            files.extend(list::<File>(s.get("attachments")));
        }
        // what bots and web hooks say in boxes
        for e in m.embeds.iter().filter(|e| text(e, "type") == "rich") {
            let title = match (text(e, "title"), text(e, "url")) {
                ("", _) => String::new(),
                (t, "") => format!("**{t}**"),
                (t, u) => format!("**[{t}]({u})**"),
            };
            add(title);
            add(self.render(text(e, "description"), guild));
            for f in e.get("fields").and_then(Value::as_array).into_iter().flatten() {
                add(format!("**{}**\n{}", text(f, "name"), self.render(text(f, "value"), guild)));
            }
        }
        if let Some(p) = &m.poll {
            add(format!("**Poll: {}**", p.pointer("/question/text").and_then(Value::as_str).unwrap_or("")));
            for a in p.get("answers").and_then(Value::as_array).into_iter().flatten() {
                let count = p.pointer("/results/answer_counts").and_then(Value::as_array).into_iter().flatten().find(|c| c.get("id") == a.get("answer_id")).and_then(|c| c.get("count")).and_then(Value::as_u64);
                add(format!("- {}{}", a.pointer("/poll_media/text").and_then(Value::as_str).unwrap_or(""), count.map(|n| format!(" ({n})")).unwrap_or_default()));
            }
        }
        // (one file has a place in a message here: the others are links)
        for f in files.iter().skip(1) {
            add(format!("[{}]({})", f.filename.replace(['[', ']', '\n'], "_"), f.url));
        }
        if let Some(f) = files.first() {
            i.file_name = f.filename.clone();
            i.file_size = if f.size > 0 { media::size_text(f.size) } else { String::new() };
            let kind = match f.content_type.split('/').next().unwrap_or("") {
                "image" if media::can_decode(&f.content_type) => MediaKind::Image,
                "video" => MediaKind::Video,
                "audio" => MediaKind::Audio,
                _ => MediaKind::File,
            };
            let voice = m.flags & VOICE_MESSAGE != 0 && kind == MediaKind::Audio;
            i.media = Some(MediaInfo {
                kind,
                mime: f.content_type.clone(),
                width: f.width,
                height: f.height,
                duration_ms: (f.duration * 1000.0) as u64,
                has_picture: matches!(kind, MediaKind::Image | MediaKind::Video) && m.ours.is_none() && !f.url.is_empty(),
                voice,
                waveform: if voice { wave(&f.waveform) } else { Vec::new() },
                ..Default::default()
            });
        }
        i.link = preview_link(&i.text).unwrap_or_default();
        i.reactions = m.reactions.iter().map(|r| self.reaction(r)).collect();
        if let Some(r) = m.answers() {
            (i.reply_author, i.reply_text) = match self.find(m.channel_id, r).or(m.referenced_message.as_deref()) {
                Some(q) => {
                    i.reply_id = r.to_string();
                    // (not what that one answers in turn)
                    let q = self.show(&Message { message_reference: None, referenced_message: None, ..q.clone() });
                    (q.sender.clone(), q.said().chars().take(200).collect())
                }
                None => ("Unknown".into(), "Original message was deleted".into()),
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

    /// A message's file, as its place in the message has it.
    pub fn file(&self, channel: Id, message: Id) -> Option<File> {
        let m = self.find(channel, message)?;
        let forwarded = || m.message_snapshots.iter().find_map(|s| list::<File>(s.get("attachments")).into_iter().next());
        m.attachments.first().cloned().or_else(forwarded).filter(|f| !f.url.is_empty())
    }

    fn reaction(&self, r: &Reaction) -> ReactionInfo {
        let custom = r.emoji.id.0 != 0;
        ReactionInfo {
            key: if custom { format!(":{}:", r.emoji.name) } else { r.emoji.name.clone() },
            count: r.count,
            mine: r.me,
            // (only how many is told, not who)
            senders: Vec::new(),
            image: if custom { self.emoji_picture(&r.emoji) } else { String::new() },
        }
    }

    /// A reaction as the server knows it, from what it's shown as: one on the message, or a
    /// custom emoji of the server it's in. And whether you've reacted with it.
    pub fn reacting(&self, channel: Id, event: Id, key: &str) -> Option<(String, bool)> {
        let wire = |e: &Emoji| if e.id.0 == 0 { e.name.clone() } else { format!("{}:{}", e.name, e.id) };
        let m = self.find(channel, event);
        if let Some(r) = m.into_iter().flat_map(|m| &m.reactions).find(|r| self.reaction(r).key == key) {
            return Some((wire(&r.emoji), r.me));
        }
        if !(key.len() > 2 && key.starts_with(':') && key.ends_with(':')) {
            return Some((key.into(), false));
        }
        self.custom(key.trim_matches(':'), channel).map(|e| (wire(e), false))
    }

    /// A custom emoji by name, this server's own first.
    fn custom(&self, name: &str, channel: Id) -> Option<&Emoji> {
        let guild = self.guild_of(channel);
        self.emoji.values().filter(|e| e.name == name).min_by_key(|e| (e.guild != guild, e.id))
    }

    fn told(&self, m: &Message, guild: Id) -> String {
        let by = self.name(m.author.id, guild);
        let who = m.mentions.first().map(|u| self.name(u.id, guild)).unwrap_or_else(|| "someone".into());
        let own = m.mentions.first().is_none_or(|u| u.id == m.author.id);
        match m.kind {
            1 => format!("{by} added {who}."),
            2 if own => format!("{by} left."),
            2 => format!("{by} removed {who}."),
            3 => format!("{by} started a call. Zeux can't join Fluxer's calls yet."),
            4 => format!("{by} renamed the group to {}.", m.content),
            5 => format!("{by} changed the group's picture."),
            6 => format!("{by} pinned a message."),
            7 => format!("{by} joined."),
            12 => format!("{by} follows {} here.", if m.content.is_empty() { "another channel" } else { &m.content }),
            18 => format!("{by} started a thread: {}. Zeux doesn't show Fluxer's threads yet.", m.content),
            27..=31 => format!("The stage: {}", m.content),
            46 => "A poll ended.".into(),
            _ => "Something Zeux doesn't show yet: open it in Fluxer.".into(),
        }
    }

    /// One of the marks Fluxer has in its texts, as it's read ("<@15…>" as "@Ana").
    fn mark(&self, mark: &str, guild: Id) -> Option<String> {
        let inside = mark.strip_prefix('<')?.strip_suffix('>')?;
        if let Some(t) = inside.strip_prefix("t:") {
            return t.split(':').next()?.parse::<u64>().ok().map(|s| time::short(s.saturating_mul(1000)));
        }
        if let Some(e) = emoji_mark(inside) {
            return Some(format!(":{}:", e.name));
        }
        let at = |p: &str| inside.strip_prefix(p).and_then(|i| Id::of(i).some());
        if let Some(r) = at("@&") {
            return Some(format!("@{}", self.get_guild(guild).and_then(|g| g.roles.iter().find(|x| x.id == r)).map_or("someone", |r| &r.name)));
        }
        if let Some(u) = at("@!").or_else(|| at("@")) {
            return Some(format!("@{}", self.name(u, guild)));
        }
        at("#").map(|c| format!("#{}", self.channels.get(&c).map_or("hidden-channel", |c| &c.name)))
    }

    /// The marks in a text: where each starts and ends, and how it reads.
    fn marks(&self, t: &str, guild: Id) -> Vec<(usize, usize, String)> {
        let mut out = Vec::new();
        let mut at = 0;
        while let Some(i) = t[at..].find('<').map(|i| i + at) {
            let end = t[i + 1..].find('>').map(|e| i + 1 + e + 1).filter(|e| e - i <= 80);
            match end.and_then(|e| self.mark(&t[i..e], guild).map(|s| (e, s))) {
                Some((e, s)) => {
                    out.push((i, e, s));
                    at = e;
                }
                None => at = i + 1,
            }
        }
        out
    }

    fn render(&self, t: &str, guild: Id) -> String {
        let mut out = String::with_capacity(t.len());
        let mut at = 0;
        for (i, e, s) in self.marks(t, guild) {
            out += &t[at..i];
            out += &s;
            at = e;
        }
        out + &t[at..]
    }

    /// The people a text names, as [`Self::render`] writes them.
    fn named(&self, t: &str, guild: Id) -> Vec<Mention> {
        let of = |(i, e, s): (usize, usize, String)| {
            let id = t[i..e].strip_prefix("<@")?.strip_suffix('>')?.trim_start_matches('!');
            (!id.starts_with('&')).then_some(())?;
            Some(Mention { id: id.into(), name: s.strip_prefix('@')?.into() })
        };
        self.marks(t, guild).into_iter().filter_map(of).collect()
    }

    /// A text of nothing but custom emoji: their pictures.
    fn only_emoji(&self, t: &str) -> Vec<String> {
        let mut out = Vec::new();
        for w in t.replace("><", "> <").split_whitespace() {
            match w.strip_prefix('<').and_then(|w| w.strip_suffix('>')).and_then(emoji_mark) {
                Some(e) => out.push(self.emoji_picture(&e)),
                None => return Vec::new(),
            }
        }
        if out.len() > 30 || self.media.is_empty() { Vec::new() } else { out }
    }

    /// What you typed as Fluxer has it: `@name`, `#channel`, `@role` and `:emoji:` become its
    /// marks. A name two people have stays as typed, and so does code. `before`: the text of the
    /// message that is being changed, whose own marks are put back where they still read so.
    pub fn encode(&self, channel: Id, typed: &str, before: &str) -> String {
        let c = self.channels.get(&channel);
        let guild = self.guild_of(channel);
        let mut pairs: Vec<(String, String)> = Vec::new();
        for (i, e, s) in self.marks(before, guild) {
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
            let mut people: HashSet<Id> = c.map(|c| c.recipients.iter().map(|u| u.id).collect()).unwrap_or_default();
            people.extend(self.everyone.get(&guild).into_iter().flat_map(|e| e.keys()));
            for id in people {
                let u = self.users.get(&id);
                let names: HashSet<String> = [Some(self.name(id, guild)), u.map(|u| u.username.clone()), u.map(|u| u.name().into()), u.map(User::handle)].into_iter().flatten().filter(|n| !n.is_empty()).collect();
                names.into_iter().for_each(|n| add(format!("@{n}"), format!("<@{id}>")));
            }
            let everyone = c.is_some_and(|c| self.i_may(c) & MENTION_EVERYONE != 0);
            let roles = self.get_guild(guild).into_iter().flat_map(|g| &g.roles).filter(|r| r.id != guild && (everyone || r.mentionable));
            roles.for_each(|r| add(format!("@{}", r.name), format!("<@&{}>", r.id)));
        }
        if typed.contains('#') {
            self.channels.values().filter(|x| guild.0 != 0 && x.guild_id == guild && x.talks()).for_each(|x| add(format!("#{}", x.name), format!("<#{}>", x.id)));
        }
        pairs.retain(|p| !p.1.is_empty() && p.0.len() > 1 && !matches!(p.0.as_str(), "@everyone" | "@here"));
        pairs.sort_by_key(|p| std::cmp::Reverse(p.0.len()));
        let parts = typed.split('`').enumerate().map(|(i, part)| if i % 2 == 1 { part.to_string() } else { self.encode_part(part, &pairs, channel) });
        parts.collect::<Vec<_>>().join("`")
    }

    fn encode_part(&self, t: &str, pairs: &[(String, String)], channel: Id) -> String {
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
                let name = rest[1..].split_once(':').map(|x| x.0).filter(|n| !n.is_empty() && n.chars().all(|c| word(c) || c == '-'));
                took = name.and_then(|n| self.custom(n, channel).map(|e| (n.len() + 2, format!("<{}:{}:{}>", if e.animated { "a" } else { "" }, e.name, e.id))));
            }
            let (n, s) = took.unwrap_or_else(|| (c.len_utf8(), c.into()));
            out += &s;
            at += n;
        }
        out
    }

    // -------------------------------------------------------------- link cards

    fn note_cards(&mut self, m: &Message) {
        // (the cards of the links Fluxer wrote another way: by the address each card has)
        let mut found: Vec<(String, Card)> = Vec::new();
        let mut cards: Vec<Card> = Vec::new();
        let mut at: Vec<String> = Vec::new();
        for e in m.embeds.iter().filter(|e| !matches!(text(e, "type"), "rich" | "poll_result")) {
            let of = |k: &str| text(e, k).to_string();
            // (through the server: the site itself doesn't see us)
            let image = ["/thumbnail/proxy_url", "/image/proxy_url"].iter().find_map(|p| e.pointer(p).and_then(Value::as_str)).unwrap_or("");
            let image = if image.is_empty() { String::new() } else { with(image, "width=480&format=webp") };
            if image.is_empty() && of("title").is_empty() && of("description").is_empty() {
                continue;
            }
            let site = e.pointer("/provider/name").and_then(Value::as_str).unwrap_or("");
            let card = || Card { preview: LinkPreview { site: site.into(), title: of("title"), description: of("description"), image: None, ..Default::default() }, image: image.clone() };
            if !of("url").is_empty() {
                found.push((of("url"), card()));
            }
            at.push(of("url"));
            cards.push(card());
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

/// How chats are to notify from now on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Change {
    Mute,
    Unmute,
    All,
    Mentions,
}

/// Before the id of someone who asks to be your friend, as an invitation's room.
pub const FRIEND: &str = "friend:";

fn same(a: &Emoji, b: &Emoji) -> bool {
    a.id == b.id && (a.id.0 != 0 || a.name == b.name)
}

/// ":cat:15…" or "a:cat:15…".
fn emoji_mark(inside: &str) -> Option<Emoji> {
    let mut p = inside.split(':');
    let (kind, name, id) = (p.next()?, p.next()?, Id::of(p.next()?).some()?);
    (matches!(kind, "" | "a") && !name.is_empty() && p.next().is_none()).then(|| Emoji { id, name: name.into(), animated: kind == "a", ..Default::default() })
}

/// How loud a voice message is over its length, each 0 to 1.
fn wave(packed: &str) -> Vec<f32> {
    base64::engine::general_purpose::STANDARD.decode(packed).unwrap_or_default().into_iter().map(|b| b as f32 / 255.0).collect()
}

pub fn pack_wave(w: &[f32]) -> String {
    // (up to 256 of them, as Fluxer's own has it)
    let step = w.len().div_ceil(256).max(1);
    let bytes: Vec<u8> = w.chunks(step).map(|c| (c.iter().fold(0.0f32, |a, b| a.max(*b)).clamp(0.0, 1.0) * 255.0) as u8).collect();
    base64::engine::general_purpose::STANDARD.encode(if bytes.is_empty() { vec![0] } else { bytes })
}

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

    const ME: Id = Id(100);
    const ANA: Id = Id(200);
    const BOB: Id = Id(300);
    const CAT: Id = Id(900);
    const G: Id = Id(1000);
    const MODS_ROLE: Id = Id(1001);
    const DEN: Id = Id(2000);
    const MODS: Id = Id(2001);
    const STAFF: Id = Id(2002);
    const CALL: Id = Id(2003);
    const CHAT: Id = Id(3000);

    /// An id made so many minutes after a day in 2024.
    fn at(n: u64) -> Id {
        Id(Id::at(1_700_000_000_000 + n * 60_000).0 + 1)
    }

    fn event(w: &mut World, name: &str, mut v: Value) -> bool {
        clean(&mut v);
        w.event(name, &v)
    }

    fn user(id: Id, name: &str, shown: Value) -> Value {
        json!({"id": id.to_string(), "username": name, "discriminator": "0001", "global_name": shown, "avatar": null})
    }

    fn guild() -> Value {
        json!({"id": G.to_string(), "properties": {"id": G.to_string(), "name": "Den", "icon": "a_ff", "owner_id": ANA.to_string(), "default_message_notifications": 1},
            "roles": [
                {"id": G.to_string(), "name": "@everyone", "position": 0, "permissions": (VIEW).to_string()},
                {"id": MODS_ROLE.to_string(), "name": "mods", "position": 3, "permissions": (KICK).to_string(), "mentionable": true}],
            "channels": [
                {"id": MODS.to_string(), "type": 0, "name": "mods", "position": 0, "parent_id": STAFF.to_string(), "permission_overwrites": [
                    {"id": G.to_string(), "type": 0, "allow": "0", "deny": VIEW.to_string()}, {"id": MODS_ROLE.to_string(), "type": 0, "allow": VIEW.to_string(), "deny": "0"}]},
                {"id": STAFF.to_string(), "type": 4, "name": "Staff", "position": 1},
                {"id": CALL.to_string(), "type": 2, "name": "Lounge", "position": 0, "parent_id": null},
                {"id": DEN.to_string(), "type": 0, "name": "general", "position": 0, "topic": null, "last_message_id": at(1).to_string()}],
            "emojis": [{"id": CAT.to_string(), "name": "cat", "animated": true}],
            "members": [{"user": {"id": ME.to_string()}, "nick": null, "roles": [MODS_ROLE.to_string()], "joined_at": "2020-01-01T00:00:00Z"}],
            "member_count": 3})
    }

    fn world() -> World {
        let mut w = World { media: "https://m".into(), id: "fluxer/a".into(), ..Default::default() };
        let all = event(&mut w, "READY", json!({"session_id": "s", "user": user(ME, "nn", Value::Null),
            "users": [user(ANA, "ana", json!("Ana Maria")), user(BOB, "bob", Value::Null)],
            "relationships": [{"id": ANA.to_string(), "type": 1}, {"id": BOB.to_string(), "type": 3}],
            "presences": [{"user": {"id": ANA.to_string()}, "status": "dnd", "custom_status": {"text": "hey"}}],
            "private_channels": [{"id": CHAT.to_string(), "type": 1, "last_message_id": at(2).to_string(), "recipients": [user(ANA, "ana", json!("Ana Maria"))]}],
            "guilds": [guild(), {"id": "77", "unavailable": true}],
            "read_states": [{"id": DEN.to_string(), "last_message_id": at(1).to_string(), "mention_count": 0}],
            "user_guild_settings": [], "user_settings": {"guild_folders": [{"id": 5, "name": "Work", "guild_ids": [G.to_string(), "77"]}, {"id": -1, "guild_ids": []}]}}));
        assert!(all);
        for (id, nick) in [(ANA, Value::Null), (BOB, json!("Bobby"))] {
            event(&mut w, "GUILD_MEMBER_UPDATE", json!({"guild_id": G.to_string(), "user": {"id": id.to_string()}, "nick": nick, "roles": []}));
        }
        w
    }

    fn msg(id: Id, channel: Id, author: Id, more: Value) -> Value {
        let name = if author == ME { "nn" } else if author == ANA { "ana" } else { "bob" };
        let mut v = json!({"id": id.to_string(), "channel_id": channel.to_string(), "author": user(author, name, if author == ANA { json!("Ana Maria") } else { Value::Null }), "type": 0, "content": "hi", "edited_timestamp": null, "nonce": null});
        v.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        v
    }

    fn said(w: &mut World, id: Id, channel: Id, author: Id, more: Value) {
        event(w, "MESSAGE_CREATE", msg(id, channel, author, more));
    }

    fn lists(w: &World) -> (Vec<ServerInfo>, Vec<DmInfo>) {
        match w.lists() {
            Event::Servers { servers, dms, .. } => (servers, dms),
            _ => unreachable!(),
        }
    }

    fn general(w: &World) -> ChannelInfo {
        lists(w).0[0].channels[0].clone()
    }

    fn messages(w: &World) -> Vec<MessageInfo> {
        match w.shown() {
            Some(Event::Timeline { messages, .. }) => messages,
            _ => Vec::new(),
        }
    }

    #[test]
    fn what_there_is() {
        let w = world();
        let (servers, dms) = lists(&w);
        assert_eq!(servers.len(), 1);
        let names: Vec<&str> = servers[0].channels.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["general", "Lounge", "Staff", "mods"]);
        assert_eq!((servers[0].avatar.as_str(), servers[0].meta.as_str()), ("https://m/icons/1000/a_ff.webp?size=128", "3 members"));
        assert!(!servers[0].channels[0].unread && servers[0].channels[0].mentions_only);
        assert_eq!((dms[0].name.as_str(), dms[0].presence.as_str(), dms[0].status.as_str(), dms[0].unread), ("Ana Maria", "dnd", "hey", 1));
        let [Event::Friends { friends, .. }, Event::Invites { invites, .. }] = w.friends() else { panic!() };
        assert!(friends.is_empty());
        assert_eq!((invites[0].room.as_str(), invites[0].inviter.as_str()), ("friend:300", "bob#0001"));
        assert_eq!((w.saved.name.as_str(), w.saved.handle.as_str()), ("nn", "nn#0001"));
        assert!(matches!(&w.events[..], [Event::ServerOrder { items, .. }] if *items == [OrderItem::Folder { name: "Work".into(), servers: vec![G.to_string()] }]));
    }

    #[test]
    fn who_sees_a_channel() {
        let mut w = world();
        let names = |w: &mut World, room: Id| {
            w.open(room, true);
            match w.crowd() {
                Some(Event::Members { members, groups, .. }) => (members.iter().map(|m| (m.name.clone(), m.may_remove)).collect::<Vec<_>>(), groups.len()),
                _ => Default::default(),
            }
        };
        assert_eq!(names(&mut w, DEN), (vec![("Ana Maria".into(), false), ("Bobby".into(), true), ("nn".into(), false)], 1));
        // hidden from everyone but its role, and the owner
        assert_eq!(names(&mut w, MODS).0, [("Ana Maria".into(), false), ("nn".into(), false)]);
        // the server's own list says who, and how they are
        let list = |items: Value, count: u64| json!({"guild_id": G.to_string(), "channel_id": DEN.to_string(), "groups": [{"id": "online", "count": count}], "ops": [{"op": "SYNC", "range": [0, 99], "items": items}]});
        let bob = json!({"member": {"user": user(BOB, "bob", Value::Null), "nick": "Bobby", "roles": [], "presence": {"status": "idle"}}});
        event(&mut w, "GUILD_MEMBER_LIST_UPDATE", list(json!([{"group": {"id": "online", "count": 1}}, bob]), 1));
        assert_eq!(names(&mut w, DEN).0, [("Bobby".into(), true)]);
        assert_eq!(w.seen[&BOB].state, "idle");
        assert_eq!(names(&mut w, CHAT).0.len(), 2);
    }

    #[test]
    fn reading_and_not() {
        let mut w = world();
        assert_eq!(w.open(DEN, true), Some(Which::Latest));
        assert_eq!(w.open(DEN, true), None, "it's on its way");
        w.page(DEN, Which::Latest, Some(vec![]));
        said(&mut w, at(3), DEN, ANA, json!({}));
        assert!(!general(&w).unread && w.ack.is_some());
        w.reading = false;
        said(&mut w, at(4), DEN, ANA, json!({"mentions": [user(ME, "nn", Value::Null)]}));
        said(&mut w, at(5), DEN, ANA, json!({"mention_roles": [MODS_ROLE.to_string()]}));
        said(&mut w, at(6), DEN, ANA, json!({"mention_everyone": true}));
        said(&mut w, at(7), DEN, ANA, json!({}));
        let c = general(&w);
        assert_eq!((c.unread, c.mentions, c.preview.as_str()), (true, 3, "Ana Maria: hi"));
        // what's new in it, after the one that was read
        let new = |most| w.news(DEN, most).unwrap().into_iter().map(|m| Id::of(&m.id)).collect::<Vec<_>>();
        assert_eq!((new(9), new(2)), (vec![at(4), at(5), at(6), at(7)], vec![at(6), at(7)]));
        // read on another device, and marked unread there
        event(&mut w, "MESSAGE_ACK", json!({"channel_id": DEN.to_string(), "message_id": at(5).to_string(), "mention_count": 1}));
        assert_eq!((general(&w).unread, general(&w).mentions), (true, 1));
        assert_eq!(w.read_all(DEN), Some(at(7)));
        assert_eq!(w.read_all(DEN), None);
        event(&mut w, "MESSAGE_ACK", json!({"channel_id": DEN.to_string(), "message_id": at(3).to_string(), "mention_count": 0, "manual": true}));
        assert!(general(&w).unread);
        assert_eq!(messages(&w).iter().map(|m| m.mentions_me).collect::<Vec<_>>(), [false, true, true, true, false]);
    }

    #[test]
    fn a_big_server_that_isnt_followed() {
        let mut w = world();
        w.open(DEN, true);
        w.page(DEN, Which::Latest, Some(vec![]));
        said(&mut w, at(3), DEN, ANA, json!({}));
        assert_eq!(w.open(DEN, true), None);
        w.open(CHAT, true);
        event(&mut w, "PASSIVE_UPDATES", json!({"guild_id": G.to_string(), "channels": {DEN.to_string(): at(9).to_string()}}));
        assert!(general(&w).unread);
        assert_eq!(w.open(DEN, true), Some(Which::Latest), "there is more than came");
        w.page(DEN, Which::Latest, Some(vec![Message { id: at(9), channel_id: DEN, author: User { id: ANA, ..Default::default() }, ..Default::default() }]));
        // it's told whole once it's followed: with something new in the open chat
        let mut g = guild();
        g["channels"][3]["last_message_id"] = json!(at(12).to_string());
        event(&mut w, "GUILD_SYNC", g);
        assert_eq!(w.again(), Some((DEN, Which::Latest)));
        assert_eq!(w.again(), None);
    }

    #[test]
    fn how_chats_notify() {
        let mut w = world();
        let tell = |w: &mut World, rooms: &[Id], c: Change| {
            for (g, mut body) in w.notify(rooms, c) {
                body["guild_id"] = if g.0 == 0 { Value::Null } else { json!(g.to_string()) };
                clean(&mut body);
                w.notifies_now(&body);
            }
        };
        let how = |w: &World, id: Id| w.notifies(&w.channels[&id]);
        assert_eq!((how(&w, DEN), how(&w, CHAT)), ((false, true), (false, false)));
        tell(&mut w, &[DEN, CHAT], Change::Mute);
        assert_eq!((how(&w, DEN), how(&w, CHAT), how(&w, MODS)), ((true, true), (true, false), (false, true)));
        tell(&mut w, &[DEN], Change::All);
        assert_eq!((how(&w, DEN), how(&w, CHAT)), ((false, false), (true, false)));
        // one chat of a server that's muted whole
        event(&mut w, "USER_GUILD_SETTINGS_UPDATE", json!({"guild_id": G.to_string(), "muted": true, "message_notifications": 2, "version": 3, "channel_overrides": null}));
        assert_eq!((how(&w, DEN).0, how(&w, MODS).0), (true, true));
        let (_, body) = w.notify(&[DEN], Change::Unmute).remove(0);
        assert_eq!(body["channel_overrides"][DEN.to_string()], json!({"collapsed": false, "message_notifications": 0, "muted": false, "mute_config": null}));
        assert_eq!((&body["muted"], &body["channel_overrides"][MODS.to_string()]["muted"]), (&json!(false), &json!(true)));
        // under a muted heading
        event(&mut w, "USER_GUILD_SETTINGS_UPDATE", json!({"guild_id": G.to_string(), "muted": false, "message_notifications": 3, "version": 4, "channel_overrides": {STAFF.to_string(): {"muted": true, "message_notifications": 3}}}));
        assert_eq!((how(&w, DEN), how(&w, MODS)), ((false, true), (true, true)));
    }

    #[test]
    fn texts_there_and_back() {
        let w = world();
        let typed = "hi @ana maria and @Bobby, @mods see #general :cat: `@bob` a@bob @nobody @everyone";
        let sent = w.encode(DEN, typed, "");
        assert_eq!(sent, "hi <@200> and <@300>, <@&1001> see <#2000> <a:cat:900> `@bob` a@bob @nobody @everyone");
        assert_eq!(w.render(&sent, G), "hi @Ana Maria and @Bobby, @mods see #general :cat: `@bob` a@bob @nobody @everyone");
        assert_eq!(w.encode(DEN, "Šta @ŠTA: 12:30:45 <3", ""), "Šta @ŠTA: 12:30:45 <3");
        assert_eq!(w.render("a <3 b <b> <@> <#x> <", G), "a <3 b <b> <@> <#x> <");
        // someone who isn't here any more keeps their mark when the text around it changes
        assert_eq!(w.encode(DEN, "@Someone hello", "<@555> hi"), "<@555> hello");
        assert_eq!(w.only_emoji("<a:cat:900><:dog:901>"), ["https://m/emojis/900.webp?size=96&animated=true", "https://m/emojis/901.webp?size=96"]);
        assert!(w.only_emoji("<a:cat:900> hi").is_empty() && w.only_emoji("").is_empty());
    }

    #[test]
    fn ours_until_the_server_has_it() {
        let mut w = world();
        w.open(DEN, true);
        w.page(DEN, Which::Latest, Some(vec![]));
        said(&mut w, at(3), DEN, ANA, json!({"content": "well?"}));
        let a = w.sending(DEN, "one".into(), Some(at(3)), String::new());
        let b = w.sending(DEN, "two".into(), None, "/x/cat.png".into());
        assert_ne!(a, b);
        w.not_sent(DEN, b, "slow mode");
        assert_eq!(messages(&w)[1].reply_text, "well?");
        let new = Id(b.0 + 50);
        for _ in 0..2 {
            // (the answer to the request says it once more)
            said(&mut w, new, DEN, ME, json!({"nonce": a.to_string(), "content": "one"}));
        }
        let m = messages(&w);
        assert_eq!(m.iter().map(|m| (m.text.as_str(), m.pending, m.failed, m.file_name.as_str())).collect::<Vec<_>>(), [("well?", false, false, ""), ("one", false, false, ""), ("two", false, true, "cat.png")]);
        assert!(w.take_failed(DEN, new).is_none());
        assert_eq!(w.take_failed(DEN, b).unwrap().ours.unwrap().path, "/x/cat.png");
    }

    #[test]
    fn pages_join_up() {
        let page = |r: std::ops::Range<u64>| Some(r.rev().map(|n| Message { id: at(n), channel_id: DEN, author: User { id: ANA, username: "ana".into(), ..Default::default() }, content: n.to_string(), ..Default::default() }).collect::<Vec<_>>());
        let mut w = world();
        w.open(DEN, true);
        // one comes before the page does
        said(&mut w, at(300), DEN, ANA, json!({"content": "300"}));
        w.page(DEN, Which::Latest, page(250..300));
        assert_eq!(w.older(DEN), Some(Which::Before(at(250))));
        w.page(DEN, Which::Before(at(250)), page(200..250));
        let m = messages(&w);
        assert_eq!((m.len(), m[0].text.as_str(), m[100].text.as_str()), (101, "200", "300"));
        // around an old one, and back to the latest
        w.page(DEN, Which::Around(at(50)), page(25..75));
        said(&mut w, at(301), DEN, ANA, json!({}));
        assert_eq!(messages(&w).len(), 50);
        assert_eq!(w.newer(DEN), Some(Which::After(at(74))));
        w.page(DEN, Which::After(at(74)), page(75..80));
        assert!(w.events.iter().any(|e| matches!(e, Event::AtLatest { .. })));
        assert_eq!(w.newer(DEN), None);
        // a page that starts after a lost connection replaces what was there, also one that
        // was deleted meanwhile
        said(&mut w, at(400), DEN, ANA, json!({}));
        let t = w.timelines.get_mut(&DEN).unwrap();
        (t.stale, t.known, t.asked) = (true, at(400), None);
        assert_eq!(w.open(DEN, true), Some(Which::Latest));
        w.page(DEN, Which::Latest, page(300..302));
        assert_eq!(messages(&w).len(), 2);
    }

    #[test]
    fn a_message_changes() {
        let mut w = world();
        w.open(DEN, true);
        w.page(DEN, Which::Latest, Some(vec![]));
        let (a, b) = (at(3), at(4));
        let files = json!([{"id": "1", "filename": "a.png", "content_type": "image/png", "size": 2048, "url": "https://m/attachments/1", "width": 4, "height": 3}, {"id": "2", "filename": "b.zip", "url": "https://m/attachments/2", "content_type": "application/zip"}]);
        said(&mut w, a, DEN, ANA, json!({"attachments": files}));
        said(&mut w, b, DEN, BOB, json!({"type": 19, "message_reference": {"message_id": a.to_string(), "channel_id": DEN.to_string(), "type": 0}, "referenced_message": msg(a, DEN, ANA, json!({})), "content": "see https://x.org/p"}));
        let cat = json!({"id": CAT.to_string(), "name": "cat", "animated": true});
        for (kind, who, emoji) in [("ADD", ANA, cat.clone()), ("ADD", ME, cat), ("ADD", ANA, json!({"name": "👍"})), ("REMOVE", ANA, json!({"name": "👍"}))] {
            event(&mut w, &format!("MESSAGE_REACTION_{kind}"), json!({"channel_id": DEN.to_string(), "message_id": a.to_string(), "user_id": who.to_string(), "emoji": emoji}));
        }
        event(&mut w, "MESSAGE_UPDATE", msg(a, DEN, ANA, json!({"content": "bye", "edited_timestamp": "2026-01-01T00:00:00Z", "pinned": true, "attachments": files})));
        let m = messages(&w);
        assert_eq!((m[0].edited, m[0].pinned, m[0].file_name.as_str(), m[0].media.as_ref().unwrap().width), (true, true, "a.png", 4));
        assert_eq!(m[0].text, "bye\n[b.zip](https://m/attachments/2)");
        let r = &m[0].reactions;
        assert_eq!((r.len(), r[0].key.as_str(), r[0].count, r[0].mine, r[0].image.as_str()), (1, ":cat:", 2, true, "https://m/emojis/900.webp?size=96&animated=true"));
        assert_eq!(m[1].reply_id, a.to_string());
        assert_eq!(w.reacting(DEN, a, ":cat:"), Some(("cat:900".into(), true)));
        assert_eq!(w.reacting(DEN, b, ":cat:"), Some(("cat:900".into(), false)));
        assert_eq!((w.reacting(DEN, b, "👍"), w.reacting(DEN, b, ":dog:")), (Some(("👍".into(), false)), None));
        assert_eq!((m[1].reply_author.as_str(), m[1].reply_text.as_str(), m[1].link.as_str()), ("Ana Maria", "bye\n[b.zip](https://m/attachments/2)", "https://x.org/p"));
        // its card comes a moment later, its picture through the server
        assert!(w.card("https://x.org/p").is_none());
        event(&mut w, "MESSAGE_UPDATE", msg(b, DEN, BOB, json!({"type": 19, "message_reference": {"message_id": a.to_string(), "type": 0}, "content": "see https://x.org/p", "embeds": [{"type": "link", "url": "https://x.org/p", "title": "X", "provider": {"name": "x.org"}, "thumbnail": {"url": "https://x.org/i.png", "proxy_url": "https://m/external/s/x"}}]})));
        assert_eq!(w.cards_ready, ["https://x.org/p"]);
        assert_eq!(w.card("https://x.org/p").unwrap().1, "https://m/external/s/x?width=480&format=webp");
        event(&mut w, "MESSAGE_DELETE", json!({"id": a.to_string(), "channel_id": DEN.to_string()}));
        let m = messages(&w).remove(0);
        assert_eq!((m.reply_text.as_str(), m.reply_id.as_str()), ("Original message was deleted", ""));
    }

    #[test]
    fn other_kinds_of_messages() {
        let w = world();
        let show = |more: Value| {
            let mut v = msg(at(3), DEN, ANA, more);
            clean(&mut v);
            w.show(&read(v).unwrap())
        };
        let i = show(json!({"content": "", "flags": VOICE_MESSAGE, "attachments": [{"id": "1", "filename": "v.ogg", "content_type": "audio/ogg", "url": "u", "duration": 3, "waveform": pack_wave(&[0.0, 1.0])}]}));
        let m = i.media.unwrap();
        assert_eq!((m.voice, m.duration_ms, m.waveform), (true, 3000, vec![0.0, 1.0]));
        let said = |i: MessageInfo| (i.text, i.join_leave);
        assert_eq!(said(show(json!({"type": 7}))), ("Ana Maria joined.".into(), true));
        assert_eq!(said(show(json!({"type": 2}))), ("Ana Maria left.".into(), true));
        assert_eq!(said(show(json!({"type": 2, "mentions": [user(BOB, "bob", Value::Null)]}))), ("Ana Maria removed Bobby.".into(), false));
        assert_eq!(show(json!({"content": "", "message_reference": {"type": 1, "message_id": "5"}, "message_snapshots": [{"content": "one\ntwo", "type": 0}]})).text, "*Forwarded*\n> one\n> two");
        let poll = json!({"question": {"text": "Eat?"}, "answers": [{"answer_id": 1, "poll_media": {"text": "Pizza"}}], "results": {"answer_counts": [{"id": 1, "count": 3}]}});
        assert_eq!(show(json!({"content": "", "poll": poll})).text, "**Poll: Eat?**\n- Pizza (3)");
        let hook = show(json!({"webhook_id": "9", "author": {"id": "9", "username": "CI", "bot": true}, "embeds": [{"type": "rich", "title": "Done", "url": "https://x.org", "fields": [{"name": "Took", "value": "3 s"}]}]}));
        assert_eq!((hook.sender.as_str(), hook.text.as_str()), ("CI", "hi\n**[Done](https://x.org)**\n**Took**\n3 s"));
        let s = show(json!({"content": "", "stickers": [{"id": "44", "name": "wave", "animated": false}]}));
        assert_eq!((s.text.as_str(), &s.emoji_pics[..]), (":wave:", &["https://m/stickers/44.webp?size=160".to_string()][..]));
    }

    #[test]
    fn coming_and_going() {
        let mut w = world();
        w.open(DEN, true);
        event(&mut w, "TYPING_START", json!({"channel_id": DEN.to_string(), "user_id": ANA.to_string(), "guild_id": G.to_string(), "timestamp": 1}));
        assert!(matches!(w.events.last(), Some(Event::Typing { names, .. }) if names == &["Ana Maria"]));
        event(&mut w, "GUILD_UPDATE", json!({"id": G.to_string(), "guild_id": G.to_string(), "name": "Lair", "owner_id": ANA.to_string()}));
        let s = lists(&w).0.remove(0);
        assert_eq!((s.name.as_str(), s.channels.len(), s.avatar.as_str()), ("Lair", 4, ""));
        event(&mut w, "GUILD_DELETE", json!({"id": G.to_string(), "unavailable": true}));
        assert_eq!(lists(&w).0.len(), 1, "it's only away");
        event(&mut w, "GUILD_DELETE", json!({"id": G.to_string()}));
        assert!(lists(&w).0.is_empty() && w.viewing.is_none() && w.get_channel(DEN).is_none());
        event(&mut w, "GUILD_CREATE", guild());
        assert_eq!(lists(&w).0[0].channels.len(), 4);
        // someone nobody has met: asked for once
        said(&mut w, at(3), DEN, Id(400), json!({"author": user(Id(400), "eve", Value::Null)}));
        said(&mut w, at(4), DEN, Id(400), json!({"author": user(Id(400), "eve", Value::Null)}));
        assert_eq!(w.strangers.iter().filter(|s| s.1 == Id(400)).count(), 1);
        event(&mut w, "GUILD_MEMBERS_CHUNK", json!({"guild_id": G.to_string(), "members": [{"user": user(Id(400), "eve", Value::Null), "nick": "Evie", "roles": []}]}));
        assert_eq!(w.name(Id(400), G), "Evie");
        event(&mut w, "RELATIONSHIP_REMOVE", json!({"id": BOB.to_string()}));
        assert!(matches!(&w.friends()[1], Event::Invites { invites, .. } if invites.is_empty()));
    }
}
