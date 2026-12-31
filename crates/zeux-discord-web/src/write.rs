//! Writing through Discord's own web client: what the user does in Zeux is done once in the hidden
//! page, in its own message box and with its own shortcuts and dialogs, as somebody at its keyboard
//! would do it ([`Hand`]). What may be written is checked before ([`zeux_discord::write`]).
//!
//! - One thing at a time, in the order the user did them. Nothing happens by itself, and what
//!   failed isn't tried again: the user is told, and decides.
//! - Something is done once Discord answered the page's own request with a yes. Zeux makes none.
//! - Where Discord wants the user themself (a captcha, a phone number), it's left alone and said
//!   ([`Failed::Stop`]): Zeux never solves or goes around those.
//!
//! The page's part of calls is here too ([`crate::call`] has the rest).

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::{Notify, mpsc};
use tokio::time::{Instant, sleep, timeout_at};
use zeux_discord::write::{Reaction, wants_the_user};
use zeux_plugin::ShareQuality;
use zeux_plugin::web::{Hand, Sound};

/// How long Discord may take to answer what the page sent.
const ANSWERS: Duration = Duration::from_secs(20);
/// The same with a file, which is uploaded first.
const UPLOADS: Duration = Duration::from_secs(600);
/// The page follows the cursor a moment after it came to a field.
const FOLLOWS: Duration = Duration::from_millis(100);
/// How often the page is looked at while something is waited for in it.
const LOOKS: Duration = Duration::from_millis(15);
/// The page's list of a channel's emoji may take a moment to be there.
const PICKER: Duration = Duration::from_secs(6);
/// So may a microphone, until it's on.
const MICROPHONE: Duration = Duration::from_secs(6);
/// In a call it's there already, so its switch shows at once what became of it.
const SWITCH: Duration = Duration::from_millis(1500);
/// And a call, until the page says it's in one.
const CALL: Duration = Duration::from_secs(12);
/// And sharing the screen, until the page shows that it does, or doesn't any longer.
const SHARE: Duration = Duration::from_secs(10);
/// And a camera or somebody's screen, until its picture is there.
const VIDEO: Duration = Duration::from_secs(15);

#[derive(Clone, Debug, PartialEq)]
pub enum What {
    /// `nonce`: Zeux's copy of it in the chat.
    Send { nonce: String, content: String, reply: Option<String> },
    File { nonce: String, path: String, reply: Option<String> },
    Edit { event: String, content: String },
    Delete { event: String },
    React { event: String, reaction: Reaction },
    /// Pins a message, or unpins it.
    Pin { event: String },
    /// Which messages are pinned.
    Pins,
    /// GIFs are looked for, by these words.
    Gifs { query: String },
    /// The chat is read up to its end.
    Read,
    /// So is everything in its server, these rooms among it.
    ReadServer { guild: String },
    /// The user is typing (the page says so itself once something is in its box).
    Typing,
    /// Into a voice channel's call or a DM's (which it starts, if there is none), with the microphone and the sound as they are in Zeux.
    Join { mute: bool, deaf: bool },
    /// The microphone and the sound of the call the page is in, off or on.
    Hush { mute: bool, deaf: bool },
    /// Out of the call.
    Leave,
    /// Shares this in the page's call: a screen, a window, or "" for all there is, and what is heard
    /// with it, with a picture as good as that.
    Share { source: String, sound: Sound, quality: ShareQuality },
    Unshare,
    /// The camera in the page's call, on or off: the one of this name ("": whichever the page takes),
    /// `anew` when another one is on. `view`: the number its own picture is looked at by.
    Camera { on: bool, name: String, anew: bool, me: String, view: u32 },
    /// What somebody in the page's call shows, their screen or their camera, is looked at (`view`).
    Watch { user: String, camera: bool, view: u32 },
    /// Their screen isn't any longer.
    Unwatch { user: String },
    /// Somebody in the page's call is so loud for the user, or isn't heard.
    Loud { user: String, percent: u32, muted: bool },
    /// The call that rings isn't taken.
    Decline,
}

/// Something the user did, still to be done in the page.
#[derive(Clone, Debug, PartialEq)]
pub struct Job {
    pub room: String,
    /// Where the room is on Discord's site.
    pub path: String,
    pub what: What,
    /// How Zeux's copy of it reads: the text as it was written, or the file's name.
    pub shown: String,
}

impl What {
    /// For the log: what it is, never what's in it.
    pub fn name(&self) -> &'static str {
        match self {
            What::Send { .. } => "sending",
            What::File { .. } => "sending a file",
            What::Edit { .. } => "an edit",
            What::Delete { .. } => "a deletion",
            What::React { .. } => "a reaction",
            What::Pin { .. } => "a pin",
            What::Pins => "the list of pins",
            What::Gifs { .. } => "looking for GIFs",
            What::Read | What::ReadServer { .. } => "marking as read",
            What::Typing => "showing that we type",
            What::Join { .. } => "joining a call",
            What::Hush { .. } => "turning the microphone or the sound off or on",
            What::Leave => "leaving a call",
            What::Share { .. } => "sharing the screen",
            What::Unshare => "ending the sharing of the screen",
            What::Camera { .. } => "turning the camera on or off",
            What::Watch { .. } => "watching somebody",
            What::Unwatch { .. } => "no longer watching somebody",
            What::Loud { .. } => "setting how loud somebody is",
            What::Decline => "declining a call",
        }
    }

    pub fn of_a_call(&self) -> bool {
        matches!(self, What::Join { .. } | What::Hush { .. } | What::Leave | What::Share { .. } | What::Unshare | What::Camera { .. } | What::Watch { .. } | What::Unwatch { .. } | What::Loud { .. })
    }
}

impl Job {
    pub fn new(room: impl Into<String>, path: String, what: What) -> Job {
        Job { room: room.into(), path, what, shown: String::new() }
    }

    /// Zeux's copy of what it sends.
    pub fn nonce(&self) -> Option<&str> {
        match &self.what {
            What::Send { nonce, .. } | What::File { nonce, .. } => Some(nonce),
            _ => None,
        }
    }
}

/// What something being done in the page and whatever else wants the page know of each other.
#[derive(Default)]
pub struct Way {
    /// It has to go: typing isn't shown any longer, a call isn't joined.
    pub hurry: Notify,
    /// A file is on its way up: until it's there the page is free.
    pub free: AtomicBool,
    pub freed: Notify,
    /// Something else is done there meanwhile, and a dialog is about that.
    pub lent: AtomicBool,
    /// Somebody is calling the user: Escape would turn them down.
    pub rings: Arc<AtomicBool>,
}

/// Discord answered something the page asked for.
pub struct Answered {
    /// For [`Hand::body`].
    pub id: String,
    /// `/channels/12/messages?limit=50`
    pub path: String,
    pub status: u16,
}

#[derive(Debug, PartialEq)]
pub enum Failed {
    /// It wasn't done, and why ("" if there's nothing to say).
    No(String),
    /// Discord wants something of the user first: nothing more is written.
    Stop(String),
}

impl From<String> for Failed {
    fn from(why: String) -> Failed {
        Failed::No(why)
    }
}

impl From<&str> for Failed {
    fn from(why: &str) -> Failed {
        Failed::No(why.into())
    }
}

/// The path of a request to Discord's API: "https://discord.com/api/v9/users/@me" → "/users/@me".
pub fn api_path(url: &str) -> Option<&str> {
    let rest = url.strip_prefix("https://discord.com/api/v")?;
    rest.find('/').map(|i| &rest[i..])
}

/// What Discord said instead of doing it.
fn refused(status: u16, body: &Value) -> Failed {
    if let Some(why) = wants_the_user(body) {
        return Failed::Stop(why);
    }
    if status == 429 {
        let wait = body.get("retry_after").and_then(Value::as_f64).unwrap_or(1.0).ceil().max(1.0);
        return Failed::No(format!("Discord asks to slow down; try again in {wait} s"));
    }
    match body.get("message").and_then(Value::as_str).filter(|m| !m.is_empty()) {
        Some(m) => Failed::No(m.to_string()),
        None => Failed::No(format!("HTTP {status}")),
    }
}

/// A text as it's typed there: one that would be a command of the client's is only text in Zeux.
/// (Discord drops the space.)
fn typed(content: &str) -> String {
    match ["/", "s/", "+:"].iter().any(|p| content.starts_with(p)) {
        true => format!(" {content}"),
        false => content.to_string(),
    }
}

