//! Searching a room's whole history. The server looks (`/search`) where it can: for words, in a
//! room that isn't encrypted. Anything else is looked through here: in the index, for a room
//! that's in it (index.rs), and past that reading the history back page by page (decrypting
//! what there are keys for), a stretch at a time.

use crate::index::{Place, Reach, Shared};
use crate::{fill_from, media, strip_reply_fallback};
use matrix_sdk::{Client, Room};
use matrix_sdk::room::MessagesOptions;
use matrix_sdk::ruma::api::client::room::get_event_by_timestamp::v1::Request as AtRequest;
use matrix_sdk::ruma::api::client::search::search_events::v3::{Categories, Criteria, OrderBy, Request, SearchKeys};
use matrix_sdk::ruma::events::room::message::RoomMessageEventContent;
use matrix_sdk::ruma::{MilliSecondsSinceUnixEpoch, OwnedRoomId, OwnedUserId, UInt, UserId};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use zeux_core::search::Search;
use zeux_core::*;

/// How much one stretch reads: pages of 100 messages here, or of the server's results.
const PAGES: usize = 40;
const SERVER_PAGES: usize = 3;
/// It stops sooner once it has found this many.
const ENOUGH: usize = 60;

pub struct Searching {
    pub room: Room,
    /// The room as the UI calls it.
    pub key: String,
    pub query: Search,
    pub id: u32,
    pub me: OwnedUserId,
    pub events: Events,
    pub account: String,
    pub index: Shared,
}

/// Where the next stretch starts: the server's results, the history or the index, by its
/// first letter.
const SERVER: char = 's';
const HISTORY: char = 'h';
const INDEX: char = 'i';

/// What a look in the index came to.
enum Looked {
    /// All that was asked for was told.
    Done,
    /// Everything in it was told; the history goes on from this token.
    Past(String),
    /// The room (or what's asked for) isn't in it.
    Nothing,
}

impl Searching {
    pub async fn run(self, from: String) {
        let encrypted = self.room.latest_encryption_state().await.map(|e| e.is_encrypted()).unwrap_or(true);
        let server = if from.is_empty() { !encrypted && !self.query.words.is_empty() } else { from.starts_with(SERVER) };
        let token = from.get(1..).filter(|t| !t.is_empty()).map(str::to_string);
        // a server that doesn't search (or not now) leaves it to us
        if server && (self.ask_server(token.clone()).await || !from.is_empty()) {
            return;
        }
        if from.is_empty() || from.starts_with(INDEX) {
            let place = token.as_deref().and_then(|t| t.split_once(':')).and_then(|(ts, id)| Some((ts.parse().ok()?, id.parse().ok()?)));
            match self.look_up(place).await {
                Looked::Done => {}
                Looked::Past(t) => self.read_back(Some(t)).await,
                Looked::Nothing => self.read_back(None).await,
            }
            return;
        }
        self.read_back(token).await;
    }

    /// Looks in the index, from this place on.
    async fn look_up(&self, mut place: Option<Place>) -> Looked {
        let name = self.room.room_id().to_string();
        let ask = |place| {
            let i = self.index.lock().unwrap_or_else(|e| e.into_inner());
            let i = i.as_ref()?;
            let reach = i.reach(&name).ok()??;
            Some((reach, i.look(&name, &self.query, place, 500).ok()?))
        };
        let mut names = HashMap::new();
        let mut hits = 0;
        loop {
            let Some((reach, (messages, next))) = ask(place) else { return if hits == 0 { Looked::Nothing } else { self.found(vec![], String::new(), String::new(), true); Looked::Done } };
            // all of what's asked for is older than what's in it: straight there
            if reach.back.as_ref().is_some_and(|b| self.query.until_ms > 0 && self.query.until_ms <= b.1) {
                return Looked::Nothing;
            }
            let mut rows = Vec::new();
            for mut m in messages {
                self.name(&mut m, &mut names).await;
                if self.query.finds((&m).into()) {
                    rows.push(m);
                }
            }
            hits += rows.len();
            place = next;
            let Reach { back, hole, locked } = reach;
            let back = back.filter(|b| b.1 >= self.query.since_ms);
            let past = back.as_ref().filter(|_| next.is_none() && hits < ENOUGH);
            let end = past.is_none() && (next.is_none() || hits >= ENOUGH);
            let more = match (next, &back) {
                _ if !end => String::new(),
                (Some((ts, id)), _) => format!("{INDEX}{ts}:{id}"),
                (None, Some((t, _))) => format!("{HISTORY}{t}"),
                (None, None) => String::new(),
            };
            let mut note = Vec::new();
            if let Some((ts, _)) = next.or(back.as_ref().map(|b| (b.1, 0))) {
                note.push(format!("Looked back to {}", time::day_label(ts)));
            }
            if let Some(ts) = hole {
                note.push(format!("some from before {} aren't in the index yet", time::day_label(ts)));
            }
            if locked > 0 {
                note.push(format!("{locked} couldn't be decrypted"));
            }
            self.found(rows, note.join(" · "), more, end);
            if let Some((t, _)) = past {
                return Looked::Past(t.clone());
            }
            if end {
                return Looked::Done;
            }
        }
    }

