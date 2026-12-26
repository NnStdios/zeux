//! Zeux: Discord through its own web client (docs/PLAN.md §9.2), a platform plugin. The page is in
//! the hidden browser that plugins share ([`zeux_plugin::web`]): it signs in, connects and asks for
//! messages exactly as it does in any browser, and Zeux shows what it receives. Reading only.
//!
//! - Signing in happens in a window of discord.com itself. Zeux doesn't see what's typed there,
//!   nor the token: what the page sends is never read (the browser doesn't tell it).
//! - Zeux makes no requests of its own to Discord's API. Opening a chat in Zeux takes the page to
//!   that chat, as a click in its list would, and the page loads it.
//! - While a chat is in front of you in Zeux, the page is a page in front of you: Discord's client
//!   marks the chat read by itself. Otherwise it's a tab in the background.
//! - Pictures come from Discord's CDN through the browser too, without the account
//!   ([`zeux_plugin::web::Files`]), and from nowhere else ([`zeux_discord::cdn::allowed`]).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio::sync::{Semaphore, mpsc};
use tokio::time::{Instant, sleep_until};
use zeux_discord::cdn;
use zeux_discord::gateway::{Inflater, required_action};
use zeux_discord::model::{self, State};
use zeux_discord::store::{self, SavedUser};
use zeux_plugin::web::{Files, Open, Page, Profile, Seen, host_of};
use zeux_plugin::{AccountCommand, AccountInfo, AfterSave, BoxFuture, Capabilities, Commands, Connector, Ctx, Event, LoginStep, Start, Status};

pub const PROTOCOL: &str = "discord-web";
const HOST: &str = "discord.com";
const HOME: &str = "https://discord.com/channels/@me";
const SIGN_IN: &str = "https://discord.com/login";
/// Messages in a page, as Discord's client asks for them.
const PAGE: usize = 50;
/// A link card's picture, at most this wide or tall.
const CARD_SIDE: u32 = 560;
const SIGNED_OUT: &str = "Discord signed this account out. Remove it here and add it again.";

pub struct DiscordWeb;

impl Connector for DiscordWeb {
    fn protocol(&self) -> &'static str {
        PROTOCOL
    }
    fn capabilities(&self) -> Capabilities {
        // (what Zeux goes by is in plugin.toml)
        Capabilities { name: "Discord (web)".into(), read_only: true, markdown: true, spoilers: true, threads: true, ..Default::default() }
    }
    fn run(&self, ctx: Ctx, start: Start, rx: Commands) -> BoxFuture {
        Box::pin(run(ctx, start, rx))
    }
}

