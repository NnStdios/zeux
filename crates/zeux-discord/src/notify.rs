//! How chats notify where the user sets it in Zeux (muted, only mentions), and whole servers (muted). That stays in Zeux, in the
//! account's folder: the user's settings on Discord aren't changed, and its other apps go on as they
//! were.

use crate::model::State;
use crate::store::write_atomic;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use zeux_core::Ctx;

/// What the user set for a chat. None: as on Discord.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Own {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub muted: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mentions_only: Option<bool>,
}

/// By channel, and by server ([`server`]).
pub type All = HashMap<String, Own>;

/// A server's own entry. (Its first channel may have the same id as the server.)
pub fn server(id: &str) -> String {
    format!("server:{id}")
}

const FILE: &str = "notify.json";

pub fn load(dir: &Path) -> All {
    std::fs::read(dir.join(FILE)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn save(dir: &Path, all: &All) -> std::io::Result<()> {
    write_atomic(dir, FILE, &serde_json::to_vec(all)?)
}

/// The user sets how these channels notify (`mentions_only`: None leaves that as it is), and it's
/// kept. `told`: they know already that Discord isn't told.
pub fn set(ctx: &Ctx, st: &mut State, channels: &[String], muted: bool, mentions_only: Option<bool>, told: &mut bool) {
    let dms = channels.iter().any(|c| st.dm(c).is_some());
    channels.iter().for_each(|c| st.set_notify(c, muted, mentions_only));
    if kept(ctx, st) && mentions_only == Some(true) && dms {
        ctx.notice("Direct messages on Discord notify for everything or for nothing.");
    } else if muted {
        only_here(ctx, told);
    }
}

/// The user mutes a whole server, or hears of it again.
pub fn set_server(ctx: &Ctx, st: &mut State, guild: &str, muted: bool, told: &mut bool) {
    st.mute_server(guild, muted);
    if kept(ctx, st) && muted {
        only_here(ctx, told);
    }
}

fn kept(ctx: &Ctx, st: &State) -> bool {
    let r = save(&ctx.dir, &st.own_notify);
    if let Err(e) = &r {
        ctx.notice(format!("Zeux couldn't save that, it's so until you close it: {e}"));
    }
    r.is_ok()
}

/// (Said once.)
fn only_here(ctx: &Ctx, told: &mut bool) {
    if !std::mem::replace(told, true) {
        ctx.notice("Muted in Zeux. Discord's own apps notify as before.");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_set_is_there_again() {
        let dir = std::env::temp_dir().join(format!("zeux-discord-notify-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(load(&dir), All::new());
        let all: All = [("110".to_string(), Own { muted: Some(true), mentions_only: None }), ("111".to_string(), Own { muted: None, mentions_only: Some(false) })].into();
        save(&dir, &all).unwrap();
        assert_eq!(load(&dir), all);
        std::fs::write(dir.join(FILE), "not json").unwrap();
        assert_eq!(load(&dir), All::new());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
