//! A site's own web client, in the hidden browser all platforms share (docs/PLAN.md §9.2): for a
//! platform without an API of its own. The browser is a plugin itself, a part: say `needs =
//! ["web"]` in the manifest. It starts with the first page and ends some seconds after the last.
//!
//! The user signs in on the site, in a window ([`Open::shown`]); then the page is never on screen,
//! and the plugin shows in Zeux what the page receives ([`Seen`]). What the user does in Zeux it does
//! in the page ([`Hand`]).
//!
//! ```no_run
//! # use zeux_plugin::{Ctx, web::*};
//! # async fn one(ctx: Ctx) {
//! let profile = Profile::of(&ctx);
//! let open = Open { profile: profile.name.clone(), url: "https://example.org/chat".into(), shown: false, own: false, hosts: vec!["example.org".into()], title: String::new() };
//! let (page, mut seen) = Page::open(open);
//! while let Some(s) = seen.recv().await {
//!     match s {
//!         Seen::Frame { data, .. } => eprintln!("{} bytes", data.len()),
//!         // (open it again, a while later)
//!         Seen::Closed | Seen::Crashed(_) | Seen::NoBrowser(_) => break,
//!         _ => {}
//!     }
//! }
//! // dropped, the page closes
//! # drop(page);
//! # }
//! ```

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::Duration;

use serde_json::Value;
use tokio::sync::{mpsc, oneshot};
use zeux_core::Ctx;
use zeux_core::web::{Answer, Ask, PART, Told};
use zeux_core::wire::{Between, FromPlugin};

pub use zeux_core::web::{Open, Seen, Sound, host_of};

/// How long the browser may take to show any sign of a new page. (It may have to start first,
/// which on a slow disk takes a while.)
const SLOWEST: Duration = Duration::from_secs(90);

/// How long the browser stays once there's no page any more: the next one may come right after.
const LINGERS: Duration = Duration::from_secs(10);

/// How long it may take to delete a profile.
const FORGETS: Duration = Duration::from_secs(20);

/// What this plugin has in the browser.
#[derive(Default)]
struct Browser {
    /// To Zeux, which passes it on; none: this isn't served.
    out: Option<mpsc::UnboundedSender<FromPlugin>>,
    /// The last number given to a page or a question.
    last: u64,
    pages: HashMap<u64, Here>,
    asked: HashMap<u64, oneshot::Sender<Result<Answer, String>>>,
}

struct Here {
    tx: mpsc::UnboundedSender<Seen>,
    /// Something came of it.
    begun: bool,
}

fn browser() -> MutexGuard<'static, Browser> {
    static BROWSER: LazyLock<Mutex<Browser>> = LazyLock::new(Mutex::default);
    BROWSER.lock().unwrap_or_else(|e| e.into_inner())
}

impl Browser {
    fn next(&mut self) -> u64 {
        self.last += 1;
        self.last
    }

    fn say(&self, say: Between) {
        if let Some(out) = &self.out {
            let _ = out.send(FromPlugin::Peer { peer: PART.into(), say });
        }
    }

    fn ask(&self, ask: &Ask) {
        match serde_json::value::to_raw_value(ask) {
            Ok(m) => self.say(Between::Said(m)),
            Err(e) => eprintln!("something for the browser couldn't be said: {e}"),
        }
    }

    /// The last word of a page.
    fn over(&mut self, page: u64, last: Seen) {
        if let Some(p) = self.pages.remove(&page) {
            let _ = p.tx.send(last);
        }
        self.done();
    }

    /// Without a page, the browser isn't needed much longer.
    fn done(&self) {
        if self.pages.is_empty() {
            let then = self.last;
            tokio::spawn(async move {
                tokio::time::sleep(LINGERS).await;
                let b = browser();
                if b.last == then && b.pages.is_empty() {
                    b.say(Between::Gone(String::new()));
                }
            });
        }
    }
}

/// The plugin is served from now on, and this goes to Zeux.
pub(crate) fn serve(out: mpsc::UnboundedSender<FromPlugin>) {
    // (an answer that was for this plugin's last run finds nobody: that one's numbers were lower)
    let last = std::time::UNIX_EPOCH.elapsed().map_or(0, |t| t.as_millis() as u64);
    *browser() = Browser { out: Some(out), last, ..Default::default() };
}

