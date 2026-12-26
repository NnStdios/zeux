//! The last messages of the chats the user had open lately, kept in the account's folder for the next
//! time: a chat is on screen at once then, and Discord's own answer takes its place a moment later.
//! Nothing is asked of Discord for this. On Windows they're sealed, as only this user of the
//! computer can read them ([`crate::store::seal`]); elsewhere the file is the user's alone. They go with
//! the account.

use crate::model::Timeline;
use crate::store::{seal, unseal, write_atomic};
use std::collections::HashMap;
use std::path::Path;

pub type Chats = HashMap<String, Timeline>;

const FILE: &str = "chats.dat";
/// This many chats, those with the latest messages, and this many messages of each.
const CHATS: usize = 60;
const MESSAGES: usize = 50;

/// What of them is worth keeping: nothing that is still on its way, or never went.
pub fn worth(all: &Chats) -> Chats {
    let mut v: Vec<(&String, Timeline)> = all
        .iter()
        .map(|(id, tl)| {
            let there: Vec<_> = tl.msgs.iter().filter(|m| !m.info.pending && !m.info.failed).collect();
            let from = there.len().saturating_sub(MESSAGES);
            (id, Timeline { msgs: there[from..].iter().map(|m| (*m).clone()).collect(), at_start: tl.at_start && from == 0, before: 0 })
        })
        .filter(|(_, tl)| !tl.msgs.is_empty())
        .collect();
    v.sort_by_key(|(_, tl)| std::cmp::Reverse(tl.newest()));
    v.into_iter().take(CHATS).map(|(id, tl)| (id.clone(), tl)).collect()
}

pub fn save(dir: &Path, chats: &Chats) -> std::io::Result<()> {
    write_atomic(dir, FILE, &seal(&serde_json::to_vec(chats)?)?)
}

/// (One that can't be read, from another version or another computer, is none.)
pub fn load(dir: &Path) -> Chats {
    std::fs::read(dir.join(FILE)).ok().and_then(|b| unseal(&b)).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Msg;
    use zeux_core::MessageInfo;

    fn msg(id: u64, pending: bool) -> Msg {
        Msg { info: MessageInfo { id: id.to_string(), text: format!("a secret {id}"), pending, ..Default::default() }, ..Default::default() }
    }

    #[test]
    fn the_last_messages_are_there_again() {
        let dir = std::env::temp_dir().join(format!("zeux-discord-kept-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(load(&dir).is_empty());
        let mut all = Chats::new();
        all.insert("110".into(), Timeline { msgs: (1..=70).map(|n| msg(n, n == 70)).collect(), at_start: true, before: 0 });
        all.insert("111".into(), Timeline { msgs: vec![msg(5, false)], at_start: true, before: 0 });
        all.insert("112".into(), Timeline::default());
        (200..300).for_each(|c: u64| drop(all.insert(c.to_string(), Timeline { msgs: vec![msg(c, false)], ..Default::default() })));
        save(&dir, &worth(&all)).unwrap();
        if cfg!(windows) {
            assert!(!std::fs::read(dir.join(FILE)).unwrap().windows(8).any(|w| w == b"a secret"), "sealed");
        }
        // (the 60 with the latest messages: not these)
        let back = load(&dir);
        assert!(back.len() == CHATS && !back.contains_key("110") && !back.contains_key("111"));
        all.retain(|c, _| c.len() == 3 && c.starts_with('1'));
        save(&dir, &worth(&all)).unwrap();
        let back = load(&dir);
        assert_eq!(back.len(), 2);
        let ids = |c: &str| (back[c].msgs.len(), back[c].msgs[0].info.id.clone(), back[c].msgs.last().unwrap().info.id.clone(), back[c].at_start);
        assert_eq!(ids("110"), (50, "20".into(), "69".into(), false));
        assert_eq!(ids("111"), (1, "5".into(), "5".into(), true));
        std::fs::write(dir.join(FILE), b"something else").unwrap();
        assert!(load(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
