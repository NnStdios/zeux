//! A server's chat kept on this computer, for a server the user chose it for: Mumble servers
//! keep none, so without it a chat is gone when Zeux closes. One small database per server in
//! the account's folder (`chat-{key}.db`), with the latest messages of each channel and their
//! pictures. It isn't encrypted.

use rusqlite::{params, Connection};
use std::path::{Path, PathBuf};
use zeux_core::MessageInfo;

pub struct Log(Connection);

fn path(dir: &Path, key: u32) -> PathBuf {
    dir.join(format!("chat-{key}.db"))
}

impl Log {
    pub fn open(dir: &Path, key: u32) -> rusqlite::Result<Log> {
        let db = Connection::open(path(dir, key))?;
        db.execute_batch(
            "PRAGMA synchronous = NORMAL;
             CREATE TABLE IF NOT EXISTS message (
                 id INTEGER PRIMARY KEY, channel INTEGER NOT NULL, ts INTEGER NOT NULL, sender TEXT NOT NULL,
                 own INTEGER NOT NULL, mention INTEGER NOT NULL, text TEXT NOT NULL, picture BLOB);
             CREATE INDEX IF NOT EXISTS by_channel ON message (channel, id);
             CREATE TABLE IF NOT EXISTS person (id INTEGER PRIMARY KEY, name TEXT NOT NULL);",
        )?;
        Ok(Log(db))
    }

    /// Whose private chat `id` stands for, in the place of a channel's number.
    pub fn person(&self, id: u32, name: &str) -> rusqlite::Result<()> {
        self.0.prepare_cached("INSERT OR IGNORE INTO person (id, name) VALUES (?, ?)")?.execute(params![id, name])?;
        Ok(())
    }

    pub fn people(&self) -> rusqlite::Result<Vec<(u32, String)>> {
        let mut q = self.0.prepare("SELECT id, name FROM person")?;
        let rows = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect()
    }

    /// Adds a message; only the channel's latest `keep` stay.
    pub fn add(&self, channel: u32, m: &MessageInfo, picture: Option<&[u8]>, keep: usize) -> rusqlite::Result<()> {
        self.0.prepare_cached("INSERT INTO message (channel, ts, sender, own, mention, text, picture) VALUES (?, ?, ?, ?, ?, ?, ?)")?.execute(params![
            channel,
            m.ts_ms as i64,
            m.sender,
            m.own,
            m.mentions_me,
            m.text,
            picture
        ])?;
        self.0
            .prepare_cached("DELETE FROM message WHERE channel = ?1 AND id <= (SELECT id FROM message WHERE channel = ?1 ORDER BY id DESC LIMIT 1 OFFSET ?2)")?
            .execute(params![channel, keep as i64])?;
        Ok(())
    }

    /// The latest message of yours with this text goes: the server refused it.
    pub fn refused(&self, channel: u32, text: &str) -> rusqlite::Result<()> {
        self.0.execute("DELETE FROM message WHERE id = (SELECT max(id) FROM message WHERE channel = ? AND own = 1 AND text = ?)", params![channel, text])?;
        Ok(())
    }

    /// What's kept, the oldest first: the channel, the message (without an id) and its picture.
    pub fn load(&self) -> rusqlite::Result<Vec<(u32, MessageInfo, Option<Vec<u8>>)>> {
        let mut q = self.0.prepare("SELECT channel, ts, sender, own, mention, text, picture FROM message ORDER BY id")?;
        let rows = q.query_map([], |r| {
            let m = MessageInfo { ts_ms: r.get::<_, i64>(1)? as u64, sender: r.get(2)?, own: r.get(3)?, mentions_me: r.get(4)?, text: r.get(5)?, ..Default::default() };
            Ok((r.get(0)?, m, r.get(6)?))
        })?;
        rows.collect()
    }
}

/// Deletes a server's chat. (It fails on Windows while a connection still has it open:
/// `sweep` gets it at the next start.)
pub fn delete(dir: &Path, key: u32) -> bool {
    let _ = std::fs::remove_file(dir.join(format!("chat-{key}.db-journal")));
    match std::fs::remove_file(path(dir, key)) {
        Ok(()) => true,
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    }
}

/// Deletes the chats of servers that aren't among `kept` (their keys).
pub fn sweep(dir: &Path, kept: &[u32]) {
    for f in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = f.file_name().to_string_lossy().into_owned();
        let key = name.strip_prefix("chat-").and_then(|n| n.strip_suffix(".db")).and_then(|k| k.parse::<u32>().ok());
        if let Some(k) = key.filter(|k| !kept.contains(k)) {
            delete(dir, k);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_latest_of_each_channel() {
        let dir = std::env::temp_dir().join(format!("zeux-chatlog-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let say = |t: &str, own| MessageInfo { sender: "ana".into(), text: t.into(), ts_ms: 1_766_000_000_000, own, ..Default::default() };
        let log = Log::open(&dir, 3).unwrap();
        for t in ["one", "two", "three"] {
            log.add(0, &say(t, false), None, 2).unwrap();
        }
        log.add(7, &say("", true), Some(b"\x89PNG"), 2).unwrap();
        drop(log);
        // read back as it was, also after closing
        let kept = Log::open(&dir, 3).unwrap().load().unwrap();
        let flat: Vec<_> = kept.iter().map(|(c, m, p)| (*c, m.text.as_str(), m.own, p.as_deref())).collect();
        assert_eq!(flat, [(0, "two", false, None), (0, "three", false, None), (7, "", true, Some(&b"\x89PNG"[..]))]);
        assert_eq!((kept[0].1.sender.as_str(), kept[0].1.ts_ms), ("ana", 1_766_000_000_000));
        // a kept server's stays, another's goes; nothing else in the folder is touched
        std::fs::write(dir.join("account.toml"), "").unwrap();
        sweep(&dir, &[3]);
        assert!(path(&dir, 3).exists());
        sweep(&dir, &[4]);
        assert!(!path(&dir, 3).exists() && dir.join("account.toml").exists());
        assert!(delete(&dir, 3));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
