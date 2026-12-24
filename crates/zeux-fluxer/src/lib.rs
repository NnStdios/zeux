//! Fluxer for Zeux, as a plugin (docs/PLAN.md §9.1): fluxer.app, or a server of one's own.
//!
//! - `api`: requests and files; `model`: what the server sends; `world`: what is known of the
//!   account and how it's shown; here: signing in, the connection the events come on, kept up
//!   and taken up again when it drops, and what Zeux asks for.
//! - Everything goes over TLS, checked with the system's certificate authorities. Zeux never
//!   sees the password: you sign in in a browser and enter a code there. The session's token is
//!   in `account.toml` in the account's folder, which only you can read.
//! - Only Fluxer's own servers are asked for anything: other sites' pictures come through its
//!   proxy, as in its own client.
//! - Written from Fluxer's public documentation of its API; none of its code is here.

mod api;
mod model;
mod world;

use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use reqwest::Method;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_rustls::rustls;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message as Frame;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use zeux_plugin::split::{Limit, split};
use zeux_plugin::*;

use api::{Api, Bytes, Fail, Handoff, percent, smaller, with};
use model::{Channel, Id, Message, NOTES, VOICE_MESSAGE, clean, id, list, read, text};
use world::{Change, FRIEND, PAGE, Saved, Which, World, pack_wave};

/// The longest message Fluxer takes from everyone.
const LONGEST: Limit = Limit { chars: 2000, bytes: 0 };

const FILE: &str = "account.toml";
const PATIENCE: Duration = Duration::from_secs(30);
/// What the UI is shown again waits this long for more to come.
const GAP: Duration = Duration::from_millis(120);
/// What the picture of a link's card is shrunk to.
const CARD: u32 = 480;
/// Results on a page of a search (the server's most), and pages of messages read for one.
const HITS: usize = 25;
/// Pages a search looks through before it asks whether to go on.
const PAGES: usize = 5;
/// Codes a sign-in shows, one after the other: each is good for five minutes.
const CODES: usize = 3;

pub struct Fluxer;

impl Connector for Fluxer {
    fn protocol(&self) -> &'static str {
        "fluxer"
    }

    // (Zeux reads them from plugin.toml)
    fn capabilities(&self) -> Capabilities {
        Capabilities::default()
    }

    fn run(&self, ctx: Ctx, start: Start, rx: Commands) -> BoxFuture {
        Box::pin(run(ctx, start, rx))
    }
}

fn load(dir: &Path) -> Result<Saved, String> {
    let s = std::fs::read_to_string(dir.join(FILE)).map_err(|e| e.to_string())?;
    // (the error would quote the line, and it can be the one with the token)
    toml::from_str(&s).map_err(|_| format!("{FILE} is damaged"))
}

/// Whole or not at all, and nobody else's to read.
fn save(dir: &Path, s: &Saved) -> std::io::Result<()> {
    use std::io::Write;
    let text = toml::to_string(s).map_err(std::io::Error::other)?;
    let tmp = dir.join("account.toml.new");
    let _ = std::fs::remove_file(&tmp);
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let mut f = o.open(&tmp)?;
    f.write_all(text.as_bytes())?;
    f.sync_all()?;
    std::fs::rename(tmp, dir.join(FILE))
}

// ------------------------------------------------------------------ the connection

trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Stream for T {}

type Socket = WebSocketStream<Box<dyn Stream>>;

fn tls() -> Result<tokio_rustls::TlsConnector, String> {
    static CONFIG: OnceLock<Option<Arc<rustls::ClientConfig>>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let mut roots = rustls::RootCertStore::empty();
            roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
            let b = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider())).with_safe_default_protocol_versions().ok()?;
            (!roots.is_empty()).then(|| Arc::new(b.with_root_certificates(roots).with_no_client_auth()))
        })
        .clone()
        .map(tokio_rustls::TlsConnector::from)
        .ok_or_else(|| "this system has no certificate authorities to check the server with".into())
}

async fn socket(address: &str) -> Result<Socket, String> {
    let mut u = reqwest::Url::parse(address).map_err(|e| e.to_string())?;
    u.query_pairs_mut().append_pair("v", "1").append_pair("encoding", "json");
    let host = u.host_str().unwrap_or("").to_string();
    let port = u.port_or_known_default().unwrap_or(443);
    let tcp = TcpStream::connect((host.trim_matches(['[', ']']), port)).await.map_err(|e| format!("can't reach {host}: {e}"))?;
    let _ = tcp.set_nodelay(true);
    let stream: Box<dyn Stream> = if u.scheme() == "wss" {
        let name = rustls::pki_types::ServerName::try_from(host.clone()).map_err(|_| format!("{host} isn't a server's name"))?;
        Box::new(tls()?.connect(name, tcp).await.map_err(|e| format!("no encrypted connection to {host}: {e}"))?)
    } else {
        Box::new(tcp)
    };
    // all there is comes in one message at the start
    let config = WebSocketConfig::default().max_message_size(Some(256 << 20)).max_frame_size(Some(256 << 20));
    let (s, _) = tokio_tungstenite::client_async_with_config(u.as_str(), stream, Some(config)).await.map_err(|e| format!("the server doesn't take the connection: {e}"))?;
    Ok(s)
}

/// Why there is no connection, and whether trying again can change it.
struct No {
    why: String,
    for_good: bool,
}

impl No {
    fn now(why: impl Into<String>) -> No {
        No { why: why.into(), for_good: false }
    }
}

impl From<Fail> for No {
    fn from(f: Fail) -> No {
        No { for_good: f.ended(), why: if f.ended() { "signed out: Fluxer ended this session. Sign in again".into() } else { f.text } }
    }
}

/// Finds the server, says how you are and opens the connection.
async fn open(server: String, token: Secret, tell: Option<Presence>) -> Result<(Api, Socket), No> {
    let go = async {
        let api = Api::find(&server, token).await?;
        // before anyone sees us there: nobody sees "online" first
        if let Some(p) = tell {
            match api.call(Method::PATCH, "/users/@me/settings", Some(status(&p))).await {
                Err(e) if e.ended() => return Err(e.into()),
                _ => {}
            }
        }
        let s = socket(&api.ws).await.map_err(No::now)?;
        Ok((api, s))
    };
    tokio::time::timeout(PATIENCE * 3, go).await.unwrap_or_else(|_| Err(No::now("the server doesn't answer")))
}

fn status(p: &Presence) -> Value {
    let state = match p.state.as_str() {
        s @ ("idle" | "dnd" | "invisible") => s,
        _ => "online",
    };
    let words: String = p.status.trim().chars().take(128).collect();
    json!({"status": state, "custom_status": if words.is_empty() { Value::Null } else { json!({"text": words}) }})
}

fn told(p: &Presence) -> String {
    format!("{}|{}", p.state, p.status.trim())
}

// ------------------------------------------------------------------ what comes back

