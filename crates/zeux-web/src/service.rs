//! The browser as platforms have it: a part of Zeux (docs/PLAN.md §9.1, §9.2). It does what they
//! ask ([`Ask`]) and tells them what their pages see. Each has only its own pages.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use tokio::sync::mpsc;
use zeux_plugin::part::{Part, Peer};
use zeux_plugin::wire::RawValue;
use zeux_core::web::{Answer, Ask, Open, PART, Seen, Told};

use crate::engine::{self, Options, Page};

pub struct Browser {
    /// The folder all profiles are in.
    root: PathBuf,
    /// The platforms in touch, by name: what they ask is done in turn, once the browser runs.
    peers: Mutex<HashMap<String, mpsc::UnboundedSender<Ask>>>,
}

type Pages = Arc<Mutex<HashMap<u64, Page>>>;

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Browser {
    pub fn new(root: PathBuf) -> Browser {
        Browser { root, peers: Mutex::default() }
    }
}

impl Part for Browser {
    fn name(&self) -> &'static str {
        PART
    }

    fn heard(&self, from: &Peer, said: &RawValue) {
        let ask: Ask = match serde_json::from_str(said.get()) {
            Ok(a) => a,
            Err(e) => return eprintln!("{}: it asked for something this browser doesn't know: {e}", from.name()),
        };
        let mut peers = locked(&self.peers);
        let tx = peers.entry(from.name().to_string()).or_insert_with(|| {
            let (tx, rx) = mpsc::unbounded_channel();
            tokio::spawn(work(self.root.clone(), from.clone(), rx));
            tx
        });
        let _ = tx.send(ask);
    }

    fn gone(&self, from: &str) {
        // (its pages close with it)
        locked(&self.peers).remove(from);
    }
}

/// Does what a platform asks, until it's gone.
async fn work(root: PathBuf, peer: Peer, mut rx: mpsc::UnboundedReceiver<Ask>) {
    let pages = Pages::default();
    while let Some(ask) = rx.recv().await {
        match ask {
            Ask::Open { page, open } => {
                let told = |seen| peer.say(&Told::Seen { page, seen });
                if !profile_ok(peer.name(), &open.profile) {
                    told(Seen::NoBrowser(format!("{:?} is no profile of its own", open.profile)));
                    continue;
                }
                if let Err(e) = engine::start(&root, &[]).await {
                    told(Seen::NoBrowser(e));
                    continue;
                }
                // (it went away while the browser started: nobody would close the page)
                if rx.is_closed() {
                    break;
                }
                show(&root, page, open, &pages, &peer);
            }
            Ask::Close { page } => {
                let page = locked(&pages).remove(&page);
                drop(page);
            }
            Ask::Forget { ask, profile } => {
                let (root, own) = (root.clone(), profile_ok(peer.name(), &profile));
                answer(&peer, ask, own.then_some(async move { engine::forget(&root, &profile).await }), |()| Answer::Done);
            }
            Ask::Front { page, front } => {
                if let Some(p) = locked(&pages).get(&page) {
                    p.front(front);
                }
            }
            Ask::Call { page, on } => {
                if let Some(p) = locked(&pages).get(&page) {
                    p.call(on);
                }
            }
            Ask::Share { page } => {
                if let Some(p) = locked(&pages).get(&page) {
                    p.share();
                }
            }
            Ask::Camera { page, on } => {
                if let Some(p) = locked(&pages).get(&page) {
                    p.camera(on);
                }
            }
            Ask::Body { page, ask, request } => {
                let r = locked(&pages).get(&page).map(|p| p.reach().body(&request));
                answer(&peer, ask, r, Answer::Body);
            }
            Ask::Run { page, ask, script } => {
                let r = locked(&pages).get(&page).map(|p| p.reach().run(&script));
                answer(&peer, ask, r, Answer::Value);
            }
            Ask::Sound { page, ask, sound } => {
                let r = locked(&pages).get(&page).map(|p| p.reach().sound(sound));
                answer(&peer, ask, r, |()| Answer::Done);
            }
            Ask::Silence { page, ask, microphone, sound } => {
                let r = locked(&pages).get(&page).map(|p| p.reach().silence(microphone, sound));
                answer(&peer, ask, r, |()| Answer::Done);
            }
            Ask::RunWithSound { page, ask, script } => {
                let r = locked(&pages).get(&page).map(|p| p.reach().run_with_sound(&script));
                answer(&peer, ask, r, Answer::Value);
            }
            Ask::Type { page, ask, text } => {
                let r = locked(&pages).get(&page).map(|p| p.reach().type_text(&text));
                answer(&peer, ask, r, |()| Answer::Done);
            }
            Ask::Press { page, ask, keys } => {
                let r = locked(&pages).get(&page).map(|p| p.reach().press(&keys));
                answer(&peer, ask, r, |()| Answer::Done);
            }
            Ask::Click { page, ask, x, y, menu } => {
                let r = locked(&pages).get(&page).map(|p| p.reach().click(x, y, menu));
                answer(&peer, ask, r, |()| Answer::Done);
            }
            Ask::View { page, ask, view, which } => {
                let r = locked(&pages).get(&page).map(|p| p.reach().view(view, which));
                answer(&peer, ask, r, |()| Answer::Done);
            }
            Ask::Picture { page, ask, view, width } => {
                let r = locked(&pages).get(&page).map(|p| p.reach().picture(view, width));
                answer(&peer, ask, r, Answer::Body);
            }
            Ask::Put { page, ask, into, files } => {
                let r = locked(&pages).get(&page).map(|p| p.reach().put(&into, files));
                answer(&peer, ask, r, |()| Answer::Done);
            }
            Ask::Get { page, ask, url } => {
                let r = locked(&pages).get(&page).map(|p| p.reach().get(url));
                answer(&peer, ask, r, Answer::File);
            }
        }
    }
}

