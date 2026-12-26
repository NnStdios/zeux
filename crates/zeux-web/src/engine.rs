//! The hidden browser: Chromium through CEF, one for every page.
//!
//! A page is a site's own web client, signed in by the user in a window of the site itself
//! ([`Page::open`] with `shown`). Hidden, it isn't painted at all: Zeux only listens to what the
//! site sends it ([`Seen`]), through the browser's own DevTools, inside this process (no port is
//! open), and shows that itself. Nothing of Zeux's stays in the page: a line of script runs in it, or
//! a key is pressed, only when the user does something in Zeux that the page has to do too
//! ([`Reach::run`], [`Reach::press`]).
//!
//! What the page sends is never looked at: those events are dropped by their name, unread, as the
//! sign-in's token is in them ([`HEARD`]).
//!
//! A page has the microphone, and is heard, only while the user is in a call in it, which they joined
//! in Zeux, or while it's theirs, in a window ([`Page::call`]). A hidden one never has the camera or
//! the screen; in the user's own window the browser itself asks them for those ([`Options::own`]).
//!
//! CEF works on the program's main thread ([`run`]); everything here can be called from any other.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use cef::*;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use zeux_core::web::{Seen, Sound, host_of};

use crate::sound;

/// The DevTools events that are read: only what the page receives. All others are dropped by their
/// name, not parsed: `Network.webSocketFrameSent` and `Network.requestWillBeSent*` hold the token.
const HEARD: [&str; 6] = [
    "Network.webSocketCreated",
    "Network.webSocketFrameReceived",
    "Network.webSocketClosed",
    "Network.responseReceived",
    "Network.loadingFinished",
    "Network.loadingFailed",
];

/// How much of the answers the browser keeps for [`Reach::body`], in bytes.
const KEPT: u32 = 24 << 20;

/// The largest file fetched (a picture for a chat, or one to save), in bytes.
const LARGEST: usize = 200 << 20;

/// How often a hidden page may draw itself, a second: hardly ever, and as any page does while it's in
/// front ([`Page::front`]). Nobody sees it, but what a page opens takes a few pictures to be there.
const DRAWS: (i32, i32) = (1, 60);

/// How long a page may keep the microphone once the call is over, in milliseconds.
const LETS_GO: i64 = 8000;

/// How long a page's profile stays open after it, in milliseconds: one that is opened again while
/// the browser still puts it away never is.
const LEFT: i64 = 3000;

/// How long a page may take to answer what it's asked.
const ANSWERS: Duration = Duration::from_secs(15);
/// How long after the user picked what to share a page may begin to capture it.
const SHARES: Duration = Duration::from_secs(15);

pub struct Options {
    /// The page's profile (cookies, storage): a folder right under the engine's root, not deeper.
    pub profile: PathBuf,
    pub url: String,
    /// A window, for signing in. Otherwise the page is never on screen.
    pub shown: bool,
    /// A window that is Chrome's in all but its toolbar: the camera and the screen are there for
    /// the user to give, in Chrome's own dialogs.
    pub own: bool,
    /// The sites the page itself may go to, with what's under them ("discord.com").
    pub hosts: Vec<String>,
    /// What its window is called; the site's address goes with it.
    pub title: String,
}

/// A page. Dropped, it closes.
pub struct Page {
    id: u32,
}

type Answered = oneshot::Sender<Result<Value, String>>;

/// A page on the browser's thread.
struct Live {
    browser: Browser,
    window: Option<Window>,
    _heard: Option<Registration>,
    waiting: HashMap<i32, Answered>,
    last: i32,
    /// The user is in a call in it.
    call: bool,
    /// How often that changed.
    calls: u64,
    /// It has the microphone.
    holds: bool,
    /// Until then it may begin to capture the screen, once.
    share: Option<Instant>,
    /// What the computer plays, on its way into its call.
    sound: Option<Sounding>,
    /// How often that was asked for, or ended.
    sounds: u64,
}

/// The computer's sound in a page: what makes it a track, as long as it's wanted.
struct Sounding {
    object: String,
    wanted: Arc<AtomicBool>,
}

impl Drop for Sounding {
    fn drop(&mut self) {
        self.wanted.store(false, Ordering::Relaxed);
    }
}

thread_local! {
    /// The pages, on the browser's thread.
    static PAGES: RefCell<HashMap<u32, Live>> = RefCell::new(HashMap::new());
    /// The profiles of the pages that closed just now ([`LEFT`]).
    static PROFILES: RefCell<VecDeque<RequestContext>> = const { RefCell::new(VecDeque::new()) };
}

/// What a page's handlers share.
struct Link {
    id: u32,
    url: String,
    shown: bool,
    own: bool,
    hosts: Vec<String>,
    title: String,
    tx: mpsc::UnboundedSender<Seen>,
    /// The answers that have begun: the request, its address and status.
    begun: Mutex<HashMap<String, (String, u16)>>,
}

impl Link {
    fn see(&self, s: Seen) {
        let _ = self.tx.send(s);
    }
}

impl Page {
    pub fn open(o: Options) -> (Page, mpsc::UnboundedReceiver<Seen>) {
        static LAST: AtomicU32 = AtomicU32::new(0);
        let id = LAST.fetch_add(1, Ordering::Relaxed) + 1;
        let (tx, rx) = mpsc::unbounded_channel();
        let link = Arc::new(Link { id, url: o.url, shown: o.shown, own: o.shown && o.own, hosts: o.hosts, title: o.title, tx, begun: Mutex::default() });
        let profile = o.profile;
        on_ui(move || create(link, &profile));
        (Page { id }, rx)
    }

    /// Whether the page is in front of the user: what Zeux shows of it is. Otherwise it's a tab in
    /// the background, which draws nothing. One in a window comes before the others.
    pub fn front(&self, front: bool) {
        let id = self.id;
        on_ui(move || {
            let (host, window) = PAGES.with_borrow(|p| p.get(&id).map_or((None, None), |l| (l.browser.host(), l.window.clone())));
            if let Some(w) = window {
                if front {
                    if w.is_minimized() != 0 {
                        w.restore();
                    }
                    w.activate();
                }
                return;
            }
            if let Some(h) = host {
                h.set_windowless_frame_rate(if front { DRAWS.1 } else { DRAWS.0 });
                h.was_hidden(i32::from(!front));
                h.set_focus(i32::from(front));
            }
        });
    }

    /// The user is in a call in this page, or left it. Only that long may it have the microphone,
    /// and is it heard; one that keeps the microphone after it is closed.
    pub fn call(&self, on: bool) {
        let id = self.id;
        on_ui(move || {
            let host = PAGES.with_borrow_mut(|p| {
                let l = p.get_mut(&id)?;
                (l.call, l.calls, l.share) = (on, l.calls + 1, None);
                (l.sound, l.sounds) = (None, l.sounds + 1);
                l.browser.host()
            });
            if let Some(h) = host {
                h.set_audio_muted(i32::from(!on));
            }
            if !on {
                lets_go(id);
            }
        });
    }