/// Where a chat is on Discord's site. None: nowhere the page should go. A voice channel is one of
/// those: whatever the site does there, nobody asked to be in a call.
fn path_of(st: &State, room: &str) -> Option<String> {
    let path = match (st.chan(room), st.dm(room)) {
        (Some((_, c)), _) if c.is_voice() => return None,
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
}

/// How long after the page ended it's opened again: each time later if it keeps ending.
fn opened_again_in(ended: &Ended, times: u32) -> Duration {
    // (nothing gets out of this computer: Discord doesn't see these tries, and the news should
    // come again as soon as there's a network)
    const NO_NETWORK: [&str; 6] = ["ERR_INTERNET_DISCONNECTED", "ERR_NAME_NOT_RESOLVED", "ERR_NETWORK_CHANGED", "ERR_NETWORK_IO_SUSPENDED", "ERR_ADDRESS_UNREACHABLE", "ERR_PROXY_CONNECTION_FAILED"];
    let ended = match ended {
        // (nor of these)
        Ended::NoBrowser(_) => return Duration::from_secs(30),
        Ended::Page(e) if NO_NETWORK.contains(&e.as_str()) => return Duration::from_secs(30),
        Ended::Page(e) => e,
    };
    // (Discord is down: not one more who keeps knocking)
    let least = if ended.starts_with("HTTP ") { 300 } else { 0 };
    Duration::from_secs((15u64 << times.min(6)).clamp(least, 900))
}

fn open(ctx: &Ctx, url: &str, shown: bool) -> (Page, mpsc::UnboundedReceiver<Seen>) {
    Page::open(Open { profile: Profile::of(ctx).name, url: url.into(), shown, hosts: vec![HOST.into()], title: "Sign in to Discord for Zeux".into() })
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
    let gone = Account { ctx: ctx.clone(), me, files: None, st: None, open: None, thread_key: None, front: false, flush_at: None, typing: HashMap::new(), asked: HashSet::new(), fetches: Arc::new(Semaphore::new(4)), stopped: false }.work(&mut rx).await;
    if gone {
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
    format!("Discord (web) needs the browser plugin, and it isn't there: {why}.")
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
        note: "through Discord's web client, reading only".into(),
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
    let (page, mut seen) = open(ctx, SIGN_IN, true);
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

/// A page of messages that was asked for: the channel, and whether it's older ones.
fn messages_of(url: &str) -> Option<(String, bool)> {
    let rest = url.strip_prefix("https://discord.com/api/")?;
    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
    let mut parts = path.split('/').skip(1);
    let (Some("channels"), Some(channel), Some("messages"), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else { return None };
    let has = |k: &str| query.split('&').any(|p| p.split('=').next() == Some(k));
    // (around a message, or after one: not a piece that fits what's there)
    (!has("around") && !has("after")).then(|| (channel.to_string(), has("before")))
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
    typing: HashMap<String, Instant>,
    /// Links Zeux asked a card for before Discord sent one.
    asked: HashSet<String>,
    fetches: Arc<Semaphore>,
    /// It's offline until the user does something about it (signed out, or it can't be read).
    stopped: bool,
}

fn far() -> Instant {
    Instant::now() + Duration::from_secs(365 * 24 * 3600)
}

impl Account {
    /// Until the account is removed (true) or Zeux closes.
    async fn work(mut self, rx: &mut Commands) -> bool {
        self.status(Status::Connecting);
        let mut crashes = 0;
        loop {
            let (page, mut seen) = open(&self.ctx, HOME, false);
            self.files = Some(page.files());
            let started = Instant::now();
            let mut gateway = Gateway::default();
            let mut begun = false;
            let ended = loop {
                let flush_at = self.flush_at.unwrap_or_else(far);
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
                                // no page that waits for nothing, and asks for new QR codes meanwhile
                                drop(page);
                                return Self::idle(rx).await;
                            }
                        }
                    },
                    cmd = rx.recv() => match cmd {
                        None => return false,
                        Some(AccountCommand::Logout) => {
                            self.ctx.notice("Removed from Zeux. To end this sign-in on Discord's side too: Discord → Settings → Devices.");
                            drop(page);
                            let _ = tokio::time::timeout(Duration::from_secs(5), async { while !matches!(seen.recv().await, None | Some(Seen::Closed)) {} }).await;
                            return true;
                        }
                        Some(c) => self.command(Some(&page), c).await,
                    },
                    _ = sleep_until(flush_at) => self.flush(),
                    _ = sleep_until(typing_at) => {
                        let now = Instant::now();
                        self.typing.retain(|_, t| *t > now);
                        self.send_typing();
                    }
                }
            };
            // the page is opened again
            crashes = if started.elapsed() > Duration::from_secs(300) { 1 } else { crashes + 1 };
            eprintln!("{}: the page ended: {ended:?}", self.ctx.id);
            self.status(Status::Offline(match &ended {
                Ended::Page(e) => format!("Discord's page isn't there ({e}). Opening it again…"),
                Ended::NoBrowser(e) => no_browser(e),
            }));
            // (what it can't get is said at once, so that it's asked for again)
            self.files = None;
            let until = Instant::now() + opened_again_in(&ended, crashes);
            loop {
                tokio::select! {
                    _ = sleep_until(until) => break,
                    cmd = rx.recv() => match cmd {
                        None => return false,
                        Some(AccountCommand::Logout) => return true,
                        Some(c) => self.command(None, c).await,
                    }
                }
            }
        }
    }

    /// Only removing the account is left. true: it was.
    async fn idle(rx: &mut Commands) -> bool {
        while let Some(cmd) = rx.recv().await {
            if let AccountCommand::Logout = cmd {
                return true;
            }
        }
        false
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
        match &s {
            // the page asks for a sign-in: it was ended from another device, or by Discord
            Seen::Address(url) if host_of(url) == Some("discord.com") && url.split(['?', '#']).next().is_some_and(|u| u.ends_with("/login")) => {
                return self.stop(SIGNED_OUT.into());
            }
            Seen::Answer { url, status, .. } if *status >= 400 && url.starts_with(HOME) => {
                return self.stop(format!("Discord didn't let its page open here (HTTP {status}). Zeux leaves it at that: restart it to try once more."));
            }
            Seen::Answer { id, url, status } if *status == 200 => {
                if let Some((channel, older)) = messages_of(url) {
                    match page.body(id).await {
                        Ok(b) => self.page_of(&channel, older, &b),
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

    fn page_of(&mut self, channel: &str, older: bool, body: &[u8]) {
        let (Some(st), Ok(Value::Array(raw))) = (self.st.as_mut(), serde_json::from_slice::<Value>(body)) else { return };
        // (older ones of a chat whose latest weren't seen would leave a hole)
        if older && !st.timelines.contains_key(channel) {
            return;
        }
        st.add_page(channel, &raw, older, PAGE);
        if self.open.as_deref() == Some(channel) {
            self.send_timeline(channel);
        }
    }

    /// The posts of the forum on screen, if there is one.
    fn lay_out_posts(&mut self) {
        let Some(room) = self.open.clone() else { return };
        if self.st.as_mut().is_some_and(|st| st.lay_out_posts(&room)) {
            self.send_timeline(&room);
        }
    }

    async fn event(&mut self, page: &Page, t: &str, d: Value) {
        if let Some(action) = required_action(t, &d) {
            return self.stop(format!("Discord wants something done on this account first ({action}). Do it in the official Discord app, then restart Zeux."));
        }
        match t {
            "READY" => {
                let mut st = State::from_ready(&d);
                // (what the page has already it doesn't ask for again)
                if let Some(old) = self.st.take() {
                    st.keep_posts(old);
                }
                eprintln!("{}: ready ({} servers, {} chats)", self.ctx.id, st.guilds.len(), st.dms.len());
                self.set_me(&st.me);
                let order = st.order.clone();
                self.st = Some(st);
                self.status(Status::Connected);
                self.flush();
                if !order.is_empty() {
                    self.ctx.send(Event::ServerOrder { account: self.ctx.id.clone(), items: order });
                }
                if let Some(room) = self.open.clone() {
                    // (it may be another page than the one the chat was opened in)
                    page.front(self.front);
                    self.go(page, &room).await;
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
                if let Some(ch) = c.timeline.filter(|c| self.open.as_deref() == Some(c.as_str())) {
                    self.send_timeline(&ch);
                }
                if c.posts {
                    self.lay_out_posts();
                }
                if let Some(room) = self.open.clone().filter(|_| c.members) {
                    self.send_members(&room);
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
            self.ctx.send(Event::Servers { account: self.ctx.id.clone(), servers: st.servers(), dms: st.dm_list() });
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
        let Some(tl) = self.st.as_ref().and_then(|s| s.timelines.get(room)) else { return };
        self.ctx.send(Event::Timeline { account: self.ctx.id.clone(), room: self.key_of(room), messages: tl.msgs.iter().map(|m| m.info.clone()).collect(), at_start: tl.at_start });
    }

    fn send_members(&self, room: &str) {
        let Some(st) = &self.st else { return };
        let list = st.chan(room).filter(|(_, c)| c.is_thread()).and_then(|(_, c)| c.parent.clone()).unwrap_or_else(|| room.to_string());
        self.ctx.send(Event::Members { account: self.ctx.id.clone(), room: self.key_of(room), members: st.members(&list), groups: st.mention_groups(room) });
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
        let preview = zeux_plugin::LinkPreview { site: card.site.clone(), title: card.title.clone(), description: card.description.clone(), image: None };
        self.ctx.send(Event::Preview { account: self.ctx.id.clone(), url: url.clone(), preview: Some(preview.clone()) });
        let Some((proxy, w, h)) = card.image else { return };
        let (get, ctx) = (self.getter(cdn::thumbnail(&proxy, w, h, CARD_SIDE)), self.ctx.clone());
        tokio::spawn(async move {
            let Ok(bytes) = get.await else { return };
            let image = tokio::task::spawn_blocking(move || zeux_plugin::media::decode(&bytes, CARD_SIDE).ok()).await.unwrap_or(None);
            if image.is_some() {
                ctx.send(Event::Preview { account: ctx.id.clone(), url, preview: Some(zeux_plugin::LinkPreview { image, ..preview }) });
            }
        });
    }

    /// Fetches from Discord's CDN, a few at a time.
    fn getter(&self, url: String) -> impl Future<Output = Result<Vec<u8>, String>> + Send + 'static {
        let (files, turns) = (self.files, self.fetches.clone());
        async move {
            if !cdn::allowed(&url) {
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
        let Some(path) = self.st.as_ref().and_then(|st| path_of(st, room)) else { return };
        let script = format!("if (location.pathname !== '{path}') {{ history.pushState({{}}, '', '{path}'); dispatchEvent(new PopStateEvent('popstate', {{ state: {{}} }})) }}");
        if let Err(e) = page.run(&script).await {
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
        self.send_members(&room);
        if let Some(st) = self.st.as_mut() {
            st.lay_out_posts(&room);
        }
        self.send_timeline(&room);
        if let Some(page) = page {
            page.front(read);
            self.go(page, &room).await;
        }
    }

    /// Does what the user asks; `page`: if there is one just now.
    async fn command(&mut self, page: Option<&Page>, cmd: AccountCommand) {
        match cmd {
            AccountCommand::Open { room, read } => self.open_room(page, &room, read).await,
            AccountCommand::Close => {
                self.front = false;
                if let Some(page) = page {
                    page.front(false);
                }
            }
            AccountCommand::News { room, most } => {
                let messages = self.st.as_ref().map(|s| s.news(&Self::channel_of(&room), most as usize)).unwrap_or_default();
                if !messages.is_empty() {
                    self.ctx.send(Event::News { account: self.ctx.id.clone(), room, messages });
                }
            }
            AccountCommand::LoadOlder { room } => {
                if let Some(page) = page {
                    self.older(page, &Self::channel_of(&room)).await;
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
            AccountCommand::Media { room, event, full, max_side } => self.media(&room, event, full, max_side),
            AccountCommand::SaveMedia { room, event, path, then } => match self.attachment(&room, &event) {
                Some(a) => self.save(a.url, path, then),
                None => self.ctx.notice("Open the channel again to save that"),
            },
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
            AccountCommand::Send { .. } | AccountCommand::SendFile { .. } | AccountCommand::React { .. } | AccountCommand::Edit { .. } | AccountCommand::Redact { .. } | AccountCommand::Forward { .. } | AccountCommand::Pin { .. } => {
                self.ctx.notice("Zeux only reads this Discord account for now. Write in the Discord app.");
            }
            _ => {}
        }
    }

    /// Scrolls the page's chat up, which makes it load what's before.
    async fn older(&self, page: &Page, room: &str) {
        if self.open.as_deref() != Some(room) || self.st.as_ref().and_then(|s| s.timelines.get(room)).is_none_or(|t| t.at_start) {
            return;
        }
        let script = "(() => { let e = document.querySelector('[data-list-id=\"chat-messages\"]'); while (e && e.scrollHeight <= e.clientHeight + 1) e = e.parentElement; if (!e) return false; e.scrollTop = e.scrollTop === 0 ? 1 : 0; return true })()";
        match page.run(script).await {
            Ok(Value::Bool(true)) => {}
            r => eprintln!("{}: the page's chat couldn't be scrolled: {r:?}", self.ctx.id),
        }
    }

    fn media(&self, room: &str, event: String, full: bool, max_side: u32) {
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
    use serde_json::json;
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
        // reading only: nothing Zeux would offer a button for
        let c = &m.capabilities;
        assert!(c.read_only && !c.reactions && !c.edits && !c.replies);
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
        assert_eq!(m("channels/12/messages?limit=50"), Some(("12".into(), false)));
        assert_eq!(m("channels/12/messages?before=99&limit=50"), Some(("12".into(), true)));
        assert_eq!(m("channels/12/messages?limit=50&around=99"), None);
        assert_eq!(m("channels/12/messages?after=99&limit=50"), None);
        assert_eq!(m("channels/12/messages/pins?limit=50"), None);
        assert_eq!(m("channels/12/pins"), None);
        assert_eq!(m("users/@me"), None);
        assert_eq!(messages_of("https://discord.com.example/api/v9/channels/12/messages"), None);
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