/// The browser said something.
pub(crate) fn heard(say: Between) {
    let mut b = browser();
    match say {
        Between::Said(m) => match serde_json::from_str(m.get()) {
            Ok(Told::Seen { page, seen: seen @ (Seen::Closed | Seen::NoBrowser(_)) }) => b.over(page, seen),
            Ok(Told::Seen { page, seen }) => {
                if let Some(p) = b.pages.get_mut(&page) {
                    p.begun = true;
                    let _ = p.tx.send(seen);
                }
            }
            Ok(Told::Answer { ask, answer }) => {
                if let Some(back) = b.asked.remove(&ask) {
                    let _ = back.send(answer);
                }
            }
            // (not more of it: there may be a piece of a message in the error)
            Err(e) => eprintln!("what the browser said wasn't understood ({:?} at {})", e.classify(), e.column()),
        },
        Between::Gone(why) => {
            b.asked.clear();
            for (_, p) in b.pages.drain() {
                let _ = p.tx.send(Seen::NoBrowser(why.clone()));
            }
            // what's said from here on is for the next one
            b.say(Between::Gone(String::new()));
        }
    }
}

/// A page. Dropped, it closes.
pub struct Page {
    id: u64,
}

impl Page {
    /// Opens a page: call it in the plugin's runtime. After [`Seen::Closed`] or
    /// [`Seen::NoBrowser`] nothing more comes.
    pub fn open(open: Open) -> (Page, mpsc::UnboundedReceiver<Seen>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let mut b = browser();
        let id = b.next();
        b.pages.insert(id, Here { tx, begun: false });
        b.ask(&Ask::Open { page: id, open });
        tokio::spawn(async move {
            tokio::time::sleep(SLOWEST).await;
            let mut b = browser();
            if b.pages.get(&id).is_some_and(|p| !p.begun) {
                b.ask(&Ask::Close { page: id });
                b.over(id, Seen::NoBrowser("the browser doesn't answer; is Zeux itself up to date?".into()));
            }
        });
        (Page { id }, rx)
    }

    /// What a request was answered with ([`Seen::Answer`]).
    pub async fn body(&self, request: &str) -> Result<Vec<u8>, String> {
        self.hand().body(request).await
    }

    /// Runs a line of script in the page, for what the user does in Zeux. (What it comes to.)
    pub async fn run(&self, script: &str) -> Result<Value, String> {
        self.hand().run(script).await
    }

    /// Whether the page is in front of the user: what Zeux shows of it is. Otherwise it's a tab in
    /// the background, which draws nothing.
    pub fn front(&self, front: bool) {
        self.hand().front(front);
    }

    /// The user is in a call in this page, or left it. Only that long may it have the microphone
    /// ([`Seen::Microphone`]), and is it heard; one that keeps the microphone after it is closed.
    pub fn call(&self, on: bool) {
        self.hand().call(on);
    }

    pub fn files(&self) -> Files {
        Files { page: self.id }
    }

    pub fn hand(&self) -> Hand {
        Hand { page: self.id }
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        let b = browser();
        if b.pages.contains_key(&self.id) {
            b.ask(&Ask::Close { page: self.id });
        }
    }
}

/// The user's hand in a page: does there what they do in Zeux, with the page's own fields, buttons
/// and shortcuts. It can go along with a task, and outlive the page: then all it does fails.
#[derive(Clone, Copy)]
pub struct Hand {
    page: u64,
}

impl Hand {
    /// As [`Page::front`].
    pub fn front(self, front: bool) {
        let b = browser();
        if b.pages.contains_key(&self.page) {
            b.ask(&Ask::Front { page: self.page, front });
        }
    }

    /// As [`Page::call`].
    pub fn call(self, on: bool) {
        let b = browser();
        if b.pages.contains_key(&self.page) {
            b.ask(&Ask::Call { page: self.page, on });
        }
    }

    /// The user picked something of their screen to share in the page's call: the page may begin to
    /// capture it once, now.
    pub fn share(self) {
        let b = browser();
        if b.pages.contains_key(&self.page) {
            b.ask(&Ask::Share { page: self.page });
        }
    }

    /// The user turned their camera on in the page's call, or off: only that long may it have it.
    pub fn camera(self, on: bool) {
        let b = browser();
        if b.pages.contains_key(&self.page) {
            b.ask(&Ask::Camera { page: self.page, on });
        }
    }

