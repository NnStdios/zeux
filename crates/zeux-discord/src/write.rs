//! What may be written on Discord, checked in Zeux first: something Discord would refuse isn't
//! sent at all.
//!
//! An error is for the user to read; an empty one: there's nothing to say, and nothing to do.

use crate::model::{self, ADD_REACTIONS, ATTACH_FILES, CONNECT, MANAGE_MESSAGES, MOVE_MEMBERS, Msg, PIN_MESSAGES, State};
use zeux_core::split::{Limit, split};

/// Discord's limit for a message's text without Nitro.
pub const MAX_TEXT: usize = 2000;
/// The upload limit without Nitro (bigger files: the Discord app).
pub const MAX_FILE: u64 = 10 * 1024 * 1024;

/// Discord's error codes that need the user, not another try.
const STOP_CODES: [(u64, &str); 4] = [
    (20013, "Discord wants you to verify your account before this can be done"),
    (40002, "Discord wants you to verify your account"),
    (70007, "Discord wants a phone number verified on this account"),
    (40333, "Discord's network (Cloudflare) blocked the request"),
];

/// What Discord wants of the user themself before it does more, from the body of a refusal: never
/// something to try again, or to get round.
pub fn wants_the_user(body: &serde_json::Value) -> Option<String> {
    if body.get("captcha_key").is_some() || body.get("captcha_sitekey").is_some() {
        return Some("Discord asked for a captcha, and Zeux never solves captchas".into());
    }
    let code = body.get("code").and_then(|c| c.as_u64())?;
    STOP_CODES.iter().find(|(c, _)| *c == code).map(|(_, why)| format!("{why} (error {code})"))
}

/// Seconds for the user: "45 s", "12 min", "3 h".
pub fn span(secs: u64) -> String {
    match secs {
        0..=99 => format!("{secs} s"),
        100..=5999 => format!("{} min", secs.div_ceil(60)),
        6000..=172_799 => format!("{} h", secs.div_ceil(3600)),
        _ => format!("{} days", secs.div_ceil(86_400)),
    }
}

/// A nonce as the client makes one: a snowflake of now. (Two in the same millisecond, as the parts
/// of a long text are, still differ.)
pub fn nonce() -> String {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = (chrono::Utc::now().timestamp_millis().max(0) as u64).saturating_sub(model::EPOCH_MS);
    let last = LAST.try_update(Relaxed, Relaxed, |last| Some(now.max(last + 1))).unwrap_or(0);
    (now.max(last + 1) << 22).to_string()
}

/// Writing is on (Settings) and the account is up.
pub fn on(st: Option<&State>) -> Result<&State, String> {
    if !zeux_core::discord_writing() {
        return Err("Zeux only reads Discord until you turn on Settings → Accounts → Write to Discord (after a few days of reading without trouble). Write in the Discord app meanwhile.".into());
    }
    st.ok_or_else(|| "Discord isn't connected yet".into())
}

/// We may send in the channel (`also`: another permission that's needed).
fn may_send(st: &State, room: &str, also: u64) -> Result<(), String> {
    if let Some((_, c)) = st.chan(room) {
        if c.is_voice() || matches!(c.kind, model::GUILD_FORUM | model::GUILD_MEDIA | model::GUILD_CATEGORY) {
            return Err("Send to this channel in the Discord app".into());
        }
        if c.is_thread() && (c.archived || c.locked) {
            return Err("This thread is archived or locked: write in the Discord app".into());
        }
    } else if st.dm(room).ok_or("")?.unstarted() {
        return Err("Send this person the first message in the Discord app: Discord may take one from Zeux for spam".into());
    }
    if let Some(left) = st.timeout_left(room) {
        return Err(format!("You're timed out on this server for {} more", span(left)));
    }
    let need = st.send_perm(room) | also;
    if st.perms(room) & need != need {
        return Err("You can't send that in this channel".into());
    }
    Ok(())
}

