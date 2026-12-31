//! The hidden browser: Chromium as Electron has it, one for every page.
//!
//! A page is a site's own web client, signed in by the user in a window of the site itself
//! ([`Page::open`] with `shown`). Hidden, it isn't painted at all: Zeux only listens to what the
//! site sends it ([`Seen`]), through the browser's own DevTools (no port is open), and shows that
//! itself. Nothing of Zeux's stays in the page: a line of script runs in it, or a key is pressed,
//! only when the user does something in Zeux that the page has to do too ([`Reach::run`],
//! [`Reach::press`]).
//!
//! What the page sends is never looked at: those events are dropped by their name, unread, as the
//! sign-in's token is in them ([`HEARD`]).
//!
//! A page has the microphone, and is heard, only while the user is in a call in it, which they joined
//! in Zeux, or while it's theirs, in a window ([`Page::call`]). There a hidden one has the camera while
//! the user has it on ([`Page::camera`]), and the screen only once each time they picked what to share
//! ([`Page::share`]); in the user's own window they are asked for those ([`Options::own`]).
//!
//! The browser is a program of its own, which this one starts ([`start`]) and ends ([`quit`]). What it
//! does there, and what a page may, is in `app/main.js`: the two talk over a pipe only they have, a
//! line of JSON each.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::Duration;

use base64::Engine as _;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{OnceCell, mpsc, oneshot};
use zeux_core::web::{Seen, Sound};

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

/// How long a page may take to answer what it's asked.
const ANSWERS: Duration = Duration::from_secs(15);

/// How long the browser may take to start, and to end once it's told to.
const STARTS: Duration = Duration::from_secs(60);
const ENDS: Duration = Duration::from_secs(8);

pub struct Options {
    /// The page's profile (cookies, storage): a folder right under the engine's root, not deeper.
    pub profile: PathBuf,
    pub url: String,
    /// A window, for signing in. Otherwise the page is never on screen.
    pub shown: bool,
    /// A window that is the user's own: the camera and the screen are there for them to give, when
    /// the page wants them.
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

/// What is there of a page on this side.
struct Live {
    tx: mpsc::UnboundedSender<Seen>,
    /// The answers that have begun: the request, its address and status.
    begun: HashMap<String, (String, u16)>,
    /// The user is in a call in it.
    call: bool,
    /// What the computer plays, on its way into its call.
    sound: Option<Sounding>,
    /// How often that was asked for, or ended.
    sounds: u64,
    /// The system keeps the microphone from its call ([`Reach::silence`]).
    silent: bool,
    /// The videos in it that are looked at ([`Reach::view`]): what does it there, by its number.
    views: HashMap<u32, String>,
}

impl Live {
    fn see(&self, s: Seen) {
        let _ = self.tx.send(s);
    }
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

/// What it comes to, and the file if it's one.
type Answered = Result<(Value, Vec<u8>), String>;

/// A question on its way.
struct Asked {
    page: u32,
    back: oneshot::Sender<Answered>,
    /// The pieces of a file so far.
    file: Vec<u8>,
}

#[derive(Default)]
struct World {
    /// To the browser. None: there is none.
    to: Option<mpsc::UnboundedSender<String>>,
    pages: HashMap<u32, Live>,
    asked: HashMap<u64, Asked>,
    last: u64,
    /// The browser's process.
    process: u32,
    /// It's to end.
    quitting: bool,
    thread: Option<std::thread::JoinHandle<()>>,
}

fn world() -> MutexGuard<'static, World> {
    static WORLD: LazyLock<Mutex<World>> = LazyLock::new(Mutex::default);
    WORLD.lock().unwrap_or_else(|e| e.into_inner())
}

impl World {
    fn say(&self, v: Value) {
        if let Some(to) = &self.to {
            let _ = to.send(v.to_string());
        }
    }