    /// What the computer plays goes along with it, from now on ([`Hand::run_with_sound`]): `None`
    /// ends it. An error says why it can't.
    pub async fn sound(self, sound: Sound) -> Result<(), String> {
        let page = self.page;
        done(ask(page, |ask| Ask::Sound { page, ask, sound }).await)
    }

    /// The page's call has no microphone, or isn't heard, whatever the page itself does
    /// ([`Ask::Silence`]).
    pub async fn silence(self, microphone: bool, sound: bool) -> Result<(), String> {
        let page = self.page;
        done(ask(page, |ask| Ask::Silence { page, ask, microphone, sound }).await)
    }

    /// As [`Hand::run`], but a function, which gets the track of that sound.
    pub async fn run_with_sound(self, script: &str) -> Result<Value, String> {
        let (page, script) = (self.page, script.to_string());
        match ask(page, |ask| Ask::RunWithSound { page, ask, script }).await? {
            Answer::Value(v) => Ok(v),
            _ => Err("not an answer to that".into()),
        }
    }

    /// As [`Page::body`].
    pub async fn body(self, request: &str) -> Result<Vec<u8>, String> {
        let (page, request) = (self.page, request.to_string());
        match ask(page, |ask| Ask::Body { page, ask, request }).await? {
            Answer::Body(b) => Ok(b),
            _ => Err("not an answer to that".into()),
        }
    }

    /// As [`Page::run`].
    pub async fn run(self, script: &str) -> Result<Value, String> {
        let (page, script) = (self.page, script.to_string());
        match ask(page, |ask| Ask::Run { page, ask, script }).await? {
            Answer::Value(v) => Ok(v),
            _ => Err("not an answer to that".into()),
        }
    }

    /// Types a text where the page's cursor is, as one piece. (The page has to be in front.)
    pub async fn type_text(self, text: &str) -> Result<(), String> {
        let (page, text) = (self.page, text.to_string());
        done(ask(page, |ask| Ask::Type { page, ask, text }).await)
    }

    /// Presses a key and lets go of it, by its name on the web, with what's held down before it:
    /// "Enter", "r", "Shift+Enter". A letter pressed is a shortcut: it isn't typed. (The page has to
    /// be in front.)
    pub async fn press(self, keys: &str) -> Result<(), String> {
        let (page, keys) = (self.page, keys.to_string());
        done(ask(page, |ask| Ask::Press { page, ask, keys }).await)
    }

    /// Clicks there, in the page's own pixels from its corner. (The page has to be in front.)
    pub async fn click(self, x: f64, y: f64) -> Result<(), String> {
        let page = self.page;
        done(ask(page, |ask| Ask::Click { page, ask, x, y, menu: false }).await)
    }

    /// The same with the right button, for the menu of what's there.
    pub async fn click_menu(self, x: f64, y: f64) -> Result<(), String> {
        let page = self.page;
        done(ask(page, |ask| Ask::Click { page, ask, x, y, menu: true }).await)
    }

    /// A video in the page is looked at from now on, or no longer (`None`): [`Ask::View`].
    pub async fn view(self, view: u32, which: Option<&str>) -> Result<(), String> {
        let (page, which) = (self.page, which.map(str::to_string));
        done(ask(page, |ask| Ask::View { page, ask, view, which }).await)
    }

    /// The next picture of it, a JPEG no larger than `width`; empty: there's none just now. (Asked for
    /// at once, also before it's waited for.)
    pub fn picture(self, view: u32, width: u32) -> impl Future<Output = Result<Vec<u8>, String>> + Send + 'static {
        let page = self.page;
        let answer = ask(page, move |ask| Ask::Picture { page, ask, view, width });
        async move {
            match answer.await? {
                Answer::Body(b) => Ok(b),
                _ => Err("not an answer to that".into()),
            }
        }
    }

    /// Puts files into the page's own field for them (`into`: which, as a CSS selector).
    pub async fn put(self, into: &str, files: Vec<String>) -> Result<(), String> {
        let (page, into) = (self.page, into.to_string());
        done(ask(page, |ask| Ask::Put { page, ask, into, files }).await)
    }
}