/// A message we can act on: Discord's, not our copy still sending.
fn there<'a>(st: &'a State, room: &str, event: &str) -> Result<&'a Msg, String> {
    let m = st.msg(room, event).ok_or("")?;
    // (a forum's posts are in their threads, not in the forum)
    if st.chan(room).is_some_and(|(_, c)| c.is_forum()) {
        return Err("Open the post first".into());
    }
    if m.info.pending || m.info.failed {
        return Err("That message isn't on Discord yet".into());
    }
    Ok(m)
}

/// Which message a reply goes to. (A reply to a thread's first message is the thread itself: it
/// goes without the reference, as that message is in the thread's channel.)
fn answered(st: &State, room: &str, reply_to: Option<&str>) -> Result<Option<String>, String> {
    match reply_to.filter(|r| *r != room) {
        Some(r) => there(st, room, r).map(|_| Some(r.to_string())),
        None => Ok(None),
    }
}

/// A text to send: the message it answers, and the text, or several where it's too long for one.
pub fn text(st: &State, room: &str, text: &str, reply_to: Option<&str>) -> Result<(Option<String>, Vec<String>), String> {
    let text = text.trim_end();
    if text.trim().is_empty() {
        return Err(String::new());
    }
    may_send(st, room, 0)?;
    let reply = answered(st, room, reply_to)?;
    // (its mentions and emoji are longer as Discord writes them)
    let too_long = |t: &str| st.encode(room, t, "").chars().count() > MAX_TEXT;
    if !too_long(text) {
        return Ok((reply, vec![text.to_string()]));
    }
    let mut most = MAX_TEXT;
    let mut parts = split(text, Limit { chars: most, bytes: 0 });
    while most > 200 && parts.iter().any(|p| too_long(p)) {
        most -= 100;
        parts = split(text, Limit { chars: most, bytes: 0 });
    }
    if parts.len() < 2 || parts.iter().any(|p| too_long(p)) {
        return Err(format!("Discord takes up to {MAX_TEXT} characters in a message"));
    }
    Ok((reply, parts))
}

/// A file to send: the message it answers, and the file's name.
pub fn file(st: &State, room: &str, path: &str, reply_to: Option<&str>) -> Result<(Option<String>, String), String> {
    may_send(st, room, ATTACH_FILES)?;
    if let Some(left) = st.slow_left(room, model::now_ms()) {
        return Err(format!("Slow mode: you can send here again in {}", span(left)));
    }
    let file = std::path::Path::new(path);
    let size = match std::fs::metadata(file) {
        Ok(m) if m.is_file() => m.len(),
        _ => return Err("Couldn't read that file".into()),
    };
    if size == 0 || size > MAX_FILE {
        return Err(format!("Discord takes files up to {} MB here; send bigger ones in the Discord app", MAX_FILE / 1024 / 1024));
    }
    let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
    Ok((answered(st, room, reply_to)?, name))
}

/// What a message of ours becomes when it's changed to `text`, as Discord writes it.
pub fn edit(st: &State, room: &str, event: &str, text: &str) -> Result<String, String> {
    let text = text.trim_end();
    let m = there(st, room, event)?;
    if !m.info.own || m.info.text == text {
        return Err(String::new());
    }
    if text.trim().is_empty() && m.attach.is_none() {
        return Err("An empty message can't be saved; delete it instead".into());
    }
    // its mentions, channels and emoji go back as tags where they're still written
    let content = st.encode(room, text, &m.raw);
    if text.chars().count() > MAX_TEXT || content.chars().count() > MAX_TEXT {
        return Err(format!("Discord takes up to {MAX_TEXT} characters in a message"));
    }
    Ok(content)
}

/// Whether a message can be deleted.
pub fn delete(st: &State, room: &str, event: &str) -> Result<(), String> {
    if !there(st, room, event)?.info.own && st.perms(room) & MANAGE_MESSAGES == 0 {
        return Err("You can only delete your own messages here".into());
    }
    Ok(())
}

/// A reaction that is added, or taken back.
#[derive(Clone, Debug, PartialEq)]
pub struct Reaction {
    /// The emoji itself, or one of a server's as `name:id`.
    pub emoji: String,
    /// It's ours already, so it's taken back.
    pub mine: bool,
    /// Someone has reacted with it.
    pub there: bool,
}

