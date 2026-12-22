//! The room you left on each server: going back to the server opens it again, with the setting
//! on also after a restart (`last_rooms.toml` next to `prefs.toml`). By their IDs: rooms in the order of their
//! activity move, and so does a server on the rail.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Default)]
pub struct LastRooms {
    /// server -> room, and whether it is kept for the next start.
    rooms: BTreeMap<String, (String, bool)>,
    written: String,
}

#[derive(Default, Serialize, Deserialize)]
struct File {
    version: i64,
    #[serde(default)]
    room: BTreeMap<String, String>,
}

fn path() -> Option<PathBuf> {
    Some(crate::prefs::config_dir()?.join("last_rooms.toml"))
}

impl LastRooms {
    pub fn load() -> Self {
        Self::from_text(&path().and_then(|f| std::fs::read_to_string(f).ok()).unwrap_or_default())
    }

    fn from_text(text: &str) -> Self {
        // (nothing to lose in one that can't be read: it is written anew)
        let f: File = toml::from_str(text).unwrap_or_default();
        Self { rooms: f.room.into_iter().map(|(s, r)| (s, (r, true))).collect(), written: text.to_string() }
    }

    pub fn get(&self, server: &str) -> Option<&str> {
        self.rooms.get(server).map(|(r, _)| r.as_str())
    }

    /// `keep`: also for the next start (not a Mumble channel: being in one is being in its
    /// voice, and a start doesn't put you there).
    pub fn set(&mut self, server: &str, room: &str, keep: bool) {
        self.rooms.insert(server.to_string(), (room.to_string(), keep));
    }

    /// The server's own page was opened last.
    pub fn forget(&mut self, server: &str) {
        self.rooms.remove(server);
    }

    fn text(&self) -> String {
        let room = self.rooms.iter().filter(|(_, (_, keep))| *keep).map(|(s, (r, _))| (s.clone(), r.clone())).collect();
        toml::to_string(&File { version: 1, room }).unwrap_or_default()
    }

    /// Writes the file if it changed; `on` false: there is to be none.
    pub fn store(&mut self, on: bool) {
        if !on {
            if !std::mem::take(&mut self.written).is_empty() {
                let _ = path().map(std::fs::remove_file);
            }
            return;
        }
        let text = self.text();
        if text != self.written {
            // (none yet, and nothing to say)
            if !(self.written.is_empty() && self.rooms.values().all(|(_, keep)| !keep)) {
                if let Some(f) = path() {
                    crate::prefs::write_file(&f, &text);
                }
            }
            self.written = text;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kept_by_id() {
        let mut l = LastRooms::default();
        l.set("a1\u{1f}!space:x.org", "!room:x.org", true);
        l.set("m1\u{1f}voice", "4", false);
        l.set("a1\u{1f}!other:x.org", "!gone:x.org", true);
        l.forget("a1\u{1f}!other:x.org");
        assert_eq!(l.get("m1\u{1f}voice"), Some("4"));
        let back = LastRooms::from_text(&l.text());
        assert_eq!(back.get("a1\u{1f}!space:x.org"), Some("!room:x.org"));
        // a Mumble channel isn't joined at the next start, and the server's own page is that
        assert_eq!((back.get("m1\u{1f}voice"), back.get("a1\u{1f}!other:x.org")), (None, None));
        assert!(LastRooms::from_text("not toml =").rooms.is_empty());
    }
}
