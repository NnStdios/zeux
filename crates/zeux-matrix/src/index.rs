//! A search index of the account's encrypted rooms (Settings → Accounts → Privacy, off until
//! it's turned on): the server can't search those, so without it every search reads the history
//! back again. It's a small database in the account's folder (`search.db`) with each message's
//! text, not encrypted itself. New messages come into it with the syncs; older ones are read
//! back slowly, one page of one room at a time and the latest first, so the last months of
//! every room are there soon and the rest follows. Where it got to is kept, so it goes on
//! after a restart.

use crate::search::{Row, row};
use matrix_sdk::room::MessagesOptions;
use matrix_sdk::ruma::{OwnedEventId, OwnedRoomId, OwnedUserId, UInt};
use matrix_sdk::{Client, Room};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use zeux_core::search::Search;
use zeux_core::*;

/// Between two pages (100 messages each): about 100,000 messages an hour.
const PAUSE: Duration = Duration::from_secs(3);
/// After an error; the server may be busy or away.
const AFTER_ERROR: Duration = Duration::from_secs(60);
/// On a metered network: how often to look whether it still is.
const HELD: Duration = Duration::from_secs(60);
/// A message that couldn't be decrypted is asked for again after this long each time (its key
/// often comes a moment later, or from the backup), then left alone.
const AGAIN: [u64; 4] = [60, 15 * 60, 4 * 3600, 48 * 3600];
/// Once the keys come, a room with this many unread messages is read again from the start:
/// it's far fewer requests than one for each.
const MANY: u32 = 50;

/// The account's index, while it's on.
pub type Shared = Arc<Mutex<Option<Index>>>;

pub fn path(dir: &Path) -> PathBuf {
    dir.join("search.db")
}

/// The rooms left out of the index, one a line. Not in the database: it stays when that's deleted.
fn skipped_path(dir: &Path) -> PathBuf {
    dir.join("search-skip.txt")
}

pub fn skipped(dir: &Path) -> HashSet<String> {
    std::fs::read_to_string(skipped_path(dir)).unwrap_or_default().lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_string).collect()
}

/// Leaves a room out of the index and deletes what's in it of the room, or takes it in again.
/// Takes a moment for a big room.
pub fn skip(dir: &Path, shared: &Shared, room: &str, latest: u64, out: bool) -> Result<(), String> {
    // (held to the end: the crawl reads the list with it, so it can't take the room in again)
    let mut on = shared.lock().unwrap_or_else(|e| e.into_inner());
    let mut all = skipped(dir);
    if out { all.insert(room.to_string()) } else { all.remove(room) };
    let mut lines: Vec<String> = all.into_iter().collect();
    lines.sort();
    let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
    std::fs::write(skipped_path(dir), text).map_err(|e| format!("Couldn't save that: {e}"))?;
    let failed = |e: rusqlite::Error| format!("The search index: {e}");
    match on.as_mut() {
        Some(i) if out => i.forget(room).map_err(failed),
        Some(i) => i.adopt(room, latest).map_err(failed),
        // paused: what was kept of the room goes all the same
        None if out && path(dir).exists() => Index::open(dir).and_then(|mut i| i.forget(room)).map_err(failed),
        None => Ok(()),
    }
}

/// Deletes the index (a database's files).
pub fn delete(dir: &Path) {
    for f in ["search.db", "search.db-wal", "search.db-shm", "search.db-journal"] {
        let _ = std::fs::remove_file(dir.join(f));
    }
}

/// A stretch of a room's history that isn't in the index yet: from `token` (None: the latest
/// message) back to a message that is, `until` (""; all the way to the start).
#[derive(Clone, Debug, PartialEq)]
pub struct Gap {
    pub id: i64,
    pub room: String,
    pub token: Option<String>,
    /// About when what's before `token` was sent.
    pub at: u64,
    pub until: String,
}

/// Where a search in the index goes on: before this message (when, its row).
pub type Place = (u64, i64);

pub struct Index(Connection);

type Res<T> = rusqlite::Result<T>;

fn kind_no(k: Option<MediaKind>) -> i64 {
    match k {
        None => 0,
        Some(MediaKind::Image) => 1,
        Some(MediaKind::Sticker) => 2,
        Some(MediaKind::Video) => 3,
        Some(MediaKind::Audio) => 4,
        Some(MediaKind::File) => 5,
    }
}

fn kind_of(n: i64) -> Option<MediaKind> {
    Some(match n {
        1 => MediaKind::Image,
        2 => MediaKind::Sticker,
        3 => MediaKind::Video,
        4 => MediaKind::Audio,
        5 => MediaKind::File,
        _ => return None,
    })
}

/// What the words of a search are looked for in: any alphabet, no accents.
fn look(s: &str) -> String {
    fold::fold(&s.to_lowercase())
}

impl Index {
    pub fn open(dir: &Path) -> Res<Index> {
        Self::made(Connection::open(path(dir))?)
    }