    /// Asks the browser something about a page (0: about none); `v` is what, without the number.
    fn ask(&mut self, page: u32, mut v: Value) -> oneshot::Receiver<Answered> {
        let (back, rx) = oneshot::channel();
        if self.to.is_some() && (page == 0 || self.pages.contains_key(&page)) {
            self.last += 1;
            v["ask"] = self.last.into();
            v["page"] = page.into();
            self.asked.insert(self.last, Asked { page, back, file: Vec::new() });
            self.say(v);
        }
        rx
    }
}

impl Page {
    /// Opens a page, once the browser runs ([`start`]).
    pub fn open(o: Options) -> (Page, mpsc::UnboundedReceiver<Seen>) {
        static LAST: AtomicU32 = AtomicU32::new(0);
        let id = LAST.fetch_add(1, Ordering::Relaxed) + 1;
        let (tx, rx) = mpsc::unbounded_channel();
        let live = Live { tx, begun: HashMap::new(), call: false, sound: None, sounds: 0, silent: false, views: HashMap::new() };
        let mut w = world();
        if w.to.is_none() || w.quitting {
            live.see(Seen::Failed { url: o.url, error: "the browser isn't there".into() });
            live.see(Seen::Closed);
            return (Page { id }, rx);
        }
        w.pages.insert(id, live);
        w.say(json!({ "do": "open", "page": id, "profile": o.profile, "url": o.url, "shown": o.shown, "own": o.shown && o.own, "hosts": o.hosts, "title": o.title, "heard": HEARD }));
        (Page { id }, rx)
    }

    /// Whether the page is in front of the user: what Zeux shows of it is. Otherwise it's a tab in
    /// the background, which draws nothing. One in a window comes before the others.
    pub fn front(&self, front: bool) {
        world().say(json!({ "do": "front", "page": self.id, "front": front }));
    }

    /// The user is in a call in this page, or left it. Only that long may it have the microphone,
    /// and is it heard; one that keeps the microphone after it is closed.
    pub fn call(&self, on: bool) {
        let mut w = world();
        w.say(json!({ "do": "call", "page": self.id, "on": on }));
        let was = w.pages.get_mut(&self.id).map(|l| {
            (l.call, l.sounds) = (on, l.sounds + 1);
            (l.sound.take(), std::mem::take(&mut l.silent))
        });
        let browser = w.process;
        drop(w);
        if was.is_some_and(|(_, silent)| silent) {
            // (Windows keeps it, for the browser's next call too)
            std::thread::spawn(move || sound::silence(browser, false));
        }
    }

    /// The user picked something of their screen to share in this page's call: it may begin to
    /// capture that once, now.
    pub fn share(&self) {
        world().say(json!({ "do": "share", "page": self.id }));
    }

    /// The user turned their camera on in this page's call, or off: only that long may it have it.
    pub fn camera(&self, on: bool) {
        world().say(json!({ "do": "camera", "page": self.id, "on": on }));
    }

    pub fn reach(&self) -> Reach {
        Reach { page: self.id }
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        world().say(json!({ "do": "close", "page": self.id }));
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
            let object = self.live(|l| l.sound.as_ref().map(|s| s.object.clone())).flatten().ok_or("there is no sound for it")?;
            came_to(&self.call_on(&object, &script, vec![]).await?)
        }
    }