/// What a request that runs beside the rest ended with.
enum Done {
    Page { channel: Id, which: Which, result: Result<Value, Fail> },
    Sent { channel: Id, id: Id, result: Result<Value, Fail> },
    Last(Value),
    News { channel: Id, most: u32, result: Result<Value, Fail> },
    Pins { channel: Id, result: Result<Value, Fail> },
    Found { channel: Id, id: u32, query: search::Search, result: Result<Value, Fail>, more: String, over: bool, back_to: u64 },
    Notifies(Result<Value, Fail>),
    Chat { what: String, result: Result<Value, Fail> },
    Joined { what: String, result: Result<Value, Fail> },
    Wrote { what: &'static str, result: Result<Value, Fail> },
    Nothing,
}

/// The messages of an answer: a list, or one of pins or of what a search found.
fn messages(v: &Value) -> Vec<Message> {
    match v.get("items").and_then(Value::as_array) {
        Some(pins) => pins.iter().filter_map(|p| p.get("message")).filter_map(|m| read::<Message>(m.clone())).map(|m| Message { pinned: true, ..m }).collect(),
        None => list(Some(v.get("messages").unwrap_or(v))),
    }
}

struct ToSend {
    channel: Id,
    id: Id,
    body: Value,
}

/// What ends a wait or a connection, beside the network.
enum End {
    On,
    Off,
    Logout,
    /// Zeux closes.
    Closed,
}

struct Account {
    ctx: Ctx,
    w: World,
    status: Status,
    shown: Instant,
    /// While there's a connection.
    api: Option<Api>,
    /// Commands of ours for it.
    out: Vec<Value>,
    sends: Option<mpsc::UnboundedSender<ToSend>>,
    done: mpsc::UnboundedSender<Done>,
    /// What's new in the chats that aren't open is asked for one chat at a time.
    one_by_one: Arc<tokio::sync::Semaphore>,
    /// The search whose results are wanted.
    search: Arc<AtomicU32>,
    /// The chat whose server is followed, and how much of its list of people.
    followed: Option<(Id, u64)>,
    /// The connection's session, and the last event of it that came: what was missed is told
    /// when it's taken up again.
    session: String,
    seq: Option<u64>,
}

impl Account {
    fn status(&mut self, s: Status) {
        self.status = s;
        self.account();
    }

    fn account(&self) {
        let s = &self.w.saved;
        self.ctx.send(Event::Account(AccountInfo {
            id: self.ctx.id.clone(),
            protocol: "fluxer",
            handle: s.handle.clone(),
            display_name: if s.name.is_empty() { "Fluxer".into() } else { s.name.clone() },
            avatar: s.avatar.clone(),
            server: s.server.trim_start_matches("https://").into(),
            status: self.status.clone(),
            note: String::new(),
            off: s.off,
        }));
    }

    fn dirty(&self) -> bool {
        let w = &self.w;
        w.list || w.timeline || w.members || w.people || w.save
    }

    /// Shows what changed, not more often than it's worth.
    fn show(&mut self) {
        for e in self.w.events.drain(..) {
            self.ctx.send(e);
        }
        for link in std::mem::take(&mut self.w.cards_ready) {
            self.card(link);
        }
        if let Some((channel, which)) = self.w.again() {
            self.fetch(channel, which);
        }
        if self.dirty() && self.shown.elapsed() >= GAP {
            self.show_now();
        }
    }

    fn show_now(&mut self) {
        self.shown = Instant::now();
        let take = std::mem::take::<bool>;
        if take(&mut self.w.save) {
            if let Err(e) = save(&self.ctx.dir, &self.w.saved) {
                self.ctx.notice(format!("Fluxer: this account's settings can't be saved: {e}"));
            }
            self.account();
        }
        if take(&mut self.w.list) {
            self.ctx.send(self.w.lists());
            // the chat an invitation was to, now that it's in the list
            if let Some(room) = self.w.joining.filter(|c| self.w.get_channel(*c).is_some()) {
                self.w.joining = None;
                self.ctx.send(Event::ChatReady { account: self.ctx.id.clone(), room: room.to_string() });
            }
        }
        if take(&mut self.w.people) {
            self.w.friends().into_iter().for_each(|e| self.ctx.send(e));
        }
        if take(&mut self.w.timeline) {
            self.w.shown().into_iter().for_each(|e| self.ctx.send(e));
        }
        if take(&mut self.w.members) {
            self.w.crowd().into_iter().for_each(|e| self.ctx.send(e));
        }
    }

    /// Runs a request beside the rest; its answer comes back to `finished`. Not without a
    /// connection.
    fn ask<F: Future<Output = Done> + Send + 'static>(&self, f: impl FnOnce(Api) -> F) {
        let Some(api) = self.api.clone() else { return };
        let (f, tx) = (f(api), self.done.clone());
        tokio::spawn(async move {
            let _ = tx.send(f.await);
        });
    }

    fn write(&self, what: &'static str, method: Method, path: String, body: Option<Value>) {
        if self.api.is_none() {
            return self.ctx.notice(format!("Fluxer isn't connected: can't {what}"));
        }
        self.ask(|a| async move { Done::Wrote { what, result: a.call(method, &path, body).await } });
    }

    fn fetch(&self, channel: Id, which: Which) {
        let at = match which {
            Which::Latest => String::new(),
            Which::Before(id) => format!("&before={id}"),
            Which::After(id) => format!("&after={id}"),
            Which::Around(id) => format!("&around={id}"),
        };
        self.ask(|a| async move { Done::Page { result: a.get(&format!("/channels/{channel}/messages?limit={PAGE}{at}")).await, channel, which } });
    }

    fn acknowledge(&self, channel: Id, message: Id) {
        // (that it didn't get there shows as unread on your other devices, no more)
        self.ask(|a| async move {
            let _ = a.call(Method::POST, &format!("/channels/{channel}/messages/{message}/ack"), Some(json!({}))).await;
            Done::Nothing
        });
    }

    fn acknowledge_soon(&mut self, at_once: bool) {
        if let Some((channel, _)) = self.w.ack.take_if(|a| at_once || a.1.elapsed() > Duration::from_secs(1)) {
            if let Some(m) = self.w.read_to(channel) {
                self.acknowledge(channel, m);
            }
        }
    }

    /// The open chat's server tells everything that happens in it (a big one only says that
    /// there is more, else), and who is in the chat.
    fn follow(&mut self) {
        let Some((guild, channel, members)) = self.w.around() else { return };
        let windows = members.div_ceil(100).clamp(1, 10);
        if self.followed != Some((channel, windows)) {
            self.followed = Some((channel, windows));
            let ranges: Vec<Value> = (0..windows).map(|i| json!([i * 100, i * 100 + 99])).collect();
            self.out.push(json!({"op": 14, "d": {"subscriptions": {guild.to_string(): {"active": true, "typing": true, "member_list_channels": {channel.to_string(): ranges}}}}}));
        }
    }

    /// Asks for the names people have in their servers.
    fn strangers(&mut self) {
        while let Some((guild, _)) = self.w.strangers.first().copied() {
            let mut ids = Vec::new();
            self.w.strangers.retain(|(g, u)| {
                let take = *g == guild && ids.len() < 100;
                if take {
                    ids.push(u.to_string());
                }
                !take
            });
            self.out.push(json!({"op": 8, "d": {"guild_id": guild.to_string(), "user_ids": ids}}));
        }
    }

    // -------------------------------------------------------------- a connection

    fn connected(&mut self, api: Api) {
        self.w.media = api.media.clone();
        // one after the other, as they were written
        let (tx, mut rx) = mpsc::unbounded_channel::<ToSend>();
        let (a, done) = (api.clone(), self.done.clone());
        tokio::spawn(async move {
            while let Some(s) = rx.recv().await {
                let result = a.call(Method::POST, &format!("/channels/{}/messages", s.channel), Some(s.body)).await;
                let _ = done.send(Done::Sent { channel: s.channel, id: s.id, result });
            }
        });
        self.sends = Some(tx);
        self.api = Some(api);
        self.followed = None;
        self.out.clear();
    }

    /// Everything there is came, or what was missed.
    fn ready(&mut self) {
        // what was said last in the latest chats with people, for the list
        if let Some(a) = self.api.clone() {
            let (chats, tx) = (self.w.without_last(12), self.done.clone());
            tokio::spawn(async move {
                for c in chats {
                    if let Ok(v) = a.get(&format!("/channels/{c}/messages?limit=1")).await {
                        let _ = tx.send(Done::Last(v));
                    }
                }
            });
        }
        if let Some(room) = self.w.viewing {
            let read = self.w.reading;
            self.open(room, read);
        }
    }

