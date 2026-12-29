//! Older messages of the chat on screen. The user scrolls up in Zeux, and the page's chat is scrolled up
//! for it, which makes the client ask Discord for what's before. Where that doesn't do it (the page keeps
//! fewer messages than Zeux, or doesn't take the scrolling), the page is taken to the oldest message Zeux
//! has, as a click on a link to it would: the client then loads what's around it.
//!
//! One page at a time, each because the user scrolled there; what doesn't come isn't tried for long.

use std::time::Duration;

use serde_json::{Value, json};
use tokio::time::Instant;
use zeux_plugin::web::Page;

use super::{Account, ITS_PAGE, far, path_of, write};

/// How long they may take to come, before it's tried the other way.
const COMES: Duration = Duration::from_millis(2500);
/// So often it's tried: scrolled, taken to the message, and scrolled there.
const TRIES: u32 = 3;

/// What was asked for in the page.
pub(super) struct Sought {
    room: String,
    /// The oldest message there was.
    from: u64,
    tries: u32,
    at: Instant,
    /// The page has fewer messages than Zeux: scrolling it brings what's there already.
    behind: bool,
}

/// The id of the oldest message that is at Discord.
fn oldest(tl: &zeux_discord::model::Timeline) -> Option<u64> {
    tl.msgs.iter().filter(|m| !m.info.pending && !m.info.failed).find_map(|m| m.info.id.parse().ok())
}

/// Scrolls the page's chat to its top, if that is where Zeux's begins: "scrolled". Otherwise "behind" (it
/// begins elsewhere), "empty" (nothing is there yet) or "stuck" (there's nothing to scroll). What scrolls is
/// what is styled so: a list may be taller than its box without that. (At the top already, it's moved a
/// little: nothing would happen otherwise.)
fn scroll(room: &str, from: u64) -> String {
    let (first, one) = (json!(format!("li[id^=\"chat-messages-{room}-\"]")), json!(format!("chat-messages-{room}-{from}")));
    format!(
        "(() => {{
  const first = document.querySelector({first})
  if (!first) return 'empty'
  if (first.id !== {one}) return 'behind'
  let e = first
  while (e && !(/auto|scroll/.test(getComputedStyle(e).overflowY) && e.scrollHeight > e.clientHeight)) e = e.parentElement
  if (!e) return 'stuck'
  e.scrollTop = e.scrollTop === 0 ? 1 : 0
  return 'scrolled'
}})()"
    )
}

impl Account {
    /// What is before the oldest message of the open chat, which the page is at.
    pub(super) async fn load_older(&mut self, page: &Page, room: &str) {
        let Some(from) = self.st.as_ref().and_then(|s| s.timelines.get(room)).filter(|t| !t.at_start).and_then(oldest) else { return };
        // (on its way already)
        if self.sought.as_ref().is_some_and(|s| s.room == room && s.from == from) {
            return;
        }
        self.sought = Some(Sought { room: room.into(), from, tries: 0, at: Instant::now(), behind: false });
        self.seek(page).await;
    }

    pub(super) fn older_at(&self) -> Instant {
        self.sought.as_ref().map_or_else(far, |s| s.at)
    }

    async fn seek(&mut self, page: &Page) {
        let Some(s) = self.sought.as_mut() else { return };
        s.at = Instant::now() + COMES;
        s.tries += 1;
        let (room, from, mut goes) = (s.room.clone(), s.from, s.behind || s.tries == 2);
        if !goes {
            match page.run(&scroll(&room, from)).await {
                Ok(Value::String(r)) if r == "scrolled" => return,
                // (its messages are on their way: then once more)
                Ok(Value::String(r)) if r == "empty" => return,
                r => {
                    eprintln!("{}: the page's chat can't be scrolled to what's older: {r:?}", self.ctx.id);
                    goes = true;
                }
            }
        }
        let path = self.st.as_ref().and_then(|st| path_of(st, &room)).filter(|_| goes);
        if let Some(path) = path {
            if let Err(e) = page.run(&write::go(&format!("{path}/{from}"))).await {
                eprintln!("{}: the page couldn't go to the oldest message: {e}", self.ctx.id);
            }
        }
    }

    /// They didn't come.
    pub(super) async fn older_missed(&mut self, page: &Page) {
        // (what's done in the page just now has it elsewhere)
        let busy = self.doing.is_some() || self.aside.is_some() || !self.jobs.is_empty();
        let Some(s) = self.sought.as_mut() else { return };
        if busy {
            s.at = Instant::now() + COMES;
            return;
        }
        if s.tries < TRIES {
            return self.seek(page).await;
        }
        eprintln!("{}: Discord's page doesn't load what's older than message {}", self.ctx.id, s.from);
        self.sought = None;
        self.ctx.notice(format!("Discord's page didn't load older messages of this chat. They're on {ITS_PAGE}."));
    }

    /// The page got the messages before one. (A chat whose latest weren't seen would have a hole, and so
    /// would one that doesn't go back that far.)
    pub(super) fn older_came(&mut self, channel: &str, before: u64, raw: &[Value], at_start: bool) {
        let Some(st) = self.st.as_mut() else { return };
        let Some(from) = st.timelines.get(channel).and_then(oldest).filter(|from| before >= *from) else { return };
        st.add_page(channel, raw, true, at_start);
        let more = st.timelines.get(channel).and_then(oldest).is_some_and(|now| now < from);
        self.older_there(channel, more || at_start);
    }

    /// The page got the messages around one, for a chat that has its latest: what's older than those goes
    /// before them, if the two meet.
    pub(super) fn around_came(&mut self, channel: &str, raw: &[Value], at_start: bool) {
        let Some(st) = self.st.as_mut() else { return };
        let Some(from) = st.timelines.get(channel).and_then(oldest) else { return };
        let id = |m: &Value| m.get("id").and_then(Value::as_str).and_then(|i| i.parse::<u64>().ok()).unwrap_or(0);
        if !raw.iter().any(|m| id(m) >= from) {
            return;
        }
        let older: Vec<Value> = raw.iter().filter(|m| (1..from).contains(&id(m))).cloned().collect();
        if !older.is_empty() || at_start {
            st.add_page(channel, &older, true, at_start);
            self.older_there(channel, true);
        }
    }

    /// `more`: something older than there was, or it's known that there's nothing.
    fn older_there(&mut self, channel: &str, more: bool) {
        if more {
            self.save_soon();
            self.sought.take_if(|s| s.room == channel);
        } else if let Some(s) = self.sought.as_mut().filter(|s| s.room == channel) {
            // (Zeux had those: the page is taken to where Zeux's begin, now)
            (s.behind, s.at) = (true, Instant::now());
        }
        self.now_there(channel);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeux_discord::model::{Msg, Timeline};
    use zeux_plugin::MessageInfo;

    #[test]
    fn where_a_chat_begins() {
        let msg = |id: &str, pending| Msg { info: MessageInfo { id: id.into(), pending, ..Default::default() }, ..Default::default() };
        assert_eq!(oldest(&Timeline::default()), None);
        assert_eq!(oldest(&Timeline { msgs: vec![msg("5", true), msg("30", false), msg("31", false)], ..Default::default() }), Some(30));
    }
}
