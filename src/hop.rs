//! Ctrl+Tab: the chat you had open before, and on through older ones while Ctrl is held (as
//! Alt+Tab goes through windows); Ctrl+Shift+Tab the other way. This run's chats, newest first;
//! the one you stop at counts as opened once Ctrl is let go.

use std::cell::{Cell, RefCell};

use crate::{backend, App, AppWindow};

/// How many chats it remembers.
const KEEP: usize = 30;

thread_local! {
    static RECENT: RefCell<Vec<(String, String)>> = const { RefCell::new(Vec::new()) };
    /// where Ctrl+Tab is in the list while Ctrl is held (None: it isn't going through it)
    static WALK: Cell<Option<usize>> = const { Cell::new(None) };
}

fn put_first(list: &mut Vec<(String, String)>, key: (String, String)) {
    list.retain(|k| *k != key);
    list.insert(0, key);
    list.truncate(KEEP);
}

/// The place in a list of `n` (0: the chat open when it began) the next press goes to.
fn next(at: Option<usize>, n: usize, back: bool) -> usize {
    match (at, back) {
        (None, true) => 1 % n,
        (None, false) => n - 1,
        (Some(i), true) => (i + 1) % n,
        (Some(i), false) => (i + n - 1) % n,
    }
}

/// A chat was opened (not by going through them with Ctrl+Tab).
pub fn seen(app: &App) {
    if WALK.get().is_some() {
        return;
    }
    if let Some(k) = backend::room_key(app) {
        RECENT.with(|r| put_first(&mut r.borrow_mut(), k));
    }
}

/// Ctrl+Tab (`back`) or Ctrl+Shift+Tab.
pub fn step(app: &mut App, ui: &AppWindow, back: bool) {
    let list = RECENT.with(|r| r.borrow().clone());
    if list.len() < 2 {
        return;
    }
    let i = next(WALK.get(), list.len(), back);
    WALK.set(Some(i));
    let (account, room) = &list[i];
    match backend::target_of(app, account, room) {
        Some(t) => crate::open_target(app, ui, t),
        // gone (left, or its account signed out): out of the list
        None => RECENT.with(|r| r.borrow_mut().retain(|k| k != &list[i])),
    }
}

/// Ctrl was let go: the chat Ctrl+Tab stopped at is the newest.
pub fn ctrl_up(app: &App) {
    if WALK.take().is_some() {
        seen(app);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presses_go_round_the_list() {
        assert_eq!(next(None, 3, true), 1);
        assert_eq!(next(Some(1), 3, true), 2);
        assert_eq!(next(Some(2), 3, true), 0);
        assert_eq!(next(None, 3, false), 2);
        assert_eq!(next(Some(0), 3, false), 2);
        let k = |s: &str| (String::from("a"), s.to_string());
        let mut l = vec![k("x"), k("y"), k("z")];
        put_first(&mut l, k("z"));
        assert_eq!(l, vec![k("z"), k("x"), k("y")]);
    }
}