pub fn react(st: &State, room: &str, event: &str, key: &str) -> Result<Reaction, String> {
    if key.is_empty() {
        return Err(String::new());
    }
    let m = there(st, room, event)?;
    let existing = m.info.reactions.iter().find(|r| r.key == key);
    let mine = existing.is_some_and(|r| r.mine);
    // a custom emoji goes as name:id; one Zeux hasn't seen can't be named
    let emoji = if key.starts_with(':') && key.ends_with(':') && key.len() > 2 {
        st.emoji_ids.get(key).cloned().ok_or("React with that emoji in the Discord app")?
    } else {
        key.to_string()
    };
    if existing.is_none() && st.perms(room) & ADD_REACTIONS == 0 {
        return Err("You can't add new reactions in this channel".into());
    }
    if existing.is_none() && m.info.reactions.len() >= 20 {
        return Err("This message has as many different reactions as Discord allows".into());
    }
    Ok(Reaction { emoji, mine, there: existing.is_some() })
}

/// Whether a message can be pinned (`pin`), or unpinned.
pub fn pin(st: &State, room: &str, event: &str, pin: bool) -> Result<(), String> {
    if there(st, room, event)?.info.pinned == pin {
        return Err(String::new());
    }
    // (in a DM anyone may)
    if st.chan(room).is_some() && st.perms(room) & (MANAGE_MESSAGES | PIN_MESSAGES) == 0 {
        return Err("You can't pin messages in this channel".into());
    }
    Ok(())
}

/// Whether we can join a voice channel's call, or a DM's, which this starts if there is none. (The error is never empty: who asks to join wants to
/// know that they aren't in it.)
pub fn join(st: &State, room: &str) -> Result<(), String> {
    let Some((g, c)) = st.chan(room) else {
        return match st.dm(room) {
            None => Err("That voice channel isn't there any more".into()),
            // (as for the first message to somebody)
            Some(d) if d.unstarted() => Err("Call this person in the Discord app: you haven't written with each other yet, and Discord may take a call from Zeux for spam".into()),
            Some(_) => Ok(()),
        };
    };
    match c.kind {
        model::GUILD_VOICE => {}
        model::GUILD_STAGE => return Err("Stages are only in the Discord app".into()),
        _ => return Err("That isn't a voice channel".into()),
    }
    if let Some(left) = st.timeout_left(room) {
        return Err(format!("You're timed out on this server for {} more", span(left)));
    }
    let perms = st.perms(room);
    if perms & CONNECT == 0 {
        return Err("You can't join this voice channel".into());
    }
    let others = g.voice.iter().filter(|v| v.channel == c.id && v.user != st.me.id).count() as u64;
    if c.most > 0 && others >= c.most && perms & MOVE_MEMBERS == 0 {
        return Err("This voice channel is full".into());
    }
    Ok(())
}

