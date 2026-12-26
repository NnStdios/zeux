//! What the user marked as read in Zeux. Discord hears of it from its page, which doesn't get to
//! every chat (a voice channel's, or more of them than are visited at a time) nor always at once:
//! until it knows, a new connection brings the same chats back as unread, with their mentions. So
//! it's remembered here, in the account's folder, up to which message a chat was read.

use crate::model::State;
use crate::store::write_atomic;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Mark {
    /// The chat's last message then.
    pub to: u64,
    /// The mentions Discord counted until then.
    pub mentions: u32,
}

/// By channel.
pub type All = HashMap<String, Mark>;

const FILE: &str = "read.json";

pub fn load(dir: &Path) -> All {
    std::fs::read(dir.join(FILE)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// (Not saved: they come back after a restart, no more than that.)
pub fn save(dir: &Path, all: &All) {
    if let Err(e) = serde_json::to_vec(all).map_err(Into::into).and_then(|b| write_atomic(dir, FILE, &b)) {
        eprintln!("what was marked as read wasn't saved: {e}");
    }
}

/// These channels are read, as far as they go now.
pub fn mark(st: &mut State, all: &mut All, channels: &[String]) {
    for c in channels {
        // (what an earlier mark took away, Discord may still count)
        let before = all.get(c).map_or(0, |m| m.mentions);
        let now = st.mark(c);
        all.insert(c.clone(), Mark { mentions: before + now.mentions, ..now });
    }
}

/// A new connection says how far Discord has them read: what it doesn't know yet stays read here,
/// and what it knows needn't be remembered.
pub fn keep(st: &mut State, all: &mut All) {
    all.retain(|c, m| st.still_marked(c, *m));
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ready(last: &str, read: &str, mentions: u32) -> State {
        State::from_ready(&json!({
            "user": {"id": "200", "username": "me"},
            "guilds": [{"id": "100", "joined_at": "2020-01-01T00:00:00Z", "properties": {"name": "S", "owner_id": "200"}, "roles": [{"id": "100", "permissions": "1024"}], "channels": [{"id": "110", "type": 0, "name": "general", "last_message_id": last}]}],
            "read_state": {"entries": [{"id": "110", "last_message_id": read, "mention_count": mentions}]},
        }))
    }

    #[test]
    fn what_was_marked_stays_read() {
        let mut all = All::new();
        let mut st = ready("9000", "5000", 3);
        assert!(st.is_unread("110"));
        mark(&mut st, &mut all, &["110".into()]);
        assert!(!st.is_unread("110"));
        assert_eq!(all["110"], Mark { to: 9000, mentions: 3 });

        // Discord hasn't heard of it
        let mut st = ready("9000", "5000", 3);
        keep(&mut st, &mut all);
        assert!(!st.is_unread("110"));
        // one more since, with a mention of us
        let mut st = ready("9500", "5000", 4);
        keep(&mut st, &mut all);
        assert!(st.is_unread("110"));
        assert_eq!(st.servers()[0].channels[0].mentions, 1);
        mark(&mut st, &mut all, &["110".into()]);
        assert_eq!(all["110"], Mark { to: 9500, mentions: 4 });
        // it has
        let mut st = ready("9500", "9500", 0);
        keep(&mut st, &mut all);
        assert!(all.is_empty() && !st.is_unread("110"));
    }

    #[test]
    fn a_mark_is_there_again() {
        let dir = std::env::temp_dir().join(format!("zeux-discord-marked-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(load(&dir), All::new());
        let all: All = [("110".to_string(), Mark { to: 1_300_000_000_000_000_000, mentions: 2 })].into();
        save(&dir, &all);
        assert_eq!(load(&dir), all);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