/// Opens a page, and says what it sees for as long as it's there.
fn show(root: &std::path::Path, page: u64, open: Open, pages: &Pages, peer: &Peer) {
    let Open { profile, url, shown, own, hosts, title } = open;
    let (p, mut seen) = Page::open(Options { profile: root.join(profile), url, shown, own, hosts, title });
    locked(pages).insert(page, p);
    let (pages, peer) = (Arc::downgrade(pages), peer.clone());
    tokio::spawn(async move {
        while let Some(s) = seen.recv().await {
            let over = s == Seen::Closed;
            peer.say(&Told::Seen { page, seen: s });
            if over {
                // (its window closed by the user: there's nothing left to close)
                let page = pages.upgrade().and_then(|p| locked(&p).remove(&page));
                drop(page);
                return;
            }
        }
    });
}

/// Tells a question's answer once there is one. None: the page isn't there.
fn answer<T: Send + 'static>(peer: &Peer, ask: u64, r: Option<impl Future<Output = Result<T, String>> + Send + 'static>, kind: impl FnOnce(T) -> Answer + Send + 'static) {
    let peer = peer.clone();
    tokio::spawn(async move {
        let answer = match r {
            Some(r) => r.await.map(kind),
            None => Err("the page is gone".into()),
        };
        peer.say(&Told::Answer { ask, answer });
    });
}

/// The profile of an account of this platform (`zeux_plugin::web::Profile`), so nobody signs in as
/// another platform's by mistake; and a folder's name right in the browser's own, as it takes only
/// those, and keeps the others' in memory without a word.
fn profile_ok(platform: &str, name: &str) -> bool {
    let account = name.strip_prefix(platform).and_then(|n| n.strip_prefix("-a")).unwrap_or_default();
    account.starts_with(|c: char| c.is_ascii_digit()) && name.len() <= 100 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_profile_stays_in_its_folder() {
        assert!(profile_ok("discord-web", "discord-web-a0001766712345678-1"));
        for bad in ["", "discord-web", "discord-web-a", "discord-web-a1/../b", "discord-web-a1\\b", "discord-web-a1.b", "discord-web-a1 ", "../discord-web-a1"] {
            assert!(!profile_ok("discord-web", bad), "{bad:?}");
        }
        // another platform's
        assert!(!profile_ok("discord", "discord-web-a1") && !profile_ok("vk", "discord-web-a1"));
    }
}