    fn finished(&mut self, d: Done) {
        let account = self.ctx.id.clone();
        match d {
            Done::Page { channel, which, result } => match result {
                Ok(v) => self.w.page(channel, which, Some(messages(&v))),
                Err(e) => {
                    self.w.page(channel, which, None);
                    self.ctx.notice(format!("Couldn't load the messages: {}", e.text));
                    // (else it would say it's loading for good)
                    if which == Which::Latest && self.w.viewed(channel) {
                        self.ctx.send(Event::Timeline { account, room: channel.to_string(), messages: Vec::new(), at_start: true });
                    }
                }
            },
            // (the server's copy, in case the event is late)
            Done::Sent { result: Ok(v), .. } => {
                if let Some(m) = read::<Message>(v) {
                    self.w.said(m);
                }
            }
            Done::Sent { channel, id, result: Err(e) } => self.w.not_sent(channel, id, &e.text),
            Done::Last(v) => messages(&v).into_iter().for_each(|m| self.w.last_said(m)),
            // (it didn't come: the chat's last line is shown)
            Done::News { result: Err(_), .. } => {}
            Done::News { channel, most, result: Ok(v) } => {
                let mut msgs = messages(&v);
                msgs.sort_by(|a, b| a.id.cmp(&b.id));
                self.w.keep(&msgs);
                let new = self.w.news_of(channel, &msgs, most);
                self.ctx.send(Event::News { account, room: channel.to_string(), messages: new });
            }
            Done::Pins { channel, result } => {
                let v = result.unwrap_or_else(|e| {
                    self.ctx.notice(format!("Couldn't load the pinned messages: {}", e.text));
                    Value::Null
                });
                let msgs = messages(&v);
                self.w.keep(&msgs);
                self.ctx.send(Event::Pins { account, room: channel.to_string(), messages: msgs.iter().map(|m| self.w.show(m)).collect(), loading: false });
            }
            Done::Found { channel, id: search, query, result, more, over, back_to } => {
                let (v, mut note) = match result {
                    Ok(v) => (v, String::new()),
                    Err(e) => (Value::Null, format!("The search stopped: {}", e.text)),
                };
                let msgs = messages(&v);
                self.w.keep(&msgs);
                let shown: Vec<MessageInfo> = msgs.iter().map(|m| self.w.show(m)).filter(|m| query.finds(m.into())).collect();
                if note.is_empty() && over && !more.is_empty() && back_to > 0 {
                    note = format!("Looked back to {}", time::brief(back_to));
                }
                self.ctx.send(Event::Found { account, room: channel.to_string(), id: search, messages: shown, rooms: Vec::new(), note, more, done: over });
            }
            Done::Notifies(Ok(v)) => self.w.notifies_now(&v),
            Done::Notifies(Err(e)) => self.ctx.notice(format!("Couldn't change the notifications: {}", e.text)),
            Done::Chat { what, result } => match result.map(read::<Channel>) {
                Ok(Some(c)) if c.id.0 != 0 => {
                    let room = c.id.to_string();
                    self.w.opened(c);
                    self.ctx.send(self.w.lists());
                    self.ctx.send(Event::ChatReady { account, room });
                }
                Err(e) => self.ctx.send(Event::ChatFailed { account, error: format!("{what}: {}", e.text) }),
                Ok(_) => self.ctx.send(Event::ChatFailed { account, error: format!("{what}: no chat with them") }),
            },
            Done::Joined { what, result } => match result {
                Ok(v) => {
                    // (its server comes on the connection, before this or after)
                    self.w.joining = v.get("channel").and_then(|c| id(c, "id").some());
                    self.w.list = true;
                }
                Err(e) => self.ctx.send(Event::ChatFailed { account, error: format!("{what}: {}", e.text) }),
            },
            Done::Wrote { what, result: Err(e) } => self.ctx.notice(format!("Couldn't {what}: {}", e.text)),
            Done::Wrote { .. } | Done::Nothing => {}
        }
    }

    // -------------------------------------------------------------- what Zeux asks

    fn take(&mut self, cmd: Option<AccountCommand>) -> Option<End> {
        match cmd {
            None => Some(End::Closed),
            Some(AccountCommand::Logout) => Some(End::Logout),
            Some(AccountCommand::Connect { on, .. }) => Some(if on { End::On } else { End::Off }),
            Some(c) => {
                self.command(c);
                None
            }
        }
    }

    fn open(&mut self, room: Id, read: bool) {
        self.acknowledge_soon(true);
        if let Some(which) = self.w.open(room, read) {
            if self.api.is_some() {
                self.fetch(room, which);
            } else {
                self.w.page(room, which, None);
            }
        }
        if read {
            if let Some(m) = self.w.read_all(room) {
                self.acknowledge(room, m);
            }
        }
    }

    fn body(id: Id, content: &str, reply: Option<Id>) -> Value {
        // (its nonce: the same message sent twice is one)
        let mut body = json!({"nonce": id.to_string()});
        if !content.is_empty() {
            body["content"] = json!(content);
        }
        if let Some(r) = reply {
            body["message_reference"] = json!({"message_id": r.to_string()});
        }
        body
    }

    /// `content` as the server has it.
    fn say(&mut self, room: Id, content: String, reply: Option<Id>) {
        if content.trim().is_empty() {
            return;
        }
        let body = |id| Self::body(id, &content, reply);
        let id = self.w.sending(room, content.clone(), reply, String::new());
        let sent = self.sends.as_ref().filter(|_| self.api.is_some()).is_some_and(|s| s.send(ToSend { channel: room, id, body: body(id) }).is_ok());
        if !sent {
            self.w.not_sent(room, id, "not connected");
        }
    }

