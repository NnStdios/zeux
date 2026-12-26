//! Where you are, and where you were: each profile opens where you left it (also after a restart:
//! it's kept with the profile), and an account that is picked, where you last were with it.

use std::cell::RefCell;
use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::backend::{self, SEP};
use crate::{App, AppWindow, st};

/// A chat, or a server's own page (`room` is "" then).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Place {
    pub account: String,
    /// The server's id in the UI ("{account}\u{1f}{id}"); "" for a DM.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub server: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub room: String,
}

thread_local! {
    /// By account, the last place in it, and when that was (counted, not timed).
    static LAST: RefCell<(u64, HashMap<String, (u64, Place)>)> = RefCell::default();
}

/// Where you are now; None: at Home, or with nothing open.
pub fn now(app: &App, ui: &AppWindow) -> Option<Place> {
    if !backend::is_real(app) {
        return None;
    }
    let s = st(ui);
    if app.ws == 0 {
        let (account, room) = backend::room_key(app).filter(|_| s.get_home_page() == "dm")?;
        return Some(Place { account, server: String::new(), room });
    }
    let sd = app.prof().workspaces.get(app.ws)?.servers.get(app.server)?;
    let server = sd.server.id.to_string();
    let account = server.split(SEP).next()?.to_string();
    let room = if s.get_server_home() { String::new() } else { backend::room_key(app).map(|k| k.1).unwrap_or_default() };
    Some(Place { account, server, room })
}

/// After every change in the window.
pub fn note(app: &App, ui: &AppWindow) {
    let Some(p) = now(app, ui) else { return };
    LAST.with_borrow_mut(|(n, last)| {
        if last.get(&p.account).is_none_or(|(at, x)| *x != p || *at != *n) {
            *n += 1;
            last.insert(p.account.clone(), (*n, p));
        }
    });
}

/// Opens a place, if it's (still) there.
pub fn go(app: &mut App, ui: &AppWindow, p: &Place) -> bool {
    if !p.room.is_empty() {
        return backend::open_place(app, ui, &(p.account.clone(), p.room.clone()));
    }
    let at = app.prof().workspaces.iter().enumerate().find_map(|(wi, w)| Some((wi, w.servers.iter().position(|sd| sd.server.id == p.server.as_str())?)));
    let Some((ws, server)) = at else { return false };
    let s = st(ui);
    app.ws = ws;
    s.set_active_workspace(ws as i32);
    s.set_active_kind(app.prof().workspaces[ws].kind.into());
    app.last_rooms.forget(&p.server);
    crate::select_server(app, ui, server);
    true
}

/// The accounts shown are others now. In a chat of one that isn't, you go where you last were with
/// one that is, or Home.
pub fn leave_hidden(app: &mut App, ui: &AppWindow) {
    let Some(here) = now(app, ui).filter(|p| !shown(app, &p.account)) else { return };
    let mut last: Vec<(u64, Place)> = LAST.with_borrow(|(_, l)| l.iter().filter(|(a, _)| **a != here.account).map(|(_, x)| x.clone()).collect());
    last.sort_by_key(|x| std::cmp::Reverse(x.0));
    last.retain(|x| shown(app, &x.1.account));
    if !last.iter().any(|x| go(app, ui, &x.1)) {
        crate::select_workspace(app, ui, 0);
    }
}

fn shown(app: &App, account: &str) -> bool {
    backend::account_named(account).is_some_and(|(protocol, handle)| crate::features::shown(app, protocol, &handle))
}