    /// The computer's sound comes into the page's call from now on, as a track that only
    /// [`Self::run_with_sound`] gives to the page. It ends with the call, when the page stops the
    /// track, and when this is asked again (`None`: only that).
    pub fn sound(self, sound: Sound) -> impl Future<Output = Result<(), String>> + Send + 'static {
        let begins = self.live(|l| {
            l.sounds += 1;
            (l.call, l.sounds, l.sound.take())
        });
        async move {
            let (call, begun, before) = begins.ok_or("the page is gone")?;
            drop(before);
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
            let mut made = Some(made);
            self.live(|l| {
                if l.sounds == begun {
                    l.sound = made.take();
                }
            });
            if made.is_none() { Ok(()) } else { Err("the call is over".into()) }
        }
    }

    /// The page's call has no microphone, or isn't heard, whatever the page does about it: the system
    /// gives the browser silence.
    pub fn silence(self, microphone: bool, sound: bool) -> impl Future<Output = Result<(), String>> + Send + 'static {
        let mut w = world();
        w.say(json!({ "do": "deafen", "page": self.page, "on": sound }));
        let browser = w.process;
        let was = w.pages.get_mut(&self.page).filter(|l| l.call).map(|l| std::mem::replace(&mut l.silent, microphone));
        drop(w);
        async move {
            match was {
                None => Err("there's no call in the page".into()),
                Some(was) if was == microphone => Ok(()),
                Some(_) => tokio::task::spawn_blocking(move || sound::silence(browser, microphone)).await.map_err(|e| e.to_string())?,
            }
        }
    }

    /// Something of the page's. None: it's gone.
    fn live<T>(self, f: impl FnOnce(&mut Live) -> T) -> Option<T> {
        world().pages.get_mut(&self.page).map(f)
    }

    /// Runs a function of something in the page (its number there), which is `this` in it.
    fn call_on(self, object: &str, function: &str, with: Vec<Value>) -> impl Future<Output = Result<Value, String>> + Send + use<> {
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

    /// Clicks there, as a mouse does. `menu`: with the right button.
    pub fn click(self, x: f64, y: f64, menu: bool) -> impl Future<Output = Result<(), String>> + Send + 'static {
        let (name, held) = if menu { ("right", 2) } else { ("left", 1) };
        let event = |kind: &str, buttons: u8| json!({ "type": kind, "x": x, "y": y, "button": if kind == "mouseMoved" { "none" } else { name }, "buttons": buttons, "clickCount": u8::from(kind != "mouseMoved") });
        let all = [event("mouseMoved", 0), event("mousePressed", held), event("mouseReleased", 0)].map(|e| self.ask("Input.dispatchMouseEvent", e));
        async move {
            for one in all {
                one.await?;
            }
            Ok(())
        }
    }

    /// A video in the page is looked at from now on, or no longer. `which`: a function, which gives
    /// the `<video>`, or null while there is none. The page itself sees nothing of it.
    pub fn view(self, view: u32, which: Option<String>) -> impl Future<Output = Result<(), String>> + Send + 'static {
        if let Some(old) = self.live(|l| l.views.remove(&view)).flatten() {
            self.look_away(&old);
        }
        let made = which.map(|w| self.ask("Runtime.evaluate", json!({ "expression": format!("({VIEW})({w})") })));
        async move {
            let Some(made) = made else { return Ok(()) };
            let v = made.await?;
            let Some(object) = v.pointer("/result/objectId").and_then(Value::as_str).map(str::to_string) else {
                return Err(came_to(&v).err().unwrap_or_else(|| "the page has no such video".into()));
            };
            if let Some(old) = self.live(|l| l.views.insert(view, object)).ok_or("the page is gone")? {
                self.look_away(&old);
            }
            Ok(())
        }
    }

    /// (Sent as it's made: nobody waits for the answer.)
    fn look_away(self, object: &str) {
        drop(self.call_on(object, "function() { this.end() }", vec![]));
        drop(self.ask("Runtime.releaseObject", json!({ "objectId": object })));
    }

    /// The next picture of it, a JPEG no larger than `width`. Empty: there's none just now.
    pub fn picture(self, view: u32, width: u32) -> impl Future<Output = Result<Vec<u8>, String>> + Send + 'static {
        let made = self.live(|l| l.views.get(&view).cloned()).flatten().map(|o| self.call_on(&o, "function(width) { return this.next(width) }", vec![json!(width)]));
        async move {
            let v = came_to(&made.ok_or("that isn't looked at")?.await?)?;
            base64::engine::general_purpose::STANDARD.decode(v.as_str().unwrap_or_default()).map_err(|e| e.to_string())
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
        let rx = world().ask(self.page, json!({ "do": "tools", "method": method, "params": params }));
        async move {
            // (a page whose process just crashed may never answer)
            match tokio::time::timeout(ANSWERS, rx).await {
                Ok(r) => r.unwrap_or_else(|_| Err("the page is gone".into())).map(|r| r.0),
                Err(_) => Err("the page didn't answer".into()),
            }
        }
    }

    /// Gets a file for the page (its pictures, which it doesn't load itself), through the browser:
    /// the site sees no other program. Without the page's cookies. The caller says which addresses
    /// are fine; one that sends elsewhere isn't followed.
    pub fn get(self, url: String) -> impl Future<Output = Result<Vec<u8>, String>> + Send + 'static {
        let rx = world().ask(self.page, json!({ "do": "get", "url": url }));
        async move {
            match tokio::time::timeout(Duration::from_secs(120), rx).await {
                Ok(r) => r.unwrap_or_else(|_| Err("the page is gone".into())).map(|r| r.1),
                Err(_) => Err("it took too long".into()),
            }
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

/// Looks at a video of the page's: `next` waits for its next picture and gives it as a JPEG, in base64,
/// or nothing if none comes in a second (a screen where nothing moves). What was missed is missed: it's
/// always the newest. The track itself is read, so it goes on where the page doesn't draw the video, or
/// shows it elsewhere meanwhile; it isn't copied, as a copy of a camera's would keep that on.
const VIEW: &str = "(which => {
  let track = null, reader = null, read = null, before = Promise.resolve(), some = false, over = false
  const canvases = []
  const none = new Promise(() => {})
  const wait = ms => new Promise(done => setTimeout(done, ms))
  const away = () => { reader?.cancel().catch(() => {}); reader = read = null }
  const look = () => {
    const now = which()?.srcObject?.getVideoTracks?.()[0]
    if (!now || now === track || now.readyState !== 'live') return
    away()
    track = now
    reader = new MediaStreamTrackProcessor({ track, maxBufferSize: 1 }).readable.getReader()
  }
  const take = async () => {
    const late = wait(1000)
    while (!over) {
      look()
      if (reader) read ??= reader.read().then(r => r.value ?? null, () => null)
      const got = await Promise.race([read ?? none, wait(250), late.then(() => 'late')])
      if (got === 'late') break
      if (got === undefined) continue
      read = null
      if (got) return got
      // (it ended: there may be another one)
      reader = null
      await wait(100)
    }
    // (nothing moved since it's looked at: what the page shows of it)
    const e = some || over ? null : which()
    return e?.readyState >= 2 && e.videoWidth ? new VideoFrame(e, { timestamp: 0 }) : null
  }
  const draw = async (frame, width) => {
    const [w, h] = [frame.displayWidth, frame.displayHeight], by = Math.min(1, width / w)
    const c = canvases.pop() ?? new OffscreenCanvas(1, 1), size = [w, h].map(n => Math.max(1, Math.round(n * by)))
    if (c.width !== size[0] || c.height !== size[1]) [c.width, c.height] = size
    c.getContext('2d', { alpha: false, willReadFrequently: true }).drawImage(frame, 0, 0, ...size)
    frame.close()
    const jpeg = await c.convertToBlob({ type: 'image/jpeg', quality: 0.88 })
    canvases.push(c)
    return new Uint8Array(await jpeg.arrayBuffer()).toBase64()
  }
  look()
  return {
    // (asked for two at once: the one is made while the other is waited for)
    async next(width) {
      const frame = before.then(take)
      before = frame.catch(() => {})
      const f = await frame
      if (!f) return ''
      some = true
      return draw(f, width)
    },
    end() { over = true; away() },
  }
})";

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
            ("ArrowLeft", _) => ("ArrowLeft".into(), 37, ""),
            ("ArrowRight", _) => ("ArrowRight".into(), 39, ""),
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