    fn send_file(&mut self, room: Id, path: String, reply: Option<Id>) {
        let id = self.w.sending(room, String::new(), reply, path.clone());
        if self.api.is_none() {
            return self.w.not_sent(room, id, "not connected");
        }
        let up = self.w.going_up(room, id);
        let name = Path::new(&path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
        let body = Self::body(id, "", reply);
        self.ask(|a| async move { Done::Sent { result: a.post_file(&room.to_string(), body, &name, media::mime_of_name(&name), Bytes::file(path).await, json!({}), &up).await, channel: room, id } });
    }

    /// `sound`: the recording, how long it is and its shape.
    fn send_voice(&mut self, room: Id, sound: Arc<(Vec<u8>, u64, Vec<f32>)>, reply: Option<Id>) {
        const NAME: &str = "voice-message.ogg";
        let id = self.w.sending(room, String::new(), reply, NAME.into());
        self.w.recorded(room, id, sound.clone());
        let (file, duration_ms, waveform) = &*sound;
        let file = file.clone();
        if self.api.is_none() {
            return self.w.not_sent(room, id, "not connected");
        }
        let up = self.w.going_up(room, id);
        let mut body = Self::body(id, "", reply);
        body["flags"] = json!(VOICE_MESSAGE);
        let about = json!({"duration": duration_ms.div_ceil(1000).max(1), "waveform": pack_wave(waveform)});
        self.ask(|a| async move { Done::Sent { result: a.post_file(&room.to_string(), body, NAME, "audio/ogg", Bytes::Memory(file), about, &up).await, channel: room, id } });
    }

    fn command(&mut self, cmd: AccountCommand) {
        use AccountCommand as C;
        let answered = |r: Option<String>| r.and_then(|r| Id::of(&r).some());
        match cmd {
            C::Open { room, read } => self.open(Id::of(&room), read),
            C::News { room, most } => {
                let channel = Id::of(&room);
                if let Some(messages) = self.w.news(channel, most) {
                    return self.ctx.send(Event::News { account: self.ctx.id.clone(), room: channel.to_string(), messages });
                }
                let turn = self.one_by_one.clone();
                self.ask(|a| async move {
                    let _turn = turn.acquire_owned().await;
                    Done::News { result: a.get(&format!("/channels/{channel}/messages?limit=10")).await, channel, most }
                });
            }
            C::Close => {
                self.acknowledge_soon(true);
                self.w.reading = false;
            }
            C::LoadOlder { room } => {
                let room = Id::of(&room);
                if let Some(which) = self.api.as_ref().and_then(|_| self.w.older(room)) {
                    self.fetch(room, which);
                }
            }
            C::LoadNewer { room } => {
                let room = Id::of(&room);
                if let Some(which) = self.api.as_ref().and_then(|_| self.w.newer(room)) {
                    self.fetch(room, which);
                }
            }
            C::OpenAt { room, event } => self.fetch(Id::of(&room), Which::Around(Id::of(&event))),
            C::Typing { room, typing } => {
                // (it ends by itself, or with the message)
                if typing && presence().typing {
                    self.ask(|a| async move {
                        let _ = a.call(Method::POST, &format!("/channels/{}/typing", Id::of(&room)), None).await;
                        Done::Nothing
                    });
                }
            }
            C::Send { room, text, reply_to } => {
                let room = Id::of(&room);
                let content = self.w.encode(room, &text, "");
                let mut reply = answered(reply_to);
                for part in split(&content, LONGEST) {
                    self.say(room, part, reply.take());
                }
            }
            C::SendFile { room, path, reply_to } => self.send_file(Id::of(&room), path, answered(reply_to)),
            C::SendVoice { room, file, duration_ms, waveform, reply_to } => self.send_voice(Id::of(&room), Arc::new((file, duration_ms, waveform)), answered(reply_to)),
            C::Resend { room, event } => {
                let room = Id::of(&room);
                let Some(m) = self.w.take_failed(room, Id::of(&event)) else { return };
                let reply = m.message_reference.as_ref().and_then(|r| r.message_id.some());
                let ours = m.ours.unwrap_or_default();
                match (ours.recorded, ours.path) {
                    (Some(sound), _) => self.send_voice(room, sound, reply),
                    (_, path) if !path.is_empty() => self.send_file(room, path, reply),
                    _ => self.say(room, m.content, reply),
                }
            }
            C::Redact { room, event } => {
                if self.w.take_failed(Id::of(&room), Id::of(&event)).is_none() {
                    self.write("delete that message", Method::DELETE, format!("/channels/{room}/messages/{event}"), None);
                }
            }
            C::Edit { room, event, text } => {
                let before = self.w.find(Id::of(&room), Id::of(&event)).map(|m| m.content.clone()).unwrap_or_default();
                let content = self.w.encode(Id::of(&room), &text, &before);
                self.write("change that message", Method::PATCH, format!("/channels/{room}/messages/{event}"), Some(json!({"content": content})));
            }
            C::React { room, event, key } => match self.w.reacting(Id::of(&room), Id::of(&event), &key) {
                Some((emoji, mine)) => {
                    let method = if mine { Method::DELETE } else { Method::PUT };
                    self.write("react to that message", method, format!("/channels/{room}/messages/{event}/reactions/{}/@me", percent(&emoji)), None);
                }
                None => self.ctx.notice(format!("Fluxer has no emoji called {key} here")),
            },
            C::Pin { room, event, pin } => {
                let (what, method) = if pin { ("pin that message", Method::PUT) } else { ("unpin that message", Method::DELETE) };
                self.write(what, method, format!("/channels/{room}/pins/{event}"), None);
            }
            C::Pins { room } => {
                let channel = Id::of(&room);
                if self.api.is_none() {
                    return self.finished(Done::Pins { channel, result: Err(Fail::new("not connected")) });
                }
                self.ask(|a| async move { Done::Pins { result: a.get(&format!("/channels/{channel}/messages/pins?limit=50")).await, channel } });
            }
            C::Forward { room, event, to, comment } => {
                let mut about = json!({"channel_id": room, "message_id": event, "type": 1});
                if let Some(g) = self.w.get_channel(Id::of(&room)).and_then(|c| c.guild_id.some()) {
                    about["guild_id"] = json!(g.to_string());
                }
                for to in to.iter().map(|t| Id::of(t)) {
                    let (about, comment) = (about.clone(), self.w.encode(to, &comment, ""));
                    self.ask(|a| async move {
                        let path = format!("/channels/{to}/messages");
                        let mut result = a.call(Method::POST, &path, Some(json!({"message_reference": about}))).await;
                        if result.is_ok() && !comment.trim().is_empty() {
                            result = a.call(Method::POST, &path, Some(json!({"content": comment}))).await;
                        }
                        Done::Wrote { what: "forward that message", result }
                    });
                }
            }
            C::Search { room, query, id, from } => self.look(Id::of(&room), query, id, from),
            C::StopSearch => self.search.store(0, Ordering::Relaxed),
            C::MarkRead { rooms } => {
                let mut all: Vec<Value> = Vec::new();
                for r in rooms.iter().map(|r| Id::of(r)) {
                    if let Some(m) = self.w.read_all(r) {
                        all.push(json!({"channel_id": r.to_string(), "message_id": m.to_string()}));
                    }
                }
                for some in all.chunks(100) {
                    self.write("mark that as read", Method::POST, "/read-states/ack-bulk".into(), Some(json!({"read_states": some})));
                }
            }
            C::Mute { rooms, muted } => self.notify(&rooms, if muted { Change::Mute } else { Change::Unmute }),
            C::Notify { rooms, mentions_only } => self.notify(&rooms, if mentions_only { Change::Mentions } else { Change::All }),
            C::StartChat { target } => self.start(target.trim().to_string()),
            C::AnswerInvite { room, accept } => {
                let Some(who) = room.strip_prefix(FRIEND).and_then(|w| Id::of(w).some()) else { return };
                if !accept {
                    return self.write("turn down the friend request", Method::DELETE, format!("/users/@me/relationships/{who}"), None);
                }
                let what = self.w.name(who, Id(0));
                self.ask(|a| async move {
                    let mut result = a.call(Method::PUT, &format!("/users/@me/relationships/{who}"), Some(json!({}))).await;
                    if result.is_ok() {
                        result = chat_with(&a, who).await;
                    }
                    Done::Chat { what, result }
                });
            }
            C::ChangeRoom { room, change } => self.change(Id::of(&room), change),
            C::Profile(change) => self.profile(change),
            C::Media { room, event, full, max_side } => self.media(Id::of(&room), event, full, max_side),
            C::Avatar { url } => {
                let (ev, account) = (self.ctx.events.clone(), self.ctx.id.clone());
                let Some(api) = self.api.clone() else { return };
                tokio::spawn(async move {
                    let bytes = api.picture(&url).await.unwrap_or_default();
                    let look = move || (media::decode(&bytes, 128).ok(), media::decode_animation(&bytes, 128).filter(|a| a.frames.len() > 1));
                    let (picture, animation) = tokio::task::spawn_blocking(look).await.unwrap_or_default();
                    ev.send(Event::Avatar { account, url, picture, animation });
                });
            }
            C::SaveAvatar { url, path, then } => self.save(url.replace("size=128", "size=1024"), path, then),
            C::SaveMedia { room, event, path, then } => match self.w.file(Id::of(&room), Id::of(&event)) {
                Some(f) => self.save(f.url, path, then),
                None => self.ctx.notice("Open the chat again to save that"),
            },
            C::StreamUrl { room, event, .. } => {
                let url = self.w.file(Id::of(&room), Id::of(&event)).map(|f| f.url).unwrap_or_default();
                let (ev, account) = (self.ctx.events.clone(), self.ctx.id.clone());
                let Some(api) = self.api.clone().filter(|_| !url.is_empty()) else { return ev.send(Event::StreamUrl { account, event, url: String::new(), header: String::new() }) };
                tokio::spawn(async move {
                    let url = api.fresh(&url).await;
                    ev.send(Event::StreamUrl { account, event, header: api.header_for(&url), url });
                });
            }
            C::Preview { url } => self.card(url),
            _ => {}
        }
    }

    fn notify(&mut self, rooms: &[String], change: Change) {
        if self.api.is_none() {
            return self.ctx.notice("Fluxer isn't connected: can't change the notifications");
        }
        let rooms: Vec<Id> = rooms.iter().map(|r| Id::of(r)).collect();
        for (guild, body) in self.w.notify(&rooms, change) {
            let of = guild.some().map_or("@me".into(), |g| g.to_string());
            self.ask(|a| async move { Done::Notifies(a.call(Method::PATCH, &format!("/users/@me/guilds/{of}/settings"), Some(body)).await) });
        }
    }

    fn chat_failed(&self, error: impl Into<String>) {
        self.ctx.send(Event::ChatFailed { account: self.ctx.id.clone(), error: error.into() });
    }

    /// Someone (by id, or "name#1234"), or an invitation to a server.
    fn start(&mut self, target: String) {
        if target.is_empty() {
            return;
        }
        let Some(api) = &self.api else { return self.chat_failed("not connected") };
        if let Some(code) = invite(&target, &[&api.invite, &api.web]) {
            return self.ask(|a| async move { Done::Joined { result: a.call(Method::POST, &format!("/invites/{}", percent(&code)), Some(json!({}))).await, what: "that invite".into() } });
        }
        let Some(who) = Id::of(&target).some().or_else(|| self.w.who(&target)) else {
            return self.chat_failed(format!("{target}: nobody you know here goes by that. Share a server or be friends on Fluxer first"));
        };
        let what = Some(self.w.name(who, Id(0))).filter(|n| n != "Someone").unwrap_or(target);
        self.ask(|a| async move { Done::Chat { result: chat_with(&a, who).await, what } });
    }

    fn change(&mut self, room: Id, change: RoomChange) {
        let channel = self.w.get_channel(room).cloned();
        match (change, channel) {
            (RoomChange::Remove { who, ban, reason }, Some(c)) if c.guild_id.0 != 0 => {
                if ban {
                    let body = if reason.is_empty() { json!({}) } else { json!({"reason": reason}) };
                    self.write("ban them", Method::PUT, format!("/guilds/{}/bans/{who}", c.guild_id), Some(body));
                } else {
                    self.write("remove them", Method::DELETE, format!("/guilds/{}/members/{who}", c.guild_id), None);
                }
            }
            (RoomChange::Remove { who, .. }, Some(c)) => self.write("remove them", Method::DELETE, format!("/channels/{}/recipients/{who}", c.id), None),
            // (never a server's channel: the same request deletes that, for everyone)
            (RoomChange::Leave, Some(c)) if c.direct() && c.kind != NOTES => self.write("leave", Method::DELETE, format!("/channels/{}", c.id), None),
            (RoomChange::Leave, None) => match self.w.get_guild(room) {
                Some(g) if g.owner_id == self.w.me => self.ctx.notice("You own that server: give it to someone else in Fluxer before you leave"),
                Some(g) => self.write("leave", Method::DELETE, format!("/users/@me/guilds/{}", g.id), None),
                None => {}
            },
            _ => {}
        }
    }

    fn profile(&mut self, change: ProfileChange) {
        let me = || "/users/@me".to_string();
        match change {
            ProfileChange::Name(n) => self.write("change your name", Method::PATCH, me(), Some(json!({"global_name": Some(n.trim()).filter(|n| !n.is_empty())}))),
            ProfileChange::Picture(None) => self.write("remove your picture", Method::PATCH, me(), Some(json!({"avatar": null}))),
            ProfileChange::Picture(Some(path)) => self.ask(|a| async move {
                let put = async {
                    let small = tokio::task::spawn_blocking(move || std::fs::read(&path).map_err(|e| e.to_string()).and_then(|b| media::profile_picture(&b, 512)));
                    let (bytes, mime) = small.await.map_err(|_| Fail::new("the picture can't be read"))?.map_err(Fail::new)?;
                    let packed = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, bytes);
                    a.call(Method::PATCH, "/users/@me", Some(json!({"avatar": format!("data:{mime};base64,{packed}")}))).await
                };
                Done::Wrote { what: "change your picture", result: put.await }
            }),
        }
    }