    /// The user picked something of their screen to share in this page's call: it may begin to
    /// capture that once, now.
    pub fn share(&self) {
        let id = self.id;
        on_ui(move || {
            PAGES.with_borrow_mut(|p| {
                if let Some(l) = p.get_mut(&id).filter(|l| l.call) {
                    l.share = Some(Instant::now() + SHARES);
                }
            });
        });
    }

    pub fn reach(&self) -> Reach {
        Reach { page: self.id }
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        let id = self.id;
        on_ui(move || {
            // (not while PAGES is borrowed: closing calls back here)
            let found = PAGES.with_borrow(|p| p.get(&id).map(|l| (l.browser.clone(), l.window.clone())));
            if let Some((browser, window)) = found {
                match window {
                    Some(w) => w.close(),
                    None => {
                        if let Some(h) = browser.host() {
                            h.close_browser(1);
                        }
                    }
                }
            }
        });
    }
}

/// What a page can be asked, for as long as it's there. What is asked first is done first, also
/// when its answer isn't waited for.
#[derive(Clone, Copy)]
pub struct Reach {
    page: u32,
}

impl Reach {
    /// What a request was answered with ([`Seen::Answer`]).
    pub fn body(self, request: &str) -> impl Future<Output = Result<Vec<u8>, String>> + Send + 'static {
        let answer = self.ask("Network.getResponseBody", json!({ "requestId": request }));
        async move {
            let v = answer.await?;
            let body = v.get("body").and_then(Value::as_str).unwrap_or_default();
            if v.get("base64Encoded").and_then(Value::as_bool) == Some(true) {
                base64::engine::general_purpose::STANDARD.decode(body).map_err(|e| e.to_string())
            } else {
                Ok(body.as_bytes().to_vec())
            }
        }
    }

    /// Runs a line of script in the page, for what the user does in Zeux.
    pub fn run(self, script: &str) -> impl Future<Output = Result<Value, String>> + Send + 'static {
        let answer = self.ask("Runtime.evaluate", json!({ "expression": script, "returnByValue": true, "awaitPromise": true }));
        async move { came_to(&answer.await?) }
    }

    /// As [`Self::run`], but a function, which gets the track of the computer's sound.
    pub fn run_with_sound(self, script: &str) -> impl Future<Output = Result<Value, String>> + Send + 'static {
        let script = format!("function() {{ return ({script})(this.track) }}");
        async move {
            let object = self.live(|l| l.sound.as_ref().map(|s| s.object.clone())).await.flatten().ok_or("there is no sound for it")?;
            came_to(&self.call_on(&object, &script, vec![]).await?)
        }
    }

    /// The computer's sound comes into the page's call from now on, as a track that only
    /// [`Self::run_with_sound`] gives to the page. It ends with the call, when the page stops the
    /// track, and when this is asked again (`None`: only that).
    pub fn sound(self, sound: Sound) -> impl Future<Output = Result<(), String>> + Send + 'static {
        let begins = self.live(move |l| {
            (l.sound, l.sounds) = (None, l.sounds + 1);
            (l.call, l.sounds)
        });
        async move {
            let (call, begun) = begins.await.ok_or("the page is gone")?;
            if sound == Sound::None {
                return Ok(());
            }
            if !call {
                return Err("there's no call in the page".into());
            }
            let v = self.ask("Runtime.evaluate", json!({ "expression": TRACK })).await?;
            let Some(object) = v.pointer("/result/objectId").and_then(Value::as_str).map(str::to_string) else {
                return Err(came_to(&v).err().unwrap_or_else(|| "the page has no such track".into()));
            };
            let wanted = Arc::new(AtomicBool::new(true));
            let into = Feed { reach: self, object: object.clone(), wanted: wanted.clone(), behind: Arc::default(), runtime: tokio::runtime::Handle::current() };
            // (it waits until the system gives it)
            tokio::task::spawn_blocking(move || sound::hear(sound, move |piece| into.give(piece))).await.map_err(|e| e.to_string())??;
            let made = Sounding { object, wanted };
            // (what isn't kept ends there)
            let kept = self.live(move |l| {
                let still = l.sounds == begun;
                if still {
                    l.sound = Some(made);
                }
                still
            });
            if kept.await == Some(true) { Ok(()) } else { Err("the call is over".into()) }
        }
    }

    /// Something of the page's, on the browser's thread. None: it's gone.
    fn live<T: Send + 'static>(self, f: impl FnOnce(&mut Live) -> T + Send + 'static) -> impl Future<Output = Option<T>> + Send + 'static {
        let (tx, rx) = oneshot::channel();
        on_ui(move || {
            let r = PAGES.with_borrow_mut(|p| p.get_mut(&self.page).map(f));
            let _ = tx.send(r);
        });
        async move { rx.await.ok().flatten() }
    }

    /// Runs a function of something in the page (its number there), which is `this` in it.
    fn call_on(self, object: &str, function: &str, with: Vec<Value>) -> impl Future<Output = Result<Value, String>> + Send + 'static {
        let with: Vec<Value> = with.into_iter().map(|v| json!({ "value": v })).collect();
        self.ask("Runtime.callFunctionOn", json!({ "objectId": object, "functionDeclaration": function, "arguments": with, "returnByValue": true, "awaitPromise": true }))
    }

    /// Types a text where the page's cursor is.
    pub fn type_text(self, text: &str) -> impl Future<Output = Result<(), String>> + Send + 'static {
        let answer = self.ask("Input.insertText", json!({ "text": text }));
        async move { answer.await.map(drop) }
    }

    /// Presses a key and lets go of it ("Enter", "r", "Shift+Enter").
    pub fn press(self, keys: &str) -> impl Future<Output = Result<(), String>> + Send + 'static {
        let pressed = Key::named(keys).map(|k| {
            // (both are on their way before the first is answered: nothing comes in between)
            (self.ask("Input.dispatchKeyEvent", k.event(true)), self.ask("Input.dispatchKeyEvent", k.event(false)))
        });
        let keys = keys.to_string();
        async move {
            let (down, up) = pressed.ok_or_else(|| format!("{keys:?} is no key this browser knows"))?;
            down.await?;
            up.await.map(drop)
        }
    }

    /// Puts files into the page's own field for them.
    pub fn put(self, into: &str, files: Vec<String>) -> impl Future<Output = Result<(), String>> + Send + 'static {
        let field = self.ask("Runtime.evaluate", json!({ "expression": format!("document.querySelector({})", json!(into)) }));
        async move {
            let field = field.await?;
            let Some(field) = field.pointer("/result/objectId").cloned() else { return Err("the page has no field for files".into()) };
            self.ask("DOM.setFileInputFiles", json!({ "files": files, "objectId": field })).await.map(drop)
        }
    }

    fn ask(self, method: &'static str, params: Value) -> impl Future<Output = Result<Value, String>> + Send + 'static {
        let (tx, rx) = oneshot::channel();
        on_ui(move || devtools(self.page, method, params, Some(tx)));
        async move {
            // (a page whose process just crashed may never answer)
            match tokio::time::timeout(ANSWERS, rx).await {
                Ok(r) => r.unwrap_or_else(|_| Err("the page is gone".into())),
                Err(_) => Err("the page didn't answer".into()),
            }
        }
    }

    /// Gets a file for the page (its pictures, which it doesn't load itself), through the browser:
    /// the site sees no other program. Without the page's cookies. The caller says which addresses
    /// are fine; one that sends elsewhere isn't followed.
    pub async fn get(self, url: String) -> Result<Vec<u8>, String> {
        // (asked for while the page is still opening)
        let mut there = false;
        for _ in 0..60 {
            let (tx, rx) = oneshot::channel();
            on_ui(move || {
                let _ = tx.send(PAGES.with_borrow(|p| p.contains_key(&self.page)));
            });
            there = rx.await.unwrap_or(false);
            if there {
                break;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        if !there {
            return Err("the page is gone".into());
        }
        let (tx, rx) = oneshot::channel();
        on_ui(move || fetch(self.page, &url, tx));
        match tokio::time::timeout(Duration::from_secs(120), rx).await {
            Ok(r) => r.unwrap_or_else(|_| Err("the browser stopped".into())),
            Err(_) => Err("it took too long".into()),
        }
    }
}

/// What a script came to, or why it failed.
fn came_to(v: &Value) -> Result<Value, String> {
    if let Some(e) = v.get("exceptionDetails") {
        return Err(e.pointer("/exception/description").or_else(|| e.get("text")).and_then(Value::as_str).unwrap_or("failed").to_string());
    }
    Ok(v.pointer("/result/value").cloned().unwrap_or(Value::Null))
}

/// Makes a track of the sound that is given to it, 20 ms at a time (`sound::PIECE`), base64 or
/// nothing for silence. False: nobody has the track any more. The page itself sees nothing of it.
const TRACK: &str = "(() => {
  const track = new MediaStreamTrackGenerator({ kind: 'audio' }), to = track.writable.getWriter()
  let timestamp = 0
  to.closed.catch(() => {})
  return { track, give(piece) {
    if (track.readyState === 'ended') return false
    const data = new Int16Array(1920), bytes = new Uint8Array(data.buffer), s = piece ? atob(piece) : ''
    for (let i = 0; i < s.length; i++) bytes[i] = s.charCodeAt(i)
    to.write(new AudioData({ format: 's16', sampleRate: 48000, numberOfFrames: 960, numberOfChannels: 2, timestamp, data })).catch(() => {})
    timestamp += 20000
    return true
  } }
})()";