/// What a DevTools event says.
fn heard(method: &str, p: &Value, begun: &mut HashMap<String, (String, u16)>) -> Option<Seen> {
    let s = |k: &str| p.pointer(k).and_then(Value::as_str).unwrap_or_default().to_string();
    let id = s("/requestId");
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
            let url = s("/response/url");
            // (nothing comes after that one; a page that doesn't look whether something does is said to
            // have broken it off)
            if status == 204 {
                return Some(Seen::Answer { id, url, status });
            }
            begun.insert(id, (url, status));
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

/// The browser's switches: what a page that is never looked at doesn't need.
pub const SWITCHES: [(&str, &str); 7] = [
    ("disable-extensions", ""),
    ("disable-component-update", ""),
    ("disable-background-networking", ""),
    // (3D without a graphics card would be drawn by the processor)
    ("disable-software-rasterizer", ""),
    // (out of sight is all it ever is: put behind everything else for that, a chat opens late)
    ("disable-renderer-backgrounding", ""),
    // one process for a site's pages, however many accounts
    ("renderer-process-limit", "1"),
    // (the waking up: after five minutes out of sight a page's timers would run once a minute, and
    // its connection's signs of life come late. From the time on: what Chromium asks Google for by
    // itself)
    (
        "disable-features",
        "Translate,OptimizationHints,MediaRouter,SpareRendererForSitePerProcess,IntensiveWakeUpThrottling,NetworkTimeServiceQuerying,\
         AutofillServerCommunication,PreconnectToSearch,PreconnectFromKeyedService",
    ),
];

/// The browser gets nowhere but to the test's server, whatever address it wants (with no port
/// given, nowhere at all).
#[cfg(feature = "fake")]
fn only_this_computer() -> [String; 3] {
    let port = std::env::var("ZEUX_WEB_FAKE").ok().and_then(|p| p.parse::<u16>().ok());
    let rule = port.map_or("MAP * ~NOTFOUND".into(), |p| format!("MAP * 127.0.0.1:{p}"));
    // (nor does it have a real microphone: a made-up one beeps; and two made-up cameras)
    [format!("--host-resolver-rules={rule}"), "--ignore-certificate-errors".into(), "--use-fake-device-for-media-stream=device-count=2".into()]
}

/// Where the browser is: `browser/` beside this program.
fn program() -> Result<PathBuf, String> {
    let us = std::env::current_exe().map_err(|e| e.to_string())?;
    let p = us.with_file_name("browser").join(format!("zeux-browser{}", std::env::consts::EXE_SUFFIX));
    if p.is_file() { Ok(p) } else { Err(format!("{} isn't there: the plugin isn't whole", p.display())) }
}

/// A profile that is to go with this in it: the browser had it open.
const FORGOTTEN: &str = "forgotten";

/// Deletes the profiles that are to go, before the browser starts and once it ended.
fn sweep(root: &Path) {
    for f in std::fs::read_dir(root).into_iter().flatten().flatten().filter(|f| f.path().join(FORGOTTEN).is_file()) {
        // (the mark goes last, or the rest of it would stay)
        let (dir, mark) = (f.path(), f.path().join(FORGOTTEN));
        let rest = std::fs::read_dir(&dir).into_iter().flatten().flatten().map(|f| f.path()).filter(|p| *p != mark);
        let gone = rest.map(|p| if p.is_dir() { std::fs::remove_dir_all(p) } else { std::fs::remove_file(p) }).fold(Ok(()), |a, b| a.and(b));
        if let Err(e) = gone.and_then(|_| std::fs::remove_dir_all(&dir)) {
            eprintln!("a removed account's browser profile is still there: {e}");
        }
    }
}

/// Until December 2026 the browser was another one, CEF, whose profiles this one can't take over
/// (they were of a newer Chromium, their cookies sealed with a key of its own). They go, sign-ins and
/// all.
fn clear_out(root: &Path) {
    if root.join("browser").exists() || !root.join("shared").exists() || !root.join("Local State").exists() {
        return;
    }
    for f in std::fs::read_dir(root).into_iter().flatten().flatten().map(|f| f.path()) {
        let r = if f.is_dir() { std::fs::remove_dir_all(&f) } else { std::fs::remove_file(&f) };
        if let Err(e) = r {
            eprintln!("something of the browser there was before stays: {e}");
        }
    }
}

/// A folder only the user can look into: the sign-ins are in it.
fn own_folder(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Starts the browser, unless it runs, with these switches beside [`SWITCHES`]; pages can be opened
/// once this returns. `root`: the folder all profiles are in (the first asked for counts: there is
/// one browser). One that didn't start isn't tried again.
pub async fn start(root: &Path, more: &[(String, String)]) -> Result<(), String> {
    static STARTED: OnceCell<Result<(), String>> = OnceCell::const_new();
    let begin = || async {
        let (up, is) = oneshot::channel();
        let (root, more) = (root.to_path_buf(), more.to_vec());
        // (a thread of its own, so that it's there until the browser ended, whoever wants it)
        let thread = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("a runtime");
            rt.block_on(run(&root, &more, up));
            sweep(&root);
        });
        world().thread = Some(thread);
        is.await.unwrap_or_else(|_| Err("the browser stopped".into()))
    };
    STARTED.get_or_init(begin).await.clone()
}