/// Whether Enter at its end would still leave a line in a code block that isn't closed, instead of
/// sending it.
fn in_a_block(content: &str) -> bool {
    content.matches("```").count() % 2 == 1
}

/// Whether the client may offer something for a line's last word (a name, a channel, an emoji), which
/// Enter would then pick.
fn offers(line: &str) -> bool {
    let word = line.rsplit(' ').next().unwrap_or(line);
    let link = word.starts_with("https://") || word.starts_with("http://");
    word.contains(['@', '#']) || !link && word.contains([':', '/', '+'])
}

/// What to look an emoji up by in the page's picker, the best first.
fn names_of(emoji: &str) -> Vec<String> {
    if let Some((name, _)) = emoji.split_once(':') {
        return vec![name.to_string()];
    }
    let Some(e) = emojis::get(emoji) else { return vec![] };
    let mut v: Vec<String> = e.shortcodes().map(str::to_string).collect();
    v.push(e.name().replace([' ', ':', '-', '’', '.'], "").to_lowercase());
    v.dedup();
    v
}

/// The next time the page asks the browser for the screen it gets what the user picked (as in
/// Discord's own app, where that is how it asks). Once: before anything else the page has its browser
/// back as it was. A function, which gets the track of the sound that goes along, or null; it comes to
/// null, or to why it didn't work. The picture is as good as the page asks for, or as the user picked.
fn picks(source: &str, quality: ShareQuality) -> String {
    let id = json!(source);
    let or_its = |n: u32, its: &str| if n == 0 { its.to_string() } else { n.to_string() };
    let width = or_its((quality.height * 16).div_ceil(9), "n(v.width, 1280)");
    let height = or_its(quality.height, "n(v.height, 720)");
    let fps = or_its(quality.fps, "n(v.frameRate, 30)");
    format!(
        "sound => new Promise(done => {{
  const m = navigator.mediaDevices, over = why => {{ clearTimeout(late); delete m.getDisplayMedia; done(why) }}
  const late = setTimeout(over, 9000, 'the page did not ask')
  m.getDisplayMedia = async want => {{
    delete m.getDisplayMedia
    const n = (v, or) => typeof v === 'number' ? v : v?.ideal ?? v?.max ?? or, v = want?.video ?? {{}}
    const w = {width}, h = {height}, f = {fps}
    const video = {{ mandatory: {{ chromeMediaSource: 'desktop', chromeMediaSourceId: {id}, maxWidth: w, maxHeight: h, maxFrameRate: f }} }}
    try {{
      const s = await ({id} ? m.getUserMedia({{ audio: false, video }}) : m.getDisplayMedia({{ ...want, audio: false, video: {{ ...v, width: {{ max: w }}, height: {{ max: h }}, frameRate: {{ max: f }} }} }}))
      if (sound) s.addTrack(sound)
      over(null)
      return s
    }} catch (e) {{ over(String(e?.name)); throw e }}
  }}
}})"
    )
}

/// Whenever the page asks the browser for a camera, it gets the one of this name, until `ANY_CAMERA`.
/// Comes to whether there is one.
fn films(name: &str) -> String {
    format!(
        "(async () => {{
  const m = navigator.mediaDevices, its = async () => (await m.enumerateDevices()).find(d => d.kind === 'videoinput' && d.label === {name})
  delete m.getUserMedia
  if (!await its()) return false
  m.getUserMedia = async want => {{
    const v = want?.video, d = v && !v.mandatory ? await its() : null
    const all = d ? {{ ...want, video: {{ ...(v === true ? {{}} : v), deviceId: {{ exact: d.deviceId }} }} }} : want
    return MediaDevices.prototype.getUserMedia.call(m, all)
  }}
  return true
}})()",
        name = json!(name)
    )
}

const ANY_CAMERA: &str = "delete navigator.mediaDevices.getUserMedia; null";

/// Whether the browser can send video as H.264.
const MAKES_H264: &str = "return !!RTCRtpSender.getCapabilities('video')?.codecs.some(c => c.mimeType.toLowerCase() === 'video/h264')";

/// What every script here can use. `room`, `path` and `rings` are set before it: while a call rings,
/// a dialog in front may be that call's, whose buttons are only for the user.
const TOOLS: &str = r#"
const row = m => document.getElementById(`chat-messages-${room}-${m}`)
const item = m => row(m)?.querySelector('[data-list-item-id]')
const field = '[role="textbox"][data-slate-editor="true"]'
const boxes = [...document.querySelectorAll(field)].filter(e => !e.closest('li[id^="chat-messages-"]'))
const inForms = boxes.filter(e => e.closest('form'))
const box = (inForms.length ? inForms : boxes).length === 1 ? (inForms.length ? inForms : boxes)[0] : null
const edit = m => row(m)?.querySelector(field)
const words = e => { const p = e.querySelector('[data-slate-placeholder]')?.textContent ?? ''; return e.textContent.replace(/[\uFEFF\u200B]/g, '').replace(p, '') }
const filled = e => !!e.querySelector('[data-slate-void="true"], img') || words(e).trim() !== ''
const dialog = rings ? null : [...document.querySelectorAll('[role="alertdialog"], [role="dialog"][aria-modal="true"], [data-dialog="modal"]')].at(-1) ?? null
const replying = !!document.getElementById('channel-reply-bar-a11y-description')
const files = document.querySelectorAll('form [data-list-item-id^="attachments"]').length
const same = s => (s ?? '').replaceAll('\uFE0F', '')
const area = [...document.querySelectorAll('section')].find(s => s.querySelectorAll('[role="switch"][aria-checked]').length > 1) ?? null
const off = i => { const s = area?.querySelectorAll('[role="switch"][aria-checked]')[i]; return s ? s.getAttribute('aria-checked') === 'true' : null }
const call = area?.querySelector('a[href^="/channels/"]') ?? null
const [camera, picture] = (() => { const p = [...(call ? area.querySelectorAll('button[aria-pressed]') : [])]
  for (let i = 0; i + 1 < p.length; i++) { let e = p[i].parentElement; while (!e.contains(p[i + 1])) e = e.parentElement; if (!e.contains(call)) return [p[i], p[i + 1]] }
  return [null, null] })()
const streams = which => document.querySelector(`[role="menuitem"][id="manage-streams-${which}"]`)
const tile = (who, cam) => [...document.querySelectorAll(`[data-call-tile][data-selenium-video-tile="${who}"]`)].at(cam ? -1 : 0) ?? null
const theirs = [...document.querySelectorAll('[role="menu"]')].find(m => m.querySelector('[role="menuitemcheckbox"][id$="context-mute"]')) ?? null
const quiet = theirs?.querySelector('[role="menuitemcheckbox"][id$="context-mute"]') ?? null
const loudness = theirs?.querySelector('[id$="user-volume"] [role="slider"]') ?? (s => s?.length === 1 ? s[0] : null)(theirs?.querySelectorAll('[role="slider"]'))
const plays = e => [...e?.querySelectorAll('video') ?? []].find(v => v.readyState >= 2 && v.srcObject?.getVideoTracks?.().some(t => t.readyState === 'live')) ?? null
"#;
// (`picture`: beside the call's name there's a row of buttons of its own, the camera's and then the
// screen's, which show whether they're on; with something shared there already, by whomever, the
// screen's opens a menu, `streams`. `tile`: somebody's place in the call's own view. One who shares
// their screen has two there, the screen's and then their own, where their camera is. `theirs`: the menu
// of somebody in the call, with a switch that mutes them for the user and a slider for how loud they are)

/// A function for [`Hand::view`]: the video in such a place, while the call's own view is what the page
/// shows. (Elsewhere the page may show a small one, of whomever it likes.)
fn video_of(path: &str, user: &str, camera: bool) -> String {
    let (path, which) = (json!(path), json!(format!("[data-call-tile][data-selenium-video-tile=\"{user}\"]")));
    let at = if camera { -1 } else { 0 };
    format!("() => location.pathname === {path} ? [...document.querySelectorAll({which})].at({at})?.querySelector('video') ?? null : null")
}

/// The user's own part of the page has two switches: the microphone is off, the sound is off.
const NO_MICROPHONE: usize = 0;
const NO_SOUND: usize = 1;