/// More pieces than this aren't on their way at once: a page that's busy so long misses some.
const BEHIND: usize = 25;

/// Where the computer's sound goes: into a page's track, which ends with this.
struct Feed {
    reach: Reach,
    object: String,
    wanted: Arc<AtomicBool>,
    behind: Arc<AtomicUsize>,
    runtime: tokio::runtime::Handle,
}

impl Feed {
    fn give(&self, piece: Option<Vec<u8>>) -> bool {
        if !self.wanted.load(Ordering::Relaxed) {
            return false;
        }
        if self.behind.load(Ordering::Relaxed) >= BEHIND {
            return true;
        }
        self.behind.fetch_add(1, Ordering::Relaxed);
        let piece = piece.map(|p| base64::engine::general_purpose::STANDARD.encode(p));
        let taken = self.reach.call_on(&self.object, "function(piece) { return this.give(piece) }", vec![json!(piece)]);
        let (wanted, behind) = (self.wanted.clone(), self.behind.clone());
        self.runtime.spawn(async move {
            if taken.await.ok().and_then(|v| came_to(&v).ok()) != Some(Value::Bool(true)) {
                wanted.store(false, Ordering::Relaxed);
            }
            behind.fetch_sub(1, Ordering::Relaxed);
        });
        true
    }
}

impl Drop for Feed {
    fn drop(&mut self) {
        // (sent as they're made: nobody waits for the answers)
        drop(self.reach.call_on(&self.object, "function() { this.track.stop() }", vec![]));
        drop(self.reach.ask("Runtime.releaseObject", json!({ "objectId": self.object })));
    }
}

/// A key, as the browser is told of it.
#[derive(Debug, PartialEq)]
struct Key {
    key: String,
    /// Where it is on a keyboard.
    code: String,
    /// Windows' number for it, which pages go by on every system.
    number: u32,
    /// Alt 1, Ctrl 2, Shift 8.
    held: u32,
    /// What it types; a letter pressed is a shortcut, and types nothing.
    text: &'static str,
}

impl Key {
    /// "Shift+Enter"
    fn named(keys: &str) -> Option<Key> {
        let (mut rest, mut held) = (keys, 0);
        while let Some((name, more)) = rest.split_once('+').filter(|(name, _)| !name.is_empty()) {
            held |= match name {
                "Alt" => 1,
                "Ctrl" => 2,
                "Shift" => 8,
                _ => return None,
            };
            rest = more;
        }
        let one = rest.chars().next().filter(|c| c.len_utf8() == rest.len());
        let (code, number, text) = match (rest, one) {
            ("Enter", _) => ("Enter".into(), 13, "\r"),
            ("Tab", _) => ("Tab".into(), 9, ""),
            ("Escape", _) => ("Escape".into(), 27, ""),
            ("Backspace", _) => ("Backspace".into(), 8, ""),
            ("Delete", _) => ("Delete".into(), 46, ""),
            ("+", _) => ("NumpadAdd".into(), 107, ""),
            ("'", _) => ("Quote".into(), 222, ""),
            (_, Some(c @ 'a'..='z')) => (format!("Key{}", c.to_ascii_uppercase()), u32::from(c.to_ascii_uppercase()), ""),
            _ => return None,
        };
        // (as a keyboard has it: with Shift, a letter is a capital one)
        let key = if held & 8 != 0 && one.is_some() { rest.to_uppercase() } else { rest.to_string() };
        Some(Key { key, code, number, held, text })
    }

    /// Going down, or up again.
    fn event(&self, down: bool) -> Value {
        let mut v = json!({ "type": "keyUp", "key": self.key, "code": self.code, "windowsVirtualKeyCode": self.number, "modifiers": self.held });
        if down {
            v["type"] = if self.text.is_empty() { "rawKeyDown" } else { "keyDown" }.into();
            if !self.text.is_empty() {
                v["text"] = self.text.into();
            }
            // (what the system's own shortcut for it does, which no system sees here)
            if self.held == 2 && self.key == "a" {
                v["commands"] = json!(["selectAll"]);
            }
        }
        v
    }
}