/// Whether there is one.
pub fn runs() -> bool {
    world().to.is_some()
}

/// Closes the pages and ends the browser, which writes what they saved to the disk.
pub fn quit() {
    let mut w = world();
    w.quitting = true;
    w.say(json!({ "do": "quit" }));
    let thread = w.thread.take();
    drop(w);
    if let Some(t) = thread {
        let _ = t.join();
    }
}

/// Deletes a profile whose pages are closed, with the sign-in. While the browser runs it's emptied,
/// and its folder goes once it ended.
pub async fn forget(root: &Path, profile: &str) -> Result<(), String> {
    let dir = root.join(profile);
    if !dir.exists() {
        return Ok(());
    }
    std::fs::write(dir.join(FORGOTTEN), "").map_err(|e| e.to_string())?;
    if !runs() {
        sweep(root);
        return if dir.exists() { Err("its folder can't be deleted".into()) } else { Ok(()) };
    }
    let emptied = world().ask(0, json!({ "do": "forget", "profile": dir }));
    match tokio::time::timeout(ANSWERS, emptied).await {
        Ok(Ok(r)) => r.map(drop),
        _ => Err("the browser didn't answer".into()),
    }
}

/// The browser from its start to its end.
async fn run(root: &Path, more: &[(String, String)], up: oneshot::Sender<Result<(), String>>) {
    let (mut child, pipe) = match tokio::time::timeout(STARTS, begin(root, more)).await {
        Ok(Ok(b)) => b,
        Ok(Err(e)) => return drop(up.send(Err(e))),
        Err(_) => return drop(up.send(Err("the browser didn't start".into()))),
    };
    world().process = child.id().unwrap_or(0);
    let (from, mut into) = tokio::io::split(pipe);
    let (mut from, mut line) = (BufReader::new(from), Vec::new());
    let (to, mut said) = mpsc::unbounded_channel::<String>();
    let (mut up, mut to) = (Some(up), Some(to));
    // (at once with the reading: neither side waits for the other to read first)
    let writes = async {
        while let Some(mut l) = said.recv().await {
            l.push('\n');
            if into.write_all(l.as_bytes()).await.is_err() || into.flush().await.is_err() {
                break;
            }
        }
        std::future::pending::<()>().await
    };
    let reads = async {
        while from.read_until(b'\n', &mut line).await.is_ok_and(|n| n > 0) {
            match serde_json::from_slice::<Value>(&line) {
                Ok(v) if v.get("up").is_some() => {
                    world().to = to.take();
                    if let Some(up) = up.take() {
                        let _ = up.send(Ok(()));
                    }
                }
                Ok(v) => heard_from(v),
                // (not more of it: there may be a piece of a message in the error)
                Err(e) => eprintln!("what the browser said wasn't understood ({:?} at {})", e.classify(), e.column()),
            }
            line.clear();
        }
    };
    tokio::select! { _ = writes => {}, _ = reads => {} }
    let mut w = world();
    let quitting = w.quitting;
    w.to = None;
    w.asked.clear();
    for (_, l) in w.pages.drain() {
        l.see(Seen::Closed);
    }
    drop(w);
    let code = tokio::time::timeout(ENDS, child.wait()).await;
    if code.is_err() {
        let _ = child.kill().await;
    }
    if let Some(up) = up {
        let _ = up.send(Err(format!("the browser ended right away ({})", code.map_or("it hung".into(), |c| c.map_or_else(|e| e.to_string(), |c| c.to_string())))));
    } else if !quitting {
        // (Zeux starts this part again, and tells the platforms)
        eprintln!("the browser ended by itself");
        std::process::exit(1);
    }
}