    fn found(&self, messages: Vec<MessageInfo>, note: String, more: String, done: bool) {
        self.events.send(Event::Found { account: self.account.clone(), room: self.key.clone(), id: self.id, messages, rooms: vec![], note, more, done });
    }

    /// False: the server couldn't, and nothing was sent.
    async fn ask_server(&self, mut token: Option<String>) -> bool {
        let mut names = HashMap::new();
        let mut seen = HashSet::new();
        for page in 0..SERVER_PAGES {
            let r = asking(&self.query, Some(vec![self.room.room_id().to_owned()]), token.take());
            let Ok(res) = self.room.client().send(r).await else {
                if page == 0 {
                    return false;
                }
                self.found(vec![], "The server stopped answering".into(), String::new(), true);
                return true;
            };
            let res = res.search_categories.room_events;
            let mut rows = Vec::new();
            let mut last = u64::MAX;
            for raw in res.results.iter().filter_map(|x| x.result.as_ref()) {
                let Some(Row::Message(mut m)) = row(raw.json().get(), &self.me) else { continue };
                last = last.min(m.ts_ms);
                if seen.insert(m.id.clone()) {
                    self.name(&mut m, &mut names).await;
                    if self.query.allows((&*m).into()) {
                        rows.push(*m);
                    }
                }
            }
            token = res.next_batch.filter(|_| last >= self.query.since_ms);
            let end = page + 1 == SERVER_PAGES || token.is_none();
            let more = token.as_ref().filter(|_| end).map(|t| format!("{SERVER}{t}")).unwrap_or_default();
            self.found(rows, String::new(), more, end);
            if end {
                break;
            }
        }
        true
    }

    /// Reads the history back from `token` (None: the latest, or where the query's days end).
    async fn read_back(&self, mut token: Option<String>) {
        if token.is_none() && self.query.until_ms > 0 {
            token = self.token_at(self.query.until_ms).await;
        }
        let mut names = HashMap::new();
        // (an edit comes before what it edits, reading back: that's what the message says now)
        let mut seen = HashSet::new();
        let (mut hits, mut locked) = (0, 0);
        for page in 1..=PAGES {
            let mut o = MessagesOptions::backward();
            o.from = token.clone();
            o.limit = UInt::from(100u32);
            let res = match self.room.messages(o).await {
                Ok(r) => r,
                Err(e) => {
                    let more = token.map(|t| format!("{HISTORY}{t}")).unwrap_or_default();
                    self.found(vec![], format!("Stopped: {}", crate::short_err(&e.to_string())), more, true);
                    return;
                }
            };
            let mut rows = Vec::new();
            let mut last = 0;
            for e in &res.chunk {
                let Some(Row::Message(mut m)) = row(e.raw().json().get(), &self.me) else { continue };
                last = m.ts_ms;
                locked += usize::from(m.kind == MsgKind::Undecryptable);
                if seen.insert(m.id.clone()) {
                    self.name(&mut m, &mut names).await;
                    if self.query.finds((&*m).into()) {
                        rows.push(*m);
                    }
                }
            }
            hits += rows.len();
            // (a page with no messages in it still says there are older ones by its token)
            token = res.end.filter(|_| last == 0 || last >= self.query.since_ms);
            let end = token.is_none() || page == PAGES || hits >= ENOUGH;
            let mut note = if token.is_none() { String::new() } else if last > 0 { format!("Looked back to {}", time::day_label(last)) } else { "Looking…".into() };
            if locked > 0 {
                let l = format!("{locked} couldn't be decrypted");
                note = if note.is_empty() { l } else { format!("{note} · {l}") };
            }
            let more = token.as_ref().filter(|_| end).map(|t| format!("{HISTORY}{t}")).unwrap_or_default();
            self.found(rows, note, more, end);
            if end {
                return;
            }
        }
    }

