//! The member list beside a server's channel. The page has it for the channel it shows, as far as its
//! list is scrolled ([`zeux_discord::people`]): scrolled down in Zeux, it's scrolled there. Nothing is
//! asked for that isn't looked at.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::time::Instant;
use zeux_discord::people;
use zeux_plugin::web::Page;
use zeux_plugin::{Event, MemberCount, MemberInfo};

use super::{Account, LIST, LISTED, far, path_of};

/// What Zeux has of the list beside the open chat.
#[derive(Default)]
pub(super) struct Beside {
    /// Something in it changed: then Zeux is told.
    say_at: Option<Instant>,
    /// Then it should have come.
    listed_at: Option<Instant>,
    /// What was said last.
    said: Option<(String, Vec<MemberInfo>, MemberCount)>,
    /// The page had any list at all.
    any: Arc<AtomicBool>,
    /// It was looked for in this page.
    sought: bool,
}

impl Beside {
    /// When the list is to be said, and when it's missed.
    pub(super) fn at(&self) -> (Instant, Instant) {
        (self.say_at.unwrap_or_else(far), self.listed_at.unwrap_or_else(far))
    }

    pub(super) fn page_is_new(&mut self) {
        self.any = Arc::default();
        self.sought = false;
    }

    /// Another chat is on screen, or the same once more: Zeux is told, whatever it has.
    pub(super) fn opened(&mut self) {
        *self = Beside { any: self.any.clone(), sought: self.sought, ..Default::default() };
    }
}

/// The page's member list, and what it's scrolled by. (`null`: it shows none.)
const LIST_IN_PAGE: &str = "(() => { let e = document.querySelector('[data-list-id^=\"members\"]'); const list = e; while (e && !/auto|scroll/.test(getComputedStyle(e).overflowY)) e = e.parentElement; return list && (e ?? list) })()";

impl Account {
    /// Zeux is told who is in the open chat, if that isn't what it has.
    pub(super) fn say_members(&mut self) {
        self.members.say_at = None;
        let (Some(st), Some(room)) = (&self.st, &self.open) else { return };
        let (members, many) = (st.members(room), st.member_count(room));
        if self.members.said.as_ref().is_some_and(|s| s.0 == *room && s.1 == members && s.2 == many) {
            return;
        }
        self.members.said = Some((room.clone(), members.clone(), many));
        self.ctx.send(Event::Members { account: self.ctx.id.clone(), room: self.key_of(room), members, groups: st.mention_groups(room), many });
    }

    /// Something in a member list changed, which may be another one than is on screen.
    pub(super) fn list_changed(&mut self, list: &people::Key) {
        self.members.any.store(true, Relaxed);
        let beside = self.open.as_ref().and_then(|room| self.st.as_ref()?.list_beside(room));
        if beside.as_ref() != Some(list) {
            return;
        }
        self.members.listed_at = None;
        // (the first of it at once)
        let empty = self.members.said.as_ref().is_none_or(|s| s.1.is_empty());
        self.members.say_at.get_or_insert_with(|| Instant::now() + if empty { Duration::from_millis(50) } else { LIST });
    }

    /// The page is at the open chat: its list comes, if it has none yet.
    pub(super) fn wait_for_list(&mut self) {
        let Some((st, room)) = self.st.as_ref().zip(self.open.as_ref()) else { return };
        let has_one = st.chan(room).is_some() && path_of(st, room).is_some();
        self.members.listed_at = (has_one && st.list_beside(room).is_none()).then(|| Instant::now() + LISTED);
    }

    /// No list came. If the page shows none at all, it was put away there (in the user's own window,
    /// which has the same settings): the client's own shortcut brings it back, once.
    pub(super) fn no_list(&mut self, page: &Page) {
        self.members.listed_at = None;
        eprintln!("{}: no member list came for a channel", self.ctx.id);
        if self.members.sought || self.members.any.load(Relaxed) || self.doing.is_some() || self.aside.is_some() {
            return;
        }
        self.members.sought = true;
        let (hand, any, id) = (page.hand(), self.members.any.clone(), self.ctx.id.clone());
        tokio::spawn(async move {
            const SHOWS: &str = "[...document.querySelectorAll('[data-list-id^=\"members\"], [class*=\"membersWrap\"]')].some(e => e.getClientRects().length)";
            if !matches!(hand.run(SHOWS).await, Ok(Value::Bool(false))) {
                return eprintln!("{id}: the page shows a member list all the same");
            }
            let _ = hand.press("Ctrl+u").await;
            tokio::time::sleep(LISTED).await;
            if !any.load(Relaxed) {
                // (that wasn't it: as it was before)
                eprintln!("{id}: the page's member list can't be shown");
                let _ = hand.press("Ctrl+u").await;
            }
        });
    }

    /// The user scrolled to the end of what there is of the list (`have` people): the page's goes there
    /// too, and gets what comes next.
    pub(super) fn more_members(&mut self, page: &Page, have: usize) {
        let Some((st, room)) = self.st.as_ref().zip(self.open.as_ref()) else { return };
        let (Some(list), Some(path)) = (st.list_beside(room), path_of(st, room)) else { return };
        let line = st.lists.line_after(&list, have);
        // (a line is 44 pixels tall there, a heading 40; it has a hundred of them at a time)
        let script = format!("(() => {{ const e = location.pathname === {} && {LIST_IN_PAGE}; if (!e) return false; e.scrollTop = Math.max(0, {line} * 44 - e.clientHeight / 2); return true }})()", json!(path));
        let (hand, id) = (page.hand(), self.ctx.id.clone());
        tokio::spawn(async move {
            match hand.run(&script).await {
                Ok(Value::Bool(true)) => {}
                r => eprintln!("{id}: the page's member list couldn't be scrolled: {r:?}"),
            }
        });
    }
}