// ---- the browser's thread ----

type Job = Arc<Mutex<Option<Box<dyn FnOnce() + Send>>>>;

wrap_task! {
    struct UiJob {
        job: Job,
    }

    impl Task {
        fn execute(&self) {
            let job = self.job.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some(job) = job {
                job();
            }
        }
    }
}

fn on_ui(job: impl FnOnce() + Send + 'static) {
    let mut t = UiJob::new(Arc::new(Mutex::new(Some(Box::new(job)))));
    post_task(ThreadId::UI, Some(&mut t));
}

fn on_ui_in(ms: i64, job: impl FnOnce() + Send + 'static) {
    let mut t = UiJob::new(Arc::new(Mutex::new(Some(Box::new(job)))));
    post_delayed_task(ThreadId::UI, Some(&mut t), ms);
}

/// The page is in no call: one that has the microphone a while from now all the same is closed.
fn lets_go(page: u32) {
    let Some(then) = PAGES.with_borrow(|p| p.get(&page).map(|l| l.calls)) else { return };
    on_ui_in(LETS_GO, move || {
        let kept = PAGES.with_borrow(|p| p.get(&page).filter(|l| l.holds && !l.call && l.calls == then).and_then(|l| l.browser.host()));
        if let Some(h) = kept {
            eprintln!("a page kept the microphone after its call: it's closed");
            h.close_browser(1);
        }
    });
}

type Got = Arc<Mutex<(Vec<u8>, Option<oneshot::Sender<Result<Vec<u8>, String>>>)>>;

fn fetch(page: u32, url: &str, tx: oneshot::Sender<Result<Vec<u8>, String>>) {
    let context = PAGES.with_borrow(|p| p.get(&page).and_then(|l| l.browser.host())).and_then(|h| h.request_context());
    let (Some(mut context), Some(mut request)) = (context, request_create()) else { return };
    request.set_url(Some(&CefString::from(url)));
    request.set_flags(sys::cef_urlrequest_flags_t::UR_FLAG_STOP_ON_REDIRECT.0 as i32);
    urlrequest_create(Some(&mut request), Some(&mut Fetched::new(Arc::new(Mutex::new((Vec::new(), Some(tx)))))), Some(&mut context));
}

wrap_urlrequest_client! {
    struct Fetched {
        got: Got,
    }

    impl UrlrequestClient {
        fn on_download_data(&self, request: Option<&mut Urlrequest>, data: *const u8, data_length: usize) {
            let mut got = self.got.lock().unwrap_or_else(|e| e.into_inner());
            if got.0.len() + data_length > LARGEST {
                drop(got);
                if let Some(r) = request {
                    r.cancel();
                }
            } else if !data.is_null() {
                // SAFETY: CEF gives `data_length` bytes there, for as long as this call
                got.0.extend_from_slice(unsafe { std::slice::from_raw_parts(data, data_length) });
            }
        }
        fn on_request_complete(&self, request: Option<&mut Urlrequest>) {
            let mut got = self.got.lock().unwrap_or_else(|e| e.into_inner());
            let (Some(tx), Some(r)) = (got.1.take(), request) else { return };
            let status = r.response().map_or(0, |a| a.status());
            let data = std::mem::take(&mut got.0);
            let _ = tx.send(match r.request_status() {
                UrlrequestStatus::SUCCESS if (200..300).contains(&status) => Ok(data),
                UrlrequestStatus::SUCCESS => Err(format!("HTTP {status}")),
                UrlrequestStatus::CANCELED if status < 300 => Err("too large".into()),
                _ => Err(if status >= 300 { format!("HTTP {status}") } else { "no connection".into() }),
            });
        }
    }
}

fn devtools(page: u32, method: &str, params: Value, back: Option<Answered>) {
    PAGES.with_borrow_mut(|pages| {
        let Some(l) = pages.get_mut(&page) else { return };
        l.last += 1;
        let msg = json!({ "id": l.last, "method": method, "params": params }).to_string();
        if let Some(back) = back {
            l.waiting.insert(l.last, back);
        }
        if let Some(h) = l.browser.host() {
            h.send_dev_tools_message(Some(msg.as_bytes()));
        }
    });
}

/// What a profile doesn't do: remember what's typed into forms, passwords too, or ask Google about
/// either.
const KEEPS_NOTHING: [&str; 5] = ["credentials_enable_service", "credentials_enable_autosignin", "profile.password_manager_leak_detection", "autofill.profile_enabled", "autofill.credit_card_enabled"];

fn create(link: Arc<Link>, profile: &Path) {
    let settings = RequestContextSettings { cache_path: path(profile), ..Default::default() };
    // (the page waits for its profile: a window can't have one that isn't there yet)
    if request_context_create_context(Some(&settings), Some(&mut ProfileReady::new(link.clone()))).is_none() {
        link.see(Seen::Failed { url: link.url.clone(), error: "no browser profile".into() });
        link.see(Seen::Closed);
    }
}

wrap_request_context_handler! {
    struct ProfileReady {
        link: Arc<Link>,
    }

    impl RequestContextHandler {
        fn on_request_context_initialized(&self, context: Option<&mut RequestContext>) {
            let mut context = context;
            if let Some(context) = context.as_deref_mut() {
                for name in KEEPS_NOTHING {
                    let (name, Some(mut off)) = (CefString::from(name), value_create()) else { continue };
                    off.set_bool(0);
                    // (where it would say why: without it, it takes no setting at all)
                    let mut why = CefString::from("no reason given");
                    if context.set_preference(Some(&name), Some(&mut off), Some(&mut why)) == 0 {
                        eprintln!("the browser didn't take the setting {name}: {why}");
                    }
                }
            }
            if !create_in(&self.link, context) {
                self.link.see(Seen::Failed { url: self.link.url.clone(), error: "the browser couldn't open a page".into() });
                self.link.see(Seen::Closed);
            }
        }
    }
}

/// Opens the page in its profile. False: it couldn't.
fn create_in(link: &Arc<Link>, context: Option<&mut RequestContext>) -> bool {
    if QUITTING.with_borrow(|q| *q) {
        return false;
    }
    let mut client = PageClient::new(link.clone());
    // it starts empty, and goes to the site once it's listened to: the first frame of a
    // compressed WebSocket is needed to read the ones after it
    let blank = CefString::from("about:blank");
    if link.shown {
        let mut look = ViewLook::new(link.own);
        let view = browser_view_create(Some(&mut client), Some(&blank), Some(&BrowserSettings::default()), None, context, Some(&mut look));
        view.is_some() && window_create_top_level(Some(&mut SignInWindow::new(RefCell::new(view), link.clone()))).is_some()
    } else {
        let window = WindowInfo { windowless_rendering_enabled: 1, runtime_style: RuntimeStyle::ALLOY, ..Default::default() };
        // nothing of it is seen, so its pictures aren't loaded
        let settings = BrowserSettings { windowless_frame_rate: DRAWS.0, image_loading: State::DISABLED, ..Default::default() };
        browser_host_create_browser(Some(&window), Some(&mut client), Some(&blank), Some(&settings), None, context) != 0
    }
}