    /// Looks through a chat's messages, the latest first.
    fn look(&mut self, channel: Id, query: search::Search, id: u32, from: String) {
        self.search.store(id, Ordering::Relaxed);
        let (wanted, tx) = (self.search.clone(), self.done.clone());
        let Some(a) = self.api.clone() else {
            return self.finished(Done::Found { channel, id, query, result: Err(Fail::new("not connected")), more: String::new(), over: true, back_to: 0 });
        };
        tokio::spawn(async move {
            let mut before = Id::of(&from).some().or_else(|| (query.until_ms > 0).then(|| Id::at(query.until_ms))).unwrap_or_default();
            // (without words there's nothing for the server to look for: its history is read)
            let full = if query.words.is_empty() { 100 } else { HITS };
            for page in 1.. {
                let result = if query.words.is_empty() {
                    let at = before.some().map(|b| format!("&before={b}")).unwrap_or_default();
                    a.get(&format!("/channels/{channel}/messages?limit=100{at}")).await
                } else {
                    found(&a, sought(channel, &query, before), &wanted, id).await
                };
                if wanted.load(Ordering::Relaxed) != id {
                    return;
                }
                let ids: Vec<Id> = result.iter().flat_map(messages).map(|m| m.id).collect();
                let oldest = ids.iter().min().copied().unwrap_or_default();
                let back_to = oldest.made();
                // the start of the chat, or of the time that was asked for
                let end = ids.len() < full || oldest == before || (query.since_ms > 0 && back_to < query.since_ms);
                let over = result.is_err() || end || page >= PAGES;
                let more = if end { String::new() } else { oldest.to_string() };
                before = oldest;
                if tx.send(Done::Found { channel, id, query: query.clone(), result, more, over, back_to }).is_err() || over {
                    return;
                }
            }
        });
    }

    // -------------------------------------------------------------- files

    fn media(&self, room: Id, event: String, full: bool, max_side: u32) {
        let (ev, account) = (self.ctx.events.clone(), self.ctx.id.clone());
        let failed = move |ev: &Events, account: String, event: String, error: String| ev.send(Event::Media { account, event, full, picture: None, animation: None, more: false, error });
        let Some((api, f)) = self.api.clone().zip(self.w.file(room, Id::of(&event))) else {
            return failed(&ev, account, event, "it can't be had just now".into());
        };
        tokio::spawn(async move {
            let side = if full { 4096 } else { max_side.max(64) };
            let mut f = f;
            f.url = api.fresh(&f.url).await;
            // a video's first picture; else the file, or a small copy of it
            let url = if f.content_type.starts_with("video/") {
                with(&f.url, &format!("format=webp&width={}", side.min(1280)))
            } else if full {
                f.url.clone()
            } else {
                smaller(&f, side)
            };
            // the still, then the frames when it moves
            let error = match api.picture(&url).await {
                Ok(bytes) => {
                    let (ev, account, event) = (ev.clone(), account.clone(), event.clone());
                    let send = move |picture, animation, more| ev.send(Event::Media { account: account.clone(), event: event.clone(), full, picture, animation, more, error: String::new() });
                    tokio::task::spawn_blocking(move || media::in_steps(&bytes, side, full, send).err()).await.unwrap_or_else(|_| Some("couldn't decode it".into()))
                }
                Err(e) => Some(e),
            };
            if let Some(error) = error {
                failed(&ev, account, event, error);
            }
        });
    }

