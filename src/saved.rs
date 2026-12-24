//! Saved messages: ones you want to find again, kept only on this computer (`saved.toml` next to
//! `prefs.toml`). A message's menu saves it; your picture's menu lists them, in the panel the
//! pinned messages use.

use std::cell::RefCell;

use serde::{Deserialize, Serialize};
use zeux_core::time;

use crate::backend::{self, toast};
use crate::{App, AppWindow, Message, st};
use slint::Model;

/// More than this and the oldest saved goes.
const MOST: usize = 500;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Saved {
    account: String,
    room: String,
    /// The chat's name when it was saved.
    chat: String,
    event: String,
    who: String,
    /// Their picture (`backend::avatar_key`) and colour (RGB).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    avatar: String,
    color: u32,
    /// When it was sent, in minutes since 1970.
    minute: u32,
    text: String,
}

#[derive(Default, Serialize, Deserialize)]
struct File {
    /// The last saved first.
    #[serde(default)]
    saved: Vec<Saved>,
}

thread_local! {
    static LIST: RefCell<Option<Vec<Saved>>> = const { RefCell::new(None) };
}

fn path() -> Option<std::path::PathBuf> {
    Some(crate::prefs::config_dir()?.join("saved.toml"))
}

fn load() -> Vec<Saved> {
    let Some(text) = path().and_then(|f| std::fs::read_to_string(f).ok()) else { return vec![] };
    toml::from_str::<File>(&text).map(|f| f.saved).unwrap_or_else(|e| {
        eprintln!("zeux: saved.toml is not valid: {}", e.message());
        vec![]
    })
}

fn with<R>(f: impl FnOnce(&mut Vec<Saved>) -> R) -> R {
    LIST.with(|l| f(l.borrow_mut().get_or_insert_with(load)))
}

fn write() {
    if let Some(file) = path() {
        let text = with(|l| toml::to_string(&File { saved: l.clone() }).unwrap_or_default());
        crate::prefs::write_file(&file, &text);
    }
}

pub fn has(event: &str) -> bool {
    with(|l| l.iter().any(|x| x.event == event))
}

/// Saves message `mi` of the open chat, or lets go of it if it is saved.
pub fn toggle(app: &App, ui: &AppWindow, mi: usize) {
    let Some((account, room)) = backend::open_key(app) else { return };
    let Some(m) = app.messages.row_data(mi) else { return };
    if has(&m.id) {
        with(|l| l.retain(|x| x.event != m.id.as_str()));
        toast(ui, "No longer saved");
    } else {
        let text = if m.text.is_empty() { m.file_name.to_string() } else { m.text.to_string() };
        let x = Saved { account, room, chat: st(ui).get_channel_name().to_string(), event: m.id.to_string(), who: m.author.to_string(), avatar: m.avatar.to_string(), color: m.color.as_argb_encoded() & 0xff_ffff, minute: m.sent_min.max(0) as u32, text };
        with(|l| {
            l.insert(0, x);
            l.truncate(MOST);
        });
        toast(ui, "Saved: your picture's menu → Saved messages");
    }
    write();
}

/// The panel with all of them.
pub fn open(ui: &AppWindow) {
    let s = st(ui);
    s.set_pins_found(false);
    s.set_pins_edits(false);
    s.set_pins_saved(true);
    s.set_pins_loading(false);
    show(ui);
    s.set_show_pins(true);
}

fn show(ui: &AppWindow) {
    let rows = with(|l| {
        l.iter()
            .map(|x| Message {
                id: x.event.as_str().into(),
                author: x.who.as_str().into(),
                initials: backend::initials(&x.who),
                color: slint::Color::from_argb_encoded(0xff00_0000 | x.color),
                avatar: x.avatar.as_str().into(),
                time: format!("{} · {}", x.chat, time::brief(u64::from(x.minute) * 60_000)).into(),
                text: zeux_core::spoiler::masked(&x.text).into(),
                ..Default::default()
            })
            .collect::<Vec<_>>()
    });
    st(ui).set_pins(crate::model(rows));
}

/// Lets go of the one in row `i` of the panel.
pub fn remove(ui: &AppWindow, i: usize) {
    with(|l| {
        if i < l.len() {
            l.remove(i);
        }
    });
    write();
    show(ui);
}

/// Which chat row `i` is in: (account, room, message).
pub fn place(i: usize) -> Option<(String, String, String)> {
    with(|l| l.get(i).map(|x| (x.account.clone(), x.room.clone(), x.event.clone())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_keeps_them() {
        let x = Saved { account: "matrix/a".into(), room: "!r".into(), chat: "Kino".into(), event: "$e".into(), who: "Ana".into(), avatar: String::new(), color: 0x8b7bff, minute: 29_000_000, text: "line 1\nline \"2\"".into() };
        let text = toml::to_string(&File { saved: vec![x.clone()] }).unwrap();
        assert_eq!(toml::from_str::<File>(&text).unwrap().saved, [x]);
    }
}