fn done(a: Result<Answer, String>) -> Result<(), String> {
    match a? {
        Answer::Done => Ok(()),
        _ => Err("not an answer to that".into()),
    }
}

/// Gets files for a page (its pictures, which it doesn't load itself), through the browser: the
/// site sees no other program. Without the page's cookies.
#[derive(Clone, Copy)]
pub struct Files {
    page: u64,
}

impl Files {
    /// The caller says which addresses are fine; one that sends elsewhere isn't followed.
    pub async fn get(self, url: &str) -> Result<Vec<u8>, String> {
        let (page, url) = (self.page, url.to_string());
        match ask(page, |ask| Ask::Get { page, ask, url }).await? {
            Answer::File(b) => Ok(b),
            _ => Err("not an answer to that".into()),
        }
    }
}

/// (What is asked first goes first, however long the answers take. A browser that hangs is ended
/// by Zeux, so there always is one.)
fn ask(page: u64, make: impl FnOnce(u64) -> Ask) -> impl Future<Output = Result<Answer, String>> + Send + 'static {
    let mut b = browser();
    let rx = b.pages.contains_key(&page).then(|| {
        let (tx, rx) = oneshot::channel();
        let n = b.next();
        b.asked.insert(n, tx);
        b.ask(&make(n));
        rx
    });
    async move {
        match rx {
            Some(rx) => rx.await.unwrap_or_else(|_| Err("the browser is gone".into())),
            None => Err("the page is gone".into()),
        }
    }
}

/// Where an account is signed in: a browser profile of its own (cookies, storage), in the browser's
/// folder in Zeux's.
#[derive(Clone, Debug)]
pub struct Profile {
    /// For [`Open::profile`].
    pub name: String,
    pub dir: PathBuf,
}

impl Profile {
    pub fn of(ctx: &Ctx) -> Profile {
        let name = ctx.id.replace('/', "-");
        // `<data>/accounts/<protocol>/<account>`
        let data = ctx.dir.ancestors().nth(3).unwrap_or(&ctx.dir);
        Profile { dir: zeux_core::parts::folder(data, PART).join(&name), name }
    }

    /// Whether it's on the disk (one the browser couldn't make is only in its memory).
    pub fn is_kept(&self) -> bool {
        self.dir.join("Preferences").exists() || self.dir.join("Network").exists()
    }

    /// Deletes it, with the sign-in. Its pages are closed. (The browser does it, which may have its
    /// files open; if there's no browser, they're only files.)
    pub async fn forget(&self) -> Result<(), String> {
        let asked = {
            let mut b = browser();
            let (tx, rx) = oneshot::channel();
            let n = b.next();
            if self.dir.exists() && b.out.is_some() {
                b.asked.insert(n, tx);
                b.ask(&Ask::Forget { ask: n, profile: self.name.clone() });
            }
            rx
        };
        let done = tokio::time::timeout(FORGETS, asked).await;
        browser().done();
        if matches!(done, Ok(Ok(Ok(Answer::Done)))) {
            return Ok(());
        }
        match std::fs::remove_dir_all(&self.dir) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("{}: {e}", self.dir.display())),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// For a test that serves a plugin: there's one browser for the whole program.
    pub static TURNS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    fn next(rx: &mut mpsc::UnboundedReceiver<FromPlugin>) -> Option<Ask> {
        match rx.try_recv().expect("something is said") {
            FromPlugin::Peer { peer, say: Between::Said(m) } if peer == "web" => Some(serde_json::from_str(m.get()).unwrap()),
            FromPlugin::Peer { say: Between::Gone(_), .. } => None,
            m => panic!("{m:?}"),
        }
    }

    fn told(t: &Told) {
        heard(Between::Said(serde_json::value::to_raw_value(t).unwrap()));
    }

    fn open() -> Open {
        Open { profile: "x-a1".into(), url: "https://example.org/".into(), shown: false, own: false, hosts: vec!["example.org".into()], title: String::new() }
    }