fn path(p: &Path) -> CefString {
    CefString::from(p.to_string_lossy().as_ref())
}

fn text(s: Option<&CefString>) -> String {
    s.map(|s| s.to_string()).unwrap_or_default()
}

fn allowed(url: &str, hosts: &[String]) -> bool {
    url == "about:blank" || its_site(url, hosts)
}

fn its_site(url: &str, hosts: &[String]) -> bool {
    url.starts_with("https://") && host_of(url).is_some_and(|h| hosts.iter().any(|a| h == a || h.strip_suffix(a.as_str()).is_some_and(|sub| sub.ends_with('.'))))
}

/// What a page may have in a call: the microphone. (The camera is asked for by the browser itself,
/// and only in the user's own window.)
const MICROPHONE: u32 = sys::cef_media_access_permission_types_t::CEF_MEDIA_PERMISSION_DEVICE_AUDIO_CAPTURE as u32;

/// Once the user picked what to share: the screen, and never what the computer plays, which has the
/// others in the call in it (that comes as [`Reach::sound`]).
const SCREEN: u32 = sys::cef_media_access_permission_types_t::CEF_MEDIA_PERMISSION_DESKTOP_VIDEO_CAPTURE as u32;
const ITS_SOUND: u32 = sys::cef_media_access_permission_types_t::CEF_MEDIA_PERMISSION_DESKTOP_AUDIO_CAPTURE as u32;

/// What the browser's own question may be about there.
const ASKS_FOR: u32 = {
    use sys::cef_permission_request_types_t as p;
    p::CEF_PERMISSION_TYPE_CAMERA_STREAM as u32 | p::CEF_PERMISSION_TYPE_MIC_STREAM as u32
};

/// Chrome's commands that its window without a toolbar still has: what's done with a text, and how
/// big the page is. No other windows, tabs, tools, settings or saved files.
const COMMANDS: [i32; 13] = {
    use sys::*;
    [
        IDC_CUT, IDC_COPY, IDC_PASTE, IDC_ZOOM_PLUS, IDC_ZOOM_NORMAL, IDC_ZOOM_MINUS, IDC_CONTENT_CONTEXT_COPY, IDC_CONTENT_CONTEXT_CUT, IDC_CONTENT_CONTEXT_PASTE,
        IDC_CONTENT_CONTEXT_UNDO, IDC_CONTENT_CONTEXT_REDO, IDC_CONTENT_CONTEXT_SELECTALL, IDC_CONTENT_CONTEXT_COPYLINKLOCATION,
    ]
};

wrap_client! {
    struct PageClient {
        link: Arc<Link>,
    }

    impl Client {
        fn life_span_handler(&self) -> Option<LifeSpanHandler> {
            Some(Life::new(self.link.clone()))
        }
        fn display_handler(&self) -> Option<DisplayHandler> {
            Some(Display::new(self.link.clone()))
        }
        fn load_handler(&self) -> Option<LoadHandler> {
            Some(Load::new(self.link.clone()))
        }
        fn request_handler(&self) -> Option<RequestHandler> {
            Some(Requests::new(self.link.clone()))
        }
        fn permission_handler(&self) -> Option<PermissionHandler> {
            Some(Permissions::new(self.link.clone()))
        }
        fn jsdialog_handler(&self) -> Option<JsdialogHandler> {
            Some(NoGoodbyes::new())
        }
        fn command_handler(&self) -> Option<CommandHandler> {
            Some(FewCommands::new())
        }
        fn download_handler(&self) -> Option<DownloadHandler> {
            Some(NoDownloads::new())
        }
        fn render_handler(&self) -> Option<RenderHandler> {
            (!self.link.shown).then(Unseen::new)
        }
    }
}

wrap_life_span_handler! {
    struct Life {
        link: Arc<Link>,
    }

    impl LifeSpanHandler {
        fn on_after_created(&self, browser: Option<&mut Browser>) {
            let Some(browser) = browser else { return };
            let Some(host) = browser.host() else { return };
            let heard = host.add_dev_tools_message_observer(Some(&mut Ear::new(self.link.clone())));
            if !self.link.shown {
                host.set_audio_muted(1);
                host.was_hidden(1);
            }
            let id = self.link.id;
            PAGES.with_borrow_mut(|p| p.insert(id, Live { browser: browser.clone(), window: None, _heard: heard, waiting: HashMap::new(), last: 0, call: false, calls: 0, holds: false, share: None, sound: None, sounds: 0 }));
            // (the first message: its answer opens the site)
            devtools(id, "Network.enable", json!({ "maxTotalBufferSize": KEPT, "maxResourceBufferSize": KEPT / 2, "maxPostDataSize": 0 }), None);
        }

        fn on_before_close(&self, _browser: Option<&mut Browser>) {
            let gone = PAGES.with_borrow_mut(|p| p.remove(&self.link.id));
            if let Some(profile) = gone.as_ref().and_then(|l| l.browser.host()?.request_context()) {
                PROFILES.with_borrow_mut(|p| p.push_back(profile));
                on_ui_in(LEFT, || drop(PROFILES.with_borrow_mut(|p| p.pop_front())));
            }
            drop(gone);
            self.link.see(Seen::Closed);
            if QUITTING.with_borrow(|q| *q) && PAGES.with_borrow(|p| p.is_empty()) {
                the_end();
            }
        }

        // no other windows: a link that wants one does nothing
        fn on_before_popup(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _popup_id: i32,
            _target_url: Option<&CefString>,
            _target_frame_name: Option<&CefString>,
            _target_disposition: WindowOpenDisposition,
            _user_gesture: i32,
            _popup_features: Option<&PopupFeatures>,
            _window_info: Option<&mut WindowInfo>,
            _client: Option<&mut Option<Client>>,
            _settings: Option<&mut BrowserSettings>,
            _extra_info: Option<&mut Option<DictionaryValue>>,
            _no_javascript_access: Option<&mut i32>,
        ) -> i32 {
            1
        }
    }
}