    fn save(&self, url: String, path: String, then: AfterSave) {
        let (ev, account) = (self.ctx.events.clone(), self.ctx.id.clone());
        let Some(api) = self.api.clone() else { return self.ctx.notice("Fluxer isn't connected: couldn't download it") };
        tokio::spawn(async move {
            let (text, then) = match (api.save(&url, &path).await, then) {
                (Ok(()), AfterSave::Toast) => (format!("Saved to {path}"), AfterSave::Toast),
                (Ok(()), AfterSave::Open) => match open_file(&path) {
                    Ok(()) => (String::new(), AfterSave::Open),
                    Err(e) => (format!("Saved to {path}, but couldn't open it: {e}"), AfterSave::Toast),
                },
                (Ok(()), t) => (String::new(), t),
                (Err(e), _) => (format!("Couldn't download it: {e}"), AfterSave::Toast),
            };
            ev.send(Event::Saved { account, text, path, then });
        });
    }

    /// What a link's page says about itself, as the server found it.
    fn card(&mut self, url: String) {
        let (ev, account) = (self.ctx.events.clone(), self.ctx.id.clone());
        let Some((preview, picture)) = self.w.card(&url) else { return ev.send(Event::Preview { account, url, preview: None }) };
        ev.send(Event::Preview { account: account.clone(), url: url.clone(), preview: Some(preview.clone()) });
        let Some(api) = self.api.clone().filter(|_| !picture.is_empty()) else { return };
        tokio::spawn(async move {
            let Ok(bytes) = api.picture(&picture).await else { return };
            if let Ok(Ok(p)) = tokio::task::spawn_blocking(move || media::decode(&bytes, CARD)).await {
                ev.send(Event::Preview { account, url, preview: Some(LinkPreview { image: Some(p), ..preview }) });
            }
        });
    }
}

async fn chat_with(a: &Api, who: Id) -> Result<Value, Fail> {
    a.call(Method::POST, "/users/@me/channels", Some(json!({"recipient_id": who.to_string()}))).await
}

/// What a search asks the server for.
fn sought(channel: Id, query: &search::Search, before: Id) -> Value {
    // (words with a space in them stay together)
    let (phrases, words): (Vec<&String>, Vec<&String>) = query.words.iter().partition(|w| w.trim().contains(char::is_whitespace));
    let mut body = json!({"scope": "current", "context_channel_id": channel.to_string(), "hits_per_page": HITS, "sort_by": "timestamp", "sort_order": "desc", "include_nsfw": true});
    if !words.is_empty() {
        body["content"] = json!(words.iter().map(|w| w.as_str()).collect::<Vec<_>>().join(" ").chars().take(1024).collect::<String>());
    }
    if !phrases.is_empty() {
        body["exact_phrases"] = json!(phrases.iter().take(10).collect::<Vec<_>>());
    }
    if let Some(b) = before.some() {
        body["max_id"] = json!(b.to_string());
    }
    if query.since_ms > 0 {
        body["min_id"] = json!(Id::at(query.since_ms).to_string());
    }
    body
}

/// A chat nobody searched yet is made ready for it first: the server says to ask again.
async fn found(a: &Api, body: Value, wanted: &AtomicU32, id: u32) -> Result<Value, Fail> {
    for _ in 0..15 {
        let v = a.call(Method::POST, "/search/messages", Some(body.clone())).await?;
        if v.get("indexing").and_then(Value::as_bool) != Some(true) {
            return Ok(v);
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
        if wanted.load(Ordering::Relaxed) != id {
            break;
        }
    }
    Err(Fail::new("Fluxer is still getting this chat ready to be searched: try again in a while"))
}

/// The code of an invitation's address: the server's own short ones, or its client's.
fn invite(s: &str, places: &[&str]) -> Option<String> {
    let s = s.split(['?', '#']).next()?.trim_end_matches('/');
    let bare = |s: &str| s.trim_start_matches("https://").trim_start_matches("http://").to_string();
    let b = bare(s);
    let short = places.iter().chain(&["https://fluxer.gg"]).filter(|p| !p.is_empty()).find_map(|p| b.strip_prefix(&format!("{}/", bare(p))).filter(|c| !c.contains('/')).map(str::to_string));
    let code = b.split_once("/invite/").map(|x| x.1.to_string()).or(short)?;
    (!code.is_empty() && !code.contains('/')).then_some(code)
}

fn open_file(path: &str) -> Result<(), String> {
    let program = if cfg!(windows) { "explorer" } else if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    // (nothing of its on the wire, which is our stdout)
    let run = std::process::Command::new(program).arg(path).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).spawn();
    run.map(|_| ()).map_err(|e| e.to_string())
}

// ------------------------------------------------------------------ an account

/// A code that is shown, to be taken back when the sign-in is given up.
type Shown = Mutex<Option<(Api, Handoff)>>;

/// The session a sign-in gives.
async fn login(ctx: &Ctx, req: LoginRequest, shown: &Shown) -> Result<Saved, String> {
    let LoginRequest::Plugin { method, fields, .. } = req else { return Err("not a Fluxer sign-in".into()) };
    let get = |k: &str| fields.get(k).cloned().unwrap_or_default();
    let server = get("server").0.trim().trim_end_matches('/').to_string();
    let shared = method == "token";
    let token = if shared { Secret(get("token").0.trim().into()) } else { browser(ctx, &server, shown).await? };
    if token.0.is_empty() || token.0.chars().any(|c| c.is_control() || c.is_whitespace() || !c.is_ascii()) {
        return Err("that isn't a session token".into());
    }
    Ok(Saved { server, token, shared, ..Default::default() })
}

/// Signs in with a code that you enter in a browser where you're signed in.
async fn browser(ctx: &Ctx, server: &str, shown: &Shown) -> Result<Secret, String> {
    let step = |step| ctx.send(Event::LoginProgress { account: ctx.id.clone(), protocol: "fluxer", step });
    step(LoginStep::Waiting("Connecting…".into()));
    let api = Api::find(server, Secret::default()).await.map_err(|e| e.text)?;
    let page = api.code_page();
    for n in 0..CODES {
        let h = api.handoff().await.map_err(|e| e.text)?;
        let place = if page.is_empty() { "Sign in to Fluxer in your browser".into() } else { format!("Sign in at {page}") };
        step(LoginStep::Code { code: h.code.clone(), about: format!("{place} and enter this code there.") });
        // (the page is opened once: another code goes in the same one)
        if n == 0 && !page.is_empty() {
            let _ = open_file(&page);
        }
        *shown.lock().unwrap_or_else(|e| e.into_inner()) = Some((api.clone(), h.clone()));
        let token = api.wait_handoff(&h).await;
        *shown.lock().unwrap_or_else(|e| e.into_inner()) = None;
        if let Some(t) = token.map_err(|e| e.text)? {
            step(LoginStep::Waiting("Signing in…".into()));
            return Ok(t);
        }
    }
    Err("nobody entered the code in time".into())
}