async fn begin(root: &Path, more: &[(String, String)]) -> Result<(Child, imp::Pipe), String> {
    let program = program()?;
    #[cfg(target_os = "linux")]
    crate::linux::sandbox(&program.with_file_name("chrome-sandbox"))?;
    clear_out(root);
    own_folder(root).map_err(|e| format!("{}: {e}", root.display()))?;
    sweep(root);
    let mut c = Command::new(program);
    c.args(SWITCHES.iter().map(|(n, v)| (n.to_string(), v.to_string())).chain(more.iter().cloned()).map(|(n, v)| if v.is_empty() { format!("--{n}") } else { format!("--{n}={v}") }));
    // (on Linux the key for the cookies would be in the system's keyring, and with that one locked
    // the first page waits, blank, for a password nobody is asked for. The folder is the user's
    // alone, as the other accounts' are)
    #[cfg(target_os = "linux")]
    c.arg("--password-store=basic");
    #[cfg(feature = "fake")]
    c.args(only_this_computer());
    c.arg("--enable-logging=file").arg("--log-level=2").arg(format!("--log-file={}", root.join("browser.log").display()));
    // (what would make it another program, or let one in)
    for (name, _) in std::env::vars_os().filter(|(n, _)| ["ELECTRON_", "NODE_"].iter().any(|p| n.to_string_lossy().starts_with(p))) {
        c.env_remove(name);
    }
    // (it says nothing on stdout, but drivers of virtual cameras do)
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::inherit()).kill_on_drop(true);
    imp::started(c, root).await
}