wrap_display_handler! {
    struct Display {
        link: Arc<Link>,
    }

    impl DisplayHandler {
        fn on_address_change(&self, _browser: Option<&mut Browser>, frame: Option<&mut Frame>, url: Option<&CefString>) {
            if frame.is_some_and(|f| f.is_main() != 0) {
                let url = text(url);
                // whose page it is stays in sight while a password is typed
                let window = PAGES.with_borrow(|p| p.get(&self.link.id).and_then(|l| l.window.clone()));
                if let (Some(w), Some(host)) = (window, host_of(&url)) {
                    w.set_title(Some(&CefString::from(format!("{} ({host})", self.link.title).as_str())));
                }
                self.link.see(Seen::Address(url));
            }
        }
        fn on_title_change(&self, _browser: Option<&mut Browser>, title: Option<&CefString>) {
            self.link.see(Seen::Title(text(title)));
        }
        fn on_media_access_change(&self, _browser: Option<&mut Browser>, _camera: i32, microphone: i32) {
            let (id, holds) = (self.link.id, microphone != 0);
            let changed = PAGES.with_borrow_mut(|p| p.get_mut(&id).filter(|l| l.holds != holds).map(|l| {
                l.holds = holds;
                l.call
            }));
            let Some(call) = changed else { return };
            if holds && !call {
                lets_go(id);
            }
            self.link.see(Seen::Microphone(holds));
        }
        // the page's own console stays out of our log
        fn on_console_message(&self, _browser: Option<&mut Browser>, _level: LogSeverity, _message: Option<&CefString>, _source: Option<&CefString>, _line: i32) -> i32 {
            1
        }
    }
}

wrap_load_handler! {
    struct Load {
        link: Arc<Link>,
    }

    impl LoadHandler {
        fn on_load_error(&self, _browser: Option<&mut Browser>, frame: Option<&mut Frame>, _code: Errorcode, error: Option<&CefString>, url: Option<&CefString>) {
            if frame.is_some_and(|f| f.is_main() != 0) {
                self.link.see(Seen::Failed { url: text(url), error: text(error) });
            }
        }
    }
}

wrap_request_handler! {
    struct Requests {
        link: Arc<Link>,
    }

    impl RequestHandler {
        // the page stays at its site
        fn on_before_browse(&self, _browser: Option<&mut Browser>, frame: Option<&mut Frame>, request: Option<&mut Request>, _user_gesture: i32, _is_redirect: i32) -> i32 {
            let main = frame.is_none_or(|f| f.is_main() != 0);
            let url = request.map(|r| CefString::from(&r.url()).to_string()).unwrap_or_default();
            i32::from(main && !allowed(&url, &self.link.hosts))
        }
        fn on_render_process_terminated(&self, _browser: Option<&mut Browser>, _status: TerminationStatus, code: i32, error: Option<&CefString>) {
            self.link.see(Seen::Crashed(format!("{} ({code})", text(error))));
        }
    }
}

wrap_permission_handler! {
    struct Permissions {
        link: Arc<Link>,
    }

    impl PermissionHandler {
        // nothing a page may ask for but the microphone, in a call, and there once the screen, each time
        // the user picked what to share; the rest is the user's to give, in their own window
        fn on_request_media_access_permission(&self, _browser: Option<&mut Browser>, frame: Option<&mut Frame>, origin: Option<&CefString>, wanted: u32, callback: Option<&mut MediaAccessCallback>) -> i32 {
            let Some(c) = callback else { return 1 };
            let call = PAGES.with_borrow(|p| p.get(&self.link.id).is_some_and(|l| l.call));
            if !call || frame.is_none_or(|f| f.is_main() == 0) || !its_site(&text(origin), &self.link.hosts) {
                c.cancel();
            } else if wanted == MICROPHONE {
                c.cont(MICROPHONE);
            } else if self.link.own {
                return 0;
            } else if wanted & !ITS_SOUND == SCREEN && PAGES.with_borrow_mut(|p| p.get_mut(&self.link.id).and_then(|l| l.share.take())).is_some_and(|t| Instant::now() < t) {
                c.cont(SCREEN);
            } else {
                c.cancel();
            }
            1
        }
        fn on_show_permission_prompt(&self, _browser: Option<&mut Browser>, _id: u64, origin: Option<&CefString>, wanted: u32, callback: Option<&mut PermissionPromptCallback>) -> i32 {
            if self.link.own && wanted != 0 && wanted & !ASKS_FOR == 0 && its_site(&text(origin), &self.link.hosts) {
                return 0;
            }
            if let Some(c) = callback {
                c.cont(PermissionRequestResult::DENY);
            }
            1
        }
    }
}

// A page that is closed is closed: one that asks first ("Leave site?", in a call) would stay, with the
// microphone, after Zeux is gone.
wrap_jsdialog_handler! {
    struct NoGoodbyes;

    impl JsdialogHandler {
        fn on_before_unload_dialog(&self, _browser: Option<&mut Browser>, _message: Option<&CefString>, _is_reload: i32, callback: Option<&mut JsdialogCallback>) -> i32 {
            if let Some(c) = callback {
                c.cont(1, None);
            }
            1
        }
    }
}

wrap_download_handler! {
    struct NoDownloads;

    impl DownloadHandler {
        fn can_download(&self, _browser: Option<&mut Browser>, _url: Option<&CefString>, _method: Option<&CefString>) -> i32 {
            0
        }
    }
}

wrap_command_handler! {
    struct FewCommands;

    impl CommandHandler {
        fn on_chrome_command(&self, _browser: Option<&mut Browser>, command: i32, _disposition: WindowOpenDisposition) -> i32 {
            i32::from(!COMMANDS.contains(&command))
        }
    }
}

/// The size of a hidden page: a tall window's. A chat's page asks for as many messages as fill it, so
/// that what the user sees of a chat comes at once.
const SIZE: (i32, i32) = (1280, 2720);

// Where a hidden page would be painted.
wrap_render_handler! {
    struct Unseen;

    impl RenderHandler {
        fn view_rect(&self, _browser: Option<&mut Browser>, rect: Option<&mut Rect>) {
            if let Some(r) = rect {
                *r = Rect { x: 0, y: 0, width: SIZE.0, height: SIZE.1 };
            }
        }
    }
}

/// Only Chrome's own kind of window can ask for the camera and the screen.
fn style(own: bool) -> RuntimeStyle {
    if own { RuntimeStyle::CHROME } else { RuntimeStyle::ALLOY }
}

wrap_browser_view_delegate! {
    struct ViewLook {
        own: bool,
    }

    impl ViewDelegate {}

    impl BrowserViewDelegate {
        fn browser_runtime_style(&self) -> RuntimeStyle {
            style(self.own)
        }
        fn chrome_toolbar_type(&self, _view: Option<&mut BrowserView>) -> ChromeToolbarType {
            ChromeToolbarType::NONE
        }
    }
}