    /// The place in the history just after the last message before this moment.
    async fn token_at(&self, ts_ms: u64) -> Option<String> {
        let ts = MilliSecondsSinceUnixEpoch(UInt::new(ts_ms)?);
        let event = self.room.client().send(AtRequest::until(self.room.room_id().to_owned(), ts)).await.ok()?.event_id;
        self.room.event_with_context(&event, true, UInt::from(1u32), None).await.ok()?.next_batch_token
    }

    async fn name(&self, m: &mut MessageInfo, names: &mut HashMap<String, (String, String)>) {
        name(&self.room, m, names).await;
    }
}

/// The sender's name and picture in the room.
async fn name(room: &Room, m: &mut MessageInfo, names: &mut HashMap<String, (String, String)>) {
    if !names.contains_key(&m.sender_id) {
        let who = match <&UserId>::try_from(m.sender_id.as_str()) {
            Ok(id) => room.get_member_no_sync(id).await.ok().flatten(),
            Err(_) => None,
        };
        let who = who.map(|w| (w.name().to_string(), w.avatar_url().map(|u| u.to_string()).unwrap_or_default()));
        names.insert(m.sender_id.clone(), who.unwrap_or_else(|| (m.sender.clone(), String::new())));
    }
    (m.sender, m.sender_avatar) = names[&m.sender_id].clone();
}

/// The server asked for the query's words, the latest first (`rooms` None: in every room).
fn asking(query: &Search, rooms: Option<Vec<OwnedRoomId>>, from: Option<String>) -> Request {
    let mut c = Criteria::new(query.words.join(" "));
    c.keys = Some(vec![SearchKeys::ContentBody]);
    c.order_by = Some(OrderBy::Recent);
    c.filter.rooms = rooms;
    c.event_context.before_limit = UInt::from(0u32);
    c.event_context.after_limit = UInt::from(0u32);
    let mut categories = Categories::new();
    categories.room_events = Some(c);
    let mut r = Request::new(categories);
    r.next_batch = from;
    r
}

/// Every chat searched at once: the server looks in those that aren't encrypted, the index has
/// the others. No history is read back, so a chat the index hasn't come to is left out.
pub struct Everywhere {
    pub client: Client,
    pub query: Search,
    pub id: u32,
    pub me: OwnedUserId,
    pub events: Events,
    pub account: String,
    pub index: Shared,
    /// The rooms that aren't in the index as you asked for that.
    pub left_out: HashSet<String>,
}

/// Where the next stretch of one starts: messages before `before`, the server's results on from
/// `server` (None: it has no more; an empty token: from its first).
#[derive(Debug, PartialEq)]
struct Stretch {
    before: u64,
    server: Option<String>,
}

impl Stretch {
    fn parse(from: &str) -> Stretch {
        let Some((before, server)) = from.split_once('|') else { return Stretch { before: i64::MAX as u64, server: Some(String::new()) } };
        Stretch { before: before.parse().unwrap_or(i64::MAX as u64), server: server.strip_prefix('+').map(str::to_string) }
    }

    fn text(&self) -> String {
        format!("{}|{}", self.before, self.server.as_ref().map(|t| format!("+{t}")).unwrap_or_default())
    }
}

