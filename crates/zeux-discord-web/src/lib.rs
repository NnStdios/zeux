//! Zeux: Discord through its own web client (docs/PLAN.md §9.2), a platform plugin. The page is in
//! the hidden browser that plugins share ([`zeux_plugin::web`]): it signs in, connects and asks for
//! messages exactly as it does in any browser, and Zeux shows what it receives. What the user
//! writes in Zeux is written in that page, with its own message box and shortcuts ([`write`]).
//!
//! - Signing in happens in a window of discord.com itself. Zeux doesn't see what's typed there,
//!   nor the token: what the page sends is never read (the browser doesn't tell it).
//! - Zeux makes no requests of its own to Discord's API. Opening a chat in Zeux takes the page to
//!   that chat, as a click in its list would, and the page loads it.
//! - Nothing is written unless the user did it just now, and turned it on (Settings → Accounts →
//!   Write to Discord). The same goes for joining a call, which is then in the page ([`call`]).
//! - What others in a call show, and the user's own camera, are the hidden page's too, and Zeux draws
//!   their pictures ([`watch`]).
//! - What Zeux leaves to the user, they do on the site itself, in a window of their own, which only
//!   they open ([`Account::own_page`]). Zeux does nothing in it.
//! - While a chat is in front of you in Zeux, the page is a page in front of you: Discord's client
//!   marks the chat read by itself. Otherwise it's a tab in the background.
//! - Pictures come from Discord's CDN through the browser too, without the account
//!   ([`zeux_plugin::web::Files`]), and from nowhere else ([`zeux_discord::cdn::allowed`]).

mod call;
mod members;
mod older;
mod talk;
mod watch;
mod write;

use std::collections::{HashMap, HashSet, VecDeque};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::{Semaphore, mpsc};
use tokio::time::{Instant, sleep_until};
use zeux_discord::cdn;
use zeux_discord::{kept, marked};
use zeux_discord::gateway::{Inflater, required_action};
use zeux_discord::model::{self, State};
use zeux_discord::store::{self, SavedUser};
use zeux_discord::write as may;
use zeux_plugin::web::{Files, Open, Page, Profile, Seen, host_of};
use zeux_plugin::{AccountCommand, AccountInfo, AfterSave, BoxFuture, Capabilities, Commands, Connector, Ctx, DmInfo, Event, LoginStep, ServerInfo, Start, Status, Uploads, VoiceStatus};

use call::Call;
use write::{Answered, Failed, Job, Way, What};

pub const PROTOCOL: &str = "discord-web";
const HOST: &str = "discord.com";
const HOME: &str = "https://discord.com/channels/@me";
const SIGN_IN: &str = "https://discord.com/login";
const SIGN_IN_TITLE: &str = "Sign in to Discord for Zeux";
/// How long the page may take to have a chat's messages, before Zeux says that there are none.
const COMES: Duration = Duration::from_secs(8);
/// A link card's picture, at most this wide or tall.
const CARD_SIDE: u32 = 560;
/// A GIF in the chat: its longer side at most, and how much its frames may take in memory.
const GIF_SIDE: u32 = 360;
const GIF_BUDGET: usize = 12 << 20;
/// And one of those that were found: how many, how large, and how much memory.
const GIFS: usize = 24;
const TILE_SIDE: u32 = 180;
const TILE_BUDGET: usize = 3 << 20;
/// How long after a chat changed its last messages are saved, with whatever changed since.
const SAVES: Duration = Duration::from_secs(20);
/// A member list on screen follows what changes in it this often: a large server's changes many times
/// a second.
const LIST: Duration = Duration::from_millis(500);
/// How long a server's member list may take to come, once the page is there.
const LISTED: Duration = Duration::from_secs(5);
/// Others are told that we type at most this often, as the client does it.
const TYPING_EVERY: Duration = Duration::from_millis(9_500);
/// Chats that are marked read by visiting each; more of them are a server's, or for the app.
const VISITS: usize = 10;
/// Where the user finds Discord's own window.
const ITS_PAGE: &str = "Discord's own page (Settings → Accounts → the account's ⋯)";
const SIGNED_OUT: &str = "signed out by Discord. Sign in again on Discord's own page (Settings → Accounts → the account's ⋯ → Open discord.com), or remove the account here.";

pub struct DiscordWeb;

impl Connector for DiscordWeb {
    fn protocol(&self) -> &'static str {
        PROTOCOL
    }
    fn capabilities(&self) -> Capabilities {
        // (what Zeux goes by is in plugin.toml)
        Capabilities {
            name: "Discord".into(),
            reactions: true,
            replies: true,
            edits: true,
            redactions: true,
            resend: true,
            pins: true,
            pinning: true,
            threads: true,
            uploads: Uploads::Any,
            markdown: true,
            spoilers: true,
            mentions_only: true,
            server_mutes: true,
            long_lists: true,
            voice: true,
            own_sound: true,
            person_volumes: true,
            dm_calls: true,
            shares_screen: true,
            picks_screen: true,
            shares_sound: true,
            share_quality: true,
            gifs: true,
            watches: true,
            camera: true,
            own_page: true,
            reads_first: true,
            few_pages: true,
            ..Default::default()
        }
    }
    fn run(&self, ctx: Ctx, start: Start, rx: Commands) -> BoxFuture {
        Box::pin(run(ctx, start, rx))
    }
}

/// Where a chat is on Discord's site. None: nowhere the page should go. A voice channel is one of
/// those: whatever the site does there, nobody asked to be in a call.
fn path_of(st: &State, room: &str) -> Option<String> {
    address(st, room).filter(|_| st.chan(room).is_none_or(|(_, c)| !c.is_voice()))
}

/// The same of any channel.
fn address(st: &State, room: &str) -> Option<String> {
    let path = match (st.chan(room), st.dm(room)) {
        (Some((g, _)), _) => format!("/channels/{}/{room}", g.id),
        (None, Some(_)) => format!("/channels/@me/{room}"),
        _ => return None,
    };
    // (ids are digits; anything else doesn't go into a script)
    path.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'/' || b == b'@').then_some(path)
}

/// How a page ended.
#[derive(Debug, PartialEq)]
enum Ended {
    /// By itself, or it couldn't be loaded.
    Page(String),
    /// There was no browser to open it in.
    NoBrowser(String),
    /// Zeux closed it for another one.
    Anew,
}

/// How long after the page ended it's opened again: each time later if it keeps ending.
fn opened_again_in(ended: &Ended, times: u32) -> Duration {
    // (nothing gets out of this computer: Discord doesn't see these tries, and the news should
    // come again as soon as there's a network)
    const NO_NETWORK: [&str; 6] = ["ERR_INTERNET_DISCONNECTED", "ERR_NAME_NOT_RESOLVED", "ERR_NETWORK_CHANGED", "ERR_NETWORK_IO_SUSPENDED", "ERR_ADDRESS_UNREACHABLE", "ERR_PROXY_CONNECTION_FAILED"];
    let ended = match ended {
        Ended::Anew => return Duration::ZERO,
        // (nor of these)
        Ended::NoBrowser(_) => return Duration::from_secs(30),
        Ended::Page(e) if NO_NETWORK.contains(&e.as_str()) => return Duration::from_secs(30),
        Ended::Page(e) => e,
    };
    // (Discord is down: not one more who keeps knocking)
    let least = if ended.starts_with("HTTP ") { 300 } else { 0 };
    Duration::from_secs((15u64 << times.min(6)).clamp(least, 900))
}

/// `window`: what its window is called, if the user is to see it. (All of Discord is in it but at the
/// sign-in.)
fn open(ctx: &Ctx, url: &str, window: Option<&str>) -> (Page, mpsc::UnboundedReceiver<Seen>) {
    Page::open(Open { profile: Profile::of(ctx).name, url: url.into(), shown: window.is_some(), own: window.is_some() && url != SIGN_IN, hosts: vec![HOST.into()], title: window.unwrap_or_default().into() })
}

async fn run(ctx: Ctx, start: Start, mut rx: Commands) {
    let user = store::load_user(&ctx.dir);
    let me = match start {
        Start::Login(_) => {
            match sign_in(&ctx, &mut rx).await {
                Ok(Some(me)) => me,
                Ok(None) => return forget(&ctx).await,
                Err(e) => return fail(&ctx, e).await,
            }
        }
        // (Zeux closed before the sign-in was done: nobody is signed in here)
        Start::Restore if !ctx.dir.join("account.json").exists() => return forget(&ctx).await,
        Start::Restore => {
            ctx.send(Event::Account(info(&ctx, user.as_ref(), Status::Connecting)));
            user.unwrap_or_default()
        }
    };
    if Account::new(ctx.clone(), me).work(&mut rx).await {
        forget(&ctx).await;
    }
}

async fn fail(ctx: &Ctx, error: String) {
    ctx.send(Event::LoginFailed { protocol: PROTOCOL, error });
    forget(ctx).await;
}

/// The account and its browser profile go from this computer.
async fn forget(ctx: &Ctx) {
    if let Err(e) = Profile::of(ctx).forget().await {
        eprintln!("{}: the browser profile couldn't be deleted: {e}", ctx.id);
        ctx.notice(format!("The sign-in to Discord couldn't be deleted from {}: delete that folder yourself once Zeux is closed.", Profile::of(ctx).dir.display()));
    }
    ctx.forget_soon().await;
}

/// What the user reads when there's no browser. (What it needs isn't a part of Zeux.)
fn no_browser(why: &str) -> String {
    format!("Discord needs the browser plugin, and it isn't there: {why}.")
}

fn info(ctx: &Ctx, user: Option<&SavedUser>, status: Status) -> AccountInfo {
    AccountInfo {
        id: ctx.id.clone(),
        protocol: PROTOCOL,
        handle: user.map(|u| u.handle()).unwrap_or_default(),
        display_name: user.map(|u| u.display_name()).filter(|n| !n.is_empty()).unwrap_or_else(|| "Discord".into()),
        avatar: user.filter(|u| !u.id.is_empty()).map(|u| model::avatar_url(&u.id, u.avatar.as_deref(), u.discriminator.as_deref())).unwrap_or_default(),
        server: "discord.com".into(),
        status,
        note: "through Discord's web client".into(),
        off: false,
    }
}

fn saved(u: &model::User) -> SavedUser {
    SavedUser { id: u.id.clone(), username: u.username.clone(), global_name: u.global_name.clone(), avatar: u.avatar.clone(), discriminator: u.discriminator.clone() }
}