wrap_window_delegate! {
    struct SignInWindow {
        view: RefCell<Option<BrowserView>>,
        link: Arc<Link>,
    }

    impl ViewDelegate {
        fn preferred_size(&self, _view: Option<&mut View>) -> Size {
            Size { width: 980, height: 720 }
        }
    }

    impl PanelDelegate {}

    impl WindowDelegate {
        fn on_window_created(&self, window: Option<&mut Window>) {
            let view = self.view.borrow();
            let (Some(window), Some(view)) = (window, view.as_ref()) else { return };
            window.set_title(Some(&CefString::from(self.link.title.as_str())));
            window.add_child_view(Some(&mut View::from(view)));
            // (adding the view made the browser: it's in PAGES)
            PAGES.with_borrow_mut(|p| {
                if let Some(l) = p.get_mut(&self.link.id) {
                    l.window = Some(window.clone());
                }
            });
            window.center_window(Some(&Size { width: 980, height: 720 }));
            window.show();
            window.activate();
        }
        fn on_window_destroyed(&self, _window: Option<&mut Window>) {
            *self.view.borrow_mut() = None;
        }
        fn can_close(&self, _window: Option<&mut Window>) -> i32 {
            let host = self.view.borrow().as_ref().and_then(|v| v.browser()).and_then(|b| b.host());
            host.map_or(1, |h| h.try_close_browser())
        }
        fn window_runtime_style(&self) -> RuntimeStyle {
            style(self.link.own)
        }
    }
}

// Listens to what the page receives.
wrap_dev_tools_message_observer! {
    struct Ear {
        link: Arc<Link>,
    }

    impl DevToolsMessageObserver {
        fn on_dev_tools_method_result(&self, _browser: Option<&mut Browser>, id: i32, success: i32, result: Option<&[u8]>) {
            // it's listened to from now on, so the page can go to its site: one that connects as
            // soon as it's there would do so unheard otherwise, and never be understood
            if id == 1 {
                if success == 0 {
                    return self.link.see(Seen::Failed { url: self.link.url.clone(), error: "the browser can't be listened to".into() });
                }
                let link = self.link.clone();
                // (not from in here: going somewhere is an event too, and one can't come in another)
                return on_ui(move || {
                    if let Some(f) = PAGES.with_borrow(|p| p.get(&link.id).and_then(|l| l.browser.main_frame())) {
                        f.load_url(Some(&CefString::from(link.url.as_str())));
                    }
                });
            }
            let back = PAGES.with_borrow_mut(|p| p.get_mut(&self.link.id).and_then(|l| l.waiting.remove(&id)));
            let Some(back) = back else { return };
            let v: Value = result.and_then(|r| serde_json::from_slice(r).ok()).unwrap_or(Value::Null);
            let _ = back.send(if success != 0 { Ok(v) } else { Err(v.get("message").and_then(Value::as_str).unwrap_or("refused").to_string()) });
        }

        fn on_dev_tools_event(&self, _browser: Option<&mut Browser>, method: Option<&CefString>, params: Option<&[u8]>) {
            let method = text(method);
            if !HEARD.contains(&method.as_str()) {
                return;
            }
            let Some(p) = params.and_then(|p| serde_json::from_slice::<Value>(p).ok()) else { return };
            if let Some(s) = heard(&method, &p, &self.link.begun) {
                self.link.see(s);
            }
        }
    }
}

/// What a DevTools event says.
fn heard(method: &str, p: &Value, begun: &Mutex<HashMap<String, (String, u16)>>) -> Option<Seen> {
    let s = |k: &str| p.pointer(k).and_then(Value::as_str).unwrap_or_default().to_string();
    let id = s("/requestId");
    let mut begun = begun.lock().unwrap_or_else(|e| e.into_inner());
    match method {
        "Network.webSocketCreated" => Some(Seen::Socket { id, url: s("/url") }),
        "Network.webSocketFrameReceived" => {
            let data = s("/response/payloadData");
            // binary comes in base64
            let data = match p.pointer("/response/opcode").and_then(Value::as_f64) {
                Some(op) if op as i32 == 2 => base64::engine::general_purpose::STANDARD.decode(data).ok()?,
                _ => data.into_bytes(),
            };
            Some(Seen::Frame { id, data })
        }
        "Network.webSocketClosed" => Some(Seen::SocketClosed { id }),
        "Network.responseReceived" => {
            let status = p.pointer("/response/status").and_then(Value::as_u64).unwrap_or(0) as u16;
            begun.insert(id, (s("/response/url"), status));
            None
        }
        "Network.loadingFinished" => begun.remove(&id).map(|(url, status)| Seen::Answer { id, url, status }),
        // (it began, then broke off)
        "Network.loadingFailed" => {
            begun.remove(&id);
            None
        }
        _ => None,
    }
}

// ---- the program ----

thread_local! {
    static QUITTING: RefCell<bool> = const { RefCell::new(false) };
}

/// The browser's switches, beside CEF's own: what a page that is never looked at doesn't need.
pub const SWITCHES: [(&str, &str); 7] = [
    ("disable-extensions", ""),
    ("disable-component-update", ""),
    ("disable-background-networking", ""),
    ("disable-spell-checking", ""),
    // (out of sight is all it ever is: put behind everything else for that, a chat opens late)
    ("disable-renderer-backgrounding", ""),
    // one process for a site's pages, however many accounts
    ("renderer-process-limit", "1"),
    // (the waking up: after five minutes out of sight a page's timers would run once a minute, and
    // its connection's signs of life come late. From the time on: what Chromium asks Google for by
    // itself, every start, and about every form it sees)
    (
        "disable-features",
        "Translate,OptimizationHints,MediaRouter,SpareRendererForSitePerProcess,IntensiveWakeUpThrottling,NetworkTimeServiceQuerying,\
         AutofillServerCommunication,\
         TranslateRankerQuery,TranslateRankerEnforcement,AimServerEligibilityEnabled,AimServerRequestOnStartupEnabled,\
         AimServerRequestOnIdentityChangeEnabled,PreconnectToSearch,PreconnectFromKeyedService",
    ),
];

wrap_app! {
    struct WebApp {
        ready: Job,
        switches: Vec<(String, String)>,
    }

    impl App {
        fn on_before_command_line_processing(&self, kind: Option<&CefString>, line: Option<&mut CommandLine>) {
            // (empty: the browser's own process, which passes on what the others need)
            let (true, Some(line)) = (text(kind).is_empty(), line) else { return };
            for (name, value) in &self.switches {
                let name = CefString::from(name.as_str());
                if value.is_empty() {
                    line.append_switch(Some(&name));
                    continue;
                }
                // (CEF switches some features off itself, and a second list would take the first
                // one's place: Chrome's own kind of window breaks with those on)
                let there = CefString::from(&line.switch_value(Some(&name))).to_string();
                let value = if there.is_empty() || !name.to_string().ends_with("-features") { value.clone() } else { format!("{there},{value}") };
                line.append_switch_with_value(Some(&name), Some(&CefString::from(value.as_str())));
            }
        }
        fn browser_process_handler(&self) -> Option<BrowserProcessHandler> {
            Some(Ready::new(self.ready.clone()))
        }
    }
}

wrap_browser_process_handler! {
    struct Ready {
        ready: Job,
    }

    impl BrowserProcessHandler {
        fn on_context_initialized(&self) {
            let job = self.ready.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some(job) = job {
                job();
            }
        }
    }
}