/// Ends the session on the server, if it's ours.
async fn end_session(saved: &Saved) {
    if saved.shared || saved.token.0.is_empty() {
        return;
    }
    let _ = tokio::time::timeout(Duration::from_secs(8), async {
        if let Ok(a) = Api::find(&saved.server, saved.token.clone()).await {
            let _ = a.call(Method::POST, "/auth/logout", None).await;
        }
    })
    .await;
}

async fn run(ctx: Ctx, start: Start, mut rx: Commands) {
    let (saved, mut new) = match start {
        Start::Restore => match load(&ctx.dir) {
            Ok(s) => (s, false),
            Err(e) => {
                let status = Status::Offline(format!("signed out: what was saved can't be read ({e})"));
                ctx.send(Event::Account(AccountInfo { id: ctx.id.clone(), protocol: "fluxer", handle: String::new(), display_name: "Fluxer".into(), avatar: String::new(), server: String::new(), status, note: String::new(), off: false }));
                while let Some(c) = rx.recv().await {
                    if let AccountCommand::Logout = c {
                        return ctx.forget();
                    }
                }
                return;
            }
        },
        Start::Login(req) => {
            let shown = Shown::default();
            let signing = login(&ctx, req, &shown);
            tokio::pin!(signing);
            let r = loop {
                tokio::select! {
                    r = &mut signing => break r,
                    c = rx.recv() => match c {
                        None => return ctx.forget(),
                        Some(AccountCommand::Logout) => break Err(String::new()),
                        Some(_) => {}
                    }
                }
            };
            match r {
                Ok(s) => (s, true),
                // given up: nobody can use its code any more
                Err(e) if e.is_empty() => {
                    let left = shown.lock().unwrap_or_else(|e| e.into_inner()).take();
                    if let Some((api, h)) = left {
                        let _ = tokio::time::timeout(Duration::from_secs(5), api.drop_handoff(&h)).await;
                    }
                    ctx.send(Event::LoginFailed { protocol: "fluxer", error: "cancelled".into() });
                    return ctx.forget();
                }
                Err(error) => {
                    ctx.send(Event::LoginFailed { protocol: "fluxer", error });
                    return ctx.forget();
                }
            }
        }
    };
    let (done, mut finished) = mpsc::unbounded_channel();
    let w = World::new(ctx.id.clone(), saved);
    let mut a = Account { ctx: ctx.clone(), w, status: Status::Connecting, shown: Instant::now(), api: None, out: Vec::new(), sends: None, done, one_by_one: Arc::new(tokio::sync::Semaphore::new(1)), search: Arc::default(), followed: None, session: String::new(), seq: None };
    let mut wait = Duration::from_secs(2);
    // why it isn't trying: turned off, or the session is over
    let mut stopped = a.w.saved.off.then(|| "turned off".to_string());
    loop {
        let end = match &stopped {
            Some(why) => {
                a.status(Status::Offline(why.clone()));
                idle(&mut a, &mut rx, &mut finished, None).await
            }
            None => {
                if !new {
                    a.status(Status::Connecting);
                }
                let since = Instant::now();
                let r = session(&mut a, &mut rx, &mut finished, &mut new).await;
                (a.api, a.sends) = (None, None);
                if new {
                    // it never got as far as being an account
                    if let Err(no) = r {
                        ctx.send(Event::LoginFailed { protocol: "fluxer", error: no.why });
                    }
                    end_session(&a.w.saved).await;
                    return ctx.forget();
                }
                match r {
                    Ok(e) => e,
                    Err(no) if no.for_good => {
                        stopped = Some(no.why);
                        continue;
                    }
                    Err(no) => {
                        if since.elapsed() > Duration::from_secs(60) {
                            wait = Duration::from_secs(2);
                        }
                        a.status(Status::Offline(no.why));
                        let e = idle(&mut a, &mut rx, &mut finished, Some(wait)).await;
                        wait = (wait * 2).min(Duration::from_secs(120));
                        e
                    }
                }
            }
        };
        match end {
            End::Closed => {
                if a.w.save {
                    let _ = save(&ctx.dir, &a.w.saved);
                }
                return;
            }
            End::Logout => {
                end_session(&a.w.saved).await;
                return ctx.forget();
            }
            End::On | End::Off => {
                let off = matches!(end, End::Off);
                if a.w.saved.off != off {
                    a.w.saved.off = off;
                    a.w.save = true;
                }
                stopped = off.then(|| "turned off".into());
            }
        }
    }
}

/// Not connected: commands still work on what is known. `wait`: for so long.
async fn idle(a: &mut Account, rx: &mut Commands, finished: &mut mpsc::UnboundedReceiver<Done>, wait: Option<Duration>) -> End {
    let until = tokio::time::Instant::now() + wait.unwrap_or(Duration::from_secs(u32::MAX as u64));
    loop {
        tokio::select! {
            _ = tokio::time::sleep_until(until), if wait.is_some() => return End::On,
            cmd = rx.recv() => if let Some(e) = a.take(cmd) { return e },
            Some(d) = finished.recv() => a.finished(d),
            _ = tokio::time::sleep(GAP), if a.dirty() => {}
        }
        a.show();
    }
}