/// The page, while something is done in it.
struct Desk {
    hand: Hand,
    room: String,
    path: String,
    answers: mpsc::UnboundedReceiver<Answered>,
    way: Arc<Way>,
    /// It went to an old message, away from the chat's end.
    away: bool,
}

/// Does it. What Discord answered, if there's something in it.
pub async fn run(job: Job, hand: Hand, answers: mpsc::UnboundedReceiver<Answered>, way: Arc<Way>) -> Result<Value, Failed> {
    let mut desk = Desk { hand, room: job.room, path: job.path, answers, way, away: false };
    let r = match &job.what {
        What::Send { content, reply, .. } => desk.send(content, reply.as_deref()).await,
        What::File { path, reply, .. } => desk.file(path, reply.as_deref()).await,
        What::Edit { event, content } => desk.edit(event, content).await,
        What::Delete { event } => desk.delete(event).await,
        What::React { event, reaction } => desk.react(event, reaction).await,
        What::Pin { event } => desk.pin(event).await,
        What::Pins => desk.pins().await,
        What::Gifs { query } => desk.gifs(query).await,
        What::Read => desk.read().await,
        What::ReadServer { .. } => desk.read_server().await,
        What::Typing => desk.typing().await,
        What::Join { mute, deaf } => desk.join(*mute, *deaf).await,
        What::Hush { mute, deaf } => desk.hush(*mute, *deaf).await,
        What::Leave => desk.leave(Duration::from_millis(800)).await,
        What::Share { source, sound, quality } => desk.share(source, sound.clone(), *quality).await,
        What::Unshare => desk.unshare().await,
        What::Camera { .. } | What::Watch { .. } | What::Unwatch { .. } | What::Loud { .. } => desk.video(&job.what).await,
        What::Decline => desk.decline().await,
    };
    let r = match r {
        Err(Failed::No(why)) => Err(desk.tidy(&job.what, why).await),
        r => r,
    };
    if desk.away {
        desk.back().await;
    }
    r
}

impl Desk {
    /// Runs a script with [`TOOLS`]; what it returns.
    async fn js(&self, body: &str) -> Result<Value, Failed> {
        let script = format!("(() => {{ const room = {}, path = {}, rings = {}; {TOOLS}; {body} }})()", json!(self.room), json!(self.path), self.way.rings.load(Relaxed));
        self.hand.run(&script).await.map_err(|e| Failed::No(format!("Discord's page didn't take it ({e})")))
    }

    /// Runs it again and again until it returns something (not null or false). None: it didn't.
    async fn until(&self, wait: Duration, body: &str) -> Result<Option<Value>, Failed> {
        let end = Instant::now() + wait;
        loop {
            let v = self.js(body).await?;
            if !matches!(v, Value::Null | Value::Bool(false)) {
                return Ok(Some(v));
            }
            if Instant::now() >= end {
                return Ok(None);
            }
            sleep(LOOKS).await;
        }
    }

    async fn press(&self, keys: &str) -> Result<(), Failed> {
        if keys == "Escape" && self.way.rings.load(Relaxed) {
            return Ok(());
        }
        self.hand.press(keys).await.map_err(|e| Failed::No(format!("Discord's page didn't take a key ({e})")))
    }

