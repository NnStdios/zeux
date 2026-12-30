//! What others are told about you: one status for every account, and profiles that have one of
//! their own for the accounts they show. (An account in two such profiles goes by the first.)
//! The settings and your picture's menu are about the open profile's own, or else the shared one.

use std::cell::RefCell;

use serde::{Deserialize, Serialize};
use zeux_core::{Presence, PresenceOf};

use crate::profiles::Profiles;
use crate::{AppWindow, away, backend, st};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Status {
    /// "online", "idle", "dnd" or "invisible".
    pub state: String,
    /// The status message.
    pub message: String,
}

impl Default for Status {
    fn default() -> Self {
        Status { state: "online".into(), message: String::new() }
    }
}

thread_local! {
    static SHARED: RefCell<Status> = RefCell::default();
}

/// The one for every account without a profile's own.
pub fn shared() -> Status {
    SHARED.with_borrow(Clone::clone)
}

pub fn set_shared(s: Status) {
    SHARED.set(s);
}

/// What the accounts are told, before any of them starts.
pub fn start(private_receipts: bool, typing: bool) {
    let (status, own) = split(&shared(), &crate::profiles::load());
    zeux_core::set_presence(told(status, own, private_receipts, typing));
}

/// The accounts are told how you are now.
pub fn tell(ui: &AppWindow) {
    let s = st(ui);
    let (status, own) = split_now();
    zeux_core::set_presence(told(status, own, s.get_private_receipts(), s.get_send_typing()));
}

fn told(status: Status, own: Vec<(String, Status)>, private_receipts: bool, typing: bool) -> Presence {
    let own = own.into_iter().map(|(account, s)| PresenceOf { account, state: away::shown(&s.state), status: s.message }).collect();
    Presence { state: away::shown(&status.state), status: status.message, private_receipts, typing, own }
}

/// The status of every account but those with another, and those.
fn split(shared: &Status, p: &Profiles) -> (Status, Vec<(String, Status)>) {
    let mut own: Vec<(String, Status)> = Vec::new();
    for one in &p.list {
        let Some(s) = &one.status else { continue };
        let Some(accounts) = &one.accounts else { return (s.clone(), own) };
        for a in accounts {
            if !own.iter().any(|(x, _)| x == a) {
                own.push((a.clone(), s.clone()));
            }
        }
    }
    (shared.clone(), own)
}

fn split_now() -> (Status, Vec<(String, Status)>) {
    let shared = shared();
    backend::with_profiles(|p| split(&shared, p)).unwrap_or((shared, vec![]))
}

/// Do not disturb is on for an account.
pub fn quiet(account: &str) -> bool {
    let (status, own) = split_now();
    own.iter().find(|(a, _)| a == account).map_or(&status, |(_, s)| s).state == "dnd"
}

/// The settings and the menu show the open profile's own status, or the shared one.
pub fn show(ui: &AppWindow) {
    let own = backend::with_profiles(|p| p.list.get(p.active).and_then(|p| p.status.clone())).flatten();
    let s = st(ui);
    s.set_own_status(own.is_some());
    let now = own.unwrap_or_else(shared);
    s.set_presence_state(now.state.into());
    s.set_status_msg(now.message.into());
}

/// Whose status the settings and the menu show: a profile's, by its name, or "" the shared one.
pub fn whose() -> String {
    backend::with_profiles(|p| p.list.get(p.active).filter(|p| p.status.is_some()).map(|p| p.name.clone())).flatten().unwrap_or_default()
}

/// It was changed there.
pub fn changed(ui: &AppWindow) {
    let s = st(ui);
    put(&whose(), |now| *now = Status { state: s.get_presence_state().into(), message: s.get_status_msg().into() });
    tell(ui);
}

/// The state of `whose` status is another one, whatever is open.
pub fn set_state(ui: &AppWindow, whose: &str, state: &str) {
    put(whose, |now| now.state = state.into());
    show(ui);
    tell(ui);
}

fn put(whose: &str, change: impl FnOnce(&mut Status)) {
    if whose.is_empty() {
        return SHARED.with_borrow_mut(change);
    }
    backend::with_profiles(|p| {
        let Some(now) = p.list.iter_mut().find(|p| p.name == whose).and_then(|p| p.status.as_mut()) else { return };
        let was = now.clone();
        change(now);
        if *now != was {
            crate::profiles::save(p);
        }
    });
}

/// The open profile gets a status of its own, as the shared one is now; or goes by that again.
pub fn own_set(ui: &AppWindow, on: bool) {
    let new = on.then(shared);
    backend::with_profiles(|p| {
        let active = p.active;
        if let Some(one) = p.list.get_mut(active) {
            one.status = new;
            crate::profiles::save(p);
        }
    });
    show(ui);
    tell(ui);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profiles::One;

    #[test]
    fn the_first_profile_with_its_own() {
        let is = |state: &str| Status { state: state.into(), ..Default::default() };
        let one = |accounts: Option<&[&str]>, state: Option<&str>| One { accounts: accounts.map(|a| a.iter().map(|x| x.to_string()).collect()), status: state.map(is), ..Default::default() };
        let mut p = Profiles { active: 0, list: vec![one(None, None), one(Some(&["a", "b"]), Some("dnd")), one(Some(&["b", "c"]), Some("idle")), one(Some(&["d"]), None)], ..Default::default() };
        let own = |v: &[(&str, &str)]| v.iter().map(|(a, s)| (a.to_string(), is(s))).collect::<Vec<_>>();
        assert_eq!(split(&is("online"), &p), (is("online"), own(&[("a", "dnd"), ("b", "dnd"), ("c", "idle")])));
        // one that shows every account: all but those before it go by it
        p.list.swap(0, 2);
        p.list[2].status = Some(is("invisible"));
        assert_eq!(split(&is("online"), &p), (is("invisible"), own(&[("b", "idle"), ("c", "idle"), ("a", "dnd")])));
    }
}