/// One connection, from opening it to its end: what you asked for that ended it, or why it did.
async fn session(a: &mut Account, rx: &mut Commands, finished: &mut mpsc::UnboundedReceiver<Done>, new: &mut bool) -> Result<End, No> {
    let mut presence = watch_presence();
    let now = presence.borrow_and_update().clone();
    // what Fluxer was last told from elsewhere stays, unless you've said otherwise here since
    let tell = (told(&now) != a.w.saved.told && !(a.w.saved.told.is_empty() && told(&now) == told(&Presence::default()))).then(|| now.clone());
    if tell.is_some() {
        a.w.saved.told = told(&now);
        a.w.save = !*new;
    }
    let opening = open(a.w.saved.server.clone(), a.w.saved.token.clone(), tell);
    tokio::pin!(opening);
    let (api, mut socket) = loop {
        tokio::select! {
            r = &mut opening => break r?,
            cmd = rx.recv() => match a.take(cmd) {
                Some(End::On) | None => {}
                Some(e) => return Ok(e),
            },
            Some(d) = finished.recv() => a.finished(d),
            _ = tokio::time::sleep(GAP), if a.dirty() && !*new => {}
        }
        if !*new {
            a.show();
        }
    };
    a.connected(api);
    let opened = Instant::now();
    let (mut heard, mut beat, mut ready) = (Instant::now(), Instant::now(), false);
    let mut every = Duration::from_secs(41);
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    let r = loop {
        if ready {
            a.follow();
            a.strangers();
        }
        for v in std::mem::take(&mut a.out) {
            match tokio::time::timeout(PATIENCE, socket.send(Frame::text(v.to_string()))).await {
                Ok(Ok(())) => {}
                _ => return Err(No::now("the connection dropped")),
            }
        }
        if !*new {
            a.show();
        }
        tokio::select! {
            f = socket.next() => {
                heard = Instant::now();
                let t = match f {
                    Some(Ok(Frame::Text(t))) => t,
                    Some(Ok(Frame::Close(c))) => break Err(a.closed(c.map_or(0, |c| c.code.into()))),
                    None => break Err(No::now("the connection closed")),
                    Some(Ok(_)) => continue,
                    Some(Err(e)) => break Err(No::now(format!("the connection dropped: {e}"))),
                };
                let mut v: Value = serde_json::from_str(&t).unwrap_or_default();
                match v.get("op").and_then(Value::as_u64) {
                    Some(0) => {
                        clean(&mut v);
                        let (name, d) = (text(&v, "t").to_string(), v.get("d").unwrap_or(&Value::Null));
                        let all = a.w.event(&name, d);
                        if all {
                            a.session = text(d, "session_id").into();
                        }
                        a.seq = v.get("s").and_then(Value::as_u64).or(a.seq);
                        if all || name == "RESUMED" {
                            ready = true;
                            if std::mem::take(new) {
                                a.w.save = true;
                                a.ctx.send(Event::LoggedIn { account: a.ctx.id.clone() });
                            }
                            a.ready();
                            a.status(Status::Connected);
                            a.show_now();
                        }
                    }
                    // it asks whether we're here
                    Some(1) => {
                        beat = Instant::now();
                        a.out.push(json!({"op": 1, "d": a.seq}));
                    }
                    Some(7) => break Err(No::now("Fluxer asked to connect again")),
                    // the session can't be taken up: from the start
                    Some(9) => {
                        a.session.clear();
                        a.seq = None;
                        break Err(No::now("connecting again"));
                    }
                    Some(10) => {
                        if let Some(ms) = v.pointer("/d/heartbeat_interval").and_then(Value::as_u64) {
                            every = Duration::from_millis(ms.clamp(1000, 600_000));
                        }
                        beat = Instant::now();
                        a.hello();
                    }
                    _ => {}
                }
            }
            cmd = rx.recv() => match a.take(cmd) {
                Some(End::On) | None => {}
                Some(e) => break Ok(e),
            },
            Some(d) = finished.recv() => a.finished(d),
            Ok(()) = presence.changed(), if ready => {
                let p = presence.borrow_and_update().clone();
                if a.w.saved.told != told(&p) {
                    a.w.saved.told = told(&p);
                    a.w.save = true;
                    a.write("say how you are", Method::PATCH, "/users/@me/settings".into(), Some(status(&p)));
                }
            }
            _ = tokio::time::sleep(GAP), if a.dirty() && !*new => {}
            _ = tick.tick() => {
                a.w.tick();
                a.acknowledge_soon(false);
                if !ready && opened.elapsed() > PATIENCE * 2 {
                    break Err(No::now("the server doesn't say what there is"));
                }
                // (it answers every heartbeat)
                if heard.elapsed() > every * 2 {
                    break Err(No::now("the server stopped answering"));
                }
                if beat.elapsed() > every.mul_f32(0.8) {
                    beat = Instant::now();
                    a.out.push(json!({"op": 1, "d": a.seq}));
                }
            }
        }
    };
    a.acknowledge_soon(true);
    // a goodbye ends the session: not when it's taken up again in a moment
    if r.is_ok() {
        a.session.clear();
        a.seq = None;
        let _ = tokio::time::timeout(Duration::from_millis(500), socket.close(None)).await;
    }
    r
}

impl Account {
    /// The connection is open: who we are, or which session goes on.
    fn hello(&mut self) {
        let token = &self.w.saved.token.0;
        self.out.push(match (self.session.as_str(), self.seq) {
            ("", _) | (_, None) => {
                self.seq = None;
                let os = match std::env::consts::OS {
                    "linux" => "Linux",
                    "windows" => "Windows",
                    "macos" => "macOS",
                    o => o,
                };
                json!({"op": 2, "d": {"token": token, "properties": {"os": os, "browser": "Zeux", "device": "desktop"}}})
            }
            (s, Some(seq)) => json!({"op": 6, "d": {"token": token, "session_id": s, "seq": seq}}),
        });
    }

    /// What it means that the server closed the connection.
    fn closed(&mut self, code: u16) -> No {
        match code {
            4004 => No { why: "signed out: Fluxer ended this session. Sign in again".into(), for_good: true },
            4012 => No { why: "this Fluxer server speaks a newer version than Zeux knows".into(), for_good: true },
            4008 => No::now("Fluxer has too many connections of yours just now"),
            _ => {
                // (the place in it was wrong: from the start)
                if matches!(code, 1000 | 1001 | 4005 | 4007) {
                    self.session.clear();
                    self.seq = None;
                }
                No::now("the connection closed")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invitations() {
        let at = ["https://fluxer.gg", "https://chat.example.org"];
        for (s, code) in [("https://fluxer.gg/aB3d", "aB3d"), ("fluxer.gg/aB3d/?x=1", "aB3d"), ("https://chat.example.org/invite/aB3d", "aB3d")] {
            assert_eq!(invite(s, &at).as_deref(), Some(code), "{s}");
        }
        for no in ["ana#1234", "https://example.org/x", "fluxer.gg/", "fluxer.gg/a/b", "123456"] {
            assert_eq!(invite(no, &at), None, "{no}");
        }
    }

    #[test]
    fn searches_the_server_takes() {
        let q = search::Search { words: vec!["beta".into(), "release notes".into()], since_ms: 1_700_000_000_000, ..Default::default() };
        let v = sought(Id(5), &q, Id(9));
        assert_eq!((&v["content"], &v["exact_phrases"], &v["max_id"]), (&json!("beta"), &json!(["release notes"]), &json!("9")));
        assert_eq!(Id::of(v["min_id"].as_str().unwrap()).made(), 1_700_000_000_000);
    }

    #[test]
    fn how_you_are() {
        let p = |state: &str, s: &str| Presence { state: state.into(), status: s.into(), ..Default::default() };
        assert_eq!(status(&p("dnd", " in a call ")), json!({"status": "dnd", "custom_status": {"text": "in a call"}}));
        assert_eq!(status(&p("online", "")), json!({"status": "online", "custom_status": null}));
    }

    #[test]
    fn saved_whole_and_private() {
        let dir = std::env::temp_dir().join(format!("zeux-fluxer-save-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let s = Saved { server: "fluxer.app".into(), token: Secret("t\"k".into()), shared: true, ..Default::default() };
        save(&dir, &s).unwrap();
        save(&dir, &s).unwrap();
        let l = load(&dir).unwrap();
        assert_eq!((l.token.0.as_str(), l.shared), ("t\"k", true));
        assert!(!format!("{:?}", l.token).contains("t\"k"));
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(dir.join(FILE)).unwrap().permissions()) & 0o777, 0o600);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Fluxer's own server, without an account: its addresses, a code to sign in with (taken
    /// back at once) and the start of a connection (`cargo test -p zeux-fluxer -- --ignored`).
    #[tokio::test]
    #[ignore = "needs the network"]
    async fn fluxers_own_server() {
        let a = Api::find("fluxer.app", Secret::default()).await.unwrap();
        assert!(a.ws.starts_with("wss://") && a.media.starts_with("https://") && a.code_page().starts_with("https://"));
        let h = a.handoff().await.unwrap();
        assert!(h.code.chars().filter(|c| c.is_ascii_alphanumeric()).count() >= 6);
        a.drop_handoff(&h).await;
        let after = a.wait_handoff(&h).await;
        assert!(!matches!(after, Ok(Some(_))), "it was taken back");
        eprintln!("a code of {} signs, then {after:?}", h.code.len());
        let mut s = socket(&a.ws).await.unwrap();
        let Some(Ok(Frame::Text(t))) = s.next().await else { panic!("no hello") };
        let v: Value = serde_json::from_str(&t).unwrap();
        assert!(v["op"] == 10 && v["d"]["heartbeat_interval"].as_u64().unwrap() > 1000);
    }

    #[test]
    fn the_manifest_is_right() {
        let m = manifest::Manifest::parse(include_str!("../plugin.toml"), Path::new("/p")).unwrap();
        assert_eq!((m.protocol.as_str(), m.login.len()), ("fluxer", 2));
        assert!(m.capabilities.start_chat && m.capabilities.search && m.capabilities.forward && m.capabilities.uploads == Uploads::Any && !m.capabilities.voice);
    }
}