impl Everywhere {
    pub async fn run(self, from: String) {
        let Stretch { before, server } = Stretch::parse(&from);
        // the chats asked for by name
        let mut only = None;
        if !self.query.rooms.is_empty() {
            let mut v = Vec::new();
            for r in self.client.joined_rooms() {
                if r.display_name().await.is_ok_and(|n| self.query.wants_room(&n.to_string())) {
                    v.push(r.room_id().to_owned());
                }
            }
            if v.is_empty() {
                let note = format!("No chat is called “{}”", self.query.rooms.join("” or “"));
                self.events.send(Event::Found { account: self.account.clone(), room: String::new(), id: self.id, messages: vec![], rooms: vec![], note, more: String::new(), done: true });
                return;
            }
            only = Some(v);
        }
        let mut notes: Vec<String> = Vec::new();
        let mut found: Vec<(String, MessageInfo)> = Vec::new();
        // the server's pages: what each was asked with, and how far back it came
        let mut pages: Vec<(String, u64)> = Vec::new();
        let mut next = server.filter(|_| !self.query.words.is_empty());
        while let Some(token) = next.take() {
            let r = asking(&self.query, only.clone(), Some(token.clone()).filter(|t| !t.is_empty()));
            let res = match self.client.send(r).await {
                Ok(r) => r.search_categories.room_events,
                Err(e) => {
                    notes.push(format!("The server didn't search the chats that aren't encrypted: {}", crate::short_err(&e.to_string())));
                    break;
                }
            };
            let mut last = u64::MAX;
            for raw in res.results.iter().filter_map(|x| x.result.as_ref()) {
                let Some(Row::Message(m)) = row(raw.json().get(), &self.me) else { continue };
                last = last.min(m.ts_ms);
                if let Ok(Some(room)) = raw.get_field::<String>("room_id") {
                    found.push((room, *m));
                }
            }
            pages.push((token, last));
            next = res.next_batch.filter(|_| last >= self.query.since_ms);
            if found.len() >= ENOUGH || pages.len() == SERVER_PAGES {
                break;
            }
        }
        // (it told all it has down to here)
        let server_to = if next.is_some() { pages.last().map_or(0, |p| p.1) } else { 0 };
        let mut names: HashMap<String, HashMap<String, (String, String)>> = HashMap::new();
        let mut rows: Vec<(String, MessageInfo)> = Vec::new();
        for (room, m) in found {
            self.take(room, m, before, true, &mut names, &mut rows).await;
        }
        // the index
        let mut index_to = 0;
        let mut place: Option<Place> = Some((before, 0));
        let mut hits = 0;
        let state = {
            let i = self.index.lock().unwrap_or_else(|e| e.into_inner());
            i.as_ref().and_then(|i| i.stats().ok())
        };
        while state.is_some() && place.is_some() {
            let looked = {
                let i = self.index.lock().unwrap_or_else(|e| e.into_inner());
                i.as_ref().and_then(|i| i.look_everywhere(&self.query, place, 500).ok())
            };
            let Some((messages, on)) = looked else { break };
            let had = rows.len();
            for (room, m) in messages.into_iter().filter(|(r, _)| only.as_ref().is_none_or(|o| o.iter().any(|x| x.as_str() == r))) {
                self.take(room, m, before, false, &mut names, &mut rows).await;
            }
            hits += rows.len() - had;
            place = on;
            if hits >= ENOUGH {
                index_to = place.map_or(0, |p| p.0);
                break;
            }
        }
        // both told all they have down to here: the rest comes with the next stretch, in order
        let to = server_to.max(index_to);
        rows.retain(|(_, m)| m.ts_ms >= to);
        rows.sort_by(|a, b| b.1.ts_ms.cmp(&a.1.ts_ms));
        let mut seen = HashSet::new();
        rows.retain(|(_, m)| seen.insert(m.id.clone()));
        match state {
            None => notes.push("Encrypted chats aren't searched: that needs the search index (Settings, Accounts & profiles)".into()),
            Some(s) if s.waiting > 0 => notes.push(format!("The index is still reading {} encrypted chat{}", s.waiting, if s.waiting == 1 { "" } else { "s" })),
            _ => {}
        }
        let out = self.client.joined_rooms().iter().filter(|r| self.left_out.contains(r.room_id().as_str()) && only.as_ref().is_none_or(|o| o.iter().any(|x| x == r.room_id()))).count();
        if state.is_some() && out > 0 {
            notes.push(format!("{out} chat{} you left out of the index {} searched", if out == 1 { "" } else { "s" }, if out == 1 { "isn't" } else { "aren't" }));
        }
        if self.query.words.is_empty() {
            notes.push("Chats that aren't encrypted are searched only for words".into());
        }
        let more = if to == 0 {
            String::new()
        } else {
            // from the first page with something older than that
            let server = pages.iter().find(|p| p.1 < to).map(|p| p.0.clone()).or(next);
            Stretch { before: to, server }.text()
        };
        let (rooms, messages) = rows.into_iter().unzip();
        self.events.send(Event::Found { account: self.account.clone(), room: String::new(), id: self.id, messages, rooms, note: notes.join(" · "), more, done: true });
    }

    /// Keeps the message if it's asked for. `words`: the server has looked for them.
    async fn take(&self, room: String, mut m: MessageInfo, before: u64, words: bool, names: &mut HashMap<String, HashMap<String, (String, String)>>, rows: &mut Vec<(String, MessageInfo)>) {
        if m.ts_ms >= before {
            return;
        }
        // (one you left has nothing to open)
        let Some(r) = <OwnedRoomId>::try_from(room.as_str()).ok().and_then(|id| self.client.get_room(&id)).filter(|r| r.state() == matrix_sdk::RoomState::Joined) else { return };
        name(&r, &mut m, names.entry(room.clone()).or_default()).await;
        let wanted = if words { self.query.allows((&m).into()) } else { self.query.finds((&m).into()) };
        if wanted {
            rows.push((room, m));
        }
    }
}

/// What an event of the history is to a search.
pub enum Row {
    Message(Box<MessageInfo>),
    /// This event was deleted.
    Deleted(String),
}