    #[tokio::test(start_paused = true)]
    async fn pages_in_a_browser_that_comes_and_goes() {
        let _turn = TURNS.lock().await;
        let (tx, mut rx) = mpsc::unbounded_channel();
        serve(tx);
        let (page, mut seen) = Page::open(open());
        let Some(Ask::Open { page: n, open: o }) = next(&mut rx) else { panic!() };
        assert_eq!(o, open());
        told(&Told::Seen { page: n, seen: Seen::Title("t".into()) });
        assert_eq!(seen.recv().await, Some(Seen::Title("t".into())));

        // asked in this order, answered in another
        let (a, b) = (page.files().get("https://example.org/a.png"), page.run("1 + 1"));
        let (a, b) = (tokio::spawn(a), b);
        tokio::task::yield_now().await;
        let mut numbers = HashMap::new();
        let b = async {
            let r = b.await;
            assert_eq!(r, Ok(Value::from(2)));
        };
        let answers = async {
            tokio::task::yield_now().await;
            while let Ok(FromPlugin::Peer { say: Between::Said(m), .. }) = rx.try_recv() {
                match serde_json::from_str(m.get()).unwrap() {
                    Ask::Get { ask, .. } => numbers.insert("get", ask),
                    Ask::Run { ask, .. } => numbers.insert("run", ask),
                    a => panic!("{a:?}"),
                };
            }
            told(&Told::Answer { ask: numbers["run"], answer: Ok(Answer::Value(2.into())) });
            told(&Told::Answer { ask: numbers["get"], answer: Err("HTTP 404".into()) });
        };
        tokio::join!(b, answers);
        assert_eq!(a.await.unwrap(), Err("HTTP 404".into()));

        // the user's hand, in a task of its own
        let hand = page.hand();
        let typing = tokio::spawn(async move {
            hand.type_text("hi").await?;
            hand.press("Enter").await
        });
        tokio::task::yield_now().await;
        let Some(Ask::Type { ask, text, .. }) = next(&mut rx) else { panic!() };
        assert_eq!(text, "hi");
        told(&Told::Answer { ask, answer: Ok(Answer::Done) });
        tokio::task::yield_now().await;
        let Some(Ask::Press { ask, keys, .. }) = next(&mut rx) else { panic!() };
        assert_eq!(keys, "Enter");
        told(&Told::Answer { ask, answer: Err("no such key".into()) });
        assert_eq!(typing.await.unwrap(), Err("no such key".into()));

        // it stops: whoever waits is told, and the next page is for the next one
        let waiting = tokio::spawn(page.files().get("https://example.org/b.png"));
        tokio::task::yield_now().await;
        assert!(matches!(next(&mut rx), Some(Ask::Get { .. })));
        heard(Between::Gone("it crashed".into()));
        assert_eq!(waiting.await.unwrap(), Err("the browser is gone".into()));
        assert_eq!(seen.recv().await, Some(Seen::NoBrowser("it crashed".into())));
        assert_eq!(seen.recv().await, None);
        assert_eq!(next(&mut rx), None);
        assert_eq!(page.run("1").await, Err("the page is gone".into()));
        drop(page);
        assert!(rx.try_recv().is_err());

        // closed: once nothing is open for a while, the browser isn't needed
        let (page, mut seen) = Page::open(open());
        let Some(Ask::Open { page: n, .. }) = next(&mut rx) else { panic!() };
        drop(page);
        assert_eq!(next(&mut rx), Some(Ask::Close { page: n }));
        told(&Told::Seen { page: n, seen: Seen::Closed });
        assert_eq!(seen.recv().await, Some(Seen::Closed));
        let (page, mut seen) = Page::open(open());
        assert!(matches!(next(&mut rx), Some(Ask::Open { .. })));
        tokio::time::sleep(LINGERS * 2).await;
        assert!(rx.try_recv().is_err(), "there's a page again");

        // no sign of life at all: a Zeux that doesn't know what a part is
        assert!(matches!(seen.recv().await, Some(Seen::NoBrowser(why)) if why.contains("up to date")));
        assert!(matches!(next(&mut rx), Some(Ask::Close { .. })));
        tokio::time::sleep(LINGERS * 2).await;
        assert_eq!(next(&mut rx), None);
        drop(page);
    }

    #[test]
    fn where_an_account_is_signed_in() {
        let ctx = Ctx { id: "discord-web/a17".into(), dir: "/z/accounts/discord-web/a17".into(), events: zeux_core::Events::new(|| {}) };
        let p = Profile::of(&ctx);
        assert_eq!((p.name.as_str(), p.dir), ("discord-web-a17", PathBuf::from("/z/parts/web/discord-web-a17")));
    }
}