/// Whether the browser has the microphone. (Not which page: only one in a call was given it.)
#[cfg(not(feature = "fake"))]
fn records(_page: u32, browser: u32) -> impl Future<Output = Option<bool>> + Send + 'static {
    async move { tokio::task::spawn_blocking(move || sound::records(browser)).await.ok().flatten() }
}

/// (The tests' made-up microphone is none of the system's: their page says it.)
#[cfg(feature = "fake")]
fn records(page: u32, _browser: u32) -> impl Future<Output = Option<bool>> + Send + 'static {
    async move { Reach { page }.run("globalThis.madeUpMicrophone?.() ?? null").await.ok()?.as_bool() }
}

/// Something the browser says.
fn heard_from(v: Value) {
    let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
    let mut w = world();
    if let Some(n) = v.get("piece").and_then(Value::as_u64) {
        if let (Some(a), Some(Ok(d))) = (w.asked.get_mut(&n), s("data").map(|d| base64::engine::general_purpose::STANDARD.decode(d))) {
            a.file.extend(d);
        }
        return;
    }
    if let Some(n) = v.get("answer").and_then(Value::as_u64) {
        if let Some(a) = w.asked.remove(&n) {
            let _ = a.back.send(match s("error") {
                Some(e) => Err(e),
                None => Ok((v.get("ok").cloned().unwrap_or(Value::Null), a.file)),
            });
        }
        return;
    }
    let Some(page) = v.get("page").and_then(Value::as_u64).map(|p| p as u32) else { return };
    if let Some(look) = v.get("look").and_then(Value::as_u64) {
        let (on, browser) = (records(page, w.process), w.process);
        let silent = w.pages.get(&page).is_some_and(|l| l.silent);
        drop(w);
        tokio::spawn(async move {
            let on = on.await;
            // (a microphone it has anew is as it's to be; and one that was kept from it when Zeux
            // was last ended in the middle of a call isn't any longer)
            if on == Some(true) {
                let _ = tokio::task::spawn_blocking(move || sound::silence(browser, silent)).await;
            }
            world().say(json!({ "do": "listens", "look": look, "on": on }));
        });
        return;
    }
    if v.get("closed").is_some() {
        w.asked.retain(|_, a| a.page != page);
        let gone = w.pages.remove(&page);
        drop(w);
        if let Some(l) = gone {
            l.see(Seen::Closed);
        }
        return;
    }
    let Some(l) = w.pages.get_mut(&page) else { return };
    let seen = if let Some(method) = v.get("event").and_then(Value::as_str) {
        v.get("params").and_then(|p| heard(method, p, &mut l.begun))
    } else if let Some(on) = v.get("microphone").and_then(Value::as_bool) {
        Some(Seen::Microphone(on))
    } else if let Some(f) = v.get("failed") {
        let s = |k: &str| f.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
        Some(Seen::Failed { url: s("url"), error: s("error") })
    } else {
        s("address").map(Seen::Address).or_else(|| s("title").map(Seen::Title)).or_else(|| s("crashed").map(Seen::Crashed))
    };
    if let Some(seen) = seen {
        l.see(seen);
    }
}

#[cfg(windows)]
mod imp {
    //! A pipe with a name nobody can guess, which only the browser just started may use. (Electron
    //! can't read its stdin on Windows.)

    use std::os::windows::io::AsRawHandle;
    use std::path::Path;

    use serde_json::json;
    use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
    use tokio::process::{Child, Command};
    use windows_sys::Win32::System::Pipes::GetNamedPipeClientProcessId;

    pub type Pipe = NamedPipeServer;