/// The user signs in on Discord's page, in a window. None: they cancelled it in Zeux.
async fn sign_in(ctx: &Ctx, rx: &mut Commands) -> Result<Option<SavedUser>, String> {
    let step = |text: &str| ctx.send(Event::LoginProgress { account: ctx.id.clone(), protocol: PROTOCOL, step: LoginStep::Waiting(text.into()) });
    step("Starting the browser…");
    let (page, mut seen) = open(ctx, SIGN_IN, Some(SIGN_IN_TITLE));
    let mut opened = false;
    let mut gateway = Gateway::default();
    let me = loop {
        tokio::select! {
            s = seen.recv() => match s {
                None | Some(Seen::Closed) => return Err("Discord's window was closed before you signed in.".into()),
                Some(Seen::NoBrowser(why)) => return Err(no_browser(&why)),
                Some(Seen::Failed { error, .. }) if error != "ERR_ABORTED" => return Err(format!("Discord's page couldn't be opened ({error}).")),
                Some(Seen::Crashed(e)) => return Err(format!("Discord's page crashed ({e}).")),
                Some(s) => {
                    if !std::mem::replace(&mut opened, true) {
                        step("Sign in in the Discord window that just opened. It's Discord's own page: Zeux doesn't see your password.");
                    }
                    match gateway.hear(s) {
                        Some(Heard::Event(t, d)) if t == "READY" => {
                            if let Some(action) = required_action("READY", &d) {
                                return Err(format!("Discord wants something done on this account first ({action}). Do it in the official Discord app, then add it here again."));
                            }
                            break saved(&State::from_ready(&d).me);
                        }
                        // (they are signed in, and the window would wait for nothing)
                        Some(Heard::Unreadable(e)) => return Err(e),
                        _ => {}
                    }
                }
            },
            cmd = rx.recv() => match cmd {
                None | Some(AccountCommand::Logout) => return Ok(None),
                _ => {}
            }
        }
    };
    if !Profile::of(ctx).is_kept() {
        return Err("the browser couldn't save the sign-in on this computer".into());
    }
    std::fs::create_dir_all(&ctx.dir).and_then(|_| store::save_user(&ctx.dir, &me)).map_err(|e| format!("couldn't save the account ({e})"))?;
    // the page has a moment to write its sign-in down, then its window goes
    tokio::time::sleep(Duration::from_secs(2)).await;
    drop(page);
    while !matches!(seen.recv().await, None | Some(Seen::Closed)) {}
    ctx.send(Event::Account(info(ctx, Some(&me), Status::Connecting)));
    ctx.send(Event::LoggedIn { account: ctx.id.clone() });
    Ok(Some(me))
}

// ---- what the page receives ----

/// How a gateway connection's messages are packed.
enum Unpack {
    Plain,
    Zlib(Inflater),
    Zstd { z: zstd::stream::raw::Decoder<'static> },
}

impl Unpack {
    /// From the connection's address: `…/?encoding=json&v=9&compress=zstd-stream`.
    fn of(url: &str) -> Result<Unpack, String> {
        let query = url.split_once('?').map(|(_, q)| q).unwrap_or("");
        let get = |k: &str| query.split('&').find_map(|p| p.split_once('=').filter(|(n, _)| *n == k).map(|(_, v)| v));
        if let Some(e) = get("encoding").filter(|e| *e != "json") {
            return Err(format!("Discord's page talks in {e}, which Zeux can't read yet"));
        }
        match get("compress") {
            None => Ok(Unpack::Plain),
            Some("zlib-stream") => Ok(Unpack::Zlib(Inflater::default())),
            Some("zstd-stream") => Ok(Unpack::Zstd { z: zstd::stream::raw::Decoder::new().map_err(|e| e.to_string())? }),
            Some(c) => Err(format!("Discord's page packs its messages with {c}, which Zeux can't read yet")),
        }
    }