    /// Discord's answer to something the page asked for, if it comes in time: its status and what's
    /// in it. A dialog that comes up instead is an answer too.
    async fn answer(&mut self, wait: Duration, which: impl Fn(&str) -> bool, waits: bool) -> Result<Value, Failed> {
        let mut end = Instant::now() + wait;
        let mut look = Instant::now() + Duration::from_millis(1500);
        loop {
            match timeout_at(look.min(end), self.answers.recv()).await {
                Ok(None) => return Err("the page is gone".into()),
                Ok(Some(a)) if which(&a.path) => {
                    let body = match a.status {
                        204 => Value::Null,
                        _ => self.hand.body(&a.id).await.ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null),
                    };
                    if a.status < 400 {
                        return Ok(body);
                    }
                    match refused(a.status, &body) {
                        // (the page waits, and sends it itself)
                        Failed::No(_) if a.status == 429 && waits => end = end.max(Instant::now() + Duration::from_secs(45)),
                        f => return Err(f),
                    }
                }
                Ok(Some(_)) => {}
                Err(_) if Instant::now() >= end => return Err("Discord didn't answer. Look in the chat before you do it again".into()),
                Err(_) => {
                    look = Instant::now() + Duration::from_secs(1);
                    if self.way.lent.load(Relaxed) {
                        continue;
                    }
                    if let Some(said) = self.dialog().await? {
                        return Err(Failed::No(format!("Discord says: “{said}”")));
                    }
                }
            }
        }
    }

    /// What a dialog in front says.
    async fn dialog(&self) -> Result<Option<String>, Failed> {
        let v = self.js("return dialog && dialog.innerText.trim()").await?;
        Ok(v.as_str().map(|t| {
            let mut t = t.split_whitespace().collect::<Vec<_>>().join(" ");
            if t.chars().count() > 200 {
                t = t.chars().take(200).collect::<String>() + "…";
            }
            t
        }))
    }

    /// Goes to an address, as a click on a link there does.
    async fn go(&self, path: &str) -> Result<(), Failed> {
        self.js(&go(path)).await.map(drop)
    }

    /// The page shows the room, with nothing in front of it.
    async fn arrive(&self) -> Result<(), Failed> {
        self.hand.front(true);
        self.go(&self.path).await?;
        // (its own messages are there, or there are none: then it has had time to say so)
        let mut empty: Option<Instant> = None;
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            let there = self.js(r#"return location.pathname !== path ? null : document.querySelector(`li[id^="chat-messages-${room}-"]`) ? 'there' : 'empty'"#).await?;
            match there.as_str() {
                Some("there") => break,
                Some(_) if empty.get_or_insert_with(Instant::now).elapsed() >= Duration::from_secs(2) => break,
                Some(_) => {}
                None => empty = None,
            }
            if Instant::now() >= end {
                return Err("Discord's page didn't open that chat".into());
            }
            sleep(LOOKS).await;
        }
        self.clear().await
    }

    /// Nothing is in front of the page any more.
    async fn clear(&self) -> Result<(), Failed> {
        for tries in 0.. {
            let Some(said) = self.dialog().await? else { break };
            if tries == 2 {
                return Err(Failed::No(format!("Discord's page has something in front: “{said}”. Sign in to Discord in a browser and answer it there")));
            }
            self.press("Escape").await?;
            sleep(Duration::from_millis(400)).await;
        }
        Ok(())
    }

    /// The cursor is in a text field (`field`: which, in a script), and what was in it is gone.
    async fn enter(&self, field: &str) -> Result<(), Failed> {
        let focus = format!("const e = {field}; if (!e) return null; const here = e === box && document.activeElement === e; e.focus(); return document.activeElement !== e ? null : here ? 'here' : 'now'");
        match self.until(Duration::from_secs(5), &focus).await? {
            None => return Err("there's no message box in Discord's page now".into()),
            Some(v) if v == "here" => {}
            Some(_) => sleep(FOLLOWS).await,
        }
        if self.js(&format!("return filled({field})")).await? == true {
            self.press("Ctrl+a").await?;
            self.press("Backspace").await?;
            if self.until(Duration::from_secs(2), &format!("const e = {field}; return e && !filled(e)")).await?.is_none() {
                return Err("the message box in Discord's page couldn't be cleared".into());
            }
        }
        Ok(())
    }

    /// Types a text into the field the cursor is in. A new line is Shift+Enter there, as Enter sends.
    async fn write(&self, field: &str, text: &str) -> Result<(), Failed> {
        let mut last = "";
        for (i, line) in text.split('\n').enumerate() {
            if i > 0 {
                self.no_offer(field, last).await?;
                self.press("Shift+Enter").await?;
            }
            if !line.is_empty() {
                self.hand.type_text(line).await.map_err(|e| Failed::No(format!("Discord's page didn't take the text ({e})")))?;
            }
            last = line;
        }
        if self.until(Duration::from_secs(3), &format!("const e = {field}; return e && document.activeElement === e && filled(e)")).await?.is_none() {
            return Err("Discord's page didn't take the text".into());
        }
        self.no_offer(field, last).await
    }

    /// Whatever the page offers for the word being typed goes away: Enter would pick it.
    async fn no_offer(&self, field: &str, line: &str) -> Result<(), Failed> {
        if !offers(line) {
            return Ok(());
        }
        sleep(Duration::from_millis(200)).await;
        for _ in 0..3 {
            if self.js(&format!("return {field}?.getAttribute('aria-expanded') === 'true'")).await? != true {
                return Ok(());
            }
            self.press("Escape").await?;
            sleep(Duration::from_millis(100)).await;
        }
        Err("Discord's page wants to complete a name in it. Put a space at its end and try again".into())
    }

    /// The box is as for a new message: no reply begun, no file that was left there.
    async fn fresh(&self) -> Result<(), Failed> {
        for _ in 0..2 {
            if self.js("if (replying) box?.focus(); return replying").await? != true {
                break;
            }
            self.press("Escape").await?;
            self.until(Duration::from_secs(1), "return !replying").await?;
        }
        self.no_files().await
    }

    /// Files that were left in the box go from it.
    async fn no_files(&self) -> Result<(), Failed> {
        if self.js("return files > 0").await? != true {
            return Ok(());
        }
        // (the client's own shortcut on one of them, for all)
        if self.take("document.querySelector('form [data-list-item-id^=\"attachments\"]')").await? {
            self.press("Ctrl+Backspace").await?;
        }
        match self.until(Duration::from_secs(2), "return files === 0").await? {
            Some(_) => Ok(()),
            None => Err("a file was left in the message box of Discord's page".into()),
        }
    }

    /// An element (which: in a script) has the focus, and the page's keyboard shortcuts are about it.
    async fn take(&self, which: &str) -> Result<bool, Failed> {
        let focus = format!("const i = {which}; if (!i) return null; i.scrollIntoView({{ block: 'center' }}); i.focus(); return document.activeElement === i ? document.documentElement.classList.contains('keyboard-mode') ? 'keys' : 'mouse' : null");
        let mode = self.until(Duration::from_secs(3), &focus).await?;
        if mode.as_ref().and_then(Value::as_str) == Some("mouse") {
            // (its shortcuts work for who goes about it with the keyboard: Tab says so)
            self.press("Tab").await?;
            sleep(Duration::from_millis(80)).await;
            self.until(Duration::from_secs(3), &focus).await?;
        }
        // (the page follows a moment later)
        sleep(Duration::from_millis(80)).await;
        Ok(mode.is_some())
    }

    async fn send(&mut self, content: &str, reply: Option<&str>) -> Result<Value, Failed> {
        if in_a_block(content) {
            return Err("close its code block with ``` first".into());
        }
        if reply.is_some() || !self.at_hand().await? {
            self.arrive().await?;
            self.fresh().await?;
            if let Some(r) = reply {
                self.reply(r).await?;
            }
            self.enter("box").await?;
        }
        self.write("box", &typed(content)).await?;
        self.sent(ANSWERS).await
    }

    /// The chat is there already, with nothing begun in its box, and the cursor is in it: as it is
    /// whenever the user writes in the chat they look at.
    async fn at_hand(&self) -> Result<bool, Failed> {
        self.hand.front(true);
        let box_is = r#"if (location.pathname !== path || dialog || !box || replying || files || filled(box) || !document.querySelector(`li[id^="chat-messages-${room}-"]`)) return null;
            if (document.activeElement === box) return 'here'; box.focus(); return document.activeElement === box ? 'now' : null"#;
        match self.js(box_is).await?.as_str() {
            Some("here") => Ok(true),
            Some(_) => {
                sleep(FOLLOWS).await;
                Ok(true)
            }
            None => Ok(false),
        }
    }

    /// Enter in the message box, and what becomes of it.
    async fn sent(&mut self, wait: Duration) -> Result<Value, Failed> {
        self.press("Enter").await?;
        let to = format!("/channels/{}/messages", self.room);
        // (with a "?": it asks for messages)
        self.answer(wait, |p| p == to, true).await
    }

    async fn file(&mut self, path: &str, reply: Option<&str>) -> Result<Value, Failed> {
        self.arrive().await?;
        self.fresh().await?;
        if let Some(r) = reply {
            self.reply(r).await?;
        }
        self.enter("box").await?;
        let into = r#"form:has([role="textbox"][data-slate-editor="true"]) input[type="file"]"#;
        self.hand.put(into, vec![path.to_string()]).await.map_err(|e| Failed::No(format!("Discord's page didn't take the file ({e})")))?;
        if self.until(Duration::from_secs(20), "return files > 0 || !!dialog").await?.is_none() {
            return Err("Discord's page didn't take the file".into());
        }
        if let Some(said) = self.dialog().await? {
            return Err(Failed::No(format!("Discord says: “{said}”")));
        }
        if self.js("box?.focus(); return !!box && document.activeElement === box").await? != true {
            return Err("Discord's page didn't take the file".into());
        }
        // (once it's on its way, the page can be anywhere)
        let way = self.way.clone();
        let lend = async {
            sleep(Duration::from_millis(1500)).await;
            way.free.store(true, Relaxed);
            way.freed.notify_one();
            std::future::pending().await
        };
        let r = tokio::select! {
            r = self.sent(UPLOADS) => r,
            r = lend => r,
        };
        self.way.free.store(false, Relaxed);
        r
    }

    /// The message is on the page, and the page's keyboard shortcuts are about it.
    async fn select(&mut self, event: &str) -> Result<(), Failed> {
        let m = json!(event);
        if self.js(&format!("return !!item({m})")).await? != true {
            self.away = true;
            self.go(&format!("{}/{event}", self.path)).await?;
            if self.until(Duration::from_secs(12), &format!("return !!item({m})")).await?.is_none() {
                return Err("that message isn't there any more".into());
            }
            sleep(Duration::from_millis(300)).await;
        }
        match self.take(&format!("item({m})")).await? {
            true => Ok(()),
            false => Err("Discord's page didn't take the message".into()),
        }
    }

    async fn reply(&mut self, event: &str) -> Result<(), Failed> {
        self.select(event).await?;
        self.press("r").await?;
        match self.until(Duration::from_secs(4), "return replying && !!box").await? {
            Some(_) => Ok(()),
            None => Err("Discord's page didn't start the reply".into()),
        }
    }

    async fn edit(&mut self, event: &str, content: &str) -> Result<Value, Failed> {
        if in_a_block(content) {
            return Err("close its code block with ``` first".into());
        }
        self.arrive().await?;
        self.select(event).await?;
        self.press("e").await?;
        let field = format!("edit({})", json!(event));
        if self.until(Duration::from_secs(4), &format!("return !!{field}")).await?.is_none() {
            return Err("Discord's page didn't open it to change".into());
        }
        self.enter(&field).await?;
        // (empty: only its file stays)
        if !content.is_empty() {
            self.write(&field, content).await?;
        }
        self.press("Enter").await?;
        let to = format!("/channels/{}/messages/{event}", self.room);
        self.answer(ANSWERS, |p| p == to, false).await
    }

    async fn delete(&mut self, event: &str) -> Result<Value, Failed> {
        self.quiet()?;
        self.arrive().await?;
        self.select(event).await?;
        self.press("Backspace").await?;
        let to = format!("/channels/{}/messages/{event}", self.room);
        self.confirmed(|p| p == to).await
    }

    /// What asks first isn't done while a call rings: the answer could go to the call's dialog.
    fn quiet(&self) -> Result<(), Failed> {
        if self.way.rings.load(Relaxed) {
            return Err("somebody is calling you just now, so try that again in a moment".into());
        }
        Ok(())
    }

    /// Discord's answer, after a yes to the dialog that asks first, if one does.
    async fn confirmed(&mut self, which: impl Fn(&str) -> bool) -> Result<Value, Failed> {
        // (its buttons: the last one does it)
        let yes = "if (!dialog) return null; const all = [...dialog.querySelectorAll('button')], own = all.filter(b => b.matches('[data-mana-component=\"button\"]')); const b = (own.length ? own : all).at(-1); if (!b) return null; b.focus(); return document.activeElement === b";
        if self.until(Duration::from_millis(2500), yes).await?.is_some() {
            sleep(Duration::from_millis(150)).await;
            self.press("Enter").await?;
            self.until(Duration::from_secs(2), "return !dialog").await?;
        }
        self.answer(ANSWERS, which, false).await
    }

    async fn react(&mut self, event: &str, r: &Reaction) -> Result<Value, Failed> {
        self.arrive().await?;
        let (to, m, id, name) = (format!("/channels/{}/messages/{event}/reactions/", self.room), json!(event), json!(r.emoji.split_once(':').map(|(_, id)| id)), json!(r.emoji));
        if r.there {
            // the reaction that's there is a button
            self.select(event).await?;
            let button = format!(
                r#"const all = [...(document.getElementById('message-reactions-' + {m}) ?? row({m})).querySelectorAll('img[data-type="emoji"]')].filter(e => !e.closest('[id^="message-content-"], [id^="message-reply-context-"], article article'));
                const e = all.find(e => {id} ? e.dataset.id === {id} : !e.dataset.id && same(e.dataset.name) === same({name}));
                const b = e?.closest('[aria-pressed], [role="button"], button'); if (!b) return null; b.focus(); return document.activeElement === b"#
            );
            if self.until(Duration::from_secs(3), &button).await?.is_none() {
                return Err("the reaction isn't in Discord's page".into());
            }
            self.press("Enter").await?;
        } else {
            self.pick(event, r).await?;
        }
        self.answer(ANSWERS, |p| p.starts_with(&to), false).await
    }

    /// Picks a new reaction in the page's own picker.
    async fn pick(&mut self, event: &str, r: &Reaction) -> Result<(), Failed> {
        let names = names_of(&r.emoji);
        if names.is_empty() {
            return Err("Zeux doesn't know that emoji's name; react in the Discord app".into());
        }
        self.select(event).await?;
        self.press("+").await?;
        let search = "const s = document.querySelector('[id^=\"emoji-picker\"] input'); if (!s) return null; s.focus(); return document.activeElement === s";
        if self.until(PICKER, search).await?.is_none() {
            return Err("Discord's page didn't open its emoji".into());
        }
        let (id, name) = (json!(r.emoji.split_once(':').map(|(_, id)| id)), json!(r.emoji));
        let button = format!(
            r#"const b = [...document.querySelectorAll('[id^="emoji-picker"] button[data-type="emoji"]')].find(b => {id} ? b.dataset.id === {id} : !b.dataset.id && same(b.dataset.surrogates) === same({name})); if (!b) return null; b.focus(); return document.activeElement === b"#
        );
        for n in names {
            self.js(search).await?;
            if self.js("return !!document.activeElement.value").await? == true {
                self.press("Ctrl+a").await?;
                self.press("Backspace").await?;
            }
            self.hand.type_text(&n).await.map_err(|e| Failed::No(format!("Discord's page didn't take it ({e})")))?;
            if self.until(Duration::from_millis(1500), &button).await?.is_some() {
                sleep(Duration::from_millis(100)).await;
                return self.press("Enter").await;
            }
        }
        Err("that emoji isn't in Discord's list for you".into())
    }

    async fn pin(&mut self, event: &str) -> Result<Value, Failed> {
        self.quiet()?;
        self.arrive().await?;
        self.select(event).await?;
        self.press("p").await?;
        let to = [format!("/channels/{}/messages/pins/{event}", self.room), format!("/channels/{}/pins/{event}", self.room)];
        self.confirmed(|p| to.iter().any(|t| t == p)).await
    }

    async fn pins(&mut self) -> Result<Value, Failed> {
        self.arrive().await?;
        self.press("Ctrl+p").await?;
        let to = [format!("/channels/{}/messages/pins", self.room), format!("/channels/{}/pins", self.room)];
        let r = self.answer(Duration::from_secs(6), |p| to.iter().any(|t| t == p.split('?').next().unwrap_or(p)), false).await;
        self.press("Ctrl+p").await?;
        r
    }

    /// The page's own search for them, which asks Discord. (It's closed again: what is sent is the
    /// GIF's address, as a message.)
    async fn gifs(&mut self, query: &str) -> Result<Value, Failed> {
        self.arrive().await?;
        let search = "const s = document.querySelector('[id^=\"gif-picker\"] input'); if (!s) return null; s.focus(); return document.activeElement === s";
        self.press("Ctrl+g").await?;
        if self.until(PICKER, search).await?.is_none() {
            return Err("Discord's page didn't open its GIFs".into());
        }
        let r = match self.hand.type_text(query).await {
            Ok(()) => self.answer(Duration::from_secs(8), |p| p.split('?').next() == Some("/gifs/search"), false).await,
            Err(e) => Err(Failed::No(format!("Discord's page didn't take it ({e})"))),
        };
        if self.js("return !!document.querySelector('[id^=\"gif-picker\"]')").await? == true {
            self.press("Escape").await?;
        }
        r
    }

    /// The chat is in front, down at its end: the page itself says it's read. Escape too.
    async fn read(&mut self) -> Result<Value, Failed> {
        self.arrive().await?;
        sleep(Duration::from_millis(500)).await;
        self.js("document.activeElement?.blur()").await?;
        self.press("Escape").await?;
        sleep(Duration::from_millis(300)).await;
        Ok(Value::Null)
    }

    /// The client's own shortcut for it. (Without an answer, nothing there was new to it.)
    async fn read_server(&mut self) -> Result<Value, Failed> {
        self.arrive().await?;
        self.js("document.activeElement?.blur()").await?;
        self.press("Shift+Escape").await?;
        self.answer(Duration::from_secs(8), |p| p == "/read-states/ack-bulk", false).await
    }

    /// Something is in the page's box for as long as it takes the page to say that the user types.
    async fn typing(&mut self) -> Result<Value, Failed> {
        if self.js("return location.pathname === path && !dialog && !!box && !files").await? != true {
            return Err("".into());
        }
        self.enter("box").await?;
        self.hand.type_text(".").await?;
        let to = format!("/channels/{}/typing", self.room);
        let way = self.way.clone();
        let r = tokio::select! {
            r = self.answer(Duration::from_millis(2500), |p| p == to, false) => r,
            _ = way.hurry.notified() => Ok(Value::Null),
        };
        self.press("Backspace").await?;
        match r {
            Err(Failed::Stop(why)) => Err(Failed::Stop(why)),
            _ => Ok(Value::Null),
        }
    }

    // ---- calls ----

    /// Into the call of the voice channel, unless the user changes their mind meanwhile.
    async fn join(&mut self, mute: bool, deaf: bool) -> Result<Value, Failed> {
        let way = self.way.clone();
        tokio::select! {
            r = self.into_call(mute, deaf) => r,
            _ = way.hurry.notified() => Err("".into()),
        }
    }

    async fn into_call(&mut self, mute: bool, deaf: bool) -> Result<Value, Failed> {
        self.hand.front(true);
        self.clear().await?;
        // (in another call it would ask first)
        self.leave(Duration::from_millis(250)).await?;
        // before a call the microphone is shown off, however it will be in one: it's turned on, and
        // off again if it's to be off. Without a microphone one can still listen
        if let Err(Failed::No(why)) = self.switch(mute, deaf, true).await {
            eprintln!("the microphone before a call: {why}");
        }
        self.clear().await?;
        if self.path.starts_with("/channels/@me/") {
            return self.into_direct_call().await;
        }
        self.go(&self.path).await?;
        let channel = "const e = document.querySelector(`[data-list-item-id=\"channels___${room}\"]`); if (!e || location.pathname !== path) return null; e.scrollIntoView({ block: 'center' }); e.focus(); return document.activeElement === e";
        if self.until(Duration::from_secs(15), channel).await?.is_none() {
            return Err("Discord's page doesn't show that voice channel".into());
        }
        sleep(Duration::from_millis(150)).await;
        self.press("Enter").await?;
        match self.until(CALL, "return call ? 'in' : dialog ? 'asks' : null").await?.as_ref().and_then(Value::as_str) {
            Some("in") => {}
            Some(_) => {
                let said = self.dialog().await?.unwrap_or_default();
                return Err(Failed::No(format!("Discord asks something first, so join it on discord.com (right-click the channel): “{said}”")));
            }
            None => return Err("Discord's page didn't join it".into()),
        }
        self.no_microphone().await
    }

    /// The client's shortcut for a call in the chat it shows: that starts one, joins the one there is
    /// and takes the one that rings.
    async fn into_direct_call(&mut self) -> Result<Value, Failed> {
        self.arrive().await?;
        sleep(Duration::from_millis(250)).await;
        self.press("Ctrl+'").await?;
        match self.until(CALL, "return call ? 'in' : dialog ? 'asks' : null").await?.as_ref().and_then(Value::as_str) {
            Some("in") => self.no_microphone().await,
            Some(_) => {
                let said = self.dialog().await?.unwrap_or_default();
                Err(Failed::No(format!("Discord asks something first, so call on discord.com (right-click the chat): “{said}”")))
            }
            None => Err("Discord's page didn't begin the call".into()),
        }
    }

    /// In a call it says in a dialog that there's no microphone.
    async fn no_microphone(&mut self) -> Result<Value, Failed> {
        if self.until(Duration::from_secs(1), "return !!dialog").await?.is_some() {
            self.clear().await?;
        }
        Ok(Value::Null)
    }

    /// The call that rings has a dialog, where Escape declines it. (Not while its chat is what the
    /// page shows: it goes elsewhere first.)
    async fn decline(&mut self) -> Result<Value, Failed> {
        self.hand.front(true);
        self.go(&self.path).await?;
        for _ in 0..3 {
            sleep(Duration::from_millis(600)).await;
            // (past `press`, which leaves the dialog alone)
            if self.way.rings.load(Relaxed) {
                self.hand.press("Escape").await.map_err(|e| Failed::No(format!("Discord's page didn't take a key ({e})")))?;
            }
            let end = Instant::now() + Duration::from_secs(2);
            while Instant::now() < end {
                if !self.way.rings.load(Relaxed) {
                    return Ok(Value::Null);
                }
                sleep(LOOKS).await;
            }
        }
        Err("it still rings there".into())
    }

    /// What comes back isn't null if the page didn't do it, and why: then the system keeps the
    /// microphone from it, or it isn't heard.
    async fn hush(&mut self, mute: bool, deaf: bool) -> Result<Value, Failed> {
        if self.js("return !!call").await? != true {
            return Ok(Value::Null);
        }
        // (a page in the background may not take a key)
        self.hand.front(true);
        if let Err(Failed::No(why)) = self.clear().await {
            eprintln!("the microphone: {why}");
        }
        let r = self.switch(mute, deaf, false).await;
        let done = r.is_ok();
        self.hand.silence(!done && (mute || deaf), !done && deaf).await?;
        match r {
            Err(Failed::No(why)) if mute || deaf => Ok(Value::String(why)),
            r => r.map(|()| Value::Null),
        }
    }

    /// The switches of the microphone and the sound. `anew`: whatever they show, as before a call
    /// they don't show all of it.
    async fn switch(&self, mute: bool, deaf: bool, anew: bool) -> Result<(), Failed> {
        let no_sound = self.is_off(NO_SOUND).await?;
        if no_sound && deaf && !anew {
            return Ok(());
        }
        if no_sound {
            self.turn(NO_SOUND, false).await?;
        }
        if self.is_off(NO_MICROPHONE).await? && (anew || !mute) {
            self.turn(NO_MICROPHONE, false).await?;
        }
        if mute {
            self.turn(NO_MICROPHONE, true).await?;
        }
        if deaf {
            self.turn(NO_SOUND, true).await?;
        }
        Ok(())
    }

    async fn is_off(&self, which: usize) -> Result<bool, Failed> {
        match self.js(&format!("return off({which})")).await?.as_bool() {
            Some(off) => Ok(off),
            None => Err("Discord's page doesn't show its microphone's switch".into()),
        }
    }

    /// With the client's shortcut for it, and as its switch then shows; else with the switch itself.
    async fn turn(&self, which: usize, off: bool) -> Result<(), Failed> {
        if self.is_off(which).await? == off {
            return Ok(());
        }
        let became = format!("return off({which}) === {off} ? 'done' : dialog ? 'says' : null");
        self.press(if which == NO_SOUND { "Ctrl+Shift+d" } else { "Ctrl+Shift+m" }).await?;
        let mut now = self.until(if off { SWITCH } else { MICROPHONE }, &became).await?;
        if now.is_none() {
            eprintln!("the page didn't take the shortcut for its switch {which}");
            self.press_on(&format!("area?.querySelectorAll('[role=\"switch\"][aria-checked]')[{which}]")).await?;
            now = self.until(SWITCH, &became).await?;
        }
        match now.as_ref().and_then(Value::as_str) {
            Some("done") => Ok(()),
            Some(_) => Err(Failed::No(format!("Discord says: “{}”", self.dialog().await?.unwrap_or_default()))),
            None if which == NO_MICROPHONE && !off => Err("Discord's page has no microphone".into()),
            None => Err("Discord's page didn't take it".into()),
        }
    }

    /// The call's own button for it, as somebody at the keyboard would press it. The page then asks the
    /// browser for the screen, which gives it once ([`Hand::share`]).
    ///
    /// The browser alone would give all there is, every screen at once. A page can't say which one the
    /// user picked, so for this one time it's put to the browser for it ([`picks`]).
    async fn share(&mut self, source: &str, sound: Sound, quality: ShareQuality) -> Result<Value, Failed> {
        self.hand.front(true);
        self.clear().await?;
        match self.until(Duration::from_secs(3), "return !picture ? null : picture.disabled || picture.ariaDisabled === 'true' ? 'no' : picture.ariaPressed === 'true' ? 'on' : 'yes'").await?.as_ref().and_then(Value::as_str) {
            Some("yes") => {}
            Some("on") => return Ok(Value::Null),
            Some(_) => return Err("Discord doesn't let you share your screen in this channel".into()),
            None => return Err("Discord's page doesn't show its button for it".into()),
        }
        // Discord takes the picture as H.264. From a browser that can't make that, nobody would see
        // anything (its "error 2012"), and soon after the whole page would crash, the call with it.
        if self.js(MAKES_H264).await? != true {
            return Err("Discord takes it only as H.264 video, which Zeux's browser can't make yet. The call goes on".into());
        }
        // (the picture goes without it too)
        let with = sound != Sound::None;
        let silent = self.hand.sound(sound).await.err();
        let heard = with && silent.is_none();
        self.hand.share();
        // (all there is, as the page itself asks for it)
        let plain = source.is_empty() && quality == ShareQuality::default();
        let (hand, script) = (self.hand, picks(source, quality));
        let picked = async {
            if heard {
                return hand.run_with_sound(&script).await;
            }
            if plain {
                return std::future::pending().await;
            }
            hand.run(&format!("({script})(null)")).await
        };
        let begun = async {
            self.press_on("picture").await?;
            loop {
                match self.until(SHARE, "return picture?.ariaPressed === 'true' ? 'on' : streams('share-your-screen') ? 'menu' : dialog ? 'says' : null").await?.as_ref().and_then(Value::as_str) {
                    Some("on") => return Ok(()),
                    Some("menu") => {
                        self.press_on("streams('share-your-screen')").await?;
                        if self.until(Duration::from_secs(2), "return !streams('share-your-screen')").await?.is_none() {
                            return Err(Failed::from("Discord's page didn't take it"));
                        }
                    }
                    Some(_) => return Err(Failed::No(format!("Discord says: “{}”", self.dialog().await?.unwrap_or_default()))),
                    None => return Err("Discord's page didn't begin".into()),
                }
            }
        };
        tokio::pin!(picked, begun);
        let mut waits = true;
        let r = loop {
            // (what's picked is there before the button is pressed)
            tokio::select! {
                biased;
                p = &mut picked, if waits => match p {
                    Ok(Value::Null) => waits = false,
                    Ok(why) => break Err(Failed::No(format!("it can't be captured ({})", why.as_str().unwrap_or_default()))),
                    Err(e) => break Err(Failed::No(format!("Discord's page didn't take it ({e})"))),
                },
                r = &mut begun => break r,
            }
        };
        if r.is_err() {
            if heard {
                let _ = self.hand.sound(Sound::None).await;
            }
            if heard || !plain {
                let _ = self.hand.run("delete navigator.mediaDevices.getDisplayMedia; null").await;
            }
        }
        r.map(|()| silent.map_or(Value::Null, Value::String))
    }

    async fn unshare(&mut self) -> Result<Value, Failed> {
        if self.js("return picture?.ariaPressed === 'true'").await? != true {
            return Ok(Value::Null);
        }
        self.hand.front(true);
        self.clear().await?;
        self.press_on("picture").await?;
        match self.until(Duration::from_secs(3), "return picture?.ariaPressed !== 'true' ? 'off' : streams('stop-streaming') ? 'menu' : null").await?.as_ref().and_then(Value::as_str) {
            Some("off") => return Ok(Value::Null),
            Some(_) => self.press_on("streams('stop-streaming')").await?,
            None => return Err("Discord's page didn't take it".into()),
        }
        match self.until(SHARE, "return picture?.ariaPressed !== 'true'").await? {
            Some(_) => Ok(Value::Null),
            None => Err("Discord's page still shares it".into()),
        }
    }

    /// Unless the call ends meanwhile.
    async fn video(&mut self, what: &What) -> Result<Value, Failed> {
        let way = self.way.clone();
        let does = async {
            match what {
                What::Camera { on, name, anew, me, view } => {
                    let r = self.camera(*on, name, *anew, me, *view).await;
                    if !on || r.is_err() {
                        let _ = self.hand.run(ANY_CAMERA).await;
                    }
                    r
                }
                What::Watch { user, camera, view } => self.watch(user, *camera, *view).await,
                What::Unwatch { user } => self.unwatch(user).await,
                What::Loud { user, percent, muted } => {
                    let r = self.loud(user, *percent, *muted).await;
                    // (its menu goes, however that went)
                    if self.js("return !!theirs").await? == true {
                        self.press("Escape").await?;
                    }
                    r
                }
                _ => Ok(Value::Null),
            }
        };
        tokio::select! {
            r = does => r,
            _ = way.hurry.notified() => Err("".into()),
        }
    }

    /// The call's own button for it. Discord may show the user first how they look, in a dialog, which
    /// is answered with a yes: they pressed Zeux's button for it.
    async fn camera(&mut self, on: bool, name: &str, anew: bool, me: &str, view: u32) -> Result<Value, Failed> {
        self.hand.front(true);
        self.clear().await?;
        const HOW: &str = "return !camera ? null : camera.ariaPressed === 'true' ? 'on' : camera.disabled || camera.ariaDisabled === 'true' ? 'no' : 'off'";
        let mut how = self.until(Duration::from_secs(3), HOW).await?;
        if how.as_ref().is_some_and(|h| h == "on") && (!on || anew) {
            self.press_on("camera").await?;
            if self.until(SHARE, "return camera?.ariaPressed !== 'true'").await?.is_none() {
                return Err("Discord's page still has it on".into());
            }
            how = self.until(Duration::from_secs(3), HOW).await?;
        }
        match how.as_ref().and_then(Value::as_str) {
            Some("on") => {}
            Some(_) if !on => return Ok(Value::Null),
            Some("no") => return Err("Discord doesn't let you turn it on in this channel, or finds no camera".into()),
            Some(_) => {
                if name.is_empty() {
                    let _ = self.hand.run(ANY_CAMERA).await;
                } else if self.hand.run(&films(name)).await.map_err(Failed::No)? != true {
                    return Err(Failed::No(format!("“{name}” isn't connected. Pick another one in the camera button's menu")));
                }
                self.hand.camera(true);
                self.press_on("camera").await?;
                self.camera_comes().await?;
            }
            None => return Err("Discord's page doesn't show its button for it".into()),
        }
        // (their own picture, for Zeux: it's on without that too)
        self.go(&self.path).await?;
        if self.until(VIDEO, &format!("return !!plays(tile({}, true))", json!(me))).await?.is_some() {
            self.hand.view(view, Some(&video_of(&self.path, me, true))).await?;
        }
        Ok(Value::Null)
    }

    async fn camera_comes(&self) -> Result<(), Failed> {
        // (in the dialog's last row of buttons, the one on the right is the yes)
        const YES: &str = "(() => { const b = [...dialog.querySelectorAll('button')].filter(b => !b.disabled && b.innerText.trim() && b.getClientRects().length).map(e => [e, e.getBoundingClientRect()]); const low = Math.max(...b.map(([, r]) => r.bottom)); return b.filter(([, r]) => r.bottom > low - 24).sort(([, a], [, b]) => b.right - a.right)[0]?.[0] ?? null })()";
        let end = Instant::now() + VIDEO;
        let mut answered = false;
        loop {
            let look = format!("return camera?.ariaPressed === 'true' ? 'on' : dialog && !{answered} && dialog.querySelector('video, canvas') && {YES} ? 'asks' : null");
            match self.until(Duration::from_secs(4), &look).await?.as_ref().and_then(Value::as_str) {
                Some("on") => return Ok(()),
                Some(_) => {
                    answered = true;
                    self.press_on(YES).await?;
                }
                None => {
                    if let Some(said) = self.dialog().await? {
                        return Err(Failed::No(format!("Discord says: “{said}”")));
                    }
                    if Instant::now() >= end {
                        return Err("Discord's page didn't turn it on. Does another program use it, and may apps (on Windows: Settings → Privacy & security → Camera)?".into());
                    }
                }
            }
        }
    }

    /// What somebody shows, in the call's own view: a camera is there by itself, a screen once it's
    /// clicked. Then it's looked at from outside ([`Hand::view`]), and the page may go elsewhere.
    async fn watch(&mut self, user: &str, camera: bool, view: u32) -> Result<Value, Failed> {
        self.hand.front(true);
        self.clear().await?;
        self.go(&self.path).await?;
        let tile = format!("tile({}, {camera})", json!(user));
        if self.until(SHARE, &format!("return !!{tile}")).await?.is_none() {
            return Err("Discord's page doesn't show it in the call".into());
        }
        // (one that's there already is clicked away)
        if !camera && self.until(Duration::from_millis(300), &format!("return !!plays({tile})")).await?.is_none() {
            self.click_on(&tile).await?;
        }
        match self.until(VIDEO, &format!("return plays({tile}) ? 'on' : dialog ? 'says' : null")).await?.as_ref().and_then(Value::as_str) {
            Some("on") => {}
            Some(_) => return Err(Failed::No(format!("Discord says: “{}”", self.dialog().await?.unwrap_or_default()))),
            None => return Err("no picture of it came to Discord's page".into()),
        }
        self.hand.view(view, Some(&video_of(&self.path, user, camera))).await?;
        Ok(Value::Null)
    }

    /// In the menu of their place in the call's own view, as the user would do it there. Discord keeps it,
    /// for the account's other devices too.
    async fn loud(&mut self, user: &str, percent: u32, muted: bool) -> Result<Value, Failed> {
        self.hand.front(true);
        self.clear().await?;
        self.go(&self.path).await?;
        let tile = format!("tile({}, true)", json!(user));
        if self.until(SHARE, &format!("return !!{tile}")).await?.is_none() {
            return Err("Discord's page doesn't show them in the call".into());
        }
        let (x, y) = self.middle_of(&tile).await?;
        self.hand.click_menu(x, y).await.map_err(|e| Failed::No(format!("Discord's page didn't take a click ({e})")))?;
        if self.until(Duration::from_secs(3), "return !!theirs").await?.is_none() {
            return Err("Discord's page doesn't have that in their menu".into());
        }
        if !muted {
            self.slide(percent).await?;
        }
        let is = format!("return !quiet ? 'gone' : quiet.ariaChecked === '{muted}' ? 'done' : null");
        if self.js(&is).await?.is_null() {
            self.click_on("quiet").await?;
            // (a menu that closes with it has done it)
            if self.until(Duration::from_secs(2), &is).await?.is_none() {
                return Err("Discord's page didn't take it".into());
            }
        }
        Ok(Value::Null)
    }

    /// The slider in that menu goes there, with the arrow keys: how far one of them takes it, it shows
    /// itself. (It may end before 200 %.)
    async fn slide(&self, percent: u32) -> Result<(), Failed> {
        let at = || async {
            let v = self.js("return loudness && [+loudness.ariaValueNow, +(loudness.ariaValueMax ?? 200)]").await?;
            v.get(0).and_then(Value::as_f64).zip(v.get(1).and_then(Value::as_f64)).ok_or(Failed::from("Discord's page doesn't show how loud they are"))
        };
        let (mut now, most) = at().await?;
        let to = f64::from(percent).min(if most > 0.0 { most } else { 200.0 });
        if (now - to).abs() < 1.0 {
            return Ok(());
        }
        if self.until(Duration::from_secs(1), "loudness?.focus(); return !!loudness && (document.activeElement === loudness || loudness.contains(document.activeElement))").await?.is_none() {
            return Err("Discord's slider doesn't take the keyboard".into());
        }
        let mut step = 0.0;
        for _ in 0..24 {
            let left = to - now;
            // (as near as it gets)
            if left.abs() < 1.0 || step > 0.0 && left.abs() <= step / 2.0 {
                return Ok(());
            }
            let times = if step > 0.0 { (left.abs() / step).round().clamp(1.0, 200.0) } else { 1.0 };
            for _ in 0..times as u32 {
                self.press(if left > 0.0 { "ArrowRight" } else { "ArrowLeft" }).await?;
            }
            sleep(Duration::from_millis(60)).await;
            let then = at().await?.0;
            if then == now {
                break;
            }
            (step, now) = ((then - now).abs() / times, then);
        }
        Err("Discord's slider didn't go there".into())
    }

    /// The menu of the screen's button has what's watched, but not the only one while it's what the call's
    /// view shows large: a click there makes it one among the others.
    async fn unwatch(&mut self, user: &str) -> Result<Value, Failed> {
        let who = json!(user);
        let tile = format!("tile({who}, false)");
        self.hand.front(true);
        self.clear().await?;
        for large in [true, false] {
            self.press_on("picture").await?;
            let menu = self.until(Duration::from_secs(3), &format!("return streams({who}) ? 'there' : document.getElementById('manage-streams') ? 'not' : dialog ? 'says' : null")).await?;
            if menu.as_ref().and_then(Value::as_str) == Some("there") {
                self.press_on(&format!("streams({who})")).await?;
                return match self.until(Duration::from_secs(3), &format!("return !streams({who})")).await? {
                    Some(_) => Ok(Value::Null),
                    None => Err("Discord's page didn't take it".into()),
                };
            }
            self.press("Escape").await?;
            if !large {
                break;
            }
            self.go(&self.path).await?;
            // (it isn't watched any longer: a click would begin it again)
            if self.until(Duration::from_secs(2), &format!("return !!plays({tile})")).await?.is_none() {
                return Ok(Value::Null);
            }
            self.click_on(&tile).await?;
            sleep(Duration::from_millis(300)).await;
        }
        Err("Discord's page didn't take it".into())
    }

    /// A click in the middle of something of the page's (`which`, in a script), if nothing is over it.
    async fn click_on(&self, which: &str) -> Result<(), Failed> {
        let (x, y) = self.middle_of(which).await?;
        self.hand.click(x, y).await.map_err(|e| Failed::No(format!("Discord's page didn't take a click ({e})")))
    }

    async fn middle_of(&self, which: &str) -> Result<(f64, f64), Failed> {
        let at = format!("const e = {which}; if (!e) return null; e.scrollIntoView({{ block: 'nearest' }}); const r = e.getBoundingClientRect(), x = r.x + r.width / 2, y = r.y + r.height / 2; return e.contains(document.elementFromPoint(x, y)) ? [x, y] : null");
        let at = self.until(Duration::from_secs(2), &at).await?;
        at.as_ref().and_then(|v| Some((v.get(0)?.as_f64()?, v.get(1)?.as_f64()?))).ok_or_else(|| "something is in front of it in Discord's page".into())
    }

    /// Enter on something of the page's (`which`, in a script).
    async fn press_on(&self, which: &str) -> Result<(), Failed> {
        let focus = format!("const e = {which}; if (!e) return null; e.focus(); return document.activeElement === e");
        if self.until(Duration::from_secs(1), &focus).await?.is_none() {
            return Err("a button of Discord's page doesn't take the keyboard".into());
        }
        sleep(Duration::from_millis(80)).await;
        self.press("Enter").await
    }

    /// Out of the call, if the page is in one. (One that was just being joined is there within `wait`.)
    async fn leave(&mut self, wait: Duration) -> Result<Value, Failed> {
        if self.until(wait, "return !!call").await?.is_none() {
            return Ok(Value::Null);
        }
        self.clear().await?;
        // the button is the last one beside the call's name; if that was another one, of what's
        // around it
        for n in 0..3 {
            let button = format!("if (!call) return 'left'; const all = []; for (let e = call.parentElement; e && e !== area; e = e.parentElement) {{ const b = [...e.querySelectorAll('button')].at(-1); if (b && !all.includes(b)) all.push(b) }} const b = all[{n}]; if (!b) return 'none'; b.focus(); return document.activeElement === b ? 'here' : null");
            match self.until(Duration::from_secs(1), &button).await?.as_ref().and_then(Value::as_str) {
                Some("here") => {}
                Some("left") => return Ok(Value::Null),
                _ => break,
            }
            sleep(Duration::from_millis(80)).await;
            self.press("Enter").await?;
            if self.until(Duration::from_secs(3), "return !call").await?.is_some() {
                return Ok(Value::Null);
            }
            self.press("Escape").await?;
        }
        Err("Discord's page didn't leave the call".into())
    }

    /// Something didn't work out: the page is left as if nothing had been begun. Why it didn't.
    async fn tidy(&mut self, what: &What, why: String) -> Failed {
        let r: Result<(), Failed> = async {
            for _ in 0..3 {
                // (a dialog, the emoji, a message being changed, a reply that was begun)
                if self.js("return !!dialog || !!document.querySelector('[id^=\"emoji-picker\"]') || replying || !!document.querySelector(`li[id^=\"chat-messages-\"] ${field}`)").await? != true {
                    break;
                }
                self.press("Escape").await?;
                sleep(Duration::from_millis(300)).await;
            }
            if matches!(what, What::Send { .. } | What::File { .. } | What::Typing) && self.js("return !!box && (filled(box) || files > 0)").await? == true {
                self.enter("box").await?;
                self.no_files().await?;
            }
            Ok(())
        }
        .await;
        if let Err(Failed::No(e)) = r {
            eprintln!("the page couldn't be tidied up: {e}");
        }
        Failed::No(why)
    }

    /// From an old message back to the chat's end.
    async fn back(&self) {
        let r: Result<(), Failed> = async {
            self.go(&self.path).await?;
            self.js("document.activeElement?.blur()").await?;
            self.press("Escape").await
        }
        .await;
        if let Err(Failed::No(e)) = r {
            eprintln!("the page couldn't go back to the chat's end: {e}");
        }
    }
}

