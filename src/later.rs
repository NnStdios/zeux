//! What waits for its time: a chat muted for an hour gets its notifications back, a message you
//! asked to be reminded of comes back up. Kept in `later.toml` next to `prefs.toml`, so it
//! holds over a restart; what came due while Zeux was closed happens at the next start.

use std::cell::RefCell;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use zeux_core::{AccountCommand, time};

use crate::backend::{self, toast};
use crate::{features, status};
use crate::{App, AppWindow, st};
use slint::{ComponentHandle, Model};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum What {
    Unmute,
    Remind,
    /// Do not disturb ends: the status it was before is in `text`, whose it is (a profile's, or
    /// the shared one, src/status.rs) in `who`.
    Status,
    /// A message of yours goes out.
    Send,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Later {
    what: What,
    at_ms: u64,
    account: String,
    room: String,
    /// The message, who wrote it and what it says (a reminder's).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    event: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    who: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    text: String,
}

#[derive(Default, Serialize, Deserialize)]
struct File {
    #[serde(default)]
    later: Vec<Later>,
}

thread_local! {
    static LIST: RefCell<Option<Vec<Later>>> = const { RefCell::new(None) };
}

fn path() -> Option<PathBuf> {
    Some(crate::prefs::config_dir()?.join("later.toml"))
}

fn load() -> Vec<Later> {
    let Some(text) = path().and_then(|f| std::fs::read_to_string(f).ok()) else { return vec![] };
    toml::from_str::<File>(&text).map(|f| f.later).unwrap_or_else(|e| {
        eprintln!("zeux: later.toml is not valid: {}", e.message());
        vec![]
    })
}

fn with<R>(f: impl FnOnce(&mut Vec<Later>) -> R) -> R {
    LIST.with(|l| f(l.borrow_mut().get_or_insert_with(load)))
}

/// Changes the list, and the file with it.
fn change(f: impl FnOnce(&mut Vec<Later>)) {
    let text = with(|l| {
        let before = l.clone();
        f(l);
        (*l != before).then(|| toml::to_string(&File { later: l.clone() }).unwrap_or_default())
    });
    if let (Some(text), Some(file)) = (text, path()) {
        crate::prefs::write_file(&file, &text);
    }
}

/// These rooms were muted or unmuted by hand: what was set for them before doesn't count.
pub fn forget_mutes(account: &str, rooms: &[String]) {
    change(|l| l.retain(|x| x.what != What::Unmute || x.account != account || !rooms.contains(&x.room)));
}

/// A chat just muted is unmuted in `hours`.
pub fn unmute_in(account: &str, room: &str, hours: u64) {
    let at_ms = time::now_ms() + hours * 3_600_000;
    change(|l| l.push(Later { what: What::Unmute, at_ms, account: account.into(), room: room.into(), event: String::new(), who: String::new(), text: String::new() }));
}

/// Until when a chat is muted, as the menu says it ("": until you unmute it).
pub fn muted_until(account: &str, room: &str) -> String {
    let at = with(|l| l.iter().find(|x| x.what == What::Unmute && x.account == account && x.room == room).map(|x| x.at_ms));
    at.map(|t| format!("until {}", time::clock(t))).unwrap_or_default()
}

/// Asks when to send what's in the message box of the open chat.
pub fn ask_send(app: &App, ui: &AppWindow) {
    let Some((account, room)) = backend::open_key(app) else { return };
    let text = st(ui).get_draft().trim().to_string();
    if text.is_empty() {
        return toast(ui, "Write the message first, then pick when it goes");
    }
    let body = "When: 20m, 2h, 18:30, tomorrow or tomorrow 9:00. Zeux has to be running then; if it isn't, it goes out at the next start.";
    let ask = features::Ask { title: "Send this later?", body, placeholder: "18:30", text: "1h", action: "Send then", ..Default::default() };
    features::ask(ui, ask, move |_, ui, typed| {
        let Some(min) = minutes_to(typed, time::minute_of_day()) else {
            return toast(ui, "That isn't a time: write it like 20m, 2h, 18:30 or tomorrow 9:00");
        };
        let at_ms = time::now_ms() + min * 60_000;
        change(|l| l.push(Later { what: What::Send, at_ms, account, room, event: String::new(), who: String::new(), text }));
        crate::put_draft(ui, "");
        toast(ui, &format!("It goes out: {}", when(at_ms)));
    });
}

/// What waits to be sent in a chat: when in ms (for `take_back`), its text, when.
pub fn waiting(account: &str, room: &str) -> Vec<(u64, String, String)> {
    with(|l| l.iter().filter(|x| x.what == What::Send && x.account == account && x.room == room).map(|x| (x.at_ms, x.text.clone(), when(x.at_ms))).collect())
}

/// It isn't sent: its text goes back into the message box (after what is there).
pub fn take_back(ui: &AppWindow, at_ms: u64) {
    let Some(text) = with(|l| l.iter().find(|x| x.what == What::Send && x.at_ms == at_ms).map(|x| x.text.clone())) else { return };
    change(|l| l.retain(|x| x.what != What::Send || x.at_ms != at_ms));
    let now = st(ui).get_draft().trim_end().to_string();
    crate::put_draft(ui, &if now.is_empty() { text } else { format!("{now}\n{text}") });
}

/// Do not disturb for `minutes`, or until tomorrow at eight; then the status it was before.
pub fn dnd_for(ui: &AppWindow, minutes: Option<u64>) {
    let whose = status::whose();
    let minutes = minutes.unwrap_or_else(|| u64::from(24 * 60 - time::minute_of_day() + 8 * 60));
    let now = st(ui).get_presence_state().to_string();
    let before = with(|l| l.iter().find(|x| x.what == What::Status && x.who == whose).map(|x| x.text.clone())).unwrap_or(if now == "dnd" { "online".into() } else { now });
    let at_ms = time::now_ms() + minutes * 60_000;
    change(|l| {
        l.retain(|x| x.what != What::Status || x.who != whose);
        l.push(Later { what: What::Status, at_ms, account: String::new(), room: String::new(), event: String::new(), who: whose.clone(), text: before });
    });
    status::set_state(ui, &whose, "dnd");
    features::save_soon(ui);
}

/// A status picked by hand stays.
pub fn forget_status(whose: &str) {
    change(|l| l.retain(|x| x.what != What::Status || x.who != whose));
}

/// A profile has another name (its status waits under it).
pub fn renamed(old: &str, name: &str) {
    change(|l| l.iter_mut().filter(|x| x.what == What::Status && x.who == old).for_each(|x| x.who = name.into()));
}

/// When Do not disturb ends by itself, as the menu says it.
pub fn dnd_until(whose: &str) -> Option<String> {
    with(|l| l.iter().find(|x| x.what == What::Status && x.who == whose).map(|x| x.at_ms)).map(|t| format!("until {}", when(t)))
}

/// When a message's reminder is, as the menu says it.
pub fn reminder_at(event: &str) -> Option<String> {
    with(|l| l.iter().find(|x| x.what == What::Remind && x.event == event).map(|x| x.at_ms)).map(when)
}

fn when(at_ms: u64) -> String {
    match time::day(at_ms) - time::day(time::now_ms()) {
        0 => time::clock(at_ms),
        1 => format!("tomorrow, {}", time::clock(at_ms)),
        _ => time::brief(at_ms),
    }
}

/// How many minutes from now a typed time is: "20m", "2h", "1h 30m", "3d", "18:30" (its next
/// one), "tomorrow", "tomorrow 9:00". `now`: minutes since midnight.
fn minutes_to(typed: &str, now: u32) -> Option<u64> {
    let t = typed.trim().to_lowercase();
    let t = t.strip_prefix("in ").or(t.strip_prefix("at ")).unwrap_or(&t).trim();
    let clock = |t: &str| {
        let (h, m) = t.trim().split_once([':', '.'])?;
        let (h, m) = (h.parse::<u32>().ok()?, m.parse::<u32>().ok()?);
        (h < 24 && m < 60).then_some(h * 60 + m)
    };
    if let Some(rest) = t.strip_prefix("tomorrow") {
        let rest = rest.trim();
        let rest = rest.strip_prefix("at ").unwrap_or(rest);
        let at = if rest.is_empty() { 9 * 60 } else { clock(rest)? };
        return Some(u64::from(24 * 60 - now + at));
    }
    if let Some(at) = clock(t) {
        return Some(u64::from(if at > now { at - now } else { 24 * 60 - now + at }));
    }
    // numbers, each with its unit
    let (mut all, mut rest) = (0u64, t);
    while !rest.is_empty() {
        let digits = rest.find(|c: char| !c.is_ascii_digit())?;
        let n = rest[..digits].parse::<u64>().ok()?;
        rest = rest[digits..].trim_start();
        let end = rest.find(|c: char| !c.is_alphabetic()).unwrap_or(rest.len());
        let each = match &rest[..end] {
            "m" | "min" | "mins" | "minute" | "minutes" => 1,
            "h" | "hr" | "hour" | "hours" => 60,
            "d" | "day" | "days" => 24 * 60,
            "w" | "week" | "weeks" => 7 * 24 * 60,
            _ => return None,
        };
        all = all.checked_add(n.checked_mul(each)?)?;
        rest = rest[end..].trim_start();
    }
    // (a year at most)
    (1..=366 * 24 * 60).contains(&all).then_some(all)
}

/// Asks when to bring message `mi` of the open chat back up.
pub fn ask_reminder(app: &App, ui: &AppWindow, mi: usize) {
    let Some((account, room)) = backend::open_key(app) else { return };
    let Some(m) = app.messages.row_data(mi) else { return };
    let said = if m.text.is_empty() { m.file_name.to_string() } else { zeux_core::spoiler::masked(&m.text) };
    let text: String = said.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(200).collect();
    let (event, who) = (m.id.to_string(), m.author.to_string());
    let body = "When: 20m, 2h, 3d, 18:30, tomorrow or tomorrow 9:00. It comes as a notification, on this computer only.";
    let ask = features::Ask { title: "Remind you of this message?", body, placeholder: "1h", text: "1h", action: "Remind me", ..Default::default() };
    features::ask(ui, ask, move |_, ui, typed| {
        let Some(min) = minutes_to(typed, time::minute_of_day()) else {
            return toast(ui, "That isn't a time: write it like 20m, 2h, 18:30 or tomorrow 9:00");
        };
        let at_ms = time::now_ms() + min * 60_000;
        change(|l| {
            l.retain(|x| x.what != What::Remind || x.event != event);
            l.push(Later { what: What::Remind, at_ms, account, room, event, who, text });
        });
        toast(ui, &format!("You'll be reminded: {}", when(at_ms)));
    });
}

pub fn forget_reminder(ui: &AppWindow, event: &str) {
    change(|l| l.retain(|x| x.what != What::Remind || x.event != event));
    toast(ui, "The reminder is gone");
}

/// Every little while: what is due happens. An unmute waits for its account to be connected, a
/// reminder for Do not disturb and the quiet hours to end.
pub fn tick(ui: &AppWindow) {
    let now = time::now_ms();
    let due: Vec<Later> = with(|l| l.iter().filter(|x| x.at_ms <= now).cloned().collect());
    if due.is_empty() {
        return;
    }
    let done: Vec<Later> = due
        .into_iter()
        .filter(|x| match x.what {
            What::Unmute | What::Send => backend::connected(&x.account),
            What::Remind => !backend::hushed(&st(ui), &x.account),
            What::Status => true,
        })
        .collect();
    for x in &done {
        match x.what {
            What::Unmute => backend::account_cmd(&x.account, AccountCommand::Mute { rooms: vec![x.room.clone()], muted: false }),
            What::Send => backend::account_cmd(&x.account, AccountCommand::Send { room: x.room.clone(), text: x.text.clone(), reply_to: None }),
            What::Status => {
                status::set_state(ui, &x.who, &x.text);
                features::save_soon(ui);
            }
            What::Remind => {
                // (so it isn't lost if nobody is there to see it)
                backend::keep_unread(&x.account, &x.room);
                if ui.global::<crate::Theme>().get_focused() {
                    toast(ui, &format!("Reminder: {}: {}", x.who, x.text));
                }
                backend::remind(ui, crate::notify::Note {
                    title: format!("Reminder · {}", x.who),
                    body: x.text.clone(),
                    room: x.room.clone(),
                    event: x.event.clone(),
                    account: x.account.clone(),
                    avatar: String::new(),
                    picture: None,
                    name: x.who.clone(),
                    mention: false,
                    popup: true,
                    fresh: true,
                    late: None,
                    call: false,
                });
            }
        }
    }
    change(|l| l.retain(|x| !done.contains(x)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_times() {
        // (at 14:00)
        let m = |t: &str| minutes_to(t, 14 * 60);
        assert_eq!(m("20m"), Some(20));
        assert_eq!(m("in 2 hours"), Some(120));
        assert_eq!(m("1h 30min"), Some(90));
        assert_eq!(m("3d"), Some(3 * 24 * 60));
        assert_eq!(m("18:30"), Some(270));
        // past already: tomorrow's
        assert_eq!(m("9:00"), Some(19 * 60));
        assert_eq!(m("14:00"), Some(24 * 60));
        assert_eq!(m("tomorrow"), Some(19 * 60));
        assert_eq!(m("Tomorrow at 20:15"), Some(30 * 60 + 15));
        for no in ["", "soon", "20", "25:00", "0m", "5 parsecs", "99999999999999999999h", "900d"] {
            assert_eq!(m(no), None, "{no}");
        }
    }

    #[test]
    fn the_file_keeps_them() {
        let l = Later { what: What::Remind, at_ms: 1_800_000_000_000, account: "a".into(), room: "!r".into(), event: "$e".into(), who: "Ana".into(), text: "\"hi\"".into() };
        let u = Later { what: What::Unmute, event: String::new(), who: String::new(), text: String::new(), ..l.clone() };
        let text = toml::to_string(&File { later: vec![l.clone(), u.clone()] }).unwrap();
        assert_eq!(toml::from_str::<File>(&text).unwrap().later, [l, u]);
    }
}