/// Whether others can be told that we type in the channel.
pub fn typing(st: &State, room: &str) -> bool {
    match st.chan(room) {
        Some((_, c)) => !c.is_voice() && !c.is_forum() && !c.archived && st.perms(room) & st.send_perm(room) != 0,
        None => st.dm(room).is_some_and(|d| !d.unstarted()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{READ_MESSAGE_HISTORY, SEND_MESSAGES, VIEW_CHANNEL};
    use serde_json::{Value, json};

    fn state(everyone: u64) -> State {
        let mut ready: Value = serde_json::from_str(include_str!("../tests/ready.json")).unwrap();
        ready["guilds"][0]["roles"][0]["permissions"] = everyone.to_string().into();
        State::from_ready(&ready)
    }

    fn msg(id: &str, author: &str, text: &str) -> Value {
        json!({"id": id, "channel_id": "110", "type": 0, "content": text, "timestamp": "2026-12-20T12:00:00.000000+00:00", "author": {"id": author, "username": "x"},
            "reactions": [{"emoji": {"id": null, "name": "🎉"}, "count": 1, "me": false}, {"emoji": {"id": "77", "name": "blob"}, "count": 2, "me": true}]})
    }

    #[test]
    fn what_goes_and_what_doesnt() {
        // (they may only look)
        assert!(text(&state(VIEW_CHANNEL | READ_MESSAGE_HISTORY), "110", "hi", None).unwrap_err().contains("can't send"));
        let mut st = state(VIEW_CHANNEL | READ_MESSAGE_HISTORY | SEND_MESSAGES);
        st.add_page("110", &[msg("1002", "201", "theirs"), msg("1001", "200", "mine")], false, true);
        assert_eq!(text(&st, "110", "hi\n", None), Ok((None, vec!["hi".to_string()])));
        assert_eq!(text(&st, "110", "hi", Some("1002")), Ok((Some("1002".into()), vec!["hi".to_string()])));
        assert_eq!(text(&st, "110", " \n", None), Err(String::new()));
        // a message or a chat that isn't there
        assert_eq!(text(&st, "110", "hi", Some("5")), Err(String::new()));
        assert_eq!(text(&st, "5", "hi", None), Err(String::new()));
        let long = "word ".repeat(700);
        let (_, parts) = text(&st, "110", &long, None).unwrap();
        assert!(parts.len() == 2 && parts.iter().all(|p| p.chars().count() <= MAX_TEXT));

        assert_eq!(edit(&st, "110", "1001", "better"), Ok("better".into()));
        assert_eq!(edit(&st, "110", "1001", "mine"), Err(String::new()));
        assert_eq!(edit(&st, "110", "1002", "better"), Err(String::new()));
        assert!(edit(&st, "110", "1001", " ").unwrap_err().contains("delete it"));
        assert_eq!(delete(&st, "110", "1001"), Ok(()));
        assert!(delete(&st, "110", "1002").unwrap_err().contains("your own"));

        let r = |key: &str| react(&st, "110", "1002", key).map(|r| (r.emoji, r.mine, r.there));
        assert_eq!(r("🎉"), Ok(("🎉".into(), false, true)));
        assert_eq!(r(":blob:"), Ok(("blob:77".into(), true, true)));
        assert!(r(":unknown:").is_err());
        // (no new ones here)
        assert!(r("👍").unwrap_err().contains("new reactions"));

        assert!(pin(&st, "110", "1002", true).unwrap_err().contains("can't pin"));
        assert_eq!(pin(&st, "110", "1002", false), Err(String::new()));
        let mut may = state(VIEW_CHANNEL | PIN_MESSAGES);
        may.add_page("110", &[msg("1002", "201", "theirs")], false, true);
        assert_eq!(pin(&may, "110", "1002", true), Ok(()));

        // one of ours that's still on its way
        st.pending("110", "9", "soon", "", None);
        assert!(delete(&st, "110", "9").unwrap_err().contains("isn't on Discord yet"));
        let (a, b): (u64, u64) = (nonce().parse().unwrap(), nonce().parse().unwrap());
        assert!(model::ts_of(a) > 1_700_000_000_000 && b > a);
    }

    #[test]
    fn who_may_join_a_call() {
        // (130 "Lounge" has 201 in it)
        assert!(join(&state(VIEW_CHANNEL), "130").unwrap_err().contains("can't join"));
        let mut st = state(VIEW_CHANNEL | CONNECT);
        assert_eq!(join(&st, "130"), Ok(()));
        assert!(join(&st, "110").unwrap_err().contains("isn't a voice channel"));
        assert!(join(&st, "5").unwrap_err().contains("isn't there"));
        let most = |st: &mut State, kind: u8, n: u64| st.apply("CHANNEL_UPDATE", &json!({"id": "130", "guild_id": "100", "type": kind, "name": "Lounge", "user_limit": n}));
        most(&mut st, 2, 1);
        assert!(join(&st, "130").unwrap_err().contains("full"));
        // (you, on another device, take no place of your own)
        most(&mut st, 2, 2);
        st.apply("VOICE_STATE_UPDATE", &json!({"guild_id": "100", "channel_id": "130", "user_id": "200", "session_id": "x"}));
        assert_eq!(join(&st, "130"), Ok(()));
        most(&mut st, 13, 0);
        assert!(join(&st, "130").unwrap_err().contains("Stages"));
        let mut st = state(VIEW_CHANNEL | CONNECT | MOVE_MEMBERS);
        most(&mut st, 2, 1);
        assert_eq!(join(&st, "130"), Ok(()));
    }
}