    fn made(db: Connection) -> Res<Index> {
        db.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA secure_delete = ON;
             CREATE TABLE IF NOT EXISTS about (name TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS room (id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE);
             CREATE TABLE IF NOT EXISTS gap (id INTEGER PRIMARY KEY, room INTEGER NOT NULL, token TEXT, at INTEGER NOT NULL, until TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS message (
                 id INTEGER PRIMARY KEY, room INTEGER NOT NULL, event TEXT NOT NULL, ts INTEGER NOT NULL, sender TEXT NOT NULL,
                 own INTEGER NOT NULL, mention INTEGER NOT NULL, media INTEGER NOT NULL, file TEXT NOT NULL, text TEXT NOT NULL,
                 look TEXT NOT NULL, edit INTEGER NOT NULL, locked INTEGER NOT NULL, tries INTEGER NOT NULL DEFAULT 0, again INTEGER NOT NULL DEFAULT 0,
                 UNIQUE (room, event));
             CREATE INDEX IF NOT EXISTS by_time ON message (room, ts, id);
             CREATE INDEX IF NOT EXISTS unread ON message (again) WHERE locked;",
        )?;
        Ok(Index(db))
    }

    fn about(&self, name: &str) -> Res<Option<String>> {
        self.0.query_row("SELECT value FROM about WHERE name = ?", [name], |r| r.get(0)).optional()
    }

    /// Notes something about the index; true when it said something else before.
    fn set_about(&self, name: &str, value: &str) -> Res<bool> {
        let new = self.about(name)?.as_deref() != Some(value);
        if new {
            self.0.execute("INSERT OR REPLACE INTO about VALUES (?, ?)", [name, value])?;
        }
        Ok(new)
    }

    fn room(&self, name: &str) -> Res<Option<i64>> {
        self.0.prepare_cached("SELECT id FROM room WHERE name = ?")?.query_row([name], |r| r.get(0)).optional()
    }

    /// Takes a room in, all of it to be read back; nothing for one already in.
    pub fn adopt(&self, name: &str, latest: u64) -> Res<()> {
        if self.room(name)?.is_none() {
            self.0.execute("INSERT INTO room (name) VALUES (?)", [name])?;
            self.add_gap(self.0.last_insert_rowid(), None, latest, "")?;
        }
        Ok(())
    }

    fn add_gap(&self, room: i64, token: Option<&str>, at: u64, until: &str) -> Res<()> {
        self.0.execute("INSERT INTO gap (room, token, at, until) VALUES (?, ?, ?, ?)", params![room, token, at as i64, until]).map(|_| ())
    }

    /// Messages were missed: what's between `token` (None: now) and the latest one in the
    /// index is still to be read.
    pub fn missed(&self, name: &str, token: Option<&str>, at: u64) -> Res<()> {
        let Some(room) = self.room(name)? else { return Ok(()) };
        // (one that starts at the latest message has it all in it)
        let waits: bool = self.0.query_row("SELECT EXISTS (SELECT 1 FROM gap WHERE room = ? AND token IS NULL)", [room], |r| r.get(0))?;
        if waits {
            return Ok(());
        }
        let newest: Option<String> = self.0.query_row("SELECT event FROM message WHERE room = ? AND edit = 0 ORDER BY ts DESC, id DESC LIMIT 1", [room], |r| r.get(0)).optional()?;
        self.add_gap(room, token, at, &newest.unwrap_or_default())
    }

    /// The rooms in it.
    pub fn rooms(&self) -> Res<Vec<String>> {
        self.0.prepare("SELECT name FROM room")?.query_map([], |r| r.get(0))?.collect()
    }

    pub fn forget(&mut self, name: &str) -> Res<()> {
        let Some(room) = self.room(name)? else { return Ok(()) };
        let t = self.0.transaction()?;
        t.execute("DELETE FROM message WHERE room = ?", [room])?;
        t.execute("DELETE FROM gap WHERE room = ?", [room])?;
        t.execute("DELETE FROM room WHERE id = ?", [room])?;
        t.commit()
    }

    /// Adds what came from a room, in any order. An edit comes before or after what it edits.
    pub fn add(&mut self, name: &str, rows: &[Row]) -> Res<()> {
        let Some(room) = self.room(name)? else { return Ok(()) };
        let t = self.0.transaction()?;
        for r in rows {
            match r {
                Row::Message(m) => add_one(&t, room, m)?,
                Row::Deleted(event) => {
                    t.prepare_cached("DELETE FROM message WHERE room = ? AND event = ?")?.execute(params![room, event])?;
                }
            }
        }
        t.commit()
    }

    /// What to read next: the stretch that starts the latest.
    pub fn next_gap(&self) -> Res<Option<Gap>> {
        self.gap("ORDER BY gap.at DESC, gap.id LIMIT 1", "")
    }

    /// What of a room isn't read yet: back to its start, or (`hole`) between messages that are.
    fn gap_of(&self, name: &str, hole: bool) -> Res<Option<Gap>> {
        self.gap(if hole { "WHERE room.name = ? AND until != '' ORDER BY gap.at DESC LIMIT 1" } else { "WHERE room.name = ? AND until = '' ORDER BY gap.at DESC LIMIT 1" }, name)
    }

    fn gap(&self, which: &str, name: &str) -> Res<Option<Gap>> {
        let mut q = self.0.prepare_cached(&format!("SELECT gap.id, room.name, token, at, until FROM gap JOIN room ON room.id = gap.room {which}"))?;
        let read = |r: &rusqlite::Row| Ok(Gap { id: r.get(0)?, room: r.get(1)?, token: r.get(2)?, at: r.get::<_, i64>(3)? as u64, until: r.get(4)? });
        if name.is_empty() { q.query_row([], read) } else { q.query_row([name], read) }.optional()
    }

    /// A page of a stretch was read: it goes on from `token` (None: it's done).
    pub fn read(&self, gap: &Gap, token: Option<&str>, at: u64) -> Res<()> {
        match token {
            Some(t) => self.0.execute("UPDATE gap SET token = ?, at = ? WHERE id = ?", params![t, at as i64, gap.id])?,
            None => self.0.execute("DELETE FROM gap WHERE id = ?", [gap.id])?,
        };
        Ok(())
    }

    /// Puts a stretch behind the others for now (the server won't give it).
    fn later(&self, gap: &Gap) -> Res<()> {
        self.0.execute("UPDATE gap SET at = MAX(0, (SELECT MIN(at) FROM gap) - 1) WHERE id = ?", [gap.id]).map(|_| ())
    }

    /// A message to ask for again, as it couldn't be decrypted: its room and event.
    fn locked(&self, now: u64) -> Res<Option<(String, String)>> {
        self.0
            .prepare_cached("SELECT room.name, event FROM message JOIN room ON room.id = message.room WHERE locked AND tries < ? AND again <= ? ORDER BY again LIMIT 1")?
            .query_row(params![AGAIN.len() as i64, now as i64], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()
    }

    /// It was asked for: what it is, or (None) still locked.
    fn asked(&mut self, room: &str, event: &str, got: Option<Row>, now: u64) -> Res<()> {
        let Some(id) = self.room(room)? else { return Ok(()) };
        if let Some(r) = got {
            // (an edit is kept as what it edits)
            self.0.execute("DELETE FROM message WHERE room = ? AND event = ? AND locked", params![id, event])?;
            return self.add(room, &[r]);
        }
        let tries: usize = self.0.query_row("SELECT tries FROM message WHERE room = ? AND event = ?", params![id, event], |r| r.get::<_, i64>(0)).optional()?.unwrap_or(0) as usize;
        let again = now + 1000 * AGAIN[(tries + 1).min(AGAIN.len() - 1)];
        self.0.execute("UPDATE message SET tries = tries + 1, again = ? WHERE room = ? AND event = ?", params![again as i64, id, event]).map(|_| ())
    }

    /// Whether the account can read its old messages' keys now. When it only just can, what
    /// was locked is read again.
    pub fn keys(&mut self, have: bool) -> Res<()> {
        if !self.set_about("keys", if have { "1" } else { "0" })? || !have {
            return Ok(());
        }
        let many: Vec<String> = self
            .0
            .prepare("SELECT room.name FROM message JOIN room ON room.id = message.room WHERE locked GROUP BY message.room HAVING COUNT(*) >= ?")?
            .query_map([MANY], |r| r.get(0))?
            .collect::<Res<_>>()?;
        for r in &many {
            // (the crawl takes it in again)
            self.forget(r)?;
        }
        self.0.execute("UPDATE message SET tries = 0, again = 0 WHERE locked", []).map(|_| ())
    }

    /// The messages of a room a search may want, the latest first, at most `limit` rows read
    /// before `from`; and where to go on (None: that's all).
    pub fn look(&self, name: &str, q: &Search, from: Option<Place>, limit: usize) -> Res<(Vec<MessageInfo>, Option<Place>)> {
        let Some(room) = self.room(name)? else { return Ok((vec![], None)) };
        let (found, next) = self.look_in(Some(room), q, from, limit)?;
        Ok((found.into_iter().map(|f| f.1).collect(), next))
    }

    /// The same in every room, each message with its room.
    pub fn look_everywhere(&self, q: &Search, from: Option<Place>, limit: usize) -> Res<(Vec<(String, MessageInfo)>, Option<Place>)> {
        self.look_in(None, q, from, limit)
    }

    fn look_in(&self, room: Option<i64>, q: &Search, from: Option<Place>, limit: usize) -> Res<(Vec<(String, MessageInfo)>, Option<Place>)> {
        let (ts, id) = from.unwrap_or((i64::MAX as u64, i64::MAX));
        let until = if q.until_ms == 0 { i64::MAX as u64 } else { q.until_ms };
        let mut sql = "SELECT m.id, event, ts, sender, own, mention, media, file, text, edit, r.name FROM message m JOIN room r ON r.id = m.room
             WHERE NOT locked AND ts >= ?2 AND ts < ?3 AND (ts, m.id) < (?4, ?5) AND "
            .to_string();
        sql.push_str(if room.is_some() { "m.room = ?1" } else { "?1 IS NULL" });
        let mut args: Vec<Box<dyn rusqlite::ToSql>> = vec![Box::new(room), Box::new(q.since_ms as i64), Box::new(until as i64), Box::new(ts as i64), Box::new(id)];
        for w in &q.words {
            args.push(Box::new(look(w)));
            sql.push_str(&format!(" AND instr(look, ?{}) > 0", args.len()));
        }
        sql.push_str(&format!(" ORDER BY ts DESC, m.id DESC LIMIT {limit}"));
        let mut last = None;
        let mut s = self.0.prepare_cached(&sql)?;
        let found = s.query_map(rusqlite::params_from_iter(args.iter()), |r| {
            let sender_id: String = r.get(3)?;
            let m = MessageInfo {
                id: r.get(1)?,
                ts_ms: r.get::<_, i64>(2)? as u64,
                sender: sender_id.trim_start_matches('@').split(':').next().unwrap_or_default().to_string(),
                sender_id,
                own: r.get(4)?,
                mentions_me: r.get(5)?,
                media: kind_of(r.get(6)?).map(|kind| MediaInfo { kind, ..Default::default() }),
                file_name: r.get(7)?,
                text: r.get(8)?,
                edited: r.get::<_, i64>(9)? > 0,
                ..Default::default()
            };
            last = Some((m.ts_ms, r.get(0)?));
            Ok((r.get(10)?, m))
        })?;
        let found: Vec<(String, MessageInfo)> = found.collect::<Res<_>>()?;
        let next = last.filter(|_| found.len() == limit);
        Ok((found, next))
    }

    /// How far the index goes for a room, for a search in it. None: not at all yet.
    pub fn reach(&self, name: &str) -> Res<Option<Reach>> {
        let Some(room) = self.room(name)? else { return Ok(None) };
        let back = self.gap_of(name, false)?;
        if back.as_ref().is_some_and(|g| g.token.is_none()) {
            return Ok(None);
        }
        let locked = self.0.query_row("SELECT COUNT(*) FROM message WHERE room = ? AND locked", [room], |r| r.get::<_, i64>(0))? as usize;
        Ok(Some(Reach { back: back.and_then(|g| Some((g.token?, g.at))), hole: self.gap_of(name, true)?.map(|g| g.at), locked }))
    }

    pub fn stats(&self) -> Res<IndexState> {
        let one = |sql: &str| self.0.query_row(sql, [], |r| r.get::<_, Option<i64>>(0)).map(|n| n.unwrap_or(0).max(0) as u64);
        Ok(IndexState {
            messages: one("SELECT COUNT(*) FROM message WHERE NOT locked")?,
            bytes: one("PRAGMA page_count")? * one("PRAGMA page_size")?,
            waiting: one("SELECT COUNT(DISTINCT room) FROM gap")? as u32,
            back_to_ms: one("SELECT MAX(at) FROM gap")?,
            held: false,
        })
    }
}

/// How far the index goes for a room.
pub struct Reach {
    /// Where the history goes on that isn't in it (a token, and about when that is); None: it
    /// goes to the start.
    pub back: Option<(String, u64)>,
    /// Some later messages aren't in it yet either: about when.
    pub hole: Option<u64>,
    /// Messages in it that couldn't be decrypted.
    pub locked: usize,
}

fn add_one(db: &Connection, room: i64, m: &MessageInfo) -> Res<()> {
    let now: Option<(i64, String, i64, bool)> = db
        .prepare_cached("SELECT id, sender, edit, locked FROM message WHERE room = ? AND event = ?")?
        .query_row(params![room, m.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .optional()?;
    let is_locked = m.kind == MsgKind::Undecryptable;
    let edit = if m.edited { m.ts_ms as i64 } else { 0 };
    if let Some((id, sender, edited, was_locked)) = now {
        let same = sender == m.sender_id;
        if is_locked || (m.edited && !same && !was_locked) {
            return Ok(());
        }
        if !was_locked {
            if m.edited {
                if edit >= edited {
                    db.prepare_cached("UPDATE message SET mention = ?, media = ?, file = ?, text = ?, look = ?, edit = ? WHERE id = ?")?.execute(params![
                        m.mentions_me,
                        kind_no(m.media.as_ref().map(|x| x.kind)),
                        m.file_name,
                        m.text,
                        look(&format!("{}\n{}", m.text, m.file_name)),
                        edit,
                        id
                    ])?;
                }
                return Ok(());
            }
            if edited == 0 {
                return Ok(());
            }
            if same {
                // the message an edit already told of: it was sent then
                db.prepare_cached("UPDATE message SET ts = ? WHERE id = ?")?.execute(params![m.ts_ms as i64, id])?;
                return Ok(());
            }
            // (someone else's "edit" of it, which isn't one)
        }
        db.prepare_cached("DELETE FROM message WHERE id = ?")?.execute([id])?;
    }
    db.prepare_cached("INSERT INTO message (room, event, ts, sender, own, mention, media, file, text, look, edit, locked, again) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)")?.execute(params![
        room,
        m.id,
        m.ts_ms as i64,
        m.sender_id,
        m.own,
        m.mentions_me,
        kind_no(m.media.as_ref().map(|x| x.kind)),
        m.file_name,
        m.text,
        look(&format!("{}\n{}", m.text, m.file_name)),
        edit,
        is_locked,
        if is_locked { (time::now_ms() + 1000 * AGAIN[0]) as i64 } else { 0 }
    ])?;
    Ok(())
}

// ------------------------------------------------------------------ filling it

/// Fills an account's index while it's on, until it's dropped (the account is turned off).
pub struct Filling(tokio::task::JoinHandle<()>);

impl Filling {
    /// Starts before the first sync, so none of what that brings is missed.
    pub fn start(client: &Client, me: &OwnedUserId, dir: &Path, events: Events, account: &str, shared: &Shared) -> Filling {
        let updates = client.subscribe_to_all_room_updates();
        let f = Filler { client: client.clone(), me: me.clone(), dir: dir.to_path_buf(), events, account: account.to_string(), shared: shared.clone(), held: Default::default() };
        Filling(tokio::spawn(f.run(updates)))
    }
}

impl Drop for Filling {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct Filler {
    client: Client,
    me: OwnedUserId,
    dir: PathBuf,
    events: Events,
    account: String,
    shared: Shared,
    /// Waiting for a network that isn't metered.
    held: std::sync::atomic::AtomicBool,
}

type Updates = tokio::sync::broadcast::Receiver<matrix_sdk::sync::RoomUpdates>;

impl Filler {
    /// Does something with the index, if it's on and the database lets it.
    fn with<T>(&self, f: impl FnOnce(&mut Index) -> Res<T>) -> Option<T> {
        f(self.shared.lock().unwrap_or_else(|e| e.into_inner()).as_mut()?).ok()
    }

    fn tell(&self) {
        let mut state = self.with(|i| i.stats()).unwrap_or_default();
        state.held = self.held.load(std::sync::atomic::Ordering::Relaxed);
        self.events.send(Event::SearchIndex { account: self.account.clone(), state });
    }

    /// Whether reading back waits (a metered network); Settings hears when that changes.
    async fn waits(&self) -> bool {
        let now = tokio::task::spawn_blocking(zeux_core::metered).await.unwrap_or(false);
        if self.held.swap(now, std::sync::atomic::Ordering::Relaxed) != now {
            self.tell();
        }
        now
    }

    async fn run(self, mut updates: Updates) {
        let mut on = watch_indexing();
        loop {
            let want = *on.borrow_and_update();
            if want != Indexing::On {
                let had = self.shared.lock().unwrap_or_else(|e| e.into_inner()).take();
                if want == Indexing::Deleted {
                    drop(had);
                    delete(&self.dir);
                } else if let Some(i) = had.or_else(|| path(&self.dir).exists().then(|| Index::open(&self.dir).ok()).flatten()) {
                    // what comes while it's off isn't in it
                    let _ = i.set_about("off", "1");
                    self.events.send(Event::SearchIndex { account: self.account.clone(), state: i.stats().unwrap_or_default() });
                }
                if want == Indexing::Deleted {
                    self.tell();
                }
                loop {
                    tokio::select! {
                        r = on.changed() => { if r.is_err() { return } break }
                        // (nobody waits for these)
                        u = updates.recv() => if let Err(tokio::sync::broadcast::error::RecvError::Closed) = u { return },
                    }
                }
                continue;
            }
            match Index::open(&self.dir) {
                Ok(i) => *self.shared.lock().unwrap_or_else(|e| e.into_inner()) = Some(i),
                Err(e) => {
                    self.events.send(Event::Notice { account: self.account.clone(), text: format!("The search index can't be opened: {e}") });
                    if on.changed().await.is_err() {
                        return;
                    }
                    continue;
                }
            }
            if self.with(|i| i.set_about("off", "0")) == Some(true) {
                self.missed_all();
            }
            self.adopt();
            self.tell();
            if !self.fill(&mut on, &mut updates).await {
                return;
            }
        }
    }

    /// Until it's turned off (true) or the account is gone.
    async fn fill(&self, on: &mut tokio::sync::watch::Receiver<Indexing>, updates: &mut Updates) -> bool {
        use tokio::sync::broadcast::error::RecvError;
        // (the first page once the first sync is through)
        let mut next = tokio::time::Instant::now() + PAUSE;
        let mut step = 0u32;
        loop {
            tokio::select! {
                r = on.changed() => return r.is_ok(),
                u = updates.recv() => match u {
                    Ok(u) => self.arrived(u),
                    Err(RecvError::Lagged(_)) => self.missed_all(),
                    Err(RecvError::Closed) => return false,
                },
                () = tokio::time::sleep_until(next) => {
                    step = step.wrapping_add(1);
                    let wait = self.step(step).await;
                    next = tokio::time::Instant::now() + wait;
                }
            }
        }
    }

    fn missed_all(&self) {
        let now = time::now_ms();
        self.with(|i| i.rooms()?.iter().try_for_each(|r| i.missed(r, None, now)));
    }

    /// Takes in the encrypted rooms that aren't in it.
    fn adopt(&self) {
        let rooms: Vec<(String, u64)> = self
            .client
            .joined_rooms()
            .iter()
            .filter(|r| r.encryption_state().is_encrypted() && !r.is_space())
            .map(|r| (r.room_id().to_string(), r.latest_event_timestamp().map_or(0, |t| t.get().into())))
            .collect();
        self.with(|i| {
            let out = skipped(&self.dir);
            rooms.iter().filter(|(r, _)| !out.contains(r)).try_for_each(|(r, at)| i.adopt(r, *at))
        });
    }

    /// What a sync brought.
    fn arrived(&self, u: matrix_sdk::sync::RoomUpdates) {
        let known: HashSet<String> = self.with(|i| i.rooms()).unwrap_or_default().into_iter().collect();
        for id in u.left.keys().filter(|id| known.contains(id.as_str())) {
            self.with(|i| i.forget(id.as_str()));
        }
        for (id, j) in u.joined.iter().filter(|(id, _)| known.contains(id.as_str())) {
            let rows: Vec<Row> = j.timeline.events.iter().filter_map(|e| row(e.raw().json().get(), &self.me)).collect();
            let first = rows.iter().filter_map(|r| if let Row::Message(m) = r { Some(m.ts_ms) } else { None }).min().unwrap_or_else(time::now_ms);
            self.with(|i| {
                if j.timeline.limited {
                    i.missed(id.as_str(), j.timeline.prev_batch.as_deref(), first)?;
                }
                i.add(id.as_str(), &rows)
            });
        }
    }

    /// One request; how long to wait for the next.
    async fn step(&self, n: u32) -> Duration {
        let now = time::now_ms();
        let gap = self.with(|i| i.next_gap()).flatten();
        // now and then one that couldn't be read, or when there's nothing else to do
        if gap.is_none() || n % 5 == 0 {
            if let Some((room, event)) = self.with(|i| i.locked(now)).flatten() {
                let got = self.again(&room, &event).await;
                self.with(|i| i.asked(&room, &event, got, now));
                return PAUSE;
            }
        }
        let Some(gap) = gap else {
            // done, until a room joined or encrypted since
            self.adopt();
            if n % 10 == 0 {
                self.tell();
            }
            return if self.with(|i| i.next_gap()).flatten().is_some() { PAUSE } else { 10 * PAUSE };
        };
        // (new messages still come in: they're here anyway)
        if self.waits().await {
            return HELD;
        }
        let Some(room) = OwnedRoomId::try_from(gap.room.as_str()).ok().and_then(|id| self.client.get_room(&id)).filter(|r| r.state() == matrix_sdk::RoomState::Joined) else {
            self.with(|i| i.forget(&gap.room));
            return Duration::ZERO;
        };
        let mut o = MessagesOptions::backward();
        o.from = gap.token.clone();
        o.limit = UInt::from(100u32);
        let page = match room.messages(o).await {
            Ok(p) => p,
            Err(e) => {
                eprintln!("zeux: search index: {}: {e}", gap.room);
                self.with(|i| i.later(&gap));
                return AFTER_ERROR;
            }
        };
        let rows: Vec<Row> = page.chunk.iter().filter_map(|e| row(e.raw().json().get(), &self.me)).collect();
        let at = rows.iter().filter_map(|r| if let Row::Message(m) = r { Some(m.ts_ms) } else { None }).next_back().unwrap_or(gap.at);
        let there = !gap.until.is_empty() && page.chunk.iter().any(|e| e.event_id().is_some_and(|id| id.as_str() == gap.until));
        self.with(|i| {
            i.add(&gap.room, &rows)?;
            i.read(&gap, page.end.as_deref().filter(|t| !there && gap.token.as_deref() != Some(*t)), at)
        });
        if n % 3 == 0 || page.end.is_none() || there {
            self.adopt();
            self.tell();
        }
        PAUSE
    }

    /// Asks for a message that couldn't be decrypted.
    async fn again(&self, room: &str, event: &str) -> Option<Row> {
        let room: Room = self.client.get_room(&OwnedRoomId::try_from(room).ok()?)?;
        let e = room.event(&OwnedEventId::try_from(event).ok()?, None).await.ok()?;
        let r = row(e.raw().json().get(), &self.me);
        match r {
            Some(Row::Message(m)) if m.kind == MsgKind::Undecryptable => None,
            // deleted since, or no message after all
            None => Some(Row::Deleted(event.to_string())),
            r => r,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index() -> Index {
        let i = Index::made(Connection::open_in_memory().unwrap()).unwrap();
        i.adopt("!a", 1000).unwrap();
        i
    }

    fn says(id: &str, ts: u64, text: &str) -> Row {
        Row::Message(Box::new(MessageInfo { id: id.into(), ts_ms: ts, sender_id: "@ana:x.org".into(), text: text.into(), ..Default::default() }))
    }

    fn with(r: Row, f: impl FnOnce(&mut MessageInfo)) -> Row {
        let Row::Message(mut m) = r else { panic!() };
        f(&mut m);
        Row::Message(m)
    }

    fn texts(i: &Index, q: &str) -> Vec<(u64, String)> {
        i.look("!a", &Search::parse(q).unwrap(), None, 100).unwrap().0.into_iter().map(|m| (m.ts_ms, m.text)).collect()
    }

    #[test]
    fn finds_what_was_added() {
        let mut i = index();
        i.add("!a", &[says("$2", 200, "Šta radiš"), says("$1", 100, "ништа"), says("$1", 100, "ништа"), with(says("$3", 300, ""), |m| m.file_name = "plan.pdf".into())]).unwrap();
        // the latest first, in any alphabet, a file by its name; a room that isn't in it has nothing
        assert_eq!(texts(&i, "sta"), [(200, "Šta radiš".to_string()), (100, "ништа".to_string())]);
        assert_eq!(texts(&i, "plan"), [(300, String::new())]);
        i.add("!b", &[says("$9", 900, "sta")]).unwrap();
        assert_eq!((texts(&i, "sta").len(), i.stats().unwrap().messages), (2, 3));
        // page by page
        let q = Search::parse("sta").unwrap();
        let (a, next) = i.look("!a", &q, None, 1).unwrap();
        let (b, _) = i.look("!a", &q, next, 1).unwrap();
        assert_eq!((a[0].id.as_str(), b[0].id.as_str(), b[0].sender.as_str()), ("$2", "$1", "ana"));
        // deleted
        i.add("!a", &[Row::Deleted("$2".into())]).unwrap();
        assert_eq!(texts(&i, "sta"), [(100, "ништа".to_string())]);
        i.forget("!a").unwrap();
        assert_eq!((texts(&i, "sta").len(), i.stats().unwrap()), (0, IndexState { bytes: i.stats().unwrap().bytes, ..Default::default() }));
    }

    #[test]
    fn every_room_at_once() {
        let mut i = index();
        i.adopt("!a:x.org", 100).unwrap();
        i.adopt("!b:x.org", 100).unwrap();
        i.add("!a:x.org", &[says("$1", 10, "the bridge"), says("$2", 30, "a bridge again")]).unwrap();
        i.add("!b:x.org", &[says("$3", 20, "bridge, elsewhere"), says("$4", 25, "nothing")]).unwrap();
        let q = Search::parse("bridge").unwrap();
        let all = |from, limit| i.look_everywhere(&q, from, limit).unwrap();
        let ids = |v: &[(String, MessageInfo)]| v.iter().map(|(r, m)| format!("{r} {}", m.id)).collect::<Vec<_>>();
        let (v, next) = all(None, 2);
        assert_eq!(ids(&v), ["!a:x.org $2", "!b:x.org $3"]);
        assert_eq!(ids(&all(next, 2).0), ["!a:x.org $1"]);
        // from a moment on, whatever had it
        assert_eq!(ids(&all(Some((30, 0)), 9).0), ["!b:x.org $3", "!a:x.org $1"]);
    }

    #[test]
    fn left_out() {
        let dir = std::env::temp_dir().join(format!("zeux-skip-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut i = Index::open(&dir).unwrap();
        i.adopt("!a", 1).unwrap();
        i.adopt("!b", 1).unwrap();
        i.add("!a", &[says("$1", 1, "secret")]).unwrap();
        let shared: Shared = Arc::new(Mutex::new(Some(i)));
        let rooms = || Index::open(&dir).unwrap().rooms().unwrap();
        let messages = || Index::open(&dir).unwrap().stats().unwrap().messages;
        skip(&dir, &shared, "!a", 5, true).unwrap();
        assert_eq!((rooms(), messages(), skipped(&dir)), (vec!["!b".to_string()], 0, HashSet::from(["!a".to_string()])));
        skip(&dir, &shared, "!a", 5, false).unwrap();
        assert_eq!((rooms().len(), skipped(&dir).len()), (2, 0));
        // paused
        *shared.lock().unwrap() = None;
        skip(&dir, &shared, "!b", 5, true).unwrap();
        skip(&dir, &shared, "!a", 5, true).unwrap();
        assert_eq!((rooms().len(), skipped(&dir).len()), (0, 2));
        // the choice stays when the index is deleted
        delete(&dir);
        assert_eq!((path(&dir).exists(), skipped(&dir).len()), (false, 2));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn edits() {
        let edit = |ts, text: &str| with(says("$1", ts, text), |m| m.edited = true);
        // read back: the edit first, then an older one, then the message
        let mut i = index();
        i.add("!a", &[edit(300, "third"), edit(200, "second"), says("$1", 100, "first")]).unwrap();
        assert_eq!((texts(&i, "third"), texts(&i, "first").len(), texts(&i, "second").len()), (vec![(100, "third".to_string())], 0, 0));
        // as they come
        let mut i = index();
        i.add("!a", &[says("$1", 100, "first"), edit(200, "second")]).unwrap();
        assert_eq!(texts(&i, "second"), [(100, "second".to_string())]);
        // someone else's isn't one, whichever comes first
        let other = |r| with(r, |m| m.sender_id = "@eve:x.org".into());
        i.add("!a", &[other(edit(400, "no"))]).unwrap();
        assert_eq!((texts(&i, "no").len(), texts(&i, "second").len()), (0, 1));
        let mut i = index();
        i.add("!a", &[other(edit(400, "no")), says("$1", 100, "first")]).unwrap();
        assert_eq!((texts(&i, "no").len(), texts(&i, "first").len()), (0, 1));
    }

    #[test]
    fn what_is_left_to_read() {
        let mut i = index();
        i.adopt("!b", 2000).unwrap();
        i.adopt("!b", 5000).unwrap();
        assert!(i.reach("!a").unwrap().is_none());
        // the room with the latest message first, then the other
        let g = i.next_gap().unwrap().unwrap();
        assert_eq!((g.room.as_str(), g.at, g.token.clone()), ("!b", 2000, None));
        i.add("!b", &[says("$5", 500, "five")]).unwrap();
        i.read(&g, Some("t1"), 500).unwrap();
        assert_eq!(i.next_gap().unwrap().unwrap().room, "!a");
        assert_eq!(i.reach("!b").unwrap().unwrap().back, Some(("t1".into(), 500)));
        // missed some: a hole down to the latest one there is
        i.missed("!b", Some("t9"), 900).unwrap();
        i.missed("!a", None, 900).unwrap();
        let hole = i.gap_of("!b", true).unwrap().unwrap();
        assert_eq!((hole.token.as_deref(), hole.until.as_str(), i.stats().unwrap().waiting), (Some("t9"), "$5", 2));
        assert_eq!((i.gap_of("!a", true).unwrap(), i.reach("!b").unwrap().unwrap().hole), (None, Some(900)));
        i.read(&hole, None, 0).unwrap();
        // one the server won't give waits behind the others
        let a = i.next_gap().unwrap().unwrap();
        i.later(&a).unwrap();
        assert_eq!((a.room.as_str(), i.next_gap().unwrap().unwrap().room.as_str()), ("!a", "!b"));
    }

    #[test]
    fn keys_that_come_later() {
        let locked = |id: &str, ts| with(says(id, ts, ""), |m| m.kind = MsgKind::Undecryptable);
        let mut i = index();
        let g = i.next_gap().unwrap().unwrap();
        i.read(&g, None, 0).unwrap();
        i.add("!a", &[locked("$1", 100), locked("$2", 200)]).unwrap();
        let soon = time::now_ms();
        assert_eq!((i.locked(soon).unwrap(), i.reach("!a").unwrap().unwrap().locked), (None, 2));
        let later = soon + 61_000;
        let (room, event) = i.locked(later).unwrap().unwrap();
        // still locked: it waits longer; the other one is an edit of a message
        i.asked(&room, &event, None, later).unwrap();
        let (_, other) = i.locked(later).unwrap().unwrap();
        assert_ne!(event, other);
        i.asked(&room, &other, Some(with(says("$0", 200, "now"), |m| m.edited = true)), later).unwrap();
        assert_eq!((i.locked(later).unwrap(), texts(&i, "now").len(), i.reach("!a").unwrap().unwrap().locked), (None, 1, 1));
        // the keys: at once, and only the first time
        i.keys(false).unwrap();
        i.keys(true).unwrap();
        assert!(i.locked(1).unwrap().is_some());
        i.asked("!a", &event, None, later).unwrap();
        i.keys(true).unwrap();
        assert!(i.locked(1).unwrap().is_none());
        // many of them: the room is read again
        let many: Vec<Row> = (0..MANY).map(|n| locked(&format!("$m{n}"), 1)).collect();
        i.add("!a", &many).unwrap();
        i.keys(false).unwrap();
        i.keys(true).unwrap();
        assert!(i.rooms().unwrap().is_empty());
    }

    /// `cargo test --release -p zeux-matrix speed -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn speed() {
        let mut i = index();
        let rows: Vec<Row> = (0..200_000).map(|n| says(&format!("${n}"), n, &format!("message number {n} говори нешто сасвим обично about nothing in particular"))).collect();
        let t = std::time::Instant::now();
        i.add("!a", &rows).unwrap();
        println!("200,000 added in {:?}, {} MB", t.elapsed(), i.stats().unwrap().bytes >> 20);
        for q in ["nesto", "number 7", "nowhere"] {
            let t = std::time::Instant::now();
            let n = i.look("!a", &Search::parse(q).unwrap(), None, 500).unwrap().0.len();
            println!("{q}: {n} in {:?}", t.elapsed());
        }
    }
}