/// What the program was started with, for CEF. On Windows `sandbox` comes from CEF's bootstrap
/// program, which loads this one as a library.
pub struct Started {
    pub args: args::Args,
    pub sandbox: *mut u8,
}

/// If this is one of the browser's other processes (a page, the network…), runs it to its end.
pub fn child(s: &Started) -> Option<i32> {
    let _ = api_hash(sys::CEF_API_VERSION_LAST, 0);
    let code = execute_process(Some(s.args.as_main_args()), None, s.sandbox);
    (code >= 0).then_some(code)
}

/// The browser gets nowhere but to the test's server, whatever address it wants (with no port
/// given, nowhere at all).
#[cfg(feature = "fake")]
fn only_this_computer() -> [(String, String); 3] {
    let port = std::env::var("ZEUX_WEB_FAKE").ok().and_then(|p| p.parse::<u16>().ok());
    let rule = port.map_or("MAP * ~NOTFOUND".into(), |p| format!("MAP * 127.0.0.1:{p}"));
    // (nor does it have a real microphone: a made-up one beeps)
    [("host-resolver-rules".into(), rule), ("ignore-certificate-errors".into(), String::new()), ("use-fake-device-for-media-stream".into(), String::new())]
}

/// Starts the browser and works until [`quit`]. On the program's main thread. `root`: the folder
/// all profiles are in. `ready` is called once pages can be opened.
pub fn run(s: &Started, root: &Path, switches: Vec<(String, String)>, ready: impl FnOnce() + Send + 'static) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    crate::linux::sandbox()?;
    // (on Linux the key for the cookies would be in the system's keyring, and with that one locked
    // the first page waits, blank, for a password nobody is asked for. The folder is the user's
    // alone, as the other accounts' are)
    let own_key = cfg!(target_os = "linux").then(|| ("password-store".to_string(), "basic".to_string()));
    let switches = switches.into_iter().chain(own_key);
    #[cfg(feature = "fake")]
    let switches = switches.chain(only_this_computer());
    let switches = switches.collect();
    let mut app = WebApp::new(Arc::new(Mutex::new(Some(Box::new(ready)))), switches);
    let settings = Settings {
        root_cache_path: path(root),
        cache_path: path(&root.join("shared")),
        log_file: path(&root.join("browser.log")),
        log_severity: LogSeverity::ERROR,
        windowless_rendering_enabled: 1,
        // nobody else's switches: a debugging port would let any program in
        command_line_args_disabled: 1,
        disable_signal_handlers: 1,
        ..Default::default()
    };
    if initialize(Some(s.args.as_main_args()), Some(&settings), Some(&mut app), s.sandbox) == 0 {
        return Err(format!("the browser couldn't start (code {})", get_exit_code()));
    }
    run_message_loop();
    shutdown();
    Ok(())
}

/// Closes the pages, then ends [`run`], which writes what they saved to the disk.
pub fn quit() {
    on_ui(|| {
        QUITTING.with_borrow_mut(|q| *q = true);
        let open: Vec<_> = PAGES.with_borrow(|p| p.values().filter_map(|l| l.browser.host()).collect());
        if open.is_empty() {
            the_end();
        }
        for h in open {
            h.close_browser(1);
        }
    });
}

fn the_end() {
    let profiles = PROFILES.take();
    drop(profiles);
    quit_message_loop();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_stays_at_its_site() {
        let hosts = ["discord.com".to_string()];
        assert!(allowed("https://discord.com/login", &hosts));
        assert!(allowed("https://ptb.discord.com/app", &hosts));
        assert!(allowed("about:blank", &hosts));
        assert!(!allowed("http://discord.com/login", &hosts));
        assert!(!allowed("https://discord.com.example/login", &hosts));
        assert!(!allowed("https://notdiscord.com/", &hosts));
        assert!(!allowed("https://discord.com@example.org/", &hosts));
        assert!(!allowed("file:///etc/passwd", &hosts));
    }

    #[test]
    fn only_what_the_page_receives_is_read() {
        assert!(HEARD.iter().all(|m| !m.contains("Sent") && !m.contains("WillBe") && !m.contains("ExtraInfo")));
    }

    #[test]
    fn keys_by_their_names() {
        let k = |keys: &str| Key::named(keys).map(|k| (k.key, k.code, k.number, k.held, k.text));
        assert_eq!(k("Enter"), Some(("Enter".into(), "Enter".into(), 13, 0, "\r")));
        assert_eq!(k("Shift+Enter"), Some(("Enter".into(), "Enter".into(), 13, 8, "\r")));
        assert_eq!(k("r"), Some(("r".into(), "KeyR".into(), 82, 0, "")));
        assert_eq!(k("Ctrl+Shift+m"), Some(("M".into(), "KeyM".into(), 77, 10, "")));
        assert_eq!(k("Ctrl+'"), Some(("'".into(), "Quote".into(), 222, 2, "")));
        assert_eq!(k("+").map(|k| (k.0, k.3)), Some(("+".into(), 0)));
        assert_eq!(k("Shift++").map(|k| (k.0, k.3)), Some(("+".into(), 8)));
        for no in ["", "Meta+a", "Shift+", "F5", "ab", "é"] {
            assert_eq!(k(no), None, "{no:?}");
        }
        // a letter that's pressed isn't typed
        let down = Key::named("r").unwrap().event(true);
        assert!(down["type"] == "rawKeyDown" && down.get("text").is_none());
        assert_eq!(Key::named("Enter").unwrap().event(false)["type"], "keyUp");
    }

    #[test]
    fn events_become_what_was_seen() {
        let begun = Mutex::default();
        let see = |m: &str, p: Value| heard(m, &p, &begun);
        assert!(matches!(see("Network.webSocketFrameReceived", json!({"requestId": "1.2", "response": {"opcode": 2, "payloadData": "AQID"}})), Some(Seen::Frame { data, .. }) if data == [1, 2, 3]));
        assert!(matches!(see("Network.webSocketFrameReceived", json!({"requestId": "1.2", "response": {"opcode": 1, "payloadData": "{}"}})), Some(Seen::Frame { data, .. }) if data == b"{}"));
        // an answer is told once it's all there
        assert!(see("Network.responseReceived", json!({"requestId": "7", "response": {"url": "https://discord.com/api/v9/x", "status": 200}})).is_none());
        assert!(matches!(see("Network.loadingFinished", json!({"requestId": "7"})), Some(Seen::Answer { url, status: 200, .. }) if url.ends_with("/x")));
        assert!(see("Network.loadingFinished", json!({"requestId": "7"})).is_none());
        // one that broke off isn't kept
        see("Network.responseReceived", json!({"requestId": "8", "response": {"url": "https://discord.com/api/v9/x", "status": 200}}));
        see("Network.loadingFailed", json!({"requestId": "8"}));
        assert!(begun.lock().unwrap().is_empty());
    }
}