    fn push(&mut self, data: Vec<u8>) -> Result<Option<Value>, String> {
        let text = match self {
            Unpack::Plain => data,
            // (text among packed messages comes as it is)
            _ if data.first() == Some(&b'{') => data,
            Unpack::Zlib(z) => match z.push(&data)? {
                Some(t) => t.into_bytes(),
                None => return Ok(None),
            },
            Unpack::Zstd { z } => unzstd(z, &data)?,
        };
        serde_json::from_slice(&text).map(Some).map_err(|e| format!("not JSON: {e}"))
    }
}

/// One message of a zstd stream that goes on: all it gives so far.
fn unzstd(z: &mut zstd::stream::raw::Decoder<'static>, data: &[u8]) -> Result<Vec<u8>, String> {
    use zstd::stream::raw::{InBuffer, Operation, OutBuffer};
    let mut out = Vec::with_capacity(data.len() * 6 + 1024);
    let mut chunk = vec![0u8; 64 * 1024];
    let mut input = InBuffer::around(data);
    loop {
        let mut o = OutBuffer::around(chunk.as_mut_slice());
        z.run(&mut input, &mut o).map_err(|e| format!("zstd: {e}"))?;
        let n = o.pos();
        out.extend_from_slice(&chunk[..n]);
        if out.len() > 256 << 20 {
            return Err("a message too large".into());
        }
        // a chunk that isn't full: nothing is held back
        if input.pos() >= data.len() && n < chunk.len() {
            return Ok(out);
        }
    }
}

/// The page's connection to Discord's gateway, listened to.
#[derive(Default)]
struct Gateway {
    /// Its id, and how to read it.
    now: Option<(String, Unpack)>,
}

#[derive(Debug)]
enum Heard {
    /// A connection began.
    Connecting,
    /// An event: its name and data.
    Event(String, Value),
    /// The connection is gone; the page makes another by itself.
    Lost,
    /// It can't be listened to.
    Unreadable(String),
}

impl Gateway {
    fn hear(&mut self, s: Seen) -> Option<Heard> {
        match s {
            Seen::Socket { id, url } if is_gateway(&url) => match Unpack::of(&url) {
                Ok(u) => {
                    self.now = Some((id, u));
                    Some(Heard::Connecting)
                }
                Err(e) => Some(Heard::Unreadable(e)),
            },
            Seen::Frame { id, data } => {
                let (now, unpack) = self.now.as_mut()?;
                if *now != id {
                    return None;
                }
                let mut v = match unpack.push(data) {
                    Ok(v) => v?,
                    Err(e) => {
                        // the rest of this connection can't be read either
                        self.now = None;
                        return Some(Heard::Unreadable(format!("Discord's page was sent something Zeux can't read ({e})")));
                    }
                };
                if v.get("op").and_then(Value::as_u64) != Some(0) {
                    return None;
                }
                let t = v.get("t").and_then(Value::as_str).unwrap_or("").to_string();
                Some(Heard::Event(t, v.get_mut("d").map(Value::take).unwrap_or(Value::Null)))
            }
            Seen::SocketClosed { id } if self.now.as_ref().is_some_and(|(n, _)| *n == id) => {
                self.now = None;
                Some(Heard::Lost)
            }
            _ => None,
        }
    }
}

/// Discord's main gateway (also the one it names for this account), not the QR sign-in's.
fn is_gateway(url: &str) -> bool {
    url.starts_with("wss://") && host_of(url).is_some_and(|h| h.strip_suffix(".discord.gg").is_some_and(|sub| sub.starts_with("gateway")))
}

/// A page of messages that was asked for.
#[derive(Debug, PartialEq)]
struct Asked {
    channel: String,
    which: Which,
    /// At most so many: it depends on the size of the page's window.
    limit: usize,
}

#[derive(Debug, PartialEq)]
enum Which {
    Latest,
    /// Those before this one.
    Older(u64),
    /// The ones about a message: a thread opened for the first time is shown from its start, one with
    /// news from what was read last.
    Around(u64),
}

/// Of an answer around a message, newest first: whether it begins where the chat does, and whether it
/// goes up to its end (`last`: the chat's last message). Discord gives half of them from before it.
fn reach_of(ids: &[u64], around: u64, limit: usize, last: u64) -> (bool, bool) {
    let before = ids.iter().filter(|i| **i < around).count();
    let after = ids.iter().filter(|i| **i > around).count();
    (before + 1 < limit.div_ceil(2), after + 1 < limit / 2 || ids.first().is_some_and(|newest| *newest >= last && last != 0))
}

fn messages_of(url: &str) -> Option<Asked> {
    let rest = url.strip_prefix("https://discord.com/api/")?;
    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
    let mut parts = path.split('/').skip(1);
    let (Some("channels"), Some(channel), Some("messages"), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else { return None };
    let get = |k: &str| query.split('&').filter_map(|p| p.split_once('=')).find(|p| p.0 == k).map(|p| p.1);
    // (without a number, it's the page sending one; after a message: not a piece that fits)
    let limit = get("limit")?.parse().ok()?;
    let which = match (get("before"), get("around"), get("after")) {
        (None, None, None) => Which::Latest,
        (Some(m), None, None) => Which::Older(m.parse().ok()?),
        (None, Some(m), None) => Which::Around(m.parse().ok()?),
        _ => return None,
    };
    Some(Asked { channel: channel.to_string(), which, limit })
}

/// The page told Discord that a chat is read: the chat, and up to which message.
fn acked(path: &str) -> Option<(&str, &str)> {
    let mut parts = path.split('/').skip(1);
    let (Some("channels"), Some(channel), Some("messages"), Some(message), Some("ack"), None) = (parts.next(), parts.next(), parts.next(), parts.next(), parts.next(), parts.next()) else { return None };
    Some((channel, message))
}

/// A forum's posts that were asked for: the forum.
fn posts_of(url: &str) -> Option<String> {
    let path = url.strip_prefix("https://discord.com/api/")?.split('?').next()?;
    let mut parts = path.split('/').skip(1);
    let (Some("channels"), Some(forum), Some(what), more, None) = (parts.next(), parts.next(), parts.next(), parts.next(), parts.next()) else { return None };
    matches!((what, more), ("threads", Some("search")) | ("post-data", None)).then(|| forum.to_string())
}

// ---- an account at work ----

struct Account {
    ctx: Ctx,
    me: SavedUser,
    /// Pictures, through the page that is open.
    files: Option<Files>,
    st: Option<State>,
    /// The channel on screen.
    open: Option<String>,
    /// The thread on screen: its channel and Zeux's key for it.
    thread_key: Option<(String, String)>,
    /// The chat is in front of the user.
    front: bool,
    flush_at: Option<Instant>,
    /// The servers and direct chats as Zeux was told them last.
    told: Option<(Vec<ServerInfo>, Vec<DmInfo>)>,
    /// Its member list changed; what Zeux has of it.
    members: members::Beside,
    typing: HashMap<String, Instant>,
    /// Links Zeux asked a card for before Discord sent one.
    asked: HashSet<String>,
    /// The user knows that a mute in Zeux is only for Zeux.
    told_mute: bool,
    fetches: Arc<Semaphore>,
    /// It's offline until the user does something about it (signed out, or it can't be read).
    stopped: bool,
    /// It stopped because nobody is signed in on Discord's page.
    signed_out: bool,
    /// The page is there, signed in and connected.
    ready: bool,
    /// What the user did that's still to be done in the page, in order.
    jobs: VecDeque<Job>,
    /// What's being done there just now, and where Discord's answers go meanwhile.
    doing: Option<(Job, mpsc::UnboundedSender<Answered>)>,
    /// What that and what's waiting know of each other.
    way: Arc<Way>,
    /// What's done for a call while a file is on its way up.
    aside: Option<(Job, Arc<Way>)>,
    /// How often GIFs were looked for: the pictures of the last ones only are still wanted.
    gifs: Arc<std::sync::atomic::AtomicU32>,
    /// What couldn't be sent, by the id of its copy in the chat.
    unsent: HashMap<String, Job>,
    /// Older messages of the open chat are wanted, once the page is free.
    older: bool,
    /// They were asked for in the page, and haven't come.
    sought: Option<older::Sought>,
    /// The chat on screen has no messages yet: since when the user waits, and since when the page is
    /// there.
    waits: Option<(Instant, Option<Instant>)>,
    /// The page shows the start of a chat, and is to go to its end: the chat and its last message.
    to_end: Option<(String, u64)>,
    /// The chat others were told we type in, and when.
    typed: Option<(String, Instant)>,
    /// The pinned messages of chats, once asked for. false: the page has started anew since.
    pins: HashMap<String, (Vec<Value>, bool)>,
    /// Discord wants something of the user first: nothing more is written until they were on its own
    /// page, or Zeux starts again.
    no_more: Option<String>,
    /// The chats marked as read here that Discord may not know of.
    marked: marked::All,
    /// The page's session with Discord.
    session: String,
    /// The call the user is in, or on the way into.
    call: Option<Call>,
    /// Who talks there, as the page shows it.
    rings_seen: Option<talk::Rings>,
    /// What somebody there shows, on screen in Zeux; our own camera, while it's on; and when the page
    /// goes back to the call for either.
    shown: Option<watch::Shown>,
    mirror: Option<watch::Frames>,
    back_at: Option<Instant>,
    /// The microphone is off in Zeux, and the sound.
    hushed: (bool, bool),
    /// The page has the microphone.
    microphone: bool,
    /// The chat of a call that rings here.
    ringing: Option<String>,
    rings: Arc<AtomicBool>,
    /// The page has to be closed, and another opened.
    anew: bool,
    /// The chats of last time, until the page is there.
    chats: kept::Chats,
    save_at: Option<Instant>,
    /// Pictures whose addresses ran out while Zeux wasn't connected: the room and what was asked. The
    /// page's messages have new ones.
    late: Vec<(String, Picture)>,
    /// Discord's site in a window, while the user has it open. What they do there is theirs.
    window: Option<(Page, mpsc::UnboundedReceiver<Seen>)>,
}

/// A message's picture that Zeux wants.
struct Picture {
    event: String,
    full: bool,
    side: u32,
}

/// How [`Account::idle`] ended.
enum Idle {
    Removed,
    Closing,
    /// The user was on Discord's own page: what was wrong may be right now.
    Again,
}

type Doing = Pin<Box<dyn Future<Output = Result<Value, Failed>> + Send>>;

/// The next thing of the user's own window; nothing ever, while there's none.
async fn said_in(window: &mut Option<(Page, mpsc::UnboundedReceiver<Seen>)>) -> Option<Seen> {
    match window {
        Some((_, seen)) => seen.recv().await,
        None => std::future::pending().await,
    }
}

/// Shows Zeux's own copy of what's being sent.
fn copy(st: &mut State, job: &Job) {
    let (nonce, text, file, reply) = match &job.what {
        What::Send { nonce, reply, .. } => (nonce, job.shown.as_str(), "", reply),
        What::File { nonce, reply, .. } => (nonce, "", job.shown.as_str(), reply),
        _ => return,
    };
    st.pending(&job.room, nonce, text, file, reply.as_deref());
}

fn far() -> Instant {
    Instant::now() + Duration::from_secs(365 * 24 * 3600)
}

/// The first of these that is a moving picture; if none is, the first that is a picture at all.
async fn moving(from: Vec<impl Future<Output = Result<Vec<u8>, String>>>, side: u32, budget: usize) -> Option<zeux_plugin::media::Animation> {
    let mut still = None;
    for get in from {
        let Ok(bytes) = get.await else { continue };
        let is = tokio::task::spawn_blocking(move || {
            let moves = zeux_plugin::media::decode_animation_within(&bytes, side, budget).filter(|a| a.frames.len() > 1);
            moves.or_else(|| Some(zeux_plugin::media::Animation { frames: vec![zeux_plugin::media::decode(&bytes, side).ok()?], delays: vec![0] }))
        });
        match is.await.unwrap_or(None) {
            Some(a) if a.frames.len() > 1 => return Some(a),
            a => still = still.or(a),
        }
    }
    still
}

impl Account {
    fn new(ctx: Ctx, me: SavedUser) -> Account {
        let (chats, marked) = (kept::load(&ctx.dir), marked::load(&ctx.dir));
        Account {
            ctx,
            me,
            files: None,
            st: None,
            open: None,
            thread_key: None,
            front: false,
            flush_at: None,
            told: None,
            members: Default::default(),
            typing: HashMap::new(),
            asked: HashSet::new(),
            told_mute: false,
            fetches: Arc::new(Semaphore::new(4)),
            stopped: false,
            signed_out: false,
            ready: false,
            jobs: VecDeque::new(),
            doing: None,
            way: Arc::default(),
            aside: None,
            gifs: Arc::default(),
            unsent: HashMap::new(),
            older: false,
            sought: None,
            waits: None,
            to_end: None,
            typed: None,
            pins: HashMap::new(),
            no_more: None,
            marked,
            session: String::new(),
            call: None,
            rings_seen: None,
            shown: None,
            mirror: None,
            back_at: None,
            hushed: (false, false),
            microphone: false,
            ringing: None,
            rings: Arc::default(),
            anew: false,
            chats,
            save_at: None,
            late: Vec::new(),
            window: None,
        }
    }

    /// Until the account is removed (true) or Zeux closes.
    async fn work(mut self, rx: &mut Commands) -> bool {
        let removed = self.pages(rx).await;
        if !removed && self.save_at.is_some() {
            let _ = self.keep().await;
        }
        if let Some((window, mut seen)) = self.window.take() {
            drop(window);
            if removed {
                Self::closed(&mut seen).await;
            }
        }
        removed
    }

    async fn pages(&mut self, rx: &mut Commands) -> bool {
        self.status(Status::Connecting);
        let mut crashes = 0;
        'pages: loop {
            let (page, mut seen) = open(&self.ctx, HOME, None);
            self.anew = false;
            self.members.page_is_new();
            self.files = Some(page.files());
            let started = Instant::now();
            let mut gateway = Gateway::default();
            let mut begun = false;
            let (mut doing, mut aside): (Option<Doing>, Option<Doing>) = (None, None);
            let ended = loop {
                if std::mem::take(&mut self.anew) {
                    break Ended::Anew;
                }
                if doing.is_none() {
                    doing = self.begin(&page);
                } else if aside.is_none() {
                    aside = self.begin_aside(&page);
                }
                let (way, call_at) = (self.way.clone(), self.call_at());
                let back_at = self.back_at();
                let flush_at = self.flush_at.unwrap_or_else(far);
                let save_at = self.save_at.unwrap_or_else(far);
                let (members_at, listed_at) = self.members.at();
                let older_at = self.older_at();
                let comes_at = self.waits.and_then(|w| w.1).map_or_else(far, |at| at + COMES);
                let typing_at = self.typing.values().min().copied().unwrap_or_else(far);
                tokio::select! {
                    s = seen.recv() => match s {
                        None | Some(Seen::Closed) => break Ended::Page("the page closed".into()),
                        Some(Seen::NoBrowser(e)) if begun => break Ended::Page(e),
                        Some(Seen::NoBrowser(e)) => break Ended::NoBrowser(e),
                        Some(Seen::Crashed(e)) => break Ended::Page(e),
                        // (aborted: the page itself went on to another address)
                        Some(Seen::Failed { error, .. }) if error != "ERR_ABORTED" => break Ended::Page(error),
                        // (Discord itself is down; a refusal, below 500, is final: `saw`)
                        Some(Seen::Answer { url, status, .. }) if status >= 500 && url.starts_with(HOME) => break Ended::Page(format!("HTTP {status}")),
                        Some(s) => {
                            begun = true;
                            self.saw(&page, &mut gateway, s).await;
                            if self.stopped {
                                self.drop_jobs();
                                // no page that waits for nothing, and asks for new QR codes meanwhile
                                drop(page);
                                self.ready = false;
                                self.files = None;
                                match self.idle(rx).await {
                                    Idle::Removed => return true,
                                    Idle::Closing => return false,
                                    Idle::Again => {}
                                }
                                Self::closed(&mut seen).await;
                                (self.stopped, self.signed_out) = (false, false);
                                crashes = 0;
                                self.status(Status::Connecting);
                                continue 'pages;
                            }
                        }
                    },
                    cmd = rx.recv() => match cmd {
                        None => return false,
                        Some(AccountCommand::Logout) => {
                            self.ctx.notice("Removed from Zeux. To end this sign-in on Discord's side too: Discord → Settings → Devices.");
                            drop(page);
                            Self::closed(&mut seen).await;
                            return true;
                        }
                        Some(c) => self.command(Some(&page), c).await,
                    },
                    r = async { doing.as_mut().unwrap().await }, if doing.is_some() => {
                        doing = None;
                        self.finished(&page, r).await;
                    }
                    r = async { aside.as_mut().unwrap().await }, if aside.is_some() => {
                        aside = None;
                        self.way.lent.store(false, Relaxed);
                        if let Some((job, _)) = self.aside.take() {
                            self.called(&page, job, r);
                        }
                        self.settle(&page).await;
                    }
                    s = said_in(&mut self.window) => {
                        self.window_said(s);
                    }
                    r = talk::seen_in(&mut self.rings_seen) => self.talk(r),
                    _ = way.freed.notified() => self.settle(&page).await,
                    _ = sleep_until(call_at) => self.look(&page),
                    _ = sleep_until(back_at) => self.go_back(&page),
                    _ = sleep_until(flush_at) => self.flush(),
                    _ = sleep_until(members_at) => self.say_members(),
                    _ = sleep_until(listed_at) => self.no_list(&page),
                    _ = sleep_until(older_at) => self.older_missed(&page).await,
                    _ = sleep_until(save_at) => drop(self.keep()),
                    _ = sleep_until(comes_at) => self.nothing_came(&page).await,
                    _ = sleep_until(typing_at) => {
                        let now = Instant::now();
                        self.typing.retain(|_, t| *t > now);
                        self.send_typing();
                    }
                }
            };
            self.ready = false;
            self.drop_jobs();
            // (what it can't get is said at once, so that it's asked for again)
            self.files = None;
            self.microphone = false;
            // the page is opened again
            crashes = if started.elapsed() > Duration::from_secs(300) { 1 } else { crashes + 1 };
            eprintln!("{}: the page ended: {ended:?}", self.ctx.id);
            self.status(match &ended {
                Ended::Page(e) => Status::Offline(format!("Discord's page isn't there ({e}). Opening it again…")),
                Ended::NoBrowser(e) => Status::Offline(no_browser(e)),
                Ended::Anew => Status::Connecting,
            });
            if ended == Ended::Anew {
                drop(page);
                Self::closed(&mut seen).await;
            }
            let until = Instant::now() + opened_again_in(&ended, crashes);
            loop {
                tokio::select! {
                    _ = sleep_until(until) => break,
                    s = said_in(&mut self.window) => {
                        self.window_said(s);
                    }
                    cmd = rx.recv() => match cmd {
                        None => return false,
                        Some(AccountCommand::Logout) => return true,
                        Some(c) => self.command(None, c).await,
                    }
                }
            }
        }
    }

    /// Until a page that was let go is gone.
    async fn closed(seen: &mut mpsc::UnboundedReceiver<Seen>) {
        let _ = tokio::time::timeout(Duration::from_secs(5), async { while !matches!(seen.recv().await, None | Some(Seen::Closed)) {} }).await;
    }

    /// The user is needed: to remove the account, or to see to it on Discord's own page.
    async fn idle(&mut self, rx: &mut Commands) -> Idle {
        let mut gateway = Gateway::default();
        loop {
            tokio::select! {
                s = said_in(&mut self.window) => match s {
                    // they signed in again: as at the first time, the page has a moment to write
                    // that down, and its window goes
                    Some(s @ (Seen::Socket { .. } | Seen::Frame { .. } | Seen::SocketClosed { .. })) if self.signed_out => {
                        if matches!(gateway.hear(s), Some(Heard::Event(t, _)) if t == "READY") {
                            tokio::time::sleep(Duration::from_secs(2)).await;
                            if let Some((window, mut seen)) = self.window.take() {
                                drop(window);
                                Self::closed(&mut seen).await;
                            }
                            return Idle::Again;
                        }
                    }
                    s => if self.window_said(s) {
                        return Idle::Again;
                    }
                },
                cmd = rx.recv() => match cmd {
                    None => return Idle::Closing,
                    Some(AccountCommand::Logout) => return Idle::Removed,
                    Some(AccountCommand::OwnPage { room }) => self.own_page(&room),
                    Some(AccountCommand::Join { .. }) => {
                        self.ctx.send(Event::Voice { account: self.ctx.id.clone(), status: VoiceStatus { error: "this Discord account isn't connected".into(), ..Default::default() } });
                    }
                    Some(_) => {}
                }
            }
        }
    }

    /// Discord's site in a window, signed in as this account, at a chat if there's one: for what
    /// Zeux leaves to the user themself.
    fn own_page(&mut self, room: &str) {
        // (a voice channel too: they see it, and go in themselves)
        let path = self.st.as_ref().and_then(|st| address(st, &Self::channel_of(room)));
        if let Some((window, _)) = &self.window {
            let hand = window.hand();
            hand.front(true);
            if let Some(path) = path {
                tokio::spawn(async move { hand.run(&write::go(&path)).await });
            }
            return;
        }
        let url = path.map_or(HOME.into(), |p| format!("https://{HOST}{p}"));
        self.window = Some(if self.signed_out { open(&self.ctx, SIGN_IN, Some(SIGN_IN_TITLE)) } else { open(&self.ctx, &url, Some("Discord")) });
    }

    /// What came of that window. true: the user closed it.
    fn window_said(&mut self, s: Option<Seen>) -> bool {
        let trouble = match s {
            // (theirs too: whom they call there, they speak with)
            Some(Seen::Address(_)) => {
                if let Some((window, _)) = &self.window {
                    window.call(true);
                }
                return false;
            }
            Some(Seen::NoBrowser(why)) => Some(no_browser(&why)),
            Some(Seen::Crashed(e)) => Some(format!("Discord's page crashed ({e}).")),
            Some(Seen::Failed { error, .. }) if error != "ERR_ABORTED" => Some(format!("Discord's page couldn't be opened ({error}).")),
            None | Some(Seen::Closed) => None,
            Some(_) => return false,
        };
        self.window = None;
        if let Some(why) = trouble {
            self.ctx.notice(why);
            return false;
        }
        // what Discord wanted of them they may have done there: it's seen at the next thing they
        // send, in a page where it isn't asked any more
        if self.no_more.take().is_some() {
            self.anew = self.call.is_none();
        }
        true
    }

    /// Something changed in a chat.
    fn save_soon(&mut self) {
        self.save_at.get_or_insert_with(|| Instant::now() + SAVES);
    }

    /// The chats' last messages are kept, for the next time.
    fn keep(&mut self) -> tokio::task::JoinHandle<()> {
        self.save_at = None;
        let (chats, ctx) = (self.st.as_ref().map(|st| kept::worth(&st.timelines)).unwrap_or_default(), self.ctx.clone());
        tokio::task::spawn_blocking(move || {
            if let Err(e) = kept::save(&ctx.dir, &chats) {
                eprintln!("{}: the last messages couldn't be kept: {e}", ctx.id);
            }
        })
    }

    fn status(&self, status: Status) {
        self.ctx.send(Event::Account(info(&self.ctx, Some(&self.me), status)));
    }

    /// Nothing more comes until the user does something about it.
    fn stop(&mut self, why: String) {
        eprintln!("{}: {why}", self.ctx.id);
        self.stopped = true;
        self.status(Status::Offline(why));
    }

    async fn saw(&mut self, page: &Page, gateway: &mut Gateway, s: Seen) {
        if let Seen::Microphone(on) = s {
            self.microphone = on;
            return;
        }
        if let Seen::Answer { id, url, status } = &s {
            if let Some(path) = write::api_path(url) {
                if let Some((_, to)) = &self.doing {
                    let _ = to.send(Answered { id: id.clone(), path: path.into(), status: *status });
                }
                // the page marked a chat read
                if let Some((channel, message)) = acked(path).filter(|_| *status < 300) {
                    self.event(page, "MESSAGE_ACK", json!({"channel_id": channel, "message_id": message, "mention_count": 0})).await;
                }
            }
        }
        match &s {
            // the page asks for a sign-in: it was ended from another device, or by Discord
            Seen::Address(url) if host_of(url) == Some("discord.com") && url.split(['?', '#']).next().is_some_and(|u| u.ends_with("/login")) => {
                self.signed_out = true;
                return self.stop(SIGNED_OUT.into());
            }
            Seen::Answer { url, status, .. } if *status >= 400 && url.starts_with(HOME) => {
                return self.stop(format!("Discord didn't let its page open here (HTTP {status}). Zeux leaves it at that. To try once more, restart it, or open {ITS_PAGE} and close it."));
            }
            Seen::Answer { id, url, status } if *status == 200 => {
                if let Some(asked) = messages_of(url) {
                    match page.body(id).await {
                        Ok(b) => {
                            if self.page_of(&asked, &b) {
                                self.settle(page).await;
                            }
                        }
                        Err(e) => eprintln!("{}: a page of messages couldn't be read: {e}", self.ctx.id),
                    }
                } else if let Some(forum) = posts_of(url) {
                    match page.body(id).await {
                        Ok(b) => {
                            if let (Some(st), Ok(d)) = (self.st.as_mut(), serde_json::from_slice(&b)) {
                                st.note_posts(&forum, &d);
                                self.lay_out_posts();
                            }
                        }
                        Err(e) => eprintln!("{}: a forum's posts couldn't be read: {e}", self.ctx.id),
                    }
                }
                return;
            }
            // (not let in there, or it's gone: what the page shows then is an empty chat)
            Seen::Answer { url, status, .. } => {
                if let Some(asked) = messages_of(url).filter(|a| !matches!(a.which, Which::Older(_))) {
                    eprintln!("{}: Discord didn't give a chat's messages (HTTP {status})", self.ctx.id);
                    self.nothing_in(&asked.channel);
                }
                return;
            }
            _ => {}
        }
        match gateway.hear(s) {
            Some(Heard::Connecting) => self.status(Status::Connecting),
            Some(Heard::Lost) => self.status(Status::Connecting),
            Some(Heard::Unreadable(e)) => self.stop(e),
            Some(Heard::Event(t, d)) => self.event(page, &t, d).await,
            _ => {}
        }
    }

    /// The chat is empty, as far as anyone can tell, unless its messages are known.
    fn nothing_in(&mut self, channel: &str) {
        if self.st.as_mut().is_some_and(|st| st.nothing_in(channel)) && self.open.as_deref() == Some(channel) {
            self.send_timeline(channel);
        }
    }

    /// The page is at a chat, and asked for nothing that Zeux saw, or it isn't answered.
    async fn nothing_came(&mut self, page: &Page) {
        self.waits = None;
        let Some(room) = self.open.clone() else { return };
        let there = page.run("document.querySelectorAll('li[id^=\"chat-messages-\"]').length").await.ok().and_then(|n| n.as_u64()).unwrap_or(0);
        eprintln!("{}: no messages came for a chat; the page shows {there}", self.ctx.id);
        if there > 0 {
            self.ctx.notice(format!("Zeux couldn't get this chat's messages. They're on {ITS_PAGE}."));
        }
        self.nothing_in(&room);
    }

    /// true: the page has to go on to the chat's end, which this one doesn't reach.
    fn page_of(&mut self, asked: &Asked, body: &[u8]) -> bool {
        let channel = asked.channel.as_str();
        let (Some(st), Ok(Value::Array(raw))) = (self.st.as_mut(), serde_json::from_slice::<Value>(body)) else { return false };
        let is_open = self.open.as_deref() == Some(channel);
        let there = st.timelines.get(channel);
        let mut go_on = false;
        let at_start = match asked.which {
            Which::Latest => raw.len() < asked.limit,
            Which::Older(before) => {
                self.older_came(channel, before, &raw, raw.len() < asked.limit);
                return false;
            }
            Which::Around(message) => {
                let last = st.last_of(channel);
                let ids: Vec<u64> = raw.iter().filter_map(|m| m.get("id")?.as_str()?.parse().ok()).collect();
                let (at_start, at_end) = reach_of(&ids, message, asked.limit, last);
                let to_end = self.to_end.take_if(|t| t.0 == channel).is_some();
                // (where the user is taken to an old message, the latest ones stay)
                if there.is_some_and(|tl| !to_end && (tl.before == 0 || !at_end)) {
                    self.around_came(channel, &raw, at_start);
                    return false;
                }
                // (once: whatever comes then is what there is)
                if !at_end && !to_end && is_open && last != 0 {
                    self.to_end = Some((channel.to_string(), last));
                    go_on = true;
                }
                at_start
            }
        };
        st.add_page(channel, &raw, false, at_start);
        if let Some((since, there)) = self.waits.take_if(|_| is_open) {
            let page = there.map_or(0, |t| (t - since).as_millis());
            eprintln!("{}: a chat's {} messages came after {} ms ({page} to go there)", self.ctx.id, raw.len(), since.elapsed().as_millis());
        }
        // (the ones that weren't sent, where the page was opened again since)
        let mut lost: Vec<&Job> = self.unsent.values().filter(|j| j.room == channel && j.nonce().is_some_and(|n| st.msg(channel, n).is_none())).collect();
        lost.sort_by(|a, b| a.nonce().cmp(&b.nonce()));
        for job in lost {
            copy(st, job);
            st.failed(channel, job.nonce().unwrap_or_default());
        }
        self.save_soon();
        self.now_there(channel);
        go_on
    }

    /// Messages of a chat came: they're shown, and what was asked for of them is seen to.
    fn now_there(&mut self, channel: &str) {
        self.show(channel);
        let cards: Vec<String> = self.asked.iter().filter(|u| self.st.as_ref().is_some_and(|st| st.embeds.contains_key(*u))).cloned().collect();
        for url in cards {
            self.asked.remove(&url);
            self.send_card(url);
        }
        for (room, p) in std::mem::take(&mut self.late) {
            if Self::channel_of(&room) == channel {
                self.media(&room, p);
            } else {
                self.late.push((room, p));
            }
        }
    }

    /// The posts of the forum on screen, if there is one.
    fn lay_out_posts(&mut self) {
        let Some(room) = self.open.clone() else { return };
        if self.st.as_mut().is_some_and(|st| st.lay_out_posts(&room)) {
            self.send_timeline(&room);
        }
    }

    async fn event(&mut self, page: &Page, t: &str, mut d: Value) {
        if let Some(action) = required_action(t, &d) {
            return self.stop(format!("Discord wants something done on this account first ({action}). Do it on {ITS_PAGE} and close it."));
        }
        match t {
            "READY" => {
                let mut st = State::from_ready(&d);
                st.own_notify = zeux_discord::notify::load(&self.ctx.dir);
                let known = self.marked.len();
                marked::keep(&mut st, &mut self.marked);
                if self.marked.len() != known {
                    marked::save(&self.ctx.dir, &self.marked);
                }
                // (what the page has already it doesn't ask for again)
                st.keep_chats(std::mem::take(&mut self.chats));
                if let Some(mut old) = self.st.take() {
                    st.keep_chats(std::mem::take(&mut old.timelines));
                    st.keep_posts(old);
                }
                eprintln!("{}: ready ({} servers, {} chats)", self.ctx.id, st.guilds.len(), st.dms.len());
                self.session = d.get("session_id").and_then(Value::as_str).unwrap_or("").into();
                self.ring(None);
                self.call_again();
                self.set_me(&st.me);
                let order = st.order.clone();
                self.st = Some(st);
                self.ready = true;
                self.pins.values_mut().for_each(|p| p.1 = false);
                self.status(Status::Connected);
                self.flush();
                if !order.is_empty() {
                    self.ctx.send(Event::ServerOrder { account: self.ctx.id.clone(), items: order });
                }
                if let Some(room) = self.open.clone() {
                    self.wait_for(&room);
                    // (it may be another page than the one the chat was opened in)
                    self.settle(page).await;
                    self.lay_out_posts();
                }
            }
            "RESUMED" => {
                self.status(Status::Connected);
            }
            "READY_SUPPLEMENTAL" => {
                if let Some(st) = self.st.as_mut() {
                    st.supplemental(&d);
                    self.dirty();
                }
            }
            _ => {
                if t == "MESSAGE_CREATE" {
                    self.is_ours(&mut d);
                }
                self.note_pins(t, &d);
                self.rung(t, &d);
                let voices = call::voices(t, &d);
                let Some(st) = self.st.as_mut() else { return };
                let c = st.apply(t, &d);
                let me = c.me.then(|| st.me.clone());
                if c.sidebar {
                    self.dirty();
                }
                if let Some(me) = me {
                    self.set_me(&me);
                    self.status(Status::Connected);
                }
                for v in &voices {
                    self.my_voice(page, v);
                }
                if !voices.is_empty() {
                    self.still_shown();
                }
                if c.timeline.is_some() {
                    self.save_soon();
                }
                if let Some(ch) = c.timeline.filter(|c| self.open.as_deref() == Some(c.as_str())) {
                    self.send_timeline(&ch);
                }
                if c.posts {
                    self.lay_out_posts();
                }
                if let Some(list) = c.members {
                    self.list_changed(&list);
                }
                for url in c.embeds {
                    if self.asked.remove(&url) {
                        self.send_card(url);
                    }
                }
                if let Some((_, name)) = c.typing.filter(|(ch, _)| self.open.as_deref() == Some(ch.as_str())) {
                    self.typing.insert(name, Instant::now() + Duration::from_secs(10));
                    self.send_typing();
                }
                if t == "MESSAGE_CREATE" {
                    // someone who wrote stopped typing
                    let author = d.pointer("/author/id").and_then(Value::as_str).unwrap_or("");
                    let name = self.st.as_ref().map(|s| s.user_name(author)).unwrap_or_default();
                    if self.typing.remove(&name).is_some() {
                        self.send_typing();
                    }
                }
            }
        }
    }

    fn set_me(&mut self, u: &model::User) {
        let me = saved(u);
        if me != self.me && !me.id.is_empty() {
            let _ = store::save_user(&self.ctx.dir, &me);
            self.me = me;
        }
    }

    fn dirty(&mut self) {
        self.flush_at.get_or_insert_with(|| Instant::now() + Duration::from_millis(400));
    }

    fn flush(&mut self) {
        self.flush_at = None;
        if let Some(st) = &self.st {
            // (not the same again: every server's rooms are in it, and Zeux shows all of it anew)
            let now = (st.servers(), st.dm_list());
            if self.told.as_ref() != Some(&now) {
                self.ctx.send(Event::Servers { account: self.ctx.id.clone(), servers: now.0.clone(), dms: now.1.clone() });
                self.told = Some(now);
            }
        }
    }

    fn key_of(&self, channel: &str) -> String {
        match &self.thread_key {
            Some((c, key)) if c == channel => key.clone(),
            _ => channel.to_string(),
        }
    }

    fn channel_of(room: &str) -> String {
        zeux_plugin::split_thread(room).1.unwrap_or(room).to_string()
    }

    fn send_timeline(&self, room: &str) {
        // (those of last time, until Discord is there)
        let Some(tl) = self.st.as_ref().map_or(&self.chats, |s| &s.timelines).get(room) else { return };
        self.ctx.send(Event::Timeline { account: self.ctx.id.clone(), room: self.key_of(room), messages: tl.msgs.iter().map(|m| m.info.clone()).collect(), at_start: tl.at_start });
    }

    fn send_typing(&self) {
        let Some(room) = &self.open else { return };
        let mut names: Vec<String> = self.typing.keys().cloned().collect();
        names.sort();
        self.ctx.send(Event::Typing { account: self.ctx.id.clone(), room: self.key_of(room), names });
    }

    /// A link's card: the text at once, its picture after it.
    fn send_card(&self, url: String) {
        let Some(card) = self.st.as_ref().and_then(|s| s.embeds.get(&url).cloned()) else { return };
        let preview = zeux_plugin::LinkPreview { site: card.site.clone(), title: card.title.clone(), description: card.description.clone(), bare: card.bare, ..Default::default() };
        self.ctx.send(Event::Preview { account: self.ctx.id.clone(), url: url.clone(), preview: Some(preview.clone()) });
        let Some((proxy, w, h)) = card.image else { return };
        let (get, ctx) = (self.getter(cdn::thumbnail(&proxy, w, h, CARD_SIDE)), self.ctx.clone());
        let moves: Vec<_> = card.moves.into_iter().map(|u| self.gif_getter(u)).collect();
        tokio::spawn(async move {
            let mut preview = preview;
            if let Ok(bytes) = get.await {
                preview.image = tokio::task::spawn_blocking(move || zeux_plugin::media::decode(&bytes, CARD_SIDE).ok()).await.unwrap_or(None);
                if preview.image.is_some() {
                    ctx.send(Event::Preview { account: ctx.id.clone(), url: url.clone(), preview: Some(preview.clone()) });
                }
            }
            if let Some(a) = moving(moves, GIF_SIDE, GIF_BUDGET).await.filter(|a| a.frames.len() > 1) {
                preview.image = preview.image.or_else(|| a.frames.first().cloned());
                preview.animation = Some(a);
                ctx.send(Event::Preview { account: ctx.id.clone(), url, preview: Some(preview) });
            }
        });
    }

    /// The user looks for a GIF to send: the page's own search does it.
    fn find_gifs(&mut self, room: &str, query: String) {
        let room = Self::channel_of(room);
        self.gifs.fetch_add(1, Relaxed);
        self.jobs.retain(|j| !matches!(j.what, What::Gifs { .. }));
        match self.st.as_ref().filter(|_| self.ready).and_then(|st| path_of(st, &room)) {
            Some(path) => self.add(Job::new(room, path, What::Gifs { query })),
            None => self.no_gifs(query, "Discord isn't connected yet".into()),
        }
    }

    fn no_gifs(&self, query: String, error: String) {
        self.ctx.send(Event::Gifs { account: self.ctx.id.clone(), query, gifs: vec![], error });
    }

    /// They were found. Their pictures come after them, until something else is looked for.
    fn show_gifs(&self, query: String, v: &Value) {
        if self.jobs.iter().any(|j| matches!(j.what, What::Gifs { .. })) {
            // (something else is looked for already)
            return;
        }
        let mut found = model::gifs_of(v);
        found.truncate(GIFS);
        self.ctx.send(Event::Gifs { account: self.ctx.id.clone(), query, gifs: found.iter().map(|(g, _)| g.clone()).collect(), error: String::new() });
        let (turn, now) = (self.gifs.clone(), self.gifs.load(Relaxed));
        let all: Vec<_> = found.into_iter().map(|(g, from)| (g.url, from.into_iter().map(|u| self.gif_getter(u)).collect::<Vec<_>>())).collect();
        for (url, from) in all {
            let (ctx, turn) = (self.ctx.clone(), turn.clone());
            tokio::spawn(async move {
                let ours = || turn.load(Relaxed) == now;
                let from = from.into_iter().map(|f| {
                    let turn = turn.clone();
                    async move { if turn.load(Relaxed) == now { f.await } else { Err(String::new()) } }
                });
                if let Some(animation) = moving(from.collect(), TILE_SIDE, TILE_BUDGET).await.filter(|_| ours()) {
                    ctx.send(Event::GifPicture { account: ctx.id.clone(), url, animation });
                }
            });
        }
    }

    /// Fetches from Discord's CDN, a few at a time.
    fn getter(&self, url: String) -> impl Future<Output = Result<Vec<u8>, String>> + Send + use<> + 'static {
        let ok = cdn::allowed(&url);
        self.get_if(ok, url)
    }