/// An event of the history as a message, or what it deleted; None for anything else. An edit
/// is the message it edits, as it says it now.
pub fn row(json: &str, me: &UserId) -> Option<Row> {
    #[derive(Deserialize)]
    struct Ev {
        #[serde(rename = "type")]
        kind: String,
        event_id: String,
        sender: OwnedUserId,
        origin_server_ts: u64,
        content: serde_json::Value,
        redacts: Option<String>,
    }
    let e: Ev = serde_json::from_str(json).ok()?;
    if e.kind == "m.room.redaction" {
        // (newer rooms have it in the content)
        return e.redacts.or_else(|| Some(e.content.get("redacts")?.as_str()?.to_string())).map(Row::Deleted);
    }
    let mut m = MessageInfo {
        id: e.event_id,
        sender: e.sender.localpart().to_string(),
        sender_id: e.sender.to_string(),
        ts_ms: e.origin_server_ts,
        own: e.sender == me,
        ..Default::default()
    };
    match e.kind.as_str() {
        "m.room.message" => {
            let relates = e.content.get("m.relates_to");
            let content = if relates.and_then(|r| r.get("rel_type")).and_then(|t| t.as_str()) == Some("m.replace") {
                m.id = relates?.get("event_id")?.as_str()?.to_string();
                m.edited = true;
                e.content.get("m.new_content")?.clone()
            } else {
                e.content
            };
            let c: RoomMessageEventContent = serde_json::from_value(content).ok()?;
            m.mentions_me = c.mentions.as_ref().is_some_and(|x| x.room || x.user_ids.contains(me));
            fill_from(&mut m, &c.msgtype);
            m.text = strip_reply_fallback(&m.text).to_string();
        }
        "m.sticker" => {
            let c = serde_json::from_value(e.content).ok()?;
            m.media = media::info_of(&media::Content::Sticker(c));
        }
        // (a deleted one says nothing any more)
        "m.room.encrypted" if e.content.get("algorithm").is_some() => m.kind = MsgKind::Undecryptable,
        _ => return None,
    }
    Some(Row::Message(Box::new(m)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stretches() {
        let s = |before, server: Option<&str>| Stretch { before, server: server.map(str::to_string) };
        assert_eq!(Stretch::parse(""), s(i64::MAX as u64, Some("")));
        for x in [s(5, None), s(5, Some("")), s(5, Some("a|b+c"))] {
            assert_eq!(Stretch::parse(&x.text()), x);
        }
    }

    #[test]
    fn rows() {
        let me = matrix_sdk::ruma::user_id!("@me:x.org");
        let any = |kind: &str, content: serde_json::Value| {
            row(&serde_json::json!({"type": kind, "event_id": "$1", "sender": "@ana:x.org", "origin_server_ts": 5, "content": content}).to_string(), me)
        };
        let ev = |kind: &str, content: serde_json::Value| match any(kind, content) {
            Some(Row::Message(m)) => Some(*m),
            _ => None,
        };
        let m = ev("m.room.message", serde_json::json!({"msgtype": "m.text", "body": "> <@me:x.org> old\n\nnew", "m.mentions": {"user_ids": ["@me:x.org"]}})).unwrap();
        assert_eq!((m.id.as_str(), m.sender.as_str(), m.text.as_str(), m.mentions_me, m.own, m.ts_ms), ("$1", "ana", "new", true, false, 5));
        let m = ev(
            "m.room.message",
            serde_json::json!({"msgtype": "m.text", "body": "* now", "m.new_content": {"msgtype": "m.text", "body": "now"}, "m.relates_to": {"rel_type": "m.replace", "event_id": "$0"}}),
        )
        .unwrap();
        assert_eq!((m.id.as_str(), m.text.as_str(), m.edited), ("$0", "now", true));
        let m = ev("m.room.message", serde_json::json!({"msgtype": "m.file", "body": "plan.pdf", "url": "mxc://x/y"})).unwrap();
        assert_eq!((m.file_name.as_str(), m.media.map(|x| x.kind)), ("plan.pdf", Some(MediaKind::File)));
        assert_eq!(ev("m.room.encrypted", serde_json::json!({"algorithm": "m.megolm.v1.aes-sha2"})).unwrap().kind, MsgKind::Undecryptable);
        assert!(ev("m.room.encrypted", serde_json::json!({})).is_none());
        assert!(matches!(any("m.room.redaction", serde_json::json!({"redacts": "$0"})), Some(Row::Deleted(id)) if id == "$0"));
        // deleted, or no message at all
        assert!(ev("m.room.message", serde_json::json!({})).is_none() && ev("m.reaction", serde_json::json!({})).is_none());
    }
}