/// A script that takes the page to an address of its own, as a click in its list does.
pub fn go(path: &str) -> String {
    let path = json!(path);
    format!("if (location.pathname !== {path}) {{ history.pushState({{}}, '', {path}); dispatchEvent(new PopStateEvent('popstate', {{ state: {{}} }})) }}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_typed() {
        assert_eq!(typed("hi / there"), "hi / there");
        assert_eq!([typed("/shrug"), typed("s/a/b"), typed("+:tada:")], [" /shrug", " s/a/b", " +:tada:"]);
        assert!(in_a_block("```rust\nlet a"));
        assert!(!in_a_block("```rust\nlet a\n``` and `b`"));
        assert!(offers("hello @an") && offers("see <#12>") && offers(":sm") && offers("/x"));
        assert!(!offers("a: b") && !offers("") && !offers("me@home now"));
        assert!(!offers("see https://example.org/a") && offers("https://example.org/@me"));
    }

    #[test]
    fn an_emojis_names() {
        assert_eq!(names_of("blob:77"), ["blob"]);
        assert_eq!(names_of("🎉"), ["tada", "partypopper"]);
        assert!(names_of("👍").contains(&"thumbsup".to_string()), "{:?}", names_of("👍"));
        assert!(names_of("?").is_empty());
    }

    #[test]
    fn what_discord_says_no_with() {
        assert_eq!(refused(403, &json!({"message": "Missing Permissions", "code": 50013})), Failed::No("Missing Permissions".into()));
        assert_eq!(refused(500, &Value::Null), Failed::No("HTTP 500".into()));
        assert_eq!(refused(429, &json!({"message": "You are being rate limited.", "retry_after": 3.2})), Failed::No("Discord asks to slow down; try again in 4 s".into()));
        // these are for the user, whatever the status
        for body in [json!({"captcha_key": ["captcha-required"], "captcha_sitekey": "x"}), json!({"code": 20013, "message": "…"}), json!({"code": 40002}), json!({"code": 70007})] {
            assert!(matches!(refused(400, &body), Failed::Stop(_)), "{body}");
        }
    }

    #[test]
    fn whose_answer_it_is() {
        assert_eq!(api_path("https://discord.com/api/v9/channels/12/messages?limit=50"), Some("/channels/12/messages?limit=50"));
        assert_eq!(api_path("https://discord.com.example/api/v9/users/@me"), None);
        assert_eq!(api_path("https://discord.com/app"), None);
    }
}
