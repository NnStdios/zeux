//! Who talks in the call. Discord's connection doesn't say it; its page shows it, with a ring round
//! the pictures of those who do, and that's read there. Only while the user is in a call.

use std::time::Duration;

use serde_json::Value;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use zeux_plugin::Event;
use zeux_plugin::web::Page;

use super::Account;

/// How often it's looked.
const LOOKS: Duration = Duration::from_millis(180);

/// Every ring there is: whose by the address of the picture; "me" and "?" for pictures that don't say
/// (the ones for people without one). The user's own is the only one in their part of the page
/// that is an image: the others there are backgrounds.
const RINGS: &str = r#"(() => {
const own = [...document.querySelectorAll('section')].find(s => s.querySelectorAll('[role="switch"][aria-checked]').length > 1)
const all = [...document.querySelectorAll('[style*="--status-speaking"]')].map(e => {
  const back = e.style.backgroundImage
  const pic = back || [...e.parentElement?.children ?? []].find(c => c.tagName === 'IMG')?.src || ''
  return /\/(?:avatars|users)\/(\d+)\//.exec(pic)?.[1] ?? (!back && own?.contains(e) ? 'me' : '?')
})
return [...new Set(all)].sort()
})()"#;

/// The looking; it stops when this is dropped.
pub(super) struct Rings {
    watch: JoinHandle<()>,
    seen: mpsc::UnboundedReceiver<Vec<String>>,
}

impl Drop for Rings {
    fn drop(&mut self) {
        self.watch.abort();
    }
}

impl Rings {
    fn of(page: &Page) -> Rings {
        let (hand, (tx, seen)) = (page.hand(), mpsc::unbounded_channel());
        let watch = tokio::spawn(async move {
            let mut last: Vec<String> = vec![];
            loop {
                // (a page that goes elsewhere just then can't say)
                if let Ok(Value::Array(now)) = hand.clone().run(RINGS).await {
                    let now: Vec<String> = now.iter().filter_map(Value::as_str).map(str::to_string).collect();
                    if now != last {
                        last.clone_from(&now);
                        if tx.send(now).is_err() {
                            return;
                        }
                    }
                }
                tokio::time::sleep(LOOKS).await;
            }
        });
        Rings { watch, seen }
    }
}

/// Who has a ring now; nothing ever, while there's no call.
pub(super) async fn seen_in(rings: &mut Option<Rings>) -> Option<Vec<String>> {
    match rings {
        Some(r) => r.seen.recv().await,
        None => std::future::pending().await,
    }
}

/// Whose rings they are: `(the others, me)`. `plain`: those in the call who have no picture of their
/// own; a picture that doesn't say whose it is, is theirs if there's only one.
fn whose(rings: &[String], me: &str, plain: &[String]) -> (Vec<String>, bool) {
    let mut others: Vec<String> = rings.iter().filter(|r| !["me", "?", me].contains(&r.as_str())).cloned().collect();
    if let ([one], true) = (plain, rings.iter().any(|r| r == "?")) {
        others.push(one.clone());
    }
    (others, rings.iter().any(|r| r == "me" || r == me))
}

impl Account {
    /// The call began, or it's over.
    pub(super) fn watch_rings(&mut self, page: Option<&Page>) {
        match page {
            Some(page) if self.rings_seen.is_none() => self.rings_seen = Some(Rings::of(page)),
            Some(_) => {}
            None if self.rings_seen.take().is_some() => self.ctx.send(Event::Talking { account: self.ctx.id.clone(), users: vec![], me: false }),
            None => {}
        }
    }

    pub(super) fn talk(&mut self, rings: Option<Vec<String>>) {
        let (Some(rings), Some(st), Some(call)) = (rings, &self.st, &self.call) else { return self.watch_rings(None) };
        let (users, me) = whose(&rings, &self.me.id, &st.plain_in(call.room()));
        self.ctx.send(Event::Talking { account: self.ctx.id.clone(), users, me });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whose_rings() {
        let v = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(whose(&v(&["200", "201"]), "200", &[]), (v(&["201"]), true));
        assert_eq!(whose(&v(&["202", "me"]), "200", &v(&["201"])), (v(&["202"]), true));
        // a picture that doesn't say whose it is
        assert_eq!(whose(&v(&["?"]), "200", &v(&["201"])), (v(&["201"]), false));
        assert_eq!(whose(&v(&["?"]), "200", &v(&["201", "203"])), (vec![], false));
        assert_eq!(whose(&[], "200", &v(&["201"])), (vec![], false));
    }
}
