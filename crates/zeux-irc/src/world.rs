//! What an account knows of its network: its rooms, who is in them, what was said. Lines and
//! commands go in; lines to send and what to show come out. No socket here, so it is tested
//! line by line.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

use base64::Engine;
use serde::{Deserialize, Serialize};
use zeux_plugin::*;

use crate::proto::{self, Casemap, Line, line};

/// The room for what the server itself says.
pub const STATUS: &str = "*";
/// Messages a room keeps, and how many more show each time you scroll to the top.
const KEPT: usize = 2000;
const PAGE: usize = 100;
/// Someone who said something this lately is told of when they leave or change their name.
const LATELY: Duration = Duration::from_secs(15 * 60);
/// What we ask a server for, of what it has.
const WANTED: [&str; 7] = ["message-tags", "server-time", "echo-message", "batch", "multi-prefix", "away-notify", "draft/chathistory"];

/// What is kept of an account (`account.toml` in its folder).
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Saved {
    pub host: String,
    pub port: u16,
    pub tls: bool,
    pub nick: String,
    /// The account's name for SASL ("": the nickname).
    pub account: String,
    pub password: Secret,
    pub server_password: Secret,
    /// The network's name, as it last said.
    pub network: String,
    pub off: bool,
    pub channels: Vec<SavedChannel>,
    /// Rooms that notify otherwise than they do by themselves: "all", "mentions" or "mute".
    pub notify: BTreeMap<String, String>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedChannel {
    pub name: String,
    /// Its password.
    pub key: Secret,
}

#[derive(Clone, Default)]
struct Person {
    nick: String,
    /// Their signs in the channel, the highest first ("@+").
    signs: String,
    away: bool,
}

#[derive(Default)]
struct Room {
    /// Stays the same while the room is there, also when the person in it changes their name.
    id: String,
    /// The channel, or the person's nickname now.
    target: String,
    topic: String,
    joined: bool,
    people: Vec<Person>,
    /// The list of names coming in.
    names: Option<Vec<Person>>,
    messages: Vec<MessageInfo>,
    /// How many of them show.
    shown: usize,
    /// The server has nothing older.
    start: bool,
    /// Older ones are on the way.
    asked: bool,
    unread: u32,
    mentions: u32,
    preview: String,
    last_event: String,
    ts_ms: u64,
    typing: Vec<(String, Instant)>,
    spoke: HashMap<String, Instant>,
}

/// A line waiting to be sent, and the message it is.
pub struct Out {
    pub line: String,
    pub message: Option<String>,
}

#[derive(Default)]
struct Batch {
    kind: String,
    target: String,
    parent: Option<String>,
    lines: Vec<Line>,
}

#[derive(Debug, PartialEq)]
pub enum Turn {
    /// Signed in: the network takes commands.
    Ready,
    /// The network won't have us, and won't by trying again either.
    Refused(String),
}

#[derive(Default)]
pub struct World {
    pub id: String,
    pub saved: Saved,
    /// `saved` has something new in it.
    pub save: bool,
    pub nick: String,
    pub ready: bool,
    /// Lines that can't wait their turn (signing in, answers to pings).
    pub urgent: Vec<String>,
    pub out: VecDeque<Out>,
    pub events: Vec<Event>,
    /// What has to be shown again.
    pub list: bool,
    pub timeline: bool,
    pub members: bool,
    offered: Vec<String>,
    caps: HashSet<String>,
    signed: bool,
    map: Casemap,
    /// The channel modes that people have, and their signs ("ov", "@+").
    signs: (String, String),
    /// The modes that take a parameter always, and only when they're set.
    modes: (String, String),
    kinds: String,
    history: usize,
    by_msgid: bool,
    /// The length of `nick!user@host` as the network shows it.
    prefix: usize,
    rooms: Vec<Room>,
    viewing: Option<String>,
    /// It's in front of you: what comes in is read.
    reading: bool,
    batches: HashMap<String, Batch>,
    /// Channels you asked to join, to open once you're in.
    joining: Vec<String>,
    renaming: String,
    motd: String,
    /// When each message went out that the network hasn't sent back yet.
    written: HashMap<String, Instant>,
    n: u64,
}

impl World {
    pub fn new(id: String, saved: Saved) -> World {
        let mut w = World { id, nick: saved.nick.clone(), saved, list: true, ..Default::default() };
        w.room(STATUS);
        for c in w.saved.channels.clone() {
            w.room(&c.name);
        }
        w.fresh();
        w
    }

    /// Nothing is known of the server yet.
    fn fresh(&mut self) {
        self.ready = false;
        self.signed = false;
        self.offered.clear();
        self.caps.clear();
        self.batches.clear();
        self.map = Casemap::Rfc1459;
        self.signs = ("ov".into(), "@+".into());
        self.modes = ("beIqk".into(), "lfjL".into());
        self.kinds = "#&".into();
        self.history = 0;
        self.by_msgid = false;
        self.prefix = 0;
        self.motd.clear();
        self.renaming.clear();
        self.urgent.clear();
    }

    /// A new connection is open: what goes first.
    pub fn connected(&mut self) {
        self.fresh();
        self.nick = self.saved.nick.clone();
        self.urgent.push("CAP LS 302".into());
        if !self.saved.server_password.0.is_empty() {
            self.urgent.push(line(&["PASS"], Some(&self.saved.server_password.0)));
        }
        self.urgent.push(line(&["NICK", &self.nick], None));
        let user: String = self.nick.chars().filter(char::is_ascii_alphanumeric).take(9).collect();
        self.urgent.push(line(&["USER", if user.is_empty() { "zeux" } else { &user }, "0", "*"], Some(&self.saved.nick)));
    }

    /// The connection is gone, and with it everyone in the channels.
    pub fn lost(&mut self) {
        self.fresh();
        self.out.clear();
        self.written.clear();
        for r in &mut self.rooms {
            r.joined = false;
            r.people.clear();
            r.names = None;
            r.asked = false;
            r.typing.clear();
            for m in r.messages.iter_mut().filter(|m| m.pending) {
                (m.pending, m.failed) = (false, true);
                m.send_error = "the connection was lost".into();
            }
        }
        for c in std::mem::take(&mut self.joining) {
            self.failed(&c, "the connection was lost");
        }
        (self.list, self.timeline, self.members) = (true, true, true);
    }

    // -------------------------------------------------------------- rooms

    fn is_channel(&self, t: &str) -> bool {
        t.starts_with(|c| self.kinds.contains(c))
    }

    fn same(&self, a: &str, b: &str) -> bool {
        self.map.fold(a) == self.map.fold(b)
    }

    fn me(&self, nick: &str) -> bool {
        self.same(nick, &self.nick)
    }

    fn find(&self, target: &str) -> Option<usize> {
        self.rooms.iter().position(|r| self.same(&r.target, target))
    }

    fn by_id(&self, id: &str) -> Option<usize> {
        self.rooms.iter().position(|r| r.id == id)
    }

    /// The room for a channel or a person, made if it isn't there.
    fn room(&mut self, target: &str) -> usize {
        if let Some(i) = self.find(target) {
            return i;
        }
        let base = target.to_lowercase();
        let mut id = base.clone();
        let mut n = 1;
        // (someone who had this name is in a room of theirs)
        while self.by_id(&id).is_some() {
            n += 1;
            id = format!("{base} {n}");
        }
        self.rooms.push(Room { id, target: target.into(), shown: PAGE, ..Default::default() });
        self.list = true;
        self.rooms.len() - 1
    }

    fn drop_room(&mut self, i: usize) {
        let r = self.rooms.remove(i);
        if self.viewing.as_ref() == Some(&r.id) {
            self.viewing = None;
        }
        self.list = true;
    }

    fn viewed(&self, i: usize) -> bool {
        self.viewing.as_ref() == Some(&self.rooms[i].id)
    }

    fn event_id(&mut self) -> String {
        self.n += 1;
        format!("local-{}", self.n)
    }

    /// Puts a message in its room, in its place by time if it's an old one.
    fn put(&mut self, i: usize, m: MessageInfo, old: bool) {
        let shows = self.viewed(i);
        let r = &mut self.rooms[i];
        let known = r.messages.iter().rev().any(|o| o.id == m.id || (old && o.ts_ms == m.ts_ms && o.sender_id == m.sender_id && o.text == m.text));
        if known {
            return;
        }
        if m.kind != MsgKind::System && !m.sender_id.is_empty() && m.ts_ms >= r.ts_ms {
            r.ts_ms = m.ts_ms;
            r.last_event = m.id.clone();
            r.preview = if self.kinds.contains(r.target.chars().next().unwrap_or(' ')) { format!("{}: {}", m.sender, m.text) } else { m.text.clone() };
            self.list = true;
        }
        if old {
            let at = r.messages.partition_point(|o| o.ts_ms <= m.ts_ms);
            r.messages.insert(at, m);
        } else {
            r.messages.push(m);
        }
        if r.messages.len() > KEPT {
            r.messages.remove(0);
        }
        self.timeline |= shows;
    }

    /// A line of Zeux's own in a room: who left, what a command answered.
    fn tell(&mut self, i: usize, text: impl Into<String>) {
        self.tell_as(i, text.into(), false);
    }

    /// `join_leave`: the setting that hides who joined and left hides it.
    fn tell_as(&mut self, i: usize, text: String, join_leave: bool) {
        let m = MessageInfo { id: self.event_id(), text, kind: MsgKind::System, join_leave, ts_ms: time::now_ms(), ..Default::default() };
        self.put(i, m, false);
    }

    /// The same where you're looking, else in the server's room.
    fn tell_here(&mut self, text: impl Into<String>) {
        let i = self.viewing.clone().and_then(|v| self.by_id(&v)).unwrap_or_else(|| self.room(STATUS));
        self.tell(i, text);
    }

    /// An answer to a command, where you're looking: as a message, which can be long.
    fn answer(&mut self, text: impl Into<String>) {
        let i = self.viewing.clone().and_then(|v| self.by_id(&v)).unwrap_or_else(|| self.room(STATUS));
        let m = MessageInfo { id: self.event_id(), sender: "IRC".into(), text: text.into(), kind: MsgKind::Notice, ts_ms: time::now_ms(), ..Default::default() };
        self.put(i, m, false);
    }

    fn notice(&mut self, text: impl Into<String>) {
        self.events.push(Event::Notice { account: self.id.clone(), text: text.into() });
    }

    fn opened(&mut self, i: usize) {
        self.events.push(Event::ChatReady { account: self.id.clone(), room: self.rooms[i].id.clone() });
    }

    fn failed(&mut self, what: &str, why: &str) {
        self.events.push(Event::ChatFailed { account: self.id.clone(), error: format!("{what}: {why}") });
    }

    // -------------------------------------------------------------- from the server

    pub fn line(&mut self, l: Line) -> Option<Turn> {
        if let Some(b) = l.tag("batch").and_then(|b| self.batches.get_mut(b)).filter(|_| l.command != "BATCH") {
            b.lines.push(l);
            return None;
        }
        self.take(l, false)
    }

    fn take(&mut self, l: Line, old: bool) -> Option<Turn> {
        match l.command.as_str() {
            "PING" => self.urgent.push(line(&["PONG"], Some(l.last()))),
            "CAP" => return self.cap(&l),
            "AUTHENTICATE" if l.at(0) == "+" => self.authenticate(),
            "903" => {
                self.signed = true;
                self.urgent.push("CAP END".into());
            }
            "902" | "904" | "905" | "906" | "908" if !self.ready => return Some(Turn::Refused("the account name or its password is wrong".into())),
            "464" if !self.ready => return Some(Turn::Refused("the server password is wrong".into())),
            "465" => return Some(Turn::Refused(format!("banned from this server: {}", l.last()))),
            "432" if !self.ready => return Some(Turn::Refused(format!("the server doesn't take {} as a nickname", self.nick))),
            "433" | "436" | "437" if !self.ready => {
                self.nick.push('_');
                if self.nick.len() > self.saved.nick.len() + 4 {
                    return Some(Turn::Refused(format!("the nickname {} is taken", self.saved.nick)));
                }
                self.urgent.push(line(&["NICK", &self.nick], None));
            }
            "001" => {
                // (a server that doesn't know CAP went straight here)
                if !self.saved.password.0.is_empty() && !self.signed {
                    return Some(Turn::Refused(NO_SASL.into()));
                }
                self.ready = true;
                self.nick = l.at(0).into();
                if !self.me(&self.saved.nick.clone()) {
                    self.notice(format!("{} is taken there: you're {} for now", self.saved.nick, self.nick));
                }
                self.status(&l);
                self.list = true;
                return Some(Turn::Ready);
            }
            "005" => self.supports(&l),
            "375" => self.motd.clear(),
            "372" => {
                if self.motd.len() < 20_000 {
                    self.motd += &(proto::to_markdown(l.last().strip_prefix("- ").unwrap_or(l.last())) + "\n");
                }
            }
            "376" | "422" => {
                let text = std::mem::take(&mut self.motd);
                if !text.trim().is_empty() {
                    self.server_says(&l, format!("```\n{}\n```", text.trim_end()));
                }
                self.join_saved();
            }
            "BATCH" => self.batch(&l),
            "PRIVMSG" | "NOTICE" => self.said(&l, old),
            "TAGMSG" => self.typing(&l),
            "JOIN" => self.joined(&l),
            "PART" => {
                let Some(i) = self.find(l.at(0)) else { return None };
                if self.me(l.nick()) {
                    self.forget_channel(i);
                } else {
                    self.gone(i, l.nick(), "left", l.at(1));
                }
            }
            "QUIT" => {
                for i in 0..self.rooms.len() {
                    if self.rooms[i].people.iter().any(|p| self.same(&p.nick, l.nick())) {
                        self.gone(i, l.nick(), "is gone", l.at(0));
                    }
                }
            }
            "KICK" => self.kicked(&l),
            "NICK" => self.renamed(l.nick(), l.at(0)),
            "AWAY" => {
                let away = !l.last().is_empty();
                for i in 0..self.rooms.len() {
                    let Some(p) = self.person(i, l.nick()) else { continue };
                    self.rooms[i].people[p].away = away;
                    self.members |= self.viewed(i);
                }
            }
            "MODE" => self.mode(&l),
            "TOPIC" => {
                let i = self.room(l.at(0));
                self.rooms[i].topic = plain(l.at(1));
                self.list = true;
                let t = if l.at(1).is_empty() { format!("{} removed the topic.", l.nick()) } else { format!("{} changed the topic: {}", l.nick(), plain(l.at(1))) };
                self.tell(i, t);
            }
            "332" => {
                let i = self.room(l.at(1));
                self.rooms[i].topic = plain(l.last());
                self.list = true;
            }
            "353" => self.names(&l),
            "366" => {
                if let Some(i) = self.find(l.at(1)) {
                    if let Some(n) = self.rooms[i].names.take() {
                        self.rooms[i].people = n;
                        self.members |= self.viewed(i);
                        self.list = true;
                    }
                }
            }
            "INVITE" => {
                if self.me(l.at(0)) {
                    self.notice(format!("{} invites you to {}: /join {}", l.nick(), l.at(1), l.at(1)));
                }
            }
            "ERROR" => {
                self.server_says(&l, plain(l.last()));
            }
            "FAIL" | "WARN" | "NOTE" => {
                // the history it asked for isn't to be had
                if l.at(0) == "CHATHISTORY" {
                    if let Some(i) = l.params.iter().skip(2).find_map(|p| self.find(p)) {
                        self.rooms[i].asked = false;
                        self.rooms[i].start = true;
                        self.timeline |= self.viewed(i);
                    }
                    return None;
                }
                self.tell_here(plain(l.last()));
            }
            n if n.len() == 3 && n.bytes().all(|b| b.is_ascii_digit()) => self.numeric(&l),
            _ => {}
        }
        None
    }

    fn cap(&mut self, l: &Line) -> Option<Turn> {
        match l.at(1).to_ascii_uppercase().as_str() {
            "LS" => {
                self.offered.extend(l.last().split_whitespace().map(str::to_string));
                // (more of them on the next line)
                if l.at(2) == "*" && l.params.len() > 3 {
                    return None;
                }
                let has = |c: &str| self.offered.iter().find(|o| o.split('=').next() == Some(c));
                let mut ask: Vec<&str> = WANTED.into_iter().filter(|c| has(c).is_some()).collect();
                if !self.saved.password.0.is_empty() {
                    // (without a list of ways, it may be any)
                    let ways = has("sasl").map(|s| s.split_once('=').map_or("PLAIN", |x| x.1));
                    if !ways.is_some_and(|w| w.split(',').any(|w| w.eq_ignore_ascii_case("PLAIN"))) {
                        return Some(Turn::Refused(NO_SASL.into()));
                    }
                    ask.push("sasl");
                }
                let next = if ask.is_empty() { "CAP END".into() } else { line(&["CAP", "REQ"], Some(&ask.join(" "))) };
                self.urgent.push(next);
            }
            "ACK" => {
                self.caps.extend(l.last().split_whitespace().map(str::to_string));
                self.urgent.push(if self.caps.contains("sasl") && !self.signed { "AUTHENTICATE PLAIN".into() } else { "CAP END".into() });
            }
            "NAK" if !self.ready => {
                if !self.saved.password.0.is_empty() {
                    return Some(Turn::Refused(NO_SASL.into()));
                }
                self.urgent.push("CAP END".into());
            }
            _ => {}
        }
        None
    }

    fn authenticate(&mut self) {
        let user = if self.saved.account.is_empty() { &self.saved.nick } else { &self.saved.account };
        let b = base64::engine::general_purpose::STANDARD.encode(format!("\0{user}\0{}", self.saved.password.0));
        let mut rest = b.as_str();
        // 400 at a time; a last piece that is full is followed by an empty one
        while rest.len() >= 400 {
            self.urgent.push(format!("AUTHENTICATE {}", &rest[..400]));
            rest = &rest[400..];
        }
        self.urgent.push(format!("AUTHENTICATE {}", if rest.is_empty() { "+" } else { rest }));
    }

    fn supports(&mut self, l: &Line) {
        for p in l.params.iter().skip(1) {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            match k {
                "NETWORK" if self.saved.network != v => {
                    self.saved.network = v.replace("\\x20", " ");
                    (self.save, self.list) = (true, true);
                }
                "CASEMAPPING" => self.map = Casemap::named(v),
                "CHANTYPES" if !v.is_empty() => self.kinds = v.into(),
                "PREFIX" => {
                    if let Some((m, s)) = v.strip_prefix('(').and_then(|v| v.split_once(')')) {
                        self.signs = (m.into(), s.into());
                    }
                }
                "CHANMODES" => {
                    let k: Vec<&str> = v.split(',').collect();
                    self.modes = (k.iter().take(2).copied().collect(), k.get(2).copied().unwrap_or("").into());
                }
                "CHATHISTORY" => self.history = v.parse().ok().filter(|n| *n > 0).unwrap_or(PAGE).min(PAGE),
                "MSGREFTYPES" => self.by_msgid = v.split(',').any(|t| t == "msgid"),
                _ => {}
            }
        }
        if self.history == 0 && self.caps.contains("draft/chathistory") {
            self.history = 50;
        }
    }

    fn join_saved(&mut self) {
        for c in self.saved.channels.clone() {
            self.queue(line(&["JOIN", &c.name, &c.key.0], None).trim_end().to_string());
        }
    }

    fn has_history(&self) -> bool {
        self.caps.contains("draft/chathistory") && self.history > 0
    }

    fn batch(&mut self, l: &Line) {
        if let Some(r) = l.at(0).strip_prefix('+') {
            let b = Batch { kind: l.at(1).into(), target: l.at(2).into(), parent: l.tag("batch").map(str::to_string), lines: vec![] };
            self.batches.insert(r.into(), b);
        } else if let Some(b) = l.at(0).strip_prefix('-').and_then(|r| self.batches.remove(r)) {
            if let Some(p) = b.parent.as_ref().and_then(|p| self.batches.get_mut(p)) {
                p.lines.extend(b.lines);
                return;
            }
            let old = b.kind.ends_with("chathistory");
            let room = if old { self.find(&b.target) } else { None };
            if let Some(i) = room {
                let r = &mut self.rooms[i];
                r.start |= b.lines.is_empty();
                r.asked = false;
                self.timeline |= self.viewed(i);
            }
            let before = room.map(|i| self.rooms[i].messages.len());
            for l in b.lines {
                self.take(l, old);
            }
            // the older ones that were asked for show at once
            if let (Some(i), Some(before)) = (room, before) {
                let r = &mut self.rooms[i];
                r.shown += r.messages.len().saturating_sub(before);
            }
        }
    }

    fn said(&mut self, l: &Line, old: bool) {
        let (from, to) = (l.nick().to_string(), l.at(0));
        let notice = l.command == "NOTICE";
        let own = self.me(&from);
        // Ergo tells who came and went as messages of its own, for clients without a better way
        if old && from == "HistServ" {
            return;
        }
        // "@#channel" is to its operators
        let to = to.strip_prefix(|c| self.signs.1.contains(c)).filter(|t| self.is_channel(t)).unwrap_or(to);
        let mut text = l.last();
        let mut kind = if notice { MsgKind::Notice } else { MsgKind::Text };
        if let Some(ctcp) = text.strip_prefix('\x01') {
            match ctcp.strip_prefix("ACTION ") {
                Some(t) => (text, kind) = (t.trim_end_matches('\x01'), MsgKind::Emote),
                // what someone's client asks of ours: it isn't answered
                None => return,
            }
        }
        let text = proto::to_markdown(text);
        if text.trim().is_empty() {
            return;
        }
        let channel = self.is_channel(to);
        if notice && !channel && !own {
            // a server's, or a service's nobody is talking with
            if !l.prefix.contains('!') {
                return self.server_says(l, text);
            }
            if self.find(&from).is_none() {
                return self.server_says(l, text);
            }
        }
        if !self.ready {
            return;
        }
        let i = self.room(if channel || own { to } else { &from });
        let id = match l.tag("msgid").filter(|i| !i.is_empty()) {
            Some(i) => i.to_string(),
            None => self.event_id(),
        };
        let ts_ms = l.tag("time").and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok()).map_or_else(time::now_ms, |t| t.timestamp_millis().max(0) as u64);
        // the network's copy of what we sent takes the place of ours
        if own && !old {
            let r = &mut self.rooms[i];
            if let Some(m) = r.messages.iter_mut().find(|m| m.pending && m.kind == kind && m.text.trim_end() == text.trim_end()) {
                self.written.remove(&m.id);
                (m.id, m.ts_ms, m.pending) = (id.clone(), ts_ms, false);
                (r.last_event, r.ts_ms) = (id, ts_ms);
                self.list = true;
                self.timeline |= self.viewed(i);
                return;
            }
        }
        let mine = !own && proto::mentions(&text, &self.nick);
        let answered = l.tag("+draft/reply").or(l.tag("+reply"));
        let (reply_author, reply_text) = self.quoted(i, answered);
        // (only one that's here can be gone to)
        let reply_id = answered.filter(|_| !reply_author.is_empty()).unwrap_or_default().to_string();
        let link = preview_link(&text).unwrap_or_default();
        let m = MessageInfo { id, sender_id: from.clone(), sender: from.clone(), ts_ms, text, kind, own, mentions_me: mine && channel, reply_author, reply_text, reply_id, link, ..Default::default() };
        let read = self.reading && self.viewed(i);
        let r = &mut self.rooms[i];
        if !old {
            r.spoke.insert(self.map.fold(&from), Instant::now());
            let typed = r.typing.len();
            r.typing.retain(|t| t.0 != from);
            if typed != r.typing.len() {
                self.show_typing(i);
            }
        }
        let r = &mut self.rooms[i];
        if own {
            (r.unread, r.mentions) = (0, 0);
        } else if !old && !read && !(notice && channel) {
            r.unread += 1;
            r.mentions += u32::from(mine && channel);
        }
        self.list = true;
        self.put(i, m, old);
    }

    fn quoted(&self, i: usize, id: Option<&str>) -> (String, String) {
        id.and_then(|id| self.rooms[i].messages.iter().rev().find(|m| m.id == id)).map(|m| (m.sender.clone(), m.text.clone())).unwrap_or_default()
    }

    /// In the server's own room.
    fn server_says(&mut self, l: &Line, text: String) {
        let i = self.room(STATUS);
        let from = if l.nick().is_empty() { self.saved.host.clone() } else { l.nick().to_string() };
        let link = preview_link(&text).unwrap_or_default();
        let m = MessageInfo { id: self.event_id(), sender_id: from.clone(), sender: from, ts_ms: time::now_ms(), text, link, kind: MsgKind::Notice, ..Default::default() };
        self.put(i, m, false);
    }

    fn status(&mut self, l: &Line) {
        let text = plain(&l.params.iter().skip(1).map(|s| s.as_str()).collect::<Vec<_>>().join(" "));
        self.server_says(l, text);
    }

    fn numeric(&mut self, l: &Line) {
        let n: u32 = l.command.parse().unwrap_or(0);
        let what = l.at(1).to_string();
        let why = plain(l.last());
        match n {
            // can't join
            403 | 405 | 437 | 471 | 473..=477 | 489 | 520 if self.joining.iter().any(|c| self.same(c, &what)) => {
                self.joining.retain(|c| self.map.fold(c) != self.map.fold(&what));
                self.failed(&what, &why);
            }
            // a message that didn't arrive: no such person, or not allowed to speak there
            401 | 404 | 408 | 415 | 477 | 531 | 716 => match self.find(&what) {
                Some(i) => {
                    let lately = time::now_ms().saturating_sub(15_000);
                    // (the first the network hasn't sent back; without that, the latest)
                    let ms = &mut self.rooms[i].messages;
                    let at = ms.iter().position(|m| m.pending).or_else(|| ms.iter().rposition(|m| m.own && !m.failed && m.ts_ms > lately));
                    match at.map(|a| &mut ms[a]) {
                        Some(m) => {
                            (m.pending, m.failed) = (false, true);
                            m.send_error = why;
                            self.timeline |= self.viewed(i);
                        }
                        None => self.tell(i, why),
                    }
                }
                None => self.tell_here(format!("{what}: {why}")),
            },
            // renaming ourselves didn't work
            431..=433 | 436 | 438 | 447 => {
                self.renaming.clear();
                self.tell_here(format!("{what}: {why}"));
            }
            301 => self.tell_here(format!("{what} is away: {why}")),
            // what someone is like (whois), and the answers to other questions
            311..=313 | 317 | 319 | 330 | 335 | 338 | 341 | 378 | 379 | 671 => {
                let t = match n {
                    311 => format!("{what} is {why} ({}@{})", l.at(2), l.at(3)),
                    312 => format!("{what} is on {} ({why})", l.at(2)),
                    313 | 335 | 671 => format!("{what} {why}"),
                    317 => {
                        let since = l.at(3).parse::<u64>().map(|t| format!(", here since {}", time::brief(t * 1000))).unwrap_or_default();
                        format!("{what} said nothing for {} min{since}", l.at(2).parse::<u64>().unwrap_or(0) / 60)
                    }
                    319 => format!("{what} is in {why}"),
                    330 => format!("{what} is signed in as {}", l.at(2)),
                    341 => format!("{what} is invited to {}", l.at(2)),
                    _ => l.params.iter().skip(1).map(|p| plain(p)).collect::<Vec<_>>().join(" "),
                };
                self.answer(t);
            }
            400..=599 => match self.find(&what).filter(|_| l.params.len() > 2) {
                Some(i) => self.tell(i, why),
                None => {
                    let t = l.params.iter().skip(1).map(|p| plain(p)).collect::<Vec<_>>().join(": ");
                    self.tell_here(t)
                }
            },
            2..=4 | 250..=266 => self.status(l),
            _ => {}
        }
    }

    // -------------------------------------------------------------- people

    fn person(&self, i: usize, nick: &str) -> Option<usize> {
        self.rooms[i].people.iter().position(|p| self.same(&p.nick, nick))
    }

    fn lately(&self, i: usize, nick: &str) -> bool {
        self.rooms[i].spoke.get(&self.map.fold(nick)).is_some_and(|t| t.elapsed() < LATELY)
    }

    fn joined(&mut self, l: &Line) {
        let c = l.at(0).to_string();
        if !self.me(l.nick()) {
            if let Some(i) = self.find(&c).filter(|&i| self.person(i, l.nick()).is_none()) {
                self.rooms[i].people.push(Person { nick: l.nick().into(), ..Default::default() });
                (self.members, self.list) = (self.members | self.viewed(i), true);
            }
            return;
        }
        self.prefix = l.prefix.len();
        let i = self.room(&c);
        let r = &mut self.rooms[i];
        r.joined = true;
        r.people.clear();
        r.names = None;
        self.list = true;
        if !self.saved.channels.iter().any(|s| self.map.fold(&s.name) == self.map.fold(&c)) {
            self.saved.channels.push(SavedChannel { name: c.clone(), key: Secret::default() });
            self.save = true;
        }
        if self.has_history() {
            self.queue(line(&["CHATHISTORY", "LATEST", &c, "*", &self.history.to_string()], None));
        }
        let asked = self.joining.len();
        self.joining.retain(|j| self.map.fold(j) != self.map.fold(&c));
        if asked != self.joining.len() {
            self.opened(i);
        }
    }

    fn names(&mut self, l: &Line) {
        let Some(i) = self.find(l.at(2)) else { return };
        let signs = self.signs.1.clone();
        let new = l.last().split_whitespace().map(|n| {
            let nick = n.trim_start_matches(|c| signs.contains(c));
            Person { nick: nick.split('!').next().unwrap_or(nick).into(), signs: n[..n.len() - nick.len()].into(), away: false }
        });
        self.rooms[i].names.get_or_insert_default().extend(new);
    }

    fn gone(&mut self, i: usize, nick: &str, how: &str, why: &str) {
        let Some(p) = self.person(i, nick) else { return };
        self.rooms[i].people.remove(p);
        (self.members, self.list) = (self.members | self.viewed(i), true);
        // everyone who only came by would bury what is said
        if self.lately(i, nick) {
            let why = plain(why);
            self.tell_as(i, if why.is_empty() { format!("{nick} {how}.") } else { format!("{nick} {how} ({why}).") }, true);
        }
    }

    fn kicked(&mut self, l: &Line) {
        let Some(i) = self.find(l.at(0)) else { return };
        let (by, who, why) = (l.nick(), l.at(1), plain(l.at(2)));
        let why = if why.is_empty() || why == by || why == who { String::new() } else { format!(": {why}") };
        if self.me(who) {
            self.rooms[i].joined = false;
            self.rooms[i].people.clear();
            let c = self.rooms[i].target.clone();
            self.tell(i, format!("{by} removed you{why}. To come back: /join {c}"));
        } else {
            if let Some(p) = self.person(i, who) {
                self.rooms[i].people.remove(p);
            }
            self.tell(i, format!("{by} removed {who}{why}."));
        }
        (self.members, self.list) = (self.members | self.viewed(i), true);
    }

    fn renamed(&mut self, from: &str, to: &str) {
        let me = self.me(from);
        if me {
            self.nick = to.into();
            // one you chose stays; one the network gave you doesn't
            if std::mem::take(&mut self.renaming) == to {
                self.saved.nick = to.into();
                self.save = true;
            }
        }
        for i in 0..self.rooms.len() {
            let lately = self.lately(i, from);
            let (old, new) = (self.map.fold(from), self.map.fold(to));
            let dm = !me && self.same(&self.rooms[i].target, from);
            // (not into a room that is someone else's already)
            if dm && self.find(to).is_none_or(|o| o == i) {
                self.rooms[i].target = to.into();
            }
            if let Some(t) = self.rooms[i].spoke.remove(&old) {
                self.rooms[i].spoke.insert(new, t);
            }
            let there = self.person(i, from);
            if let Some(p) = there {
                self.rooms[i].people[p].nick = to.into();
                self.members |= self.viewed(i);
            }
            if dm || (there.is_some() && (me || lately)) {
                self.tell(i, if me { format!("You're {to} now.") } else { format!("{from} is {to} now.") });
            }
        }
        self.list = true;
    }

    fn mode(&mut self, l: &Line) {
        let Some(i) = self.find(l.at(0)).filter(|_| self.is_channel(l.at(0))) else { return };
        let mut args = l.params.iter().skip(2);
        let mut on = true;
        for c in l.at(1).chars() {
            match c {
                '+' => on = true,
                '-' => on = false,
                c if self.signs.0.contains(c) => {
                    let Some(who) = args.next() else { break };
                    let Some(sign) = self.signs.0.chars().position(|m| m == c).and_then(|k| self.signs.1.chars().nth(k)) else { continue };
                    if let Some(p) = self.person(i, who) {
                        let order = self.signs.1.clone();
                        let p = &mut self.rooms[i].people[p];
                        p.signs.retain(|s| s != sign);
                        if on {
                            p.signs.push(sign);
                            p.signs = order.chars().filter(|s| p.signs.contains(*s)).collect();
                        }
                    }
                    if c == 'o' {
                        self.tell(i, format!("{} made {who} {}.", l.nick(), if on { "an operator" } else { "an ordinary member again" }));
                    }
                    self.members |= self.viewed(i);
                }
                c if self.modes.0.contains(c) || (on && self.modes.1.contains(c)) => {
                    args.next();
                }
                _ => {}
            }
        }
    }

    fn typing(&mut self, l: &Line) {
        let Some(state) = l.tag("+typing").or(l.tag("+draft/typing")) else { return };
        if self.me(l.nick()) {
            return;
        }
        let Some(i) = self.find(if self.is_channel(l.at(0)) { l.at(0) } else { l.nick() }) else { return };
        let r = &mut self.rooms[i];
        r.typing.retain(|t| t.0 != l.nick());
        if state == "active" {
            r.typing.push((l.nick().into(), Instant::now()));
        }
        self.show_typing(i);
    }

    fn show_typing(&mut self, i: usize) {
        if self.viewed(i) {
            let r = &self.rooms[i];
            self.events.push(Event::Typing { account: self.id.clone(), room: r.id.clone(), names: r.typing.iter().map(|t| t.0.clone()).collect() });
        }
    }

    /// What passes by itself: who was typing isn't any more, a message nothing came back for.
    pub fn tick(&mut self) {
        for i in 0..self.rooms.len() {
            let n = self.rooms[i].typing.len();
            self.rooms[i].typing.retain(|t| t.1.elapsed() < Duration::from_secs(6));
            if n != self.rooms[i].typing.len() {
                self.show_typing(i);
            }
        }
        let late: Vec<String> = self.written.iter().filter(|w| w.1.elapsed() > Duration::from_secs(20)).map(|w| w.0.clone()).collect();
        for id in late {
            self.written.remove(&id);
            self.arrived(&id);
        }
    }

    fn arrived(&mut self, id: &str) {
        for i in 0..self.rooms.len() {
            if let Some(m) = self.rooms[i].messages.iter_mut().rev().find(|m| m.id == id) {
                m.pending = false;
                self.timeline |= self.viewed(i);
                return;
            }
        }
    }

    /// A line of `out` was sent.
    pub fn sent(&mut self, message: Option<String>) {
        let Some(id) = message else { return };
        // the network sends it back, else this is all we'll know
        if self.caps.contains("echo-message") {
            self.written.insert(id, Instant::now());
        } else {
            self.arrived(&id);
        }
    }

    // -------------------------------------------------------------- from you

    fn queue(&mut self, line: String) {
        self.out.push_back(Out { line, message: None });
    }

    pub fn command(&mut self, cmd: AccountCommand) {
        match cmd {
            AccountCommand::Open { room, read } => {
                let Some(i) = self.by_id(&room) else { return };
                if self.viewing.as_ref() != Some(&room) {
                    self.rooms[i].shown = PAGE;
                }
                self.viewing = Some(room);
                self.reading = read;
                if read {
                    let r = &mut self.rooms[i];
                    (r.unread, r.mentions) = (0, 0);
                }
                (self.list, self.timeline, self.members) = (true, true, true);
                // a chat with someone: what was said before (a channel's came as we joined)
                let r = &self.rooms[i];
                if self.has_history() && !r.start && !r.asked && r.target != STATUS && !self.is_channel(&r.target) {
                    self.older(i);
                }
            }
            AccountCommand::Close => self.reading = false,
            AccountCommand::News { room, most } => {
                let Some(i) = self.by_id(&room) else { return };
                let r = &self.rooms[i];
                let messages = zeux_plugin::news(&r.messages, most.min(r.unread) as usize, |_| false);
                self.events.push(Event::News { account: self.id.clone(), room, messages });
            }
            AccountCommand::LoadOlder { room } => {
                let Some(i) = self.by_id(&room) else { return };
                let ask = self.has_history() && self.ready;
                let r = &mut self.rooms[i];
                if r.shown < r.messages.len() {
                    r.shown += PAGE;
                } else if ask && !r.start && r.target != STATUS {
                    self.older(i);
                    return;
                }
                self.timeline |= self.viewed(i);
            }
            AccountCommand::MarkRead { rooms } => {
                for r in self.rooms.iter_mut().filter(|r| rooms.contains(&r.id)) {
                    (r.unread, r.mentions) = (0, 0);
                }
                self.list = true;
            }
            AccountCommand::Mute { rooms, muted } => self.notify(rooms, if muted { "mute" } else { "all" }),
            AccountCommand::Notify { rooms, mentions_only } => self.notify(rooms, if mentions_only { "mentions" } else { "all" }),
            AccountCommand::Send { room, text, reply_to } => {
                let Some(i) = self.by_id(&room) else { return };
                if let Some((name, arg)) = slash(&text) {
                    return self.slash(i, name, arg);
                }
                // "//x" is "/x" as it is
                self.say(i, text.strip_prefix('/').filter(|t| t.starts_with('/')).unwrap_or(&text), MsgKind::Text, reply_to);
            }
            AccountCommand::Resend { room, event } => {
                let Some(i) = self.by_id(&room) else { return };
                let r = &mut self.rooms[i];
                if let Some(at) = r.messages.iter().position(|m| m.id == event && m.failed) {
                    let m = r.messages.remove(at);
                    self.timeline = true;
                    self.say(i, &m.text, m.kind, None);
                }
            }
            AccountCommand::Redact { room, event } => {
                let Some(i) = self.by_id(&room) else { return };
                let r = &mut self.rooms[i];
                // one that went out can't be taken back
                r.messages.retain(|m| !(m.id == event && m.failed));
                self.timeline = true;
            }
            AccountCommand::Typing { room, typing } => {
                if self.ready && self.caps.contains("message-tags") && presence().typing {
                    if let Some(r) = self.by_id(&room).map(|i| &self.rooms[i]).filter(|r| r.target != STATUS) {
                        self.queue(format!("@+typing={} {}", if typing { "active" } else { "done" }, line(&["TAGMSG", &r.target], None)));
                    }
                }
            }
            AccountCommand::StartChat { target } => self.start(target.trim()),
            AccountCommand::ChangeRoom { room, change } => {
                let Some(i) = self.by_id(&room) else { return };
                let c = self.rooms[i].target.clone();
                match change {
                    RoomChange::Remove { who, ban, reason } => {
                        if ban {
                            self.queue(line(&["MODE", &c, "+b", &format!("{who}!*@*")], None));
                        }
                        self.queue(line(&["KICK", &c, &who], Some(&reason)));
                    }
                    RoomChange::Topic(t) => self.queue(line(&["TOPIC", &c], Some(&t))),
                    RoomChange::Invite(who) => self.queue(line(&["INVITE", &who, &c], None)),
                    RoomChange::Leave => self.leave(i, ""),
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn notify(&mut self, rooms: Vec<String>, how: &str) {
        for r in rooms {
            self.saved.notify.insert(r, how.into());
        }
        (self.save, self.list) = (true, true);
    }

    fn older(&mut self, i: usize) {
        let r = &self.rooms[i];
        if r.asked {
            return;
        }
        let first = r.messages.iter().find(|m| m.kind != MsgKind::System && !m.failed && !m.pending);
        let n = self.history.to_string();
        let l = match first {
            None => line(&["CHATHISTORY", "LATEST", &r.target, "*", &n], None),
            Some(m) => {
                let at = if self.by_msgid && !m.id.starts_with("local-") {
                    format!("msgid={}", m.id)
                } else {
                    let t = chrono::DateTime::from_timestamp_millis(m.ts_ms as i64).unwrap_or_default();
                    format!("timestamp={}", t.format("%Y-%m-%dT%H:%M:%S%.3fZ"))
                };
                line(&["CHATHISTORY", "BEFORE", &r.target, &at, &n], None)
            }
        };
        self.rooms[i].asked = true;
        self.queue(l);
    }

    /// "#channel", "#channel password", or someone's nickname.
    fn start(&mut self, target: &str) {
        let (name, key) = target.split_once(' ').map_or((target, ""), |(n, k)| (n, k.trim()));
        if name.is_empty() {
            return;
        }
        if !self.ready {
            return self.failed(name, "not connected");
        }
        if !self.is_channel(name) {
            if !name.chars().all(proto::in_nick) {
                return self.failed(name, "not a nickname, nor a channel (#name)");
            }
            let i = self.room(name);
            return self.opened(i);
        }
        if let Some(i) = self.find(name).filter(|&i| self.rooms[i].joined) {
            return self.opened(i);
        }
        if !key.is_empty() {
            self.saved.channels.retain(|c| self.map.fold(&c.name) != self.map.fold(name));
            self.saved.channels.push(SavedChannel { name: name.into(), key: Secret(key.into()) });
            self.save = true;
        }
        self.joining.push(name.into());
        self.queue(line(&["JOIN", name, key], None).trim_end().to_string());
    }

    fn leave(&mut self, i: usize, why: &str) {
        let c = self.rooms[i].target.clone();
        if c == STATUS {
            return self.tell(i, "This is what the server says: it stays. Settings → Accounts signs you out.");
        }
        if self.rooms[i].joined && self.ready {
            // (it goes once the server says we're out)
            self.queue(line(&["PART", &c], (!why.is_empty()).then_some(why)));
        } else {
            self.forget_channel(i);
        }
    }

    fn forget_channel(&mut self, i: usize) {
        let c = self.map.fold(&self.rooms[i].target);
        self.saved.channels.retain(|s| self.map.fold(&s.name) != c);
        self.save = true;
        self.drop_room(i);
    }

    fn slash(&mut self, i: usize, name: &str, arg: &str) {
        let here = self.rooms[i].target.clone();
        let channel = self.is_channel(&here);
        let (first, rest) = arg.split_once(' ').map_or((arg, ""), |(a, b)| (a, b.trim()));
        if !self.ready && !matches!(name, "help" | "part" | "leave" | "close") {
            return self.tell(i, "Not connected.");
        }
        match name {
            "me" if !arg.is_empty() => self.say(i, arg, MsgKind::Emote, None),
            "join" | "j" if !arg.is_empty() => self.start(&if self.is_channel(first) { arg.to_string() } else { format!("#{arg}") }),
            "part" | "leave" | "close" => match self.find(first).filter(|_| self.is_channel(first)) {
                Some(o) => self.leave(o, rest),
                None => self.leave(i, arg),
            },
            "msg" | "query" if !first.is_empty() => {
                self.start(first);
                if let Some(o) = self.find(first).filter(|_| !rest.is_empty()) {
                    self.say(o, rest, MsgKind::Text, None);
                }
            }
            "nick" if !first.is_empty() => {
                self.renaming = first.into();
                self.queue(line(&["NICK", first], None));
            }
            "topic" if channel => self.queue(line(&["TOPIC", &here], (!arg.is_empty()).then_some(arg))),
            "kick" if channel && !first.is_empty() => self.queue(line(&["KICK", &here, first], Some(rest))),
            "invite" if channel && !first.is_empty() => self.queue(line(&["INVITE", first, &here], None)),
            "whois" => self.queue(line(&["WHOIS", if first.is_empty() { &here } else { first }], None)),
            "away" => self.queue(line(&["AWAY"], Some(if arg.is_empty() { "away" } else { arg }))),
            "back" => self.queue("AWAY".into()),
            "raw" | "quote" if !arg.is_empty() => self.queue(arg.replace(['\r', '\n', '\0'], " ")),
            "help" | "me" | "join" | "j" | "msg" | "query" | "nick" | "topic" | "kick" | "invite" | "raw" | "quote" => self.answer(HELP),
            _ => self.tell(i, format!("There is no /{name} here (/help says what there is). To send it as it is, write //{name}.")),
        }
    }

    fn say(&mut self, i: usize, text: &str, kind: MsgKind, reply_to: Option<String>) {
        let target = self.rooms[i].target.clone();
        if target == STATUS {
            return self.tell(i, "Nobody reads here. /join #channel, /msg someone, or /help.");
        }
        let (mut author, mut quote) = self.quoted(i, reply_to.as_deref());
        // a tag for the clients that know it, and their name in front for everyone else
        let mut tag = String::new();
        let mut lead = String::new();
        let mut answered = reply_to.clone().filter(|_| !author.is_empty()).unwrap_or_default();
        if !author.is_empty() {
            if self.caps.contains("message-tags") {
                if let Some(id) = reply_to.filter(|r| !r.starts_with("local-")) {
                    tag = format!("@+draft/reply={0};+reply={0} ", proto::escape(&id));
                }
            }
            if self.is_channel(&target) && !self.me(&author) && !proto::mentions(text, &author) {
                lead = format!("{author}: ");
            }
        }
        // what the longest line may be, once the network has put who it's from in front
        let prefix = if self.prefix > 0 { self.prefix } else { self.nick.len() + 76 };
        let max = 512usize.saturating_sub(prefix + target.len() + 14 + if kind == MsgKind::Emote { 9 } else { 0 }).max(60);
        // a message is a line; a code block's fences would each be one
        for l in text.lines().map(str::trim_end).filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with("```")) {
            let l = format!("{}{}", std::mem::take(&mut lead), self.without_ats(i, l));
            for piece in proto::split(&l, max) {
                let id = self.event_id();
                let m = MessageInfo {
                    id: id.clone(),
                    sender_id: self.nick.clone(),
                    sender: self.nick.clone(),
                    ts_ms: time::now_ms(),
                    link: preview_link(&piece).unwrap_or_default(),
                    text: piece.clone(),
                    kind,
                    own: true,
                    pending: self.ready,
                    failed: !self.ready,
                    send_error: if self.ready { String::new() } else { "not connected".into() },
                    reply_author: std::mem::take(&mut author),
                    reply_text: std::mem::take(&mut quote),
                    reply_id: std::mem::take(&mut answered),
                    ..Default::default()
                };
                self.put(i, m, false);
                if self.ready {
                    let body = if kind == MsgKind::Emote { format!("\x01ACTION {piece}\x01") } else { piece };
                    let line = format!("{}{}", std::mem::take(&mut tag), line(&["PRIVMSG", &target], Some(&body)));
                    self.out.push_back(Out { line, message: Some(id) });
                }
            }
        }
    }

    /// "@ana", as Zeux's box completes a name, is "ana" on IRC.
    fn without_ats(&self, i: usize, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(at) = rest.find('@') {
            let word: &str = rest[at + 1..].split(|c| !proto::in_nick(c)).next().unwrap_or("");
            let starts = !rest[..at].chars().next_back().or(out.chars().next_back()).is_some_and(|c| !c.is_whitespace() && !matches!(c, '(' | '"' | '\''));
            out.push_str(&rest[..at]);
            if !starts || self.person(i, word).is_none() {
                out.push('@');
            }
            rest = &rest[at + 1..];
        }
        out + rest
    }

    // -------------------------------------------------------------- to show

    pub fn network(&self) -> &str {
        if self.saved.network.is_empty() { &self.saved.host } else { &self.saved.network }
    }

    /// (muted, only mentions): a channel says something only when you're named, a person always.
    fn quiet(&self, r: &Room) -> (bool, bool) {
        match self.saved.notify.get(&r.id).map(|s| s.as_str()) {
            Some("mute") => (true, false),
            Some("all") => (false, false),
            Some("mentions") => (false, true),
            _ => (false, self.is_channel(&r.target)),
        }
    }

    pub fn servers(&self) -> Event {
        let mut channels: Vec<ChannelInfo> = Vec::new();
        let mut dms = Vec::new();
        for r in &self.rooms {
            let (muted, mentions_only) = self.quiet(r);
            if r.target == STATUS {
                channels.push(ChannelInfo { id: r.id.clone(), name: "server".into(), topic: format!("What {} itself says", self.network()), muted: true, ts_ms: r.ts_ms, ..Default::default() });
            } else if self.is_channel(&r.target) {
                channels.push(ChannelInfo {
                    id: r.id.clone(),
                    // (Zeux draws a # of its own)
                    name: r.target.strip_prefix('#').filter(|n| !n.is_empty()).unwrap_or(&r.target).into(),
                    topic: r.topic.clone(),
                    unread: r.unread > 0 && !muted,
                    count: r.unread,
                    mentions: if muted { 0 } else { r.mentions },
                    preview: r.preview.clone(),
                    last_event: r.last_event.clone(),
                    ts_ms: r.ts_ms,
                    muted,
                    mentions_only,
                    ..Default::default()
                });
            } else {
                let seen = self.rooms.iter().flat_map(|o| &o.people).find(|p| self.same(&p.nick, &r.target));
                dms.push(DmInfo {
                    room: r.id.clone(),
                    name: r.target.clone(),
                    user: r.target.clone(),
                    preview: r.preview.clone(),
                    last_event: r.last_event.clone(),
                    ts_ms: r.ts_ms,
                    unread: if muted { 0 } else { r.unread },
                    muted,
                    mentions_only,
                    presence: seen.map_or("", |p| if p.away { "idle" } else { "online" }).into(),
                    ..Default::default()
                });
            }
        }
        channels.sort_by_key(|c| (c.id != STATUS, c.name.trim_start_matches('#').to_lowercase()));
        let first = usize::from(channels.len() > 1);
        let server = ServerInfo {
            id: "network".into(),
            name: self.network().into(),
            meta: format!("{}:{}{}", self.saved.host, self.saved.port, if self.saved.tls { "" } else { " · not encrypted" }),
            channels,
            default_channel: first,
            ..Default::default()
        };
        Event::Servers { account: self.id.clone(), servers: vec![server], dms }
    }

    pub fn shown(&self) -> Option<Event> {
        let r = &self.rooms[self.by_id(self.viewing.as_ref()?)?];
        let from = r.messages.len().saturating_sub(r.shown);
        let at_start = from == 0 && (r.start || !self.has_history() || r.target == STATUS);
        Some(Event::Timeline { account: self.id.clone(), room: r.id.clone(), messages: r.messages[from..].to_vec(), at_start })
    }

    pub fn people(&self) -> Option<Event> {
        let i = self.by_id(self.viewing.as_ref()?)?;
        let r = &self.rooms[i];
        let op = |p: &Person| p.signs.contains(['~', '&', '@']);
        let may = self.person(i, &self.nick).is_some_and(|p| op(&r.people[p]));
        let mut members: Vec<MemberInfo> = r
            .people
            .iter()
            .map(|p| MemberInfo {
                id: p.nick.clone(),
                name: p.nick.clone(),
                admin: op(p),
                presence: if p.away { "idle" } else { "online" }.into(),
                may_remove: may && !self.me(&p.nick),
                may_ban: may && !self.me(&p.nick),
                ..Default::default()
            })
            .collect();
        members.sort_by_cached_key(|m| m.name.to_lowercase());
        Some(Event::Members { account: self.id.clone(), room: r.id.clone(), members, groups: vec![], many: Default::default() })
    }
}

const NO_SASL: &str = "this server has no sign-in with a password (SASL): leave the account password empty";

pub const HELP: &str = "/join #channel [password], /part [reason], /msg someone text, /me text, /nick name, /topic text, /kick someone [reason], /invite someone, /whois someone, /away [why], /back, /raw line";

/// Without its formatting: for a topic, a reason, what the server says.
fn plain(s: &str) -> String {
    let marks = |c: char| matches!(c, '\x02' | '\x1d' | '\x1e' | '\x11' | '\x0f' | '\x16' | '\x1f');
    proto::to_markdown(&s.replace(marks, ""))
}

/// "/name rest". A path ("/etc/fstab") or a lone "/" is only text.
fn slash(text: &str) -> Option<(&str, &str)> {
    let t = text.strip_prefix('/')?;
    let (name, arg) = t.split_once(char::is_whitespace).unwrap_or((t, ""));
    (!name.is_empty() && name.bytes().all(|b| b.is_ascii_lowercase())).then_some((name, arg.trim()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(w: &mut World, lines: &[&str]) -> Vec<Turn> {
        lines.iter().filter_map(|l| w.line(Line::parse(l).unwrap())).collect()
    }

    fn sent(w: &mut World) -> Vec<String> {
        let mut v: Vec<String> = w.urgent.drain(..).collect();
        while let Some(o) = w.out.pop_front() {
            v.push(o.line);
            w.sent(o.message);
        }
        v
    }

    fn world(caps: &str) -> World {
        let saved = Saved { host: "irc.x".into(), port: 6697, tls: true, nick: "nn".into(), channels: vec![SavedChannel { name: "#Rust".into(), ..Default::default() }], ..Default::default() };
        let mut w = World::new("irc/a".into(), saved);
        w.connected();
        assert_eq!(sent(&mut w), ["CAP LS 302", "NICK nn", "USER nn 0 * :nn"]);
        feed(&mut w, &[&format!(":s CAP * LS :{caps}")]);
        sent(&mut w);
        feed(&mut w, &[&format!(":s CAP nn ACK :{caps}")]);
        assert_eq!(feed(&mut w, &[":s 001 nn :Welcome", ":s 005 nn NETWORK=Testnet PREFIX=(ov)@+ CHATHISTORY=50 :are supported", ":s 422 nn :No MOTD"]), [Turn::Ready]);
        assert!(sent(&mut w).contains(&"JOIN #Rust".to_string()));
        feed(&mut w, &[":nn!~nn@host JOIN #Rust", ":s 332 nn #Rust :All of \x02it", ":s 353 nn = #Rust :@ana nn", ":s 353 nn = #Rust :+bob", ":s 366 nn #Rust :End"]);
        w
    }

    fn texts(w: &World) -> Vec<String> {
        match w.shown() {
            Some(Event::Timeline { messages, .. }) => messages.iter().map(|m| if m.sender.is_empty() { format!("-- {}", m.text) } else { format!("{}: {}", m.sender, m.text) }).collect(),
            _ => vec![],
        }
    }

    fn channel(w: &World, id: &str) -> ChannelInfo {
        let Event::Servers { servers, .. } = w.servers() else { panic!() };
        servers[0].channels.iter().find(|c| c.id == id).unwrap().clone()
    }

    fn open(w: &mut World, room: &str) {
        w.command(AccountCommand::Open { room: room.into(), read: true });
    }

    fn say(w: &mut World, room: &str, text: &str) {
        w.command(AccountCommand::Send { room: room.into(), text: text.into(), reply_to: None });
    }

    #[test]
    fn signs_in_with_a_password() {
        let new = || {
            let mut w = World::new("irc/a".into(), Saved { nick: "nn".into(), password: Secret("pw".into()), ..Default::default() });
            w.connected();
            sent(&mut w);
            w
        };
        let mut w = new();
        feed(&mut w, &[":s CAP * LS * :server-time multi-prefix", ":s CAP * LS :sasl=EXTERNAL,PLAIN other"]);
        assert_eq!(sent(&mut w), ["CAP REQ :server-time multi-prefix sasl"]);
        feed(&mut w, &[":s CAP * ACK :server-time multi-prefix sasl", "AUTHENTICATE +"]);
        // \0nn\0pw
        assert_eq!(sent(&mut w), ["AUTHENTICATE PLAIN", "AUTHENTICATE AG5uAHB3"]);
        assert!(matches!(&feed(&mut w, &[":s 904 * :failed"])[..], [Turn::Refused(_)]));
        // the password never goes to a server that can't take it so
        let mut w = new();
        assert!(matches!(&feed(&mut w, &[":s CAP * LS :server-time"])[..], [Turn::Refused(_)]));
        assert!(matches!(&feed(&mut new(), &[":s 001 nn :hi"])[..], [Turn::Refused(_)]));
        assert!(sent(&mut w).is_empty());
    }

    #[test]
    fn a_taken_nickname() {
        let mut w = World::new("irc/a".into(), Saved { nick: "nn".into(), ..Default::default() });
        w.connected();
        sent(&mut w);
        feed(&mut w, &[":s 433 * nn :in use"]);
        assert_eq!(sent(&mut w), ["NICK nn_"]);
        assert_eq!(feed(&mut w, &[":s 001 nn_ :hi"]), [Turn::Ready]);
        assert_eq!((w.nick.as_str(), w.saved.nick.as_str()), ("nn_", "nn"));
    }

    #[test]
    fn unread_and_mentions() {
        let mut w = world("server-time");
        feed(&mut w, &[":ana!a@h PRIVMSG #rust :hello", ":ana!a@h PRIVMSG #rust :NN: there?"]);
        let c = channel(&w, "#rust");
        assert_eq!((c.name.as_str(), c.topic.as_str(), c.unread, c.mentions, c.mentions_only), ("Rust", "All of it", true, 1, true));
        assert_eq!(c.preview, "ana: NN: there?");
        open(&mut w, "#rust");
        assert_eq!((channel(&w, "#rust").unread, texts(&w)), (false, vec!["ana: hello".to_string(), "ana: NN: there?".into()]));
        // in front of you: read; not in front: unread, but still shown
        feed(&mut w, &[":ana!a@h PRIVMSG #rust :one"]);
        assert!(!channel(&w, "#rust").unread);
        w.command(AccountCommand::Close);
        w.timeline = false;
        feed(&mut w, &[":ana!a@h PRIVMSG #rust :two"]);
        assert!(channel(&w, "#rust").unread && w.timeline);
        w.command(AccountCommand::Mute { rooms: vec!["#rust".into()], muted: true });
        assert!(channel(&w, "#rust").muted && !channel(&w, "#rust").unread && w.save);
    }

    #[test]
    fn what_you_send() {
        // without echo-message it's sent once it's out
        let mut w = world("server-time");
        open(&mut w, "#rust");
        say(&mut w, "#rust", "hi @ana, mail me@bob\n\n```\ntwo\n```");
        assert_eq!(sent(&mut w), ["PRIVMSG #Rust :hi ana, mail me@bob", "PRIVMSG #Rust :two"]);
        let Some(Event::Timeline { messages, .. }) = w.shown() else { panic!() };
        assert!(messages.iter().all(|m| m.own && !m.pending));
        // with it, once it comes back, which is then the one message
        let mut w = world("server-time message-tags echo-message");
        open(&mut w, "#rust");
        say(&mut w, "#rust", "/me waves");
        assert_eq!(sent(&mut w), ["PRIVMSG #Rust :\x01ACTION waves\x01"]);
        let pending = |w: &World| match w.shown() {
            Some(Event::Timeline { messages, .. }) => messages.iter().map(|m| (m.id.clone(), m.pending)).collect::<Vec<_>>(),
            _ => vec![],
        };
        assert!(pending(&w)[0].1);
        feed(&mut w, &["@msgid=m1 :nn!~nn@host PRIVMSG #Rust :\x01ACTION waves\x01", "@msgid=m2 :ana!a@h PRIVMSG #rust :nice"]);
        assert_eq!(pending(&w), [("m1".into(), false), ("m2".into(), false)]);
        // an answer: tagged, and named for those who don't see tags
        w.command(AccountCommand::Send { room: "#rust".into(), text: "thanks".into(), reply_to: Some("m2".into()) });
        assert_eq!(sent(&mut w), ["@+draft/reply=m2;+reply=m2 PRIVMSG #Rust :ana: thanks"]);
        // the connection goes: it wasn't confirmed, so it's marked, and can be tried again
        w.lost();
        let Some(Event::Timeline { messages, .. }) = w.shown() else { panic!() };
        let m = messages.last().unwrap();
        assert!(m.failed && !m.pending && m.reply_text == "nice" && m.reply_id == "m2");
        say(&mut w, "#rust", "still there?");
        assert!(w.out.is_empty());
        feed(&mut w, &[":s 001 nn :hi"]);
        w.command(AccountCommand::Resend { room: "#rust".into(), event: m.id.clone() });
        assert_eq!(sent(&mut w)[0], "PRIVMSG #Rust :ana: thanks");
    }

    #[test]
    fn refused_messages_are_marked() {
        let mut w = world("");
        open(&mut w, "#rust");
        say(&mut w, "#rust", "psst");
        sent(&mut w);
        feed(&mut w, &[":s 404 nn #Rust :Cannot send to channel"]);
        let Some(Event::Timeline { messages, .. }) = w.shown() else { panic!() };
        assert!(messages[0].failed && messages[0].send_error == "Cannot send to channel");
        w.command(AccountCommand::Redact { room: "#rust".into(), event: messages[0].id.clone() });
        assert!(texts(&w).is_empty());
    }

    #[test]
    fn long_lines_fit() {
        let mut w = world("");
        say(&mut w, "#rust", &"žaba ".repeat(400));
        let v = sent(&mut w);
        assert!(v.len() > 3);
        for l in v {
            assert!(":nn!~nn@host ".len() + l.len() + 2 <= 512, "{}", l.len());
        }
    }

    #[test]
    fn slash_commands() {
        let mut w = world("");
        open(&mut w, "#rust");
        for (typed, line) in [
            ("/topic new one", "TOPIC #Rust :new one"),
            ("/kick bob too loud", "KICK #Rust bob :too loud"),
            ("/nick nnn", "NICK nnn"),
            ("//shrug", "PRIVMSG #Rust :/shrug"),
            ("/etc/fstab", "PRIVMSG #Rust :/etc/fstab"),
            ("/raw LIST\r\nQUIT", "LIST  QUIT"),
            ("/join linux", "JOIN #linux"),
        ] {
            say(&mut w, "#rust", typed);
            assert_eq!(sent(&mut w), [line], "{typed}");
        }
        say(&mut w, "#rust", "/frobnicate");
        assert!(sent(&mut w).is_empty() && texts(&w).last().unwrap().contains("//frobnicate"));
    }

    #[test]
    fn joins_and_leaves() {
        let mut w = world("");
        w.command(AccountCommand::StartChat { target: "#new key".into() });
        assert_eq!(sent(&mut w), ["JOIN #new key"]);
        feed(&mut w, &[":nn!n@h JOIN #new"]);
        assert!(w.events.iter().any(|e| matches!(e, Event::ChatReady { room, .. } if room == "#new")));
        assert_eq!(w.saved.channels.iter().map(|c| (c.name.as_str(), c.key.0.as_str())).collect::<Vec<_>>(), [("#Rust", ""), ("#new", "key")]);
        w.command(AccountCommand::StartChat { target: "#shut".into() });
        feed(&mut w, &[":s 473 nn #shut :Cannot join channel (+i)"]);
        assert!(matches!(w.events.last(), Some(Event::ChatFailed { error, .. }) if error.contains("+i")));
        say(&mut w, "#new", "/part");
        assert_eq!(sent(&mut w).last().unwrap(), "PART #new");
        feed(&mut w, &[":nn!n@h PART #new"]);
        assert_eq!(w.saved.channels.len(), 1);
        // thrown out: the channel stays, to come back to
        feed(&mut w, &[":ana!a@h KICK #Rust nn :bye"]);
        assert_eq!(w.saved.channels.len(), 1);
        open(&mut w, "#rust");
        assert!(texts(&w).last().unwrap().contains("ana removed you: bye"));
    }

    #[test]
    fn people_come_and_go() {
        let mut w = world("away-notify");
        open(&mut w, "#rust");
        let people = |w: &World| match w.people() {
            Some(Event::Members { members, .. }) => members.iter().map(|m| format!("{}{}{}", m.name, if m.admin { "@" } else { "" }, if m.presence == "idle" { " away" } else { "" })).collect::<Vec<_>>(),
            _ => vec![],
        };
        assert_eq!(people(&w), ["ana@", "bob", "nn"]);
        // bob said nothing: his leaving isn't worth a line; ana's is
        feed(&mut w, &[":ana!a@h PRIVMSG #rust :hi", ":bob!b@h QUIT :zzz", ":ana!a@h NICK :Ana2", ":Ana2!a@h AWAY :lunch", ":cy!c@h JOIN #rust", ":Ana2!a@h MODE #rust +vo-o cy nn Ana2"]);
        assert_eq!(people(&w), ["Ana2 away", "cy", "nn@"]);
        assert_eq!(texts(&w)[..2], ["ana: hi", "-- ana is Ana2 now."]);
        assert!(!texts(&w).iter().any(|t| t.contains("bob")));
    }

    #[test]
    fn a_private_chat_follows_a_new_name() {
        let mut w = world("");
        feed(&mut w, &[":ana!a@h PRIVMSG nn :psst", ":ana!a@h NICK Ana2", ":Ana2!a@h PRIVMSG nn :me again", ":ana!x@y PRIVMSG nn :someone else"]);
        let Event::Servers { dms, .. } = w.servers() else { panic!() };
        assert_eq!(dms.iter().map(|d| (d.room.as_str(), d.name.as_str(), d.unread)).collect::<Vec<_>>(), [("ana", "Ana2", 2), ("ana 2", "ana", 1)]);
        // what a server or a service says isn't a chat
        feed(&mut w, &[":s NOTICE nn :hello", ":NickServ!s@s NOTICE nn :register!", ":ana!a@h PRIVMSG nn :\x01VERSION\x01"]);
        let Event::Servers { dms, .. } = w.servers() else { panic!() };
        assert_eq!(dms.len(), 2);
        assert!(sent(&mut w).is_empty());
    }

    #[test]
    fn history_goes_in_its_place() {
        let mut w = world("batch server-time message-tags draft/chathistory");
        assert_eq!(sent(&mut w), ["CHATHISTORY LATEST #Rust * 50"]);
        feed(&mut w, &["@msgid=c;time=2026-01-01T00:00:03.000Z :ana!a@h PRIVMSG #Rust :three nn"]);
        let old = ["BATCH +1 chathistory #Rust", "@batch=1;msgid=a;time=2026-01-01T00:00:01.000Z :ana!a@h PRIVMSG #Rust :one nn", "@batch=1;msgid=c;time=2026-01-01T00:00:03.000Z :ana!a@h PRIVMSG #Rust :three nn", "@batch=1;time=2026-01-01T00:00:02.000Z :HistServ!HistServ@localhost PRIVMSG #Rust :nn joined the channel", "BATCH -1"];
        feed(&mut w, &old);
        // what you missed isn't new; what came is, once
        assert_eq!(channel(&w, "#rust").mentions, 1);
        assert_eq!(channel(&w, "#rust").preview, "ana: three nn");
        open(&mut w, "#rust");
        assert_eq!(texts(&w), ["ana: one nn", "ana: three nn"]);
        w.command(AccountCommand::LoadOlder { room: "#rust".into() });
        w.command(AccountCommand::LoadOlder { room: "#rust".into() });
        assert_eq!(sent(&mut w), ["CHATHISTORY BEFORE #Rust timestamp=2026-01-01T00:00:01.000Z 50"]);
        let start = |w: &World| matches!(w.shown(), Some(Event::Timeline { at_start: true, .. }));
        assert!(!start(&w));
        feed(&mut w, &["BATCH +2 chathistory #Rust", "BATCH -2"]);
        assert!(start(&w));
    }
}