    /// Or, for a GIF, from where that comes from.
    fn gif_getter(&self, url: String) -> impl Future<Output = Result<Vec<u8>, String>> + Send + use<> + 'static {
        let ok = cdn::allowed(&url) || cdn::gif_host(&url);
        self.get_if(ok, url)
    }

    fn get_if(&self, ok: bool, url: String) -> impl Future<Output = Result<Vec<u8>, String>> + Send + use<> + 'static {
        let (files, turns) = (self.files, self.fetches.clone());
        async move {
            if !ok {
                return Err("not a Discord picture address".into());
            }
            let _turn = turns.acquire().await;
            files.ok_or("the page isn't open")?.get(&url).await
        }
    }

    fn attachment(&self, room: &str, event: &str) -> Option<model::Attach> {
        self.st.as_ref()?.msg(&Self::channel_of(room), event)?.attach.clone()
    }

    /// Takes the page to a chat, as a click in its list does.
    async fn go(&self, page: &Page, room: &str) {
        let Some(mut path) = self.st.as_ref().and_then(|st| path_of(st, room)) else { return };
        if let Some((_, last)) = self.to_end.as_ref().filter(|t| t.0 == room) {
            path = format!("{path}/{last}");
        }
        if let Err(e) = page.run(&write::go(&path)).await {
            eprintln!("{}: the page couldn't go to a chat: {e}", self.ctx.id);
        }
    }

    /// Without a page: the next one goes there.
    async fn open_room(&mut self, page: Option<&Page>, key: &str, read: bool) {
        let room = Self::channel_of(key);
        self.thread_key = (key != room).then(|| (room.clone(), key.to_string()));
        if self.open.as_deref() != Some(room.as_str()) {
            self.typing.clear();
        }
        self.open = Some(room.clone());
        self.front = read;
        self.to_end = None;
        self.sought = None;
        self.members.opened();
        self.say_members();
        if let Some(st) = self.st.as_mut() {
            st.lay_out_posts(&room);
        }
        self.send_timeline(&room);
        self.wait_for(&room);
        if let Some(page) = page {
            self.settle(page).await;
        }
    }

    /// The chat on screen has no messages yet. Where there are none, nobody waits for them: neither
    /// where nobody ever wrote, nor where the page isn't taken to.
    fn wait_for(&mut self, room: &str) {
        self.waits = None;
        let Some(st) = &self.st else { return };
        if st.timelines.contains_key(room) {
            return;
        }
        if path_of(st, room).is_none() {
            return self.nothing_in(room);
        }
        if st.is_empty(room) {
            // (the page asks all the same, and what comes takes this one's place)
            let (account, room) = (self.ctx.id.clone(), self.key_of(room));
            return self.ctx.send(Event::Timeline { account, room, messages: Vec::new(), at_start: true });
        }
        self.waits = Some((Instant::now(), None));
    }

    /// The page shows the chat on screen, as far in front of the user as that one is. Not while
    /// something is done in it: then right after that.
    async fn settle(&mut self, page: &Page) {
        let busy = (self.doing.is_some() || !self.jobs.is_empty()) && !self.way.free.load(Relaxed);
        if busy || self.aside.is_some() {
            return self.make_way();
        }
        page.front(self.front);
        let Some(room) = self.open.clone() else { return };
        self.go(page, &room).await;
        if let Some((_, there @ None)) = &mut self.waits {
            *there = Some(Instant::now());
        }
        self.wait_for_list();
        if std::mem::take(&mut self.older) {
            self.load_older(page, &room).await;
        }
        self.goes_back();
    }

    /// Does what the user asks; `page`: if there is one just now.
    async fn command(&mut self, page: Option<&Page>, cmd: AccountCommand) {
        match cmd {
            AccountCommand::Open { room, read } => self.open_room(page, &room, read).await,
            AccountCommand::Close => {
                self.front = false;
                if let Some(page) = page {
                    self.settle(page).await;
                }
            }
            AccountCommand::OwnPage { room } => self.own_page(&room),
            AccountCommand::News { room, most } => {
                let messages = self.st.as_ref().map(|s| s.news(&Self::channel_of(&room), most as usize)).unwrap_or_default();
                if !messages.is_empty() {
                    self.ctx.send(Event::News { account: self.ctx.id.clone(), room, messages });
                }
            }
            AccountCommand::LoadOlder { room } => {
                self.older = self.open.as_deref() == Some(Self::channel_of(&room).as_str());
                if let Some(page) = page {
                    self.settle(page).await;
                }
            }
            AccountCommand::MoreMembers { room, have } => {
                if let Some(page) = page.filter(|_| self.open.as_deref() == Some(Self::channel_of(&room).as_str())) {
                    self.more_members(page, have as usize);
                }
            }
            AccountCommand::Avatar { url } => {
                let (get, ctx) = (self.getter(url.clone()), self.ctx.clone());
                tokio::spawn(async move {
                    let (picture, animation) = match get.await {
                        Ok(bytes) => tokio::task::spawn_blocking(move || {
                            let anim = zeux_plugin::media::decode_animation(&bytes, 128).filter(|a| a.frames.len() > 1);
                            (zeux_plugin::media::decode(&bytes, 128).ok(), anim)
                        })
                        .await
                        .unwrap_or((None, None)),
                        Err(_) => (None, None),
                    };
                    ctx.send(Event::Avatar { account: ctx.id.clone(), url, picture, animation });
                });
            }
            AccountCommand::Media { room, event, full, max_side } => self.media(&room, Picture { event, full, side: max_side }),
            AccountCommand::SaveMedia { room, event, path, then } => match self.attachment(&room, &event) {
                Some(a) => self.save(a.url, path, then),
                None => self.ctx.send(Event::Saved { account: self.ctx.id.clone(), text: "Open the channel again to save that".into(), path, then: AfterSave::Toast }),
            },
            AccountCommand::SaveAvatar { url, path, then } => self.save(url.replace("?size=80", "?size=4096").replace("?size=96", "?size=4096"), path, then),
            AccountCommand::StreamUrl { room, event, .. } => {
                let url = self.attachment(&room, &event).map(|a| a.url).unwrap_or_default();
                self.ctx.send(Event::StreamUrl { account: self.ctx.id.clone(), event, url, header: String::new() });
            }
            AccountCommand::Preview { url } => {
                if self.st.as_ref().is_some_and(|s| s.embeds.contains_key(&url)) {
                    self.send_card(url);
                } else {
                    if self.asked.len() > 500 {
                        self.asked.clear();
                    }
                    self.asked.insert(url.clone());
                    self.ctx.send(Event::Preview { account: self.ctx.id.clone(), url, preview: None });
                }
            }
            AccountCommand::Threads { room } => {
                let room = Self::channel_of(&room);
                let messages = self.st.as_ref().map(|s| s.threads_of(&room).into_iter().map(|c| s.thread_row(c)).collect()).unwrap_or_default();
                self.ctx.send(Event::Threads { account: self.ctx.id.clone(), room: self.key_of(&room), messages, loading: false });
            }
            AccountCommand::Send { room, text, reply_to } => self.send(&Self::channel_of(&room), &text, reply_to.as_deref()),
            AccountCommand::SendFile { room, path, reply_to } => self.send_file(&Self::channel_of(&room), path, reply_to.as_deref()),
            AccountCommand::Resend { room, event } => self.resend(&Self::channel_of(&room), &event),
            AccountCommand::Edit { room, event, text } => self.change(&room, &event, |st, room| may::edit(st, room, &event, &text).map(|content| What::Edit { event: event.clone(), content })),
            AccountCommand::Redact { room, event } => self.delete(&room, &event),
            AccountCommand::React { room, event, key } => self.change(&room, &event, |st, room| may::react(st, room, &event, &key).map(|reaction| What::React { event: event.clone(), reaction })),
            AccountCommand::Pin { room, event, pin } => self.change(&room, &event, |st, room| may::pin(st, room, &event, pin).map(|_| What::Pin { event: event.clone() })),
            AccountCommand::Pins { room } => self.show_pins(&Self::channel_of(&room)),
            AccountCommand::Typing { room, typing } => self.type_in(Self::channel_of(&room), typing),
            AccountCommand::MarkRead { rooms } => self.mark_read(rooms),
            AccountCommand::Mute { rooms, muted } => self.set_notify(&rooms, muted, None),
            AccountCommand::MuteServer { server, muted } => {
                match &mut self.st {
                    Some(st) => zeux_discord::notify::set_server(&self.ctx, st, &server, muted, &mut self.told_mute),
                    None => self.ctx.notice("Discord isn't connected yet: try that again in a moment."),
                }
                self.dirty();
            }
            AccountCommand::Notify { rooms, mentions_only } => self.set_notify(&rooms, false, Some(mentions_only)),
            AccountCommand::Join { channel } => self.join(page, channel),
            AccountCommand::Voice { on } => self.call_on(page, on),
            AccountCommand::SelfState { mute, deaf } => self.hush(mute, deaf),
            AccountCommand::Decline { room } => self.decline(room),
            AccountCommand::Share { what, sound, quality } => self.share(what, sound, quality),
            AccountCommand::Camera { on, name } => self.camera(on, name),
            AccountCommand::Cameras => self.cameras(page),
            AccountCommand::Gifs { room, query } => self.find_gifs(&room, query),
            AccountCommand::See { user, camera, on } => self.watch(user, camera, on),
            AccountCommand::PersonVolume { user, volume, muted } => self.loud(user, volume, muted),
            _ => {}
        }
    }

    // ---- writing ----

    /// What `check` says to it, if it can be done now.
    fn check<T>(&self, check: impl FnOnce(&State) -> Result<T, String>) -> Result<T, String> {
        let st = match &self.no_more {
            Some(why) => Err(format!("{why}. Do that on {ITS_PAGE} and close it: until then it writes nothing on this account.")),
            None => may::on(self.st.as_ref().filter(|_| self.ready)),
        };
        st.and_then(check)
    }

    /// The same. If it can't be done, the user is told why not.
    fn may<T>(&self, check: impl FnOnce(&State) -> Result<T, String>) -> Option<T> {
        match self.check(check) {
            Ok(t) => Some(t),
            Err(why) => {
                if !why.is_empty() {
                    self.ctx.notice(why);
                }
                None
            }
        }
    }

    fn add(&mut self, job: Job) {
        self.jobs.push_back(job);
        self.make_way();
    }

    /// Something else wants the page: typing isn't shown any longer.
    fn make_way(&self) {
        if self.doing.as_ref().is_some_and(|(j, _)| matches!(j.what, What::Typing)) {
            self.way.hurry.notify_one();
        }
    }

    fn send(&mut self, room: &str, text: &str, reply_to: Option<&str>) {
        let Some((mut reply, parts)) = self.may(|st| may::text(st, room, text, reply_to)) else { return };
        for text in parts {
            let Some(st) = &self.st else { return };
            let Some(path) = path_of(st, room) else { return };
            let what = What::Send { nonce: may::nonce(), content: st.encode(room, &text, ""), reply: reply.take() };
            self.on_its_way(Job { shown: text, ..Job::new(room, path, what) });
        }
    }

    fn send_file(&mut self, room: &str, file: String, reply_to: Option<&str>) {
        let Some((reply, name)) = self.may(|st| may::file(st, room, &file, reply_to)) else { return };
        let Some(path) = self.st.as_ref().and_then(|st| path_of(st, room)) else { return };
        self.on_its_way(Job { shown: name, ..Job::new(room, path, What::File { nonce: may::nonce(), path: file, reply }) });
    }

    /// Shows our copy, and sends it. Too soon for the channel's slow mode, Discord would refuse it:
    /// then it stays there, not sent.
    fn on_its_way(&mut self, job: Job) {
        let Some(st) = self.st.as_mut() else { return };
        let left = st.slow_left(&job.room, model::now_ms());
        copy(st, &job);
        self.typed = None;
        match left {
            Some(left) => {
                self.ctx.notice(format!("Slow mode: you can write here again in {}", may::span(left)));
                self.not_sent(job);
            }
            None => {
                self.show(&job.room);
                self.add(job);
            }
        }
    }

    /// Its copy stays in the chat, marked: it can be sent again, or deleted.
    fn not_sent(&mut self, job: Job) {
        let Some(nonce) = job.nonce().map(str::to_string) else { return };
        if self.st.as_mut().is_some_and(|st| st.failed(&job.room, &nonce)) {
            self.show(&job.room);
        }
        self.unsent.insert(nonce, job);
    }

    fn resend(&mut self, room: &str, nonce: &str) {
        let left = |st: &State| match st.slow_left(room, model::now_ms()) {
            Some(left) => Err(format!("Slow mode: you can write here again in {}", may::span(left))),
            None => Ok(()),
        };
        if self.may(left).is_none() {
            return;
        }
        let Some(job) = self.unsent.remove(nonce) else { return };
        if self.st.as_mut().is_some_and(|st| st.again(room, nonce)) {
            self.show(room);
            self.add(job);
        }
    }

    /// Something is done to a message, where it is.
    fn change(&mut self, room: &str, event: &str, check: impl FnOnce(&State, &str) -> Result<What, String>) {
        let job = self.may(|st| {
            let room = st.home_of(&Self::channel_of(room), event);
            let what = check(st, &room)?;
            Ok(Job::new(room.clone(), path_of(st, &room).ok_or("")?, what))
        });
        if let Some(job) = job {
            self.add(job);
        }
    }

    fn delete(&mut self, room: &str, event: &str) {
        // our copy of a message that never went: only here
        let channel = Self::channel_of(room);
        if let Some(st) = self.st.as_mut().filter(|st| st.msg(&channel, event).is_some_and(|m| m.info.failed)) {
            st.forget_sending(&channel, event);
            self.unsent.remove(event);
            return self.show(&channel);
        }
        self.change(room, event, |st, room| may::delete(st, room, event).map(|_| What::Delete { event: event.into() }));
    }

    /// Others are told that we type.
    fn type_in(&mut self, room: String, typing: bool) {
        // (Discord has no "stopped typing": it ends by itself, or with the message)
        let on = typing && self.ready && self.front && self.no_more.is_none() && zeux_plugin::discord_writing() && zeux_plugin::presence().typing;
        let free = self.doing.is_none() && self.jobs.is_empty() && self.open.as_deref() == Some(room.as_str());
        if !on || !free || self.typed.as_ref().is_some_and(|(r, at)| *r == room && at.elapsed() < TYPING_EVERY) {
            return;
        }
        let Some(path) = self.st.as_ref().filter(|st| may::typing(st, &room)).and_then(|st| path_of(st, &room)) else { return };
        self.typed = Some((room.clone(), Instant::now()));
        self.add(Job::new(room, path, What::Typing));
    }

    /// "Mark as read": a server whole, with the client's shortcut for it, or a few chats by going
    /// there.
    fn mark_read(&mut self, rooms: Vec<String>) {
        let Some(st) = self.st.as_ref().filter(|_| self.ready) else { return };
        let mut rooms: Vec<String> = rooms.iter().map(|r| Self::channel_of(r)).filter(|r| st.is_unread(r)).collect();
        rooms.sort();
        rooms.dedup();
        let all = rooms.clone();
        let mut jobs = Vec::new();
        for g in &st.guilds {
            let new = st.unread_of(g);
            let Some(path) = new.first().and_then(|r| path_of(st, r)) else { continue };
            if new.len() > 1 && new.iter().all(|r| rooms.contains(r)) {
                rooms.retain(|r| st.guild_of(r).is_none_or(|x| x.id != g.id));
                jobs.push(Job::new(new[0].clone(), path, What::ReadServer { guild: g.id.clone() }));
            }
        }
        // (a voice channel's own chat isn't gone to)
        rooms.retain(|r| !st.chan(r).is_some_and(|(_, c)| c.is_voice()));
        let left = rooms.len().saturating_sub(VISITS);
        jobs.extend(rooms.into_iter().take(VISITS).filter_map(|room| path_of(st, &room).map(|path| Job::new(room, path, What::Read))));
        if left > 0 {
            self.ctx.notice(format!("Zeux opens {VISITS} chats at a time on Discord to mark them there; the other {left} are read only in Zeux."));
        }
        // here they're read now, and stay so, whatever becomes of it there
        self.mark_here(&all);
        jobs.into_iter().for_each(|j| self.add(j));
    }

    /// These channels are read in Zeux, also if Discord doesn't know.
    fn mark_here(&mut self, channels: &[String]) {
        let Some(st) = self.st.as_mut().filter(|_| !channels.is_empty()) else { return };
        marked::mark(st, &mut self.marked, channels);
        marked::save(&self.ctx.dir, &self.marked);
        self.dirty();
    }

    /// How these chats notify in Zeux. (Discord isn't told, nor is its page asked for anything.)
    fn set_notify(&mut self, rooms: &[String], muted: bool, mentions_only: Option<bool>) {
        let channels: Vec<String> = rooms.iter().map(|r| Self::channel_of(r)).collect();
        match &mut self.st {
            Some(st) => zeux_discord::notify::set(&self.ctx, st, &channels, muted, mentions_only, &mut self.told_mute),
            None => self.ctx.notice("Discord isn't connected yet: try that again in a moment."),
        }
        self.dirty();
    }

    /// The pinned messages of a chat: the page asks Discord for them once, then they change with
    /// what happens there.
    fn show_pins(&mut self, room: &str) {
        let Some(st) = self.st.as_ref().filter(|_| self.ready) else { return };
        let Some(path) = path_of(st, room) else { return };
        if st.perms(room) & model::READ_MESSAGE_HISTORY == 0 {
            self.pins.insert(room.into(), (vec![], true));
        }
        match self.pins.get(room) {
            Some((_, true)) => self.send_pins(room),
            _ => self.add(Job::new(room, path, What::Pins)),
        }
    }

    fn send_pins(&mut self, room: &str) {
        let (Some(st), Some((pins, _))) = (self.st.as_mut(), self.pins.get(room)) else { return };
        let messages = pins.iter().map(|m| st.message(m).info).collect();
        self.ctx.send(Event::Pins { account: self.ctx.id.clone(), room: self.key_of(room), messages, loading: false });
    }

    /// What an event does to the pinned messages that are kept.
    fn note_pins(&mut self, t: &str, d: &Value) {
        let id = |k: &str| d.get(k).and_then(Value::as_str).unwrap_or("");
        let Some((pins, _)) = self.pins.get_mut(id("channel_id")) else { return };
        let here = pins.iter().position(|m| m.get("id").and_then(Value::as_str) == Some(id("id")));
        match (t, d.get("pinned").and_then(Value::as_bool), here) {
            ("MESSAGE_DELETE", _, Some(i)) | ("MESSAGE_UPDATE", Some(false), Some(i)) => drop(pins.remove(i)),
            ("MESSAGE_UPDATE", Some(true), Some(i)) => pins[i] = d.clone(),
            ("MESSAGE_UPDATE", Some(true), None) if d.get("author").is_some() => pins.insert(0, d.clone()),
            _ => {}
        }
    }

    /// A chat's messages changed here.
    fn show(&self, room: &str) {
        if self.open.as_deref() == Some(room) {
            self.send_timeline(room);
        }
    }

    /// The next thing the user did is begun in the page.
    fn begin(&mut self, page: &Page) -> Option<Doing> {
        if !self.ready || self.aside.is_some() {
            return None;
        }
        let job = self.next(0)?;
        let (to, answers) = mpsc::unbounded_channel();
        self.way = Arc::new(Way { rings: self.rings.clone(), ..Default::default() });
        self.doing = Some((job.clone(), to));
        Some(Box::pin(write::run(job, page.hand(), answers, self.way.clone())))
    }

    /// A call doesn't wait for a file that is on its way up.
    fn begin_aside(&mut self, page: &Page) -> Option<Doing> {
        if self.aside.is_some() || !self.way.free.load(Relaxed) {
            return None;
        }
        let job = self.next(self.jobs.iter().position(|j| j.what.of_a_call())?)?;
        let way = Arc::new(Way { rings: self.rings.clone(), ..Default::default() });
        self.way.lent.store(true, Relaxed);
        self.aside = Some((job.clone(), way.clone()));
        // (no answers of Discord's are waited for)
        Some(Box::pin(write::run(job, page.hand(), mpsc::unbounded_channel().1, way)))
    }

    /// Takes something that waits, as it's wanted now.
    fn next(&mut self, i: usize) -> Option<Job> {
        let mut job = self.jobs.remove(i)?;
        if let What::Join { mute, deaf } | What::Hush { mute, deaf } = &mut job.what {
            (*mute, *deaf) = self.hushed;
        }
        Some(job)
    }

    async fn finished(&mut self, page: &Page, r: Result<Value, Failed>) {
        let Some((job, _)) = self.doing.take() else { return };
        match r {
            r if job.what.of_a_call() => self.called(page, job, r),
            Ok(v) => self.done(page, job, v).await,
            Err(Failed::No(why)) => self.not_done(job, &why),
            Err(Failed::Stop(why)) => {
                eprintln!("{}: nothing more is written: {why}", self.ctx.id);
                self.no_more = Some(why.clone());
                self.not_done(job, &format!("{why}. Do that on {ITS_PAGE} and close it"));
                let (calls, others) = std::mem::take(&mut self.jobs).into_iter().partition(|j| j.what.of_a_call());
                self.jobs = calls;
                others.into_iter().for_each(|j| self.not_sent(j));
            }
        }
        self.settle(page).await;
    }

    /// Discord did it, and said so (`v`).
    async fn done(&mut self, page: &Page, job: Job, mut v: Value) {
        match job.what {
            What::Send { nonce, .. } | What::File { nonce, .. } => {
                if v.get("id").is_some() {
                    // Discord's copy, in case its event is late; the page called it something else
                    v["nonce"] = nonce.into();
                    self.event(page, "MESSAGE_CREATE", v).await;
                } else if self.st.as_mut().is_some_and(|st| st.forget_sending(&job.room, &nonce)) {
                    self.show(&job.room);
                }
            }
            What::Pins => {
                // (one of these, as Discord changes from the one to the other)
                let list = match v {
                    Value::Array(l) => l,
                    mut v => v.get_mut("items").and_then(Value::as_array_mut).map(std::mem::take).unwrap_or_default().iter_mut().filter_map(|i| i.get_mut("message").map(Value::take)).collect(),
                };
                self.pins.insert(job.room.clone(), (list, true));
                self.send_pins(&job.room);
            }
            What::Gifs { query } => self.show_gifs(query, &v),
            // (its muted channels and its threads too)
            What::ReadServer { guild } => {
                let rooms = self.st.as_ref().map(|st| st.all_unread_of(&guild)).unwrap_or_default();
                self.mark_here(&rooms);
            }
            _ => {}
        }
    }

    /// It isn't done, and isn't tried again.
    fn not_done(&mut self, job: Job, why: &str) {
        eprintln!("{}: {} didn't work: {why}", self.ctx.id, job.what.name());
        let what = match &job.what {
            What::Send { .. } | What::File { .. } => None,
            What::Edit { .. } => Some("change the message"),
            What::Delete { .. } => Some("delete the message"),
            What::React { .. } => Some("react"),
            What::Pin { .. } => Some("pin or unpin it"),
            What::Decline => Some("decline the call"),
            What::Pins => {
                // (the page has them already, and doesn't ask again)
                if let Some(p) = self.pins.get_mut(&job.room) {
                    p.1 = true;
                } else {
                    self.ctx.notice(format!("Couldn't load the pinned messages: {why}."));
                }
                self.pins.entry(job.room.clone()).or_default();
                return self.send_pins(&job.room);
            }
            What::Gifs { query } => {
                let (query, why) = (query.clone(), why.to_string());
                return self.no_gifs(query, why);
            }
            What::Read | What::ReadServer { .. } | What::Typing => return,
            // (what becomes of the call is said: `drop_call`)
            What::Join { .. } | What::Hush { .. } | What::Leave | What::Share { .. } | What::Unshare | What::Camera { .. } | What::Watch { .. } | What::Unwatch { .. } | What::Loud { .. } => return,
        };
        match what {
            Some(what) => self.ctx.notice(format!("Couldn't {what} on Discord: {why}.")),
            None => {
                self.ctx.notice(format!("Not sent to Discord: {why}."));
                self.not_sent(job);
            }
        }
    }

    /// The page is gone: what was begun there may be done or not, the rest isn't.
    fn drop_jobs(&mut self) {
        if let Some((job, _)) = self.doing.take() {
            self.not_done(job, "Discord's page closed while it was at it. Look in the chat before you do it again");
        }
        for job in std::mem::take(&mut self.jobs) {
            self.not_done(job, "Discord's page closed before it");
        }
        self.aside = None;
        self.drop_call();
        self.ring(None);
    }

    /// Our own message comes as an event, maybe before the answer to sending it: it's the one that's
    /// on its way.
    fn is_ours(&self, d: &mut Value) {
        let Some((job, _)) = &self.doing else { return };
        let is = |at: &str, v: &str| d.pointer(at).and_then(Value::as_str).is_some_and(|x| x.trim() == v.trim());
        let same = match &job.what {
            What::Send { content, .. } => is("/content", content),
            What::File { .. } => d.get("attachments").and_then(Value::as_array).is_some_and(|a| !a.is_empty()),
            _ => false,
        };
        if same && is("/channel_id", &job.room) && is("/author/id", &self.me.id) {
            d["nonce"] = job.nonce().unwrap_or_default().into();
        }
    }

    fn media(&mut self, room: &str, p: Picture) {
        // (the page is about to bring it anew)
        if self.attachment(room, &p.event).is_some_and(|a| cdn::expired(&a.url, model::now_ms())) && self.st.as_ref().and_then(|st| st.timelines.get(&Self::channel_of(room))).is_some_and(|t| t.before > 0) {
            return self.late.push((room.to_string(), p));
        }
        let Picture { event, full, side: max_side } = p;
        let Some(a) = self.attachment(room, &event) else {
            self.ctx.send(Event::Media { account: self.ctx.id.clone(), event, full, picture: None, animation: None, more: false, error: "not in the open channel".into() });
            return;
        };
        let url = if full || a.proxy_url.is_empty() { a.url } else { cdn::thumbnail(&a.proxy_url, a.width, a.height, max_side) };
        let (get, ctx) = (self.getter(url), self.ctx.clone());
        tokio::spawn(async move {
            let side = if full { 4096 } else { max_side.max(64) };
            let error = match get.await {
                Ok(bytes) => {
                    let (c, e) = (ctx.clone(), event.clone());
                    let send = move |picture, animation, more| c.send(Event::Media { account: c.id.clone(), event: e.clone(), full, picture, animation, more, error: String::new() });
                    tokio::task::spawn_blocking(move || zeux_plugin::media::in_steps(&bytes, side, full, send).err()).await.unwrap_or_else(|_| Some("couldn't decode".into()))
                }
                Err(e) => Some(e),
            };
            if let Some(error) = error {
                ctx.send(Event::Media { account: ctx.id.clone(), event, full, picture: None, animation: None, more: false, error });
            }
        });
    }

    fn save(&self, url: String, path: String, then: AfterSave) {
        let (get, ctx) = (self.getter(url), self.ctx.clone());
        tokio::spawn(async move {
            let r = match get.await {
                Ok(bytes) => {
                    let tmp = format!("{path}.tmp");
                    std::fs::write(&tmp, &bytes).and_then(|_| std::fs::rename(&tmp, &path)).map_err(|e| e.to_string())
                }
                Err(e) => Err(e),
            };
            let (text, then) = match (r, then) {
                (Ok(()), AfterSave::Toast) => (format!("Saved to {path}"), AfterSave::Toast),
                (Ok(()), AfterSave::Open) => match zeux_plugin::open_file(&path) {
                    Ok(()) => (String::new(), AfterSave::Open),
                    Err(e) => (format!("Saved to {path}, but couldn't open it: {e}"), AfterSave::Toast),
                },
                (Ok(()), then) => (String::new(), then),
                (Err(e), _) => (format!("Couldn't download it: {e}"), AfterSave::Toast),
            };
            ctx.send(Event::Saved { account: ctx.id.clone(), text, path, then });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn when_the_page_is_opened_again() {
        let s = |e: &str, n| opened_again_in(&Ended::Page(e.into()), n).as_secs();
        assert_eq!([1, 2, 3, 6, 40].map(|n| s("it crashed", n)), [30, 60, 120, 900, 900]);
        // no network: as soon as there is one
        assert_eq!([1, 9].map(|n| s("ERR_INTERNET_DISCONNECTED", n)), [30, 30]);
        // Discord is down
        assert_eq!([1, 5, 9].map(|n| s("HTTP 503", n)), [300, 480, 900]);
        // nothing to open it in: soon after there is
        assert_eq!(opened_again_in(&Ended::NoBrowser("the plugin “web” isn't installed".into()), 9).as_secs(), 30);
    }

    #[test]
    fn zeux_can_use_its_manifest() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let m = zeux_plugin::manifest::Manifest::parse(include_str!("../plugin.toml"), dir).unwrap();
        assert_eq!((m.protocol.as_str(), m.needs), (PROTOCOL, vec!["web".to_string()]));
        assert!(m.login.len() == 1 && m.login[0].fields.is_empty());
        // it says what the plugin says
        assert_eq!(serde_json::to_value(&m.capabilities).unwrap(), serde_json::to_value(DiscordWeb.capabilities()).unwrap());
    }

    #[test]
    fn what_a_forum_was_asked_for() {
        let p = |u: &str| posts_of(&format!("https://discord.com/api/v9/{u}"));
        assert_eq!(p("channels/12/threads/search?archived=true&sort_by=last_message_time&limit=25&offset=0").as_deref(), Some("12"));
        assert_eq!(p("channels/12/post-data").as_deref(), Some("12"));
        for other in ["channels/12/messages?limit=50", "channels/12/threads", "channels/12/post-data/1", "guilds/12/threads/search", "channels/12/threads/search/x"] {
            assert_eq!(p(other), None, "{other}");
        }
        assert_eq!(posts_of("https://discord.com.example/api/v9/channels/12/post-data"), None);
    }

    #[test]
    fn the_page_goes_to_chats_and_never_to_a_call() {
        let st = State::from_ready(&serde_json::from_str(include_str!("../../zeux-discord/tests/ready.json")).unwrap());
        let g = &st.guilds[0];
        let of = |name: &str| path_of(&st, &g.channels.iter().find(|c| c.name == name).unwrap().id);
        assert!(of("general").is_some_and(|p| p.starts_with(&format!("/channels/{}/", g.id))));
        assert_eq!(of("Lounge"), None);
        assert_eq!(address(&st, "130").as_deref(), Some("/channels/100/130"));
        assert_eq!(address(&st, "13'0"), None);
        assert!(path_of(&st, &st.dms[0].id).is_some_and(|p| p.starts_with("/channels/@me/")));
        assert_eq!(path_of(&st, "1');alert('"), None);
    }

    #[test]
    fn only_the_main_gateway_is_listened_to() {
        assert!(is_gateway("wss://gateway.discord.gg/?encoding=json&v=9&compress=zstd-stream"));
        assert!(is_gateway("wss://gateway-us-east1-b.discord.gg/?encoding=json&v=9"));
        assert!(!is_gateway("wss://remote-auth-gateway.discord.gg/?v=2"));
        assert!(!is_gateway("ws://gateway.discord.gg/"));
        assert!(!is_gateway("wss://gateway.discord.gg.example/"));
    }

    #[test]
    fn which_answers_are_messages() {
        let m = |u: &str| messages_of(&format!("https://discord.com/api/v9/{u}"));
        let asked = |which, limit| Some(Asked { channel: "12".into(), which, limit });
        assert_eq!(m("channels/12/messages?limit=10"), asked(Which::Latest, 10));
        assert_eq!(m("channels/12/messages?before=99&limit=30"), asked(Which::Older(99), 30));
        assert_eq!(m("channels/12/messages?limit=50&around=99"), asked(Which::Around(99), 50));
        assert_eq!(m("channels/12/messages"), None);
        assert_eq!(m("channels/12/messages?after=99&limit=50"), None);
        assert_eq!(m("channels/12/messages/pins?limit=50"), None);
        assert_eq!(m("channels/12/pins"), None);
        assert_eq!(m("users/@me"), None);
        assert_eq!(messages_of("https://discord.com.example/api/v9/channels/12/messages"), None);
    }

    #[test]
    fn how_far_an_answer_around_a_message_goes() {
        let ids = |r: std::ops::RangeInclusive<u64>| r.rev().collect::<Vec<_>>();
        // a thread's start, with more after it
        assert_eq!(reach_of(&ids(1..=16), 1, 30, 90), (true, false));
        // all of a short one
        assert_eq!(reach_of(&ids(1..=5), 1, 30, 5), (true, true));
        assert_eq!(reach_of(&ids(1..=5), 1, 30, 0), (true, true));
        // in the middle, and at the end
        assert_eq!(reach_of(&ids(35..=64), 50, 30, 90), (false, false));
        assert_eq!(reach_of(&ids(75..=90), 90, 30, 90), (false, true));
        assert_eq!(reach_of(&[], 90, 30, 90), (true, true));
    }

    fn frames(g: &mut Gateway, query: &str, packed: Vec<Vec<u8>>) -> Vec<Heard> {
        let mut all: Vec<Heard> = g.hear(Seen::Socket { id: "s".into(), url: format!("wss://gateway.discord.gg/?{query}") }).into_iter().collect();
        for data in packed {
            all.extend(g.hear(Seen::Frame { id: "s".into(), data }));
        }
        all
    }

    fn sent() -> Vec<Vec<u8>> {
        let long = "x".repeat(300_000);
        [json!({"op": 10, "d": {"heartbeat_interval": 41250}}), json!({"op": 0, "t": "READY", "s": 1, "d": {"long": long}}), json!({"op": 11}), json!({"op": 0, "t": "MESSAGE_CREATE", "s": 2, "d": {"id": "5"}})].iter().map(|v| v.to_string().into_bytes()).collect()
    }

    fn check(heard: Vec<Heard>) {
        assert_eq!(heard.len(), 3, "{heard:?}");
        assert!(matches!(&heard[0], Heard::Connecting));
        assert!(matches!(&heard[1], Heard::Event(t, d) if t == "READY" && d["long"].as_str().unwrap().len() == 300_000));
        assert!(matches!(&heard[2], Heard::Event(t, d) if t == "MESSAGE_CREATE" && d["id"] == "5"));
    }

    #[test]
    fn a_connection_is_read_however_it_is_packed() {
        check(frames(&mut Gateway::default(), "encoding=json&v=9", sent()));
        // one stream for the whole connection, a piece of it flushed for each message
        let mut z = zstd::stream::write::Encoder::new(Vec::new(), 3).unwrap();
        let zstd: Vec<_> = sent()
            .iter()
            .map(|m| {
                z.write_all(m).unwrap();
                z.flush().unwrap();
                std::mem::take(z.get_mut())
            })
            .collect();
        check(frames(&mut Gateway::default(), "encoding=json&v=9&compress=zstd-stream", zstd));
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        let zlib: Vec<_> = sent()
            .iter()
            .map(|m| {
                z.write_all(m).unwrap();
                z.flush().unwrap();
                std::mem::take(z.get_mut())
            })
            .collect();
        check(frames(&mut Gateway::default(), "encoding=json&v=9&compress=zlib-stream", zlib));
    }

    #[test]
    fn what_cant_be_read_is_said_once() {
        let mut g = Gateway::default();
        let h = frames(&mut g, "encoding=etf&v=9", vec![vec![131, 1]]);
        assert!(matches!(&h[..], [Heard::Unreadable(e)] if e.contains("etf")));
        let h = frames(&mut g, "encoding=json&compress=zstd-stream", vec![vec![1, 2, 3, 4, 5, 6, 7, 8], vec![9]]);
        assert!(matches!(&h[..], [Heard::Connecting, Heard::Unreadable(_)]), "{h:?}");
    }

    #[test]
    fn a_lost_connection_and_another_ones_frames() {
        let mut g = Gateway::default();
        frames(&mut g, "encoding=json", vec![]);
        assert!(g.hear(Seen::Frame { id: "other".into(), data: b"{}".to_vec() }).is_none());
        assert!(g.hear(Seen::SocketClosed { id: "other".into() }).is_none());
        assert!(matches!(g.hear(Seen::SocketClosed { id: "s".into() }), Some(Heard::Lost)));
    }
}