    pub async fn started(mut c: Command, root: &Path) -> Result<(Child, Pipe), String> {
        let mut n = [0u8; 16];
        getrandom::fill(&mut n).map_err(|e| e.to_string())?;
        let name = format!(r"\\.\pipe\zeux-{:032x}", u128::from_ne_bytes(n));
        let pipe = ServerOptions::new().first_pipe_instance(true).max_instances(1).reject_remote_clients(true).in_buffer_size(1 << 20).out_buffer_size(1 << 20).create(&name).map_err(|e| format!("no pipe: {e}"))?;
        c.env("ZEUX_BROWSER", json!({ "pipe": name, "root": root }).to_string());
        let mut child = c.spawn().map_err(|e| format!("the browser couldn't start: {e}"))?;
        tokio::select! {
            r = pipe.connect() => r.map_err(|e| format!("no pipe: {e}"))?,
            r = child.wait() => return Err(format!("the browser ended right away ({})", r.map_or_else(|e| e.to_string(), |c| c.to_string()))),
        }
        let mut who = 0;
        // SAFETY: the pipe is open, and `who` is there for the call
        let known = unsafe { GetNamedPipeClientProcessId(pipe.as_raw_handle(), &mut who) } != 0;
        if !known || child.id() != Some(who) {
            return Err("another program is at the browser's pipe".into());
        }
        Ok((child, pipe))
    }
}

#[cfg(unix)]
mod imp {
    //! A pair of sockets, one of which the browser is started with, as its file 3.

    use std::os::fd::AsRawFd;
    use std::path::Path;

    use serde_json::json;
    use tokio::net::UnixStream;
    use tokio::process::{Child, Command};

    pub type Pipe = UnixStream;

    pub async fn started(mut c: Command, root: &Path) -> Result<(Child, Pipe), String> {
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().map_err(|e| e.to_string())?;
        c.env("ZEUX_BROWSER", json!({ "root": root }).to_string());
        let fd = theirs.as_raw_fd();
        // SAFETY: plain calls, in the child: the socket is open there, and as file 3 it stays so
        unsafe {
            c.pre_exec(move || {
                let r = if fd == 3 { libc::fcntl(3, libc::F_SETFD, 0) } else { libc::dup2(fd, 3) };
                if r < 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) }
            });
        }
        let child = c.spawn().map_err(|e| format!("the browser couldn't start: {e}"))?;
        drop(theirs);
        ours.set_nonblocking(true).map_err(|e| e.to_string())?;
        Ok((child, UnixStream::from_std(ours).map_err(|e| e.to_string())?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let mut begun = HashMap::new();
        let mut see = |m: &str, p: Value| heard(m, &p, &mut begun);
        assert!(matches!(see("Network.webSocketFrameReceived", json!({"requestId": "1.2", "response": {"opcode": 2, "payloadData": "AQID"}})), Some(Seen::Frame { data, .. }) if data == [1, 2, 3]));
        assert!(matches!(see("Network.webSocketFrameReceived", json!({"requestId": "1.2", "response": {"opcode": 1, "payloadData": "{}"}})), Some(Seen::Frame { data, .. }) if data == b"{}"));
        // an answer is told once it's all there
        assert!(see("Network.responseReceived", json!({"requestId": "7", "response": {"url": "https://discord.com/api/v9/x", "status": 200}})).is_none());
        assert!(matches!(see("Network.loadingFinished", json!({"requestId": "7"})), Some(Seen::Answer { url, status: 200, .. }) if url.ends_with("/x")));
        assert!(see("Network.loadingFinished", json!({"requestId": "7"})).is_none());
        // with nothing in it, there's nothing more to wait for
        assert!(matches!(see("Network.responseReceived", json!({"requestId": "9", "response": {"url": "https://discord.com/api/v9/y", "status": 204}})), Some(Seen::Answer { status: 204, .. })));
        assert!(see("Network.loadingFailed", json!({"requestId": "9", "canceled": true})).is_none());
        // one that broke off isn't kept
        see("Network.responseReceived", json!({"requestId": "8", "response": {"url": "https://discord.com/api/v9/x", "status": 200}}));
        see("Network.loadingFailed", json!({"requestId": "8"}));
        assert!(begun.is_empty());
    }
}
