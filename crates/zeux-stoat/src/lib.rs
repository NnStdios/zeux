//! Stoat (Revolt before) for Zeux, as a plugin (docs/PLAN.md §9.1): stoat.chat, or a server of
//! one's own.
//!
//! - `api`: requests and files; `model`: what the server sends; `world`: what is known of the
//!   account and how it's shown; here: signing in, the connection the events come on, kept up
//!   and made again when it drops, and what Zeux asks for.
//! - Everything goes over TLS, checked with the system's certificate authorities. The password
//!   isn't kept: the session's token is, in `account.toml` in the account's folder, which only
//!   you can read.
//! - Only Stoat's own servers are asked for anything: other sites' pictures come through its
//!   proxy, as in its own client.

mod api;
mod model;
mod world;

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};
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

use api::{Api, Fail, percent};
use model::{Channel, Message, Server, clean, id_at, is_id, list, read};
use world::{FRIEND, PAGE, Saved, Turn, Which, World};

/// The longest message Stoat takes.
const LONGEST: Limit = Limit { chars: 2000, bytes: 0 };

const FILE: &str = "account.toml";
/// The server wants to hear from us every 10 to 30 s.
const PING: Duration = Duration::from_secs(20);
/// Quiet for so long, though it answers every ping: it's gone.
const QUIET: Duration = Duration::from_secs(65);
const PATIENCE: Duration = Duration::from_secs(30);
/// What the UI is shown again waits this long for more to come.
const GAP: Duration = Duration::from_millis(120);
/// How others in a server are (online, their status) is told for 15 minutes after asking.
const SUBSCRIBED: Duration = Duration::from_secs(600);
/// What the picture of a link's card is shrunk to.
const CARD: u32 = 480;
/// Pages a search looks through before it asks whether to go on.
const PAGES: usize = 5;

pub struct Stoat;

impl Connector for Stoat {
    fn protocol(&self) -> &'static str {
        "stoat"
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

async fn socket(address: &str, token: &Secret) -> Result<Socket, String> {
    let mut u = reqwest::Url::parse(address).map_err(|e| e.to_string())?;
    // (what the server leaves out unless it's asked for makes all of it be asked for)
    for what in ["users", "servers", "channels", "members", "emojis", "channel_unreads", "notification_settings"] {
        u.query_pairs_mut().append_pair("ready", what);
    }
    u.query_pairs_mut().append_pair("version", "1").append_pair("format", "json");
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
    let (mut s, _) = tokio_tungstenite::client_async_with_config(u.as_str(), stream, Some(config)).await.map_err(|e| format!("the server doesn't take the connection: {e}"))?;
    s.send(Frame::text(json!({"type": "Authenticate", "token": token.0}).to_string())).await.map_err(|e| e.to_string())?;
    Ok(s)
}

/// Why there is no connection, and whether trying again can change it.
struct No {
    why: String,
    for_good: bool,
}

impl From<Fail> for No {
    fn from(f: Fail) -> No {
        No { for_good: f.ended(), why: f.text }
    }
}

/// Finds the server, checks the session, says how you are and opens the connection.
async fn open(server: String, token: Secret, tell: Option<Presence>) -> Result<(Api, Socket), No> {
    let go = async {
        let api = Api::find(&server, token.clone()).await?;
        api.get("/users/@me").await?;
        // before anyone sees us there: nobody sees "online" first
        if let Some(p) = tell {
            let _ = api.call(Method::PATCH, "/users/@me", Some(status(&p))).await;
        }
        let s = socket(&api.ws, &token).await.map_err(|why| No { why, for_good: false })?;
        Ok((api, s))
    };
    tokio::time::timeout(PATIENCE * 3, go).await.unwrap_or_else(|_| Err(No { why: "the server doesn't answer".into(), for_good: false }))
}

fn status(p: &Presence) -> Value {
    let state = match p.state.as_str() {
        "idle" => "Idle",
        "dnd" => "Busy",
        "invisible" => "Invisible",
        _ => "Online",
    };
    let words: String = p.status.trim().chars().take(128).collect();
    if words.is_empty() { json!({"status": {"presence": state}, "remove": ["StatusText"]}) } else { json!({"status": {"presence": state, "text": words}}) }
}

fn told(p: &Presence) -> String {
    format!("{}|{}", p.state, p.status.trim())
}

// ------------------------------------------------------------------ what comes back

/// What a request that runs beside the rest ended with.
enum Done {
    Page { channel: String, which: Which, result: Result<Value, Fail> },
    Sent { channel: String, id: String, result: Result<Value, Fail> },
    Uploaded { channel: String, id: String, replies: Vec<String>, result: Result<String, Fail> },
    Quote { id: String, result: Result<Value, Fail> },
    Person(Value),
    Crowd { server: String, result: Result<Value, Fail> },
    Last(Value),
    News { channel: String, most: u32, result: Result<Value, Fail> },
    Pins { channel: String, result: Result<Value, Fail> },
    Found { channel: String, id: u32, query: search::Search, result: Result<Value, Fail>, more: String, over: bool, back_to: u64 },
    Unreads(Value),
    Ordering(Value),
    Chat { what: String, result: Result<Value, Fail> },
    Joined { what: String, result: Result<Value, Fail> },
    Wrote { what: &'static str, result: Result<Value, Fail> },
}

/// The messages of an answer (with or without the people beside them).
fn messages(v: &Value) -> Vec<Message> {
    list(Some(v.get("messages").unwrap_or(v)))
}

struct ToSend {
    channel: String,
    id: String,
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
    /// Events of ours for it.
    out: Vec<Value>,
    sends: Option<mpsc::UnboundedSender<ToSend>>,
    done: mpsc::UnboundedSender<Done>,
    /// What's new in the chats that aren't open is asked for one chat at a time.
    one_by_one: Arc<tokio::sync::Semaphore>,
    /// The search whose results are wanted.
    search: Arc<AtomicU32>,
    subscribed: HashMap<String, Instant>,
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
            protocol: "stoat",
            handle: s.handle.clone(),
            display_name: if s.name.is_empty() { "Stoat".into() } else { s.name.clone() },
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
        if self.dirty() && self.shown.elapsed() >= GAP {
            self.show_now();
        }
    }

    fn show_now(&mut self) {
        self.shown = Instant::now();
        let take = std::mem::take::<bool>;
        if take(&mut self.w.save) {
            if let Err(e) = save(&self.ctx.dir, &self.w.saved) {
                self.ctx.notice(format!("Stoat: this account's settings can't be saved: {e}"));
            }
            self.account();
        }
        if take(&mut self.w.list) {
            self.ctx.send(self.w.lists());
        }
        if take(&mut self.w.people) {
            self.w.friends().into_iter().for_each(|e| self.ctx.send(e));
        }
        if take(&mut self.w.timeline) {
            if let Some(e) = self.w.shown() {
                self.ctx.send(e);
            }
            for (channel, id) in std::mem::take(&mut self.w.quotes_wanted) {
                self.ask(|a| async move { Done::Quote { result: a.get(&format!("/channels/{channel}/messages/{id}")).await, id } });
            }
        }
        if take(&mut self.w.members) {
            let (e, want) = self.w.crowd();
            e.into_iter().for_each(|e| self.ctx.send(e));
            if let Some((server, big)) = want {
                if self.api.is_none() {
                    self.w.no_crowd(&server);
                }
                self.ask(|a| async move { Done::Crowd { result: a.get(&format!("/servers/{server}/members?exclude_offline={big}")).await, server } });
            }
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
            return self.ctx.notice(format!("Stoat isn't connected: can't {what}"));
        }
        self.ask(|a| async move { Done::Wrote { what, result: a.call(method, &path, body).await } });
    }

    fn fetch(&self, channel: String, which: Which) {
        let path = format!("/channels/{channel}/messages?include_users=true&limit={PAGE}");
        let path = path
            + &match &which {
                Which::Latest => "&sort=Latest".into(),
                Which::Before(id) => format!("&sort=Latest&before={id}"),
                Which::After(id) => format!("&sort=Oldest&after={id}"),
                Which::Around(id) => format!("&nearby={id}"),
            };
        self.ask(|a| async move { Done::Page { result: a.get(&path).await, channel, which } });
    }

    fn acknowledge(&self, channel: &str, message: &str) {
        let path = format!("/channels/{channel}/ack/{message}");
        // (that it didn't get there shows as unread on your other devices, no more)
        self.ask(|a| async move {
            let _ = a.call(Method::PUT, &path, None).await;
            Done::Person(Value::Null)
        });
    }

    fn acknowledge_soon(&mut self, at_once: bool) {
        if let Some((channel, _)) = self.w.ack.take_if(|a| at_once || a.1.elapsed() > Duration::from_secs(1)) {
            if let Some(m) = self.w.read_to(&channel) {
                self.acknowledge(&channel, &m);
            }
        }
    }

    fn subscribe(&mut self) {
        if !self.w.reading {
            return;
        }
        let Some(server) = self.w.viewing.as_ref().and_then(|c| self.w.get_channel(c)).map(|c| c.server.clone()).filter(|s| !s.is_empty()) else { return };
        if self.subscribed.get(&server).is_none_or(|t| t.elapsed() > SUBSCRIBED) {
            self.out.push(json!({"type": "Subscribe", "server_id": server}));
            self.subscribed.insert(server, Instant::now());
        }
    }

    // -------------------------------------------------------------- a connection

    fn connected(&mut self, api: Api) {
        (self.w.files, self.w.proxy) = (api.files.clone(), api.proxy.clone());
        // one after the other, as they were written
        let (tx, mut rx) = mpsc::unbounded_channel::<ToSend>();
        let (a, done) = (api.clone(), self.done.clone());
        tokio::spawn(async move {
            while let Some(s) = rx.recv().await {
                let result = a.call_once(Method::POST, &format!("/channels/{}/messages", s.channel), Some(s.body), &s.id).await;
                let _ = done.send(Done::Sent { channel: s.channel, id: s.id, result });
            }
        });
        self.sends = Some(tx);
        self.api = Some(api);
        self.subscribed.clear();
        self.out.clear();
    }

    /// Everything there is came.
    fn ready(&mut self, unreads: bool) {
        self.ask(|a| async move { Done::Ordering(a.call(Method::POST, "/sync/settings/fetch", Some(json!({"keys": ["ordering"]}))).await.unwrap_or_default()) });
        if !unreads {
            self.ask(|a| async move { Done::Unreads(a.get("/sync/unreads").await.unwrap_or_default()) });
        }
        // what was said last in the latest chats with people, for the list
        if let Some(a) = self.api.clone() {
            let (chats, tx) = (self.w.without_last(12), self.done.clone());
            tokio::spawn(async move {
                for (c, m) in chats {
                    if let Ok(v) = a.get(&format!("/channels/{c}/messages/{m}")).await {
                        let _ = tx.send(Done::Last(v));
                    }
                }
            });
        }
        if let Some(room) = self.w.viewing.clone() {
            let read = self.w.reading;
            self.open(room, read);
        }
    }

    fn event(&mut self, text_of_it: &str) -> Option<Turn> {
        let mut v: Value = serde_json::from_str(text_of_it).ok()?;
        clean(&mut v);
        let turn = self.w.event(&v);
        if turn == Some(Turn::Ready) {
            self.ready(v.get("channel_unreads").is_some());
        }
        turn
    }

    fn finished(&mut self, d: Done) {
        let id = self.ctx.id.clone();
        match d {
            Done::Page { channel, which, result } => match result {
                Ok(v) => {
                    self.w.came_with(&v);
                    let msgs = messages(&v);
                    self.strangers(&msgs);
                    self.w.page(&channel, &which, Some(msgs));
                }
                Err(e) => {
                    self.w.page(&channel, &which, None);
                    self.ctx.notice(format!("Couldn't load the messages: {}", e.text));
                    // (else it would say it's loading for good)
                    if which == Which::Latest && self.w.viewed(&channel) {
                        self.ctx.send(Event::Timeline { account: id, room: channel, messages: Vec::new(), at_start: true });
                    }
                }
            },
            // (the server's copy, in case the event is late; an id sent twice arrived the first time)
            Done::Sent { result: Ok(v), .. } => {
                if let Some(m) = read::<Message>(v) {
                    self.w.said(m);
                }
            }
            Done::Sent { result: Err(e), .. } if e.kind == "DuplicateNonce" => {}
            Done::Sent { channel, id, result: Err(e) } | Done::Uploaded { channel, id, result: Err(e), .. } => self.w.not_sent(&channel, &id, &e.text),
            Done::Uploaded { channel, id, replies, result: Ok(file) } => self.post(channel, id, String::new(), replies, vec![file]),
            Done::Quote { id, result } => match result {
                Ok(v) => {
                    let m = read::<Message>(v);
                    self.strangers(m.as_slice());
                    self.w.quoted(id, m);
                }
                Err(e) if e.status == 404 || e.kind == "UnknownMessage" => self.w.quoted(id, None),
                Err(_) => {}
            },
            Done::Person(v) => {
                if let Some(u) = read(v) {
                    self.w.user(u);
                    (self.w.timeline, self.w.list) = (true, true);
                }
            }
            Done::Crowd { server, result } => match result {
                Ok(v) => {
                    self.w.came_with(&v);
                    (self.w.members, self.w.timeline) = (true, true);
                }
                Err(_) => self.w.no_crowd(&server),
            },
            Done::Last(v) => {
                if let Some(m) = read::<Message>(v) {
                    self.w.last_said(m);
                }
            }
            // (it didn't come: the chat's last line is shown)
            Done::News { result: Err(_), .. } => {}
            Done::News { channel, most, result: Ok(v) } => {
                self.w.came_with(&v);
                let mut msgs = messages(&v);
                msgs.sort_by(|a, b| a.id.cmp(&b.id));
                self.w.keep(&msgs);
                let new = self.w.news_of(&channel, &msgs, most);
                self.ctx.send(Event::News { account: id, room: channel, messages: new });
            }
            Done::Pins { channel, result } => {
                let v = result.unwrap_or_else(|e| {
                    self.ctx.notice(format!("Couldn't load the pinned messages: {}", e.text));
                    Value::Null
                });
                self.w.came_with(&v);
                let msgs = messages(&v);
                self.w.keep(&msgs);
                self.ctx.send(Event::Pins { account: id, room: channel, messages: msgs.iter().map(|m| self.w.show(m)).collect(), loading: false });
            }
            Done::Found { channel, id: search, query, result, more, over, back_to } => {
                let (v, mut note) = match result {
                    Ok(v) => (v, String::new()),
                    Err(e) => (Value::Null, format!("The search stopped: {}", e.text)),
                };
                self.w.came_with(&v);
                let msgs = messages(&v);
                let shown: Vec<MessageInfo> = msgs.iter().map(|m| self.w.show(m)).filter(|m| query.finds(m.into())).collect();
                let kept: Vec<Message> = msgs.into_iter().filter(|m| shown.iter().any(|s| s.id == m.id)).collect();
                self.w.keep(&kept);
                if note.is_empty() && over && !more.is_empty() && back_to > 0 {
                    note = format!("Looked back to {}", time::brief(back_to));
                }
                self.ctx.send(Event::Found { account: id, room: channel, id: search, messages: shown, rooms: Vec::new(), note, more, done: over });
            }
            Done::Unreads(v) => self.w.unreads(Some(&v)),
            Done::Ordering(v) => self.w.ordering(&v),
            Done::Chat { what, result } => match result.ok().and_then(read::<Channel>).filter(|c| !c.id.is_empty()) {
                Some(mut c) => {
                    let room = c.id.clone();
                    // (one that was closed is listed again now that you want it)
                    c.active = true;
                    self.w.channel(c);
                    self.ctx.send(self.w.lists());
                    self.ctx.send(Event::ChatReady { account: id, room });
                }
                None => self.ctx.send(Event::ChatFailed { account: id, error: format!("{what}: no chat with them, or none that you may start") }),
            },
            Done::Joined { what, result } => match result {
                Ok(v) => {
                    let first = match v.get("server").and_then(|s| read::<Server>(s.clone())) {
                        Some(s) => {
                            let first = s.categories.iter().flat_map(|c| &c.channels).chain(&s.channels).next().cloned();
                            let first = s.channels.first().cloned().or(first);
                            self.w.server_came(s, &v);
                            first
                        }
                        None => {
                            self.w.came_with(&v);
                            v.get("channel").and_then(|c| read::<Channel>(c.clone())).map(|c| {
                                let id = c.id.clone();
                                self.w.channel(c);
                                id
                            })
                        }
                    };
                    self.ctx.send(self.w.lists());
                    if let Some(room) = first {
                        self.ctx.send(Event::ChatReady { account: id, room });
                    }
                }
                Err(e) => self.ctx.send(Event::ChatFailed { account: id, error: format!("{what}: {}", e.text) }),
            },
            Done::Wrote { what, result: Err(e) } => self.ctx.notice(format!("Couldn't {what}: {}", e.text)),
            Done::Wrote { .. } => {}
        }
    }

    fn strangers(&self, msgs: &[Message]) {
        for who in self.w.strangers(msgs).into_iter().take(15) {
            self.ask(|a| async move { Done::Person(a.get(&format!("/users/{who}")).await.unwrap_or_default()) });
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

    fn open(&mut self, room: String, read: bool) {
        self.acknowledge_soon(true);
        if let Some(which) = self.w.open(&room, read) {
            if self.api.is_some() {
                self.fetch(room.clone(), which);
            } else {
                self.w.page(&room, &which, None);
            }
        }
        if read {
            if let Some(m) = self.w.read_all(&room) {
                self.acknowledge(&room, &m);
            }
            self.subscribe();
        }
    }

    /// Puts a message in line to be sent.
    fn post(&mut self, channel: String, id: String, content: String, replies: Vec<String>, attachments: Vec<String>) {
        let mut body = json!({"content": content, "auto_ack": true});
        if !replies.is_empty() {
            body["replies"] = replies.iter().map(|r| json!({"id": r, "mention": true, "fail_if_not_exists": false})).collect();
        }
        if !attachments.is_empty() {
            body["attachments"] = json!(attachments);
        }
        let lost = match self.sends.as_ref().filter(|_| self.api.is_some()) {
            Some(s) => s.send(ToSend { channel: channel.clone(), id: id.clone(), body }).is_err(),
            None => true,
        };
        if lost {
            self.w.not_sent(&channel, &id, "not connected");
        }
    }

    /// `content` as the server has it.
    fn say(&mut self, room: String, content: String, replies: Vec<String>) {
        if content.trim().is_empty() {
            return;
        }
        let id = self.w.sending(&room, content.clone(), replies.clone(), String::new());
        self.post(room, id, content, replies, Vec::new());
    }

    fn send_file(&mut self, room: String, path: String, replies: Vec<String>) {
        let id = self.w.sending(&room, String::new(), replies.clone(), path.clone());
        let Some(api) = &self.api else { return self.w.not_sent(&room, &id, "not connected") };
        let largest = api.largest;
        let up = self.w.going_up(&room, &id);
        self.ask(|a| async move {
            let sent = async {
                let size = tokio::fs::metadata(&path).await.ok().filter(|m| m.is_file()).ok_or_else(|| Fail::new("the file can't be read"))?.len();
                if largest > 0 && size > largest {
                    return Err(Fail::new(format!("the file is too large (the limit is {})", media::size_text(largest))));
                }
                let bytes = details::read(&path).await.map_err(|e| Fail::new(format!("the file can't be read: {e}")))?;
                let name = Path::new(&path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
                a.upload("attachments", &name, media::mime_of_name(&name), &bytes, &up).await
            };
            Done::Uploaded { result: sent.await, channel: room, id, replies }
        });
    }

    /// Stoat has no voice messages of its own: to others it's a sound file.
    fn send_voice(&mut self, room: String, sound: Arc<Vec<u8>>, replies: Vec<String>) {
        const NAME: &str = "voice-message.ogg";
        let id = self.w.sending(&room, String::new(), replies.clone(), NAME.into());
        self.w.recorded(&room, &id, sound.clone());
        if self.api.is_none() {
            return self.w.not_sent(&room, &id, "not connected");
        }
        let up = self.w.going_up(&room, &id);
        self.ask(|a| async move { Done::Uploaded { result: a.upload("attachments", NAME, "audio/ogg", &sound, &up).await, channel: room, id, replies } });
    }

    fn command(&mut self, cmd: AccountCommand) {
        use AccountCommand as C;
        match cmd {
            C::Open { room, read } => self.open(room, read),
            C::News { room, most } => {
                let channel = room;
                if let Some(messages) = self.w.news(&channel, most) {
                    return self.ctx.send(Event::News { account: self.ctx.id.clone(), room: channel, messages });
                }
                let turn = self.one_by_one.clone();
                self.ask(|a| async move {
                    let _turn = turn.acquire_owned().await;
                    Done::News { result: a.get(&format!("/channels/{channel}/messages?include_users=true&limit=10&sort=Latest")).await, channel, most }
                });
            }
            C::Close => {
                self.acknowledge_soon(true);
                self.w.reading = false;
            }
            C::LoadOlder { room } => {
                if let Some(which) = self.api.as_ref().and_then(|_| self.w.older(&room)) {
                    self.fetch(room, which);
                }
            }
            C::LoadNewer { room } => {
                if let Some(which) = self.api.as_ref().and_then(|_| self.w.newer(&room)) {
                    self.fetch(room, which);
                }
            }
            C::OpenAt { room, event } => self.fetch(room, Which::Around(event)),
            C::Typing { room, typing } => {
                if self.api.is_some() && presence().typing {
                    self.out.push(json!({"type": if typing { "BeginTyping" } else { "EndTyping" }, "channel": room}));
                }
            }
            C::Send { room, text, reply_to } => {
                let content = self.w.encode(&room, &text, "");
                let mut replies: Vec<String> = reply_to.into_iter().filter(|r| is_id(r)).collect();
                for part in split(&content, LONGEST) {
                    self.say(room.clone(), part, std::mem::take(&mut replies));
                }
            }
            C::SendFile { room, path, reply_to } => self.send_file(room, path, reply_to.into_iter().filter(|r| is_id(r)).collect()),
            C::SendVoice { room, file, reply_to, .. } => self.send_voice(room, Arc::new(file), reply_to.into_iter().filter(|r| is_id(r)).collect()),
            C::Resend { room, event } => {
                let Some(m) = self.w.take_failed(&room, &event) else { return };
                let ours = m.ours.unwrap_or_default();
                match (ours.recorded, ours.path) {
                    (Some(sound), _) => self.send_voice(room, sound, m.replies),
                    (_, path) if !path.is_empty() => self.send_file(room, path, m.replies),
                    _ => self.say(room, m.content, m.replies),
                }
            }
            C::Redact { room, event } => {
                if self.w.take_failed(&room, &event).is_none() {
                    self.write("delete that message", Method::DELETE, format!("/channels/{room}/messages/{event}"), None);
                }
            }
            C::Edit { room, event, text } => {
                let before = self.w.find(&room, &event).map(|m| m.content.clone()).unwrap_or_default();
                let content = self.w.encode(&room, &text, &before);
                self.write("change that message", Method::PATCH, format!("/channels/{room}/messages/{event}"), Some(json!({"content": content})));
            }
            C::React { room, event, key } => match self.w.reacting(&room, &event, &key) {
                Some((emoji, mine)) => {
                    let method = if mine { Method::DELETE } else { Method::PUT };
                    self.write("react to that message", method, format!("/channels/{room}/messages/{event}/reactions/{}", percent(&emoji)), None);
                }
                None => self.ctx.notice(format!("Stoat has no emoji called {key} here")),
            },
            C::Pin { room, event, pin } => {
                let (what, method) = if pin { ("pin that message", Method::POST) } else { ("unpin that message", Method::DELETE) };
                self.write(what, method, format!("/channels/{room}/messages/{event}/pin"), None);
            }
            C::Pins { room } => {
                let body = json!({"pinned": true, "limit": 100, "sort": "Latest", "include_users": true});
                if self.api.is_none() {
                    self.finished(Done::Pins { channel: room, result: Err(Fail::new("not connected")) });
                    return;
                }
                self.ask(|a| async move { Done::Pins { result: a.call(Method::POST, &format!("/channels/{room}/search"), Some(body)).await, channel: room } });
            }
            C::Search { room, query, id, from } => self.look(room, query, id, from),
            C::StopSearch => self.search.store(0, Ordering::Relaxed),
            C::MarkRead { rooms } => {
                let whole = self.w.whole_servers(&rooms);
                for (server, _) in &whole {
                    self.write("mark the server as read", Method::PUT, format!("/servers/{server}/ack"), None);
                }
                for r in rooms {
                    let told = whole.iter().any(|w| w.1.contains(&r));
                    if let Some(m) = self.w.read_all(&r).filter(|_| !told) {
                        self.acknowledge(&r, &m);
                    }
                }
            }
            C::Mute { rooms, muted } => self.notify(rooms, if muted { "mute" } else { "all" }),
            C::Notify { rooms, mentions_only } => self.notify(rooms, if mentions_only { "mentions" } else { "all" }),
            C::StartChat { target } => self.start(target.trim().to_string()),
            C::AnswerInvite { room, accept } => {
                let Some(who) = room.strip_prefix(FRIEND).map(str::to_string) else { return };
                if !accept {
                    return self.write("turn down the friend request", Method::DELETE, format!("/users/{who}/friend"), None);
                }
                let what = self.w.get_user(&who).map(|u| u.name().to_string()).unwrap_or_default();
                self.ask(|a| async move {
                    let mut result = a.call(Method::PUT, &format!("/users/{who}/friend"), None).await;
                    if result.is_ok() {
                        result = a.get(&format!("/users/{who}/dm")).await;
                    }
                    Done::Chat { what, result }
                });
            }
            C::ChangeRoom { room, change } => self.change(room, change),
            C::Profile(change) => self.profile(change),
            C::Media { room, event, full, max_side } => self.media(room, event, full, max_side),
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
            C::SaveAvatar { url, path, then } => {
                let whole = if url.contains("/proxy?") || url.ends_with("/original") { url } else { format!("{url}/original") };
                self.save(whole, path, then);
            }
            C::SaveMedia { room, event, path, then } => match self.attachment(&room, &event) {
                Some(url) => self.save(url + "/original", path, then),
                None => self.ctx.notice("Open the chat again to save that"),
            },
            C::StreamUrl { room, event, .. } => {
                let url = self.attachment(&room, &event).map(|u| u + "/original").unwrap_or_default();
                self.ctx.send(Event::StreamUrl { account: self.ctx.id.clone(), event, url, header: String::new() });
            }
            C::Preview { url } => self.card(url),
            _ => {}
        }
    }

    fn notify(&mut self, rooms: Vec<String>, how: &str) {
        for r in rooms {
            self.w.saved.notify.insert(r, how.into());
        }
        (self.w.save, self.w.list) = (true, true);
    }

    fn chat_failed(&self, error: impl Into<String>) {
        self.ctx.send(Event::ChatFailed { account: self.ctx.id.clone(), error: error.into() });
    }

    /// Someone (by id, or "name#1234"), or an invitation to a server.
    fn start(&mut self, target: String) {
        if target.is_empty() {
            return;
        }
        if self.api.is_none() {
            return self.chat_failed("not connected");
        }
        if let Some(code) = invite(&target) {
            return self.ask(|a| async move { Done::Joined { result: a.call(Method::POST, &format!("/invites/{}", percent(&code)), None).await, what: "that invite".into() } });
        }
        let Some(who) = Some(target.clone()).filter(|t| is_id(t)).or_else(|| self.w.who(&target)) else {
            return self.chat_failed(format!("{target}: nobody you know here goes by that. Share a server or be friends on Stoat first"));
        };
        let what = self.w.get_user(&who).map(|u| u.name().to_string()).unwrap_or(target);
        self.ask(|a| async move { Done::Chat { result: a.get(&format!("/users/{who}/dm")).await, what } });
    }

    fn change(&mut self, room: String, change: RoomChange) {
        let channel = self.w.get_channel(&room).cloned();
        match (change, channel) {
            (RoomChange::Remove { who, ban, reason }, Some(c)) if !c.server.is_empty() => {
                if ban {
                    let body = if reason.is_empty() { json!({}) } else { json!({"reason": reason}) };
                    self.write("ban them", Method::PUT, format!("/servers/{}/bans/{who}", c.server), Some(body));
                } else {
                    self.write("remove them", Method::DELETE, format!("/servers/{}/members/{who}", c.server), None);
                }
            }
            (RoomChange::Remove { who, .. }, Some(c)) => self.write("remove them", Method::DELETE, format!("/channels/{}/recipients/{who}", c.id), None),
            (RoomChange::Leave, Some(c)) if c.direct() => self.write("leave", Method::DELETE, format!("/channels/{}", c.id), None),
            (RoomChange::Leave, None) => match self.w.server(&room) {
                // (for its owner the same request deletes it, for everyone)
                Some(s) if s.owner == self.w.me => self.ctx.notice("You own that server: leaving would delete it. Do that in Stoat"),
                Some(s) => self.write("leave", Method::DELETE, format!("/servers/{}", s.id), None),
                None => {}
            },
            _ => {}
        }
    }

    fn profile(&mut self, change: ProfileChange) {
        let me = || "/users/@me".to_string();
        match change {
            ProfileChange::Name(n) if n.trim().is_empty() => self.write("change your name", Method::PATCH, me(), Some(json!({"remove": ["DisplayName"]}))),
            ProfileChange::Name(n) => self.write("change your name", Method::PATCH, me(), Some(json!({"display_name": n.trim()}))),
            ProfileChange::Picture(None) => self.write("remove your picture", Method::PATCH, me(), Some(json!({"remove": ["Avatar"]}))),
            ProfileChange::Picture(Some(path)) => self.ask(|a| async move {
                let put = async {
                    let small = tokio::task::spawn_blocking(move || std::fs::read(&path).map_err(|e| e.to_string()).and_then(|b| media::profile_picture(&b, 512)));
                    let (bytes, mime) = small.await.map_err(|_| Fail::new("the picture can't be read"))?.map_err(Fail::new)?;
                    let name = format!("avatar.{}", mime.rsplit('/').next().unwrap_or("png"));
                    let id = a.upload("avatars", &name, mime, &bytes, &upload::Progress::default()).await?;
                    a.call(Method::PATCH, &me(), Some(json!({"avatar": id}))).await
                };
                Done::Wrote { what: "change your picture", result: put.await }
            }),
        }
    }

    /// Looks through a chat's messages, the latest first.
    fn look(&mut self, channel: String, query: search::Search, id: u32, from: String) {
        self.search.store(id, Ordering::Relaxed);
        // the server looks for words in what people wrote only: a chat of who joined and left is read
        let reads = self.w.mostly_told(&channel);
        let (wanted, tx) = (self.search.clone(), self.done.clone());
        let Some(a) = self.api.clone() else {
            return self.finished(Done::Found { channel, id, query, result: Err(Fail::new("not connected")), more: String::new(), over: true, back_to: 0 });
        };
        tokio::spawn(async move {
            // (`from` of a history that's read has a ~ before it)
            let reads = reads || from.starts_with('~');
            let from = from.trim_start_matches('~').to_string();
            let mut before = if !from.is_empty() { from } else if query.until_ms > 0 { id_at(query.until_ms) } else { String::new() };
            let words = phrase(&query.words);
            for page in 1.. {
                let result = if words.is_empty() || reads {
                    let at = if before.is_empty() { String::new() } else { format!("&before={before}") };
                    a.get(&format!("/channels/{channel}/messages?include_users=true&limit=100&sort=Latest{at}")).await
                } else {
                    let mut body = json!({"query": words, "limit": 100, "sort": "Latest", "include_users": true});
                    if !before.is_empty() {
                        body["before"] = json!(before);
                    }
                    a.call(Method::POST, &format!("/channels/{channel}/search"), Some(body)).await
                };
                if wanted.load(Ordering::Relaxed) != id {
                    return;
                }
                let ids: Vec<String> = result.iter().flat_map(messages).map(|m| m.id).collect();
                let oldest = ids.iter().min().cloned().unwrap_or_default();
                let back_to = model::made(&oldest);
                // the start of the chat, or of the time that was asked for
                let end = ids.len() < 100 || oldest == before || (query.since_ms > 0 && back_to < query.since_ms);
                let over = result.is_err() || end || page >= PAGES;
                let more = if end { String::new() } else if reads { format!("~{oldest}") } else { oldest.clone() };
                before = oldest;
                if tx.send(Done::Found { channel: channel.clone(), id, query: query.clone(), result, more, over, back_to }).is_err() || over {
                    return;
                }
            }
        });
    }

    // -------------------------------------------------------------- files

    /// The address of a message's file.
    fn attachment(&self, room: &str, event: &str) -> Option<String> {
        let f = self.w.find(room, event)?.attachments.first()?;
        let url = self.api.as_ref()?.file("attachments", &f.id);
        (!url.is_empty()).then_some(url)
    }

    fn media(&self, room: String, event: String, full: bool, max_side: u32) {
        let (ev, account) = (self.ctx.events.clone(), self.ctx.id.clone());
        let failed = move |ev: &Events, account: String, event: String, error: String| ev.send(Event::Media { account, event, full, picture: None, animation: None, more: false, error });
        let Some((api, url)) = self.api.clone().zip(self.attachment(&room, &event)) else {
            return failed(&ev, account, event, "it can't be had just now".into());
        };
        let url = if full { url + "/original" } else { url };
        tokio::spawn(async move {
            let side = if full { 4096 } else { max_side.max(64) };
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
        let Some(api) = self.api.clone() else { return self.ctx.notice("Stoat isn't connected: couldn't download it") };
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

/// The code of an invitation's address: stoat.chat/invite/…, stt.gg/…, and the old ones.
fn invite(s: &str) -> Option<String> {
    let s = s.split(['?', '#']).next()?.trim_end_matches('/');
    let bare = s.trim_start_matches("https://").trim_start_matches("http://");
    let code = bare.split_once("/invite/").map(|x| x.1).or_else(|| ["stt.gg/", "rvlt.gg/"].iter().find_map(|h| bare.strip_prefix(h)))?;
    (!code.is_empty() && !code.contains('/')).then(|| code.into())
}

/// The words of a search as the server takes them: every one has to be there, 64 letters at most.
fn phrase(words: &[String]) -> String {
    let mut out = String::new();
    for w in words.iter().map(|w| w.replace('"', "")).filter(|w| !w.trim().is_empty()) {
        let next = format!("{}\"{w}\"", if out.is_empty() { "" } else { " " });
        if out.chars().count() + next.chars().count() > 64 {
            break;
        }
        out += &next;
    }
    if out.is_empty() { words.first().map(|w| w.replace('"', "").chars().take(64).collect()).unwrap_or_default() } else { out }
}

fn open_file(path: &str) -> Result<(), String> {
    let program = if cfg!(windows) { "explorer" } else if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    // (nothing of its on the wire, which is our stdout)
    let run = std::process::Command::new(program).arg(path).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).spawn();
    run.map(|_| ()).map_err(|e| e.to_string())
}

// ------------------------------------------------------------------ an account

/// The session a sign-in gives.
async fn login(req: LoginRequest) -> Result<Saved, String> {
    let LoginRequest::Plugin { method, fields, .. } = req else { return Err("not a Stoat sign-in".into()) };
    let get = |k: &str| fields.get(k).cloned().unwrap_or_default();
    let server = get("server").0.trim().trim_end_matches('/').to_string();
    let shared = method == "token";
    let token = if shared {
        Secret(get("token").0.trim().into())
    } else {
        let api = Api::find(&server, Secret::default()).await.map_err(|e| e.text)?;
        api.login(get("email").0.trim(), &get("password"), &get("code").0).await.map_err(|e| e.text)?
    };
    if token.0.is_empty() || token.0.chars().any(|c| c.is_control() || c.is_whitespace() || !c.is_ascii()) {
        return Err("that isn't a session token".into());
    }
    Ok(Saved { server, token, shared, ..Default::default() })
}

/// Ends the session on the server, if it's ours.
async fn end_session(saved: &Saved) {
    if saved.shared || saved.token.0.is_empty() {
        return;
    }
    let _ = tokio::time::timeout(Duration::from_secs(8), async {
        if let Ok(a) = Api::find(&saved.server, saved.token.clone()).await {
            let _ = a.call(Method::POST, "/auth/session/logout", None).await;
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
                ctx.send(Event::Account(AccountInfo { id: ctx.id.clone(), protocol: "stoat", handle: String::new(), display_name: "Stoat".into(), avatar: String::new(), server: String::new(), status, note: String::new(), off: false }));
                while let Some(c) = rx.recv().await {
                    if let AccountCommand::Logout = c {
                        return ctx.forget();
                    }
                }
                return;
            }
        },
        Start::Login(req) => {
            let signing = login(req);
            tokio::pin!(signing);
            let r = loop {
                tokio::select! {
                    r = &mut signing => break r,
                    c = rx.recv() => match c {
                        None => return ctx.forget(),
                        Some(AccountCommand::Logout) => break Err("cancelled".into()),
                        Some(_) => {}
                    }
                }
            };
            match r {
                Ok(s) => (s, true),
                Err(error) => {
                    ctx.send(Event::LoginFailed { protocol: "stoat", error });
                    return ctx.forget();
                }
            }
        }
    };
    let (done, mut finished) = mpsc::unbounded_channel();
    let w = World::new(ctx.id.clone(), saved);
    let mut a = Account { ctx: ctx.clone(), w, status: Status::Connecting, shown: Instant::now(), api: None, out: Vec::new(), sends: None, done, one_by_one: Arc::new(tokio::sync::Semaphore::new(1)), search: Arc::default(), subscribed: HashMap::new() };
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
                        ctx.send(Event::LoginFailed { protocol: "stoat", error: no.why });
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
    // what Stoat was last told from elsewhere stays, unless you've said otherwise here since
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
    let (mut heard, mut pinged, mut ready) = (Instant::now(), Instant::now(), false);
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    let r = loop {
        for v in std::mem::take(&mut a.out) {
            match tokio::time::timeout(PATIENCE, socket.send(Frame::text(v.to_string()))).await {
                Ok(Ok(())) => {}
                _ => return Err(No { why: "the connection dropped".into(), for_good: false }),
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
                    Some(Ok(Frame::Close(_))) | None => break Err("the connection closed".to_string()),
                    Some(Ok(_)) => continue,
                    Some(Err(e)) => break Err(format!("the connection dropped: {e}")),
                };
                match a.event(&t) {
                    Some(Turn::Ready) => {
                        ready = true;
                        if std::mem::take(new) {
                            a.w.save = true;
                            a.ctx.send(Event::LoggedIn { account: a.ctx.id.clone() });
                        }
                        a.status(Status::Connected);
                        a.show_now();
                    }
                    Some(Turn::Ended(why)) => return Err(No { why, for_good: true }),
                    None => {}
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
                    a.write("say how you are", Method::PATCH, "/users/@me".into(), Some(status(&p)));
                }
            }
            _ = tokio::time::sleep(GAP), if a.dirty() && !*new => {}
            _ = tick.tick() => {
                a.w.tick();
                a.acknowledge_soon(false);
                a.subscribe();
                if !ready && opened.elapsed() > PATIENCE * 2 {
                    break Err("the server doesn't say what there is".into());
                }
                if heard.elapsed() > QUIET {
                    break Err("the server stopped answering".into());
                }
                if pinged.elapsed() > PING {
                    pinged = Instant::now();
                    a.out.push(json!({"type": "Ping", "data": 0}));
                }
            }
        }
    };
    // a goodbye, not waited for long
    a.acknowledge_soon(true);
    let _ = tokio::time::timeout(Duration::from_millis(500), socket.close(None)).await;
    r.map_err(|why| No { why, for_good: false })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invitations() {
        assert_eq!(invite("https://stoat.chat/invite/Testers").as_deref(), Some("Testers"));
        assert_eq!(invite("stt.gg/Testers/?x=1").as_deref(), Some("Testers"));
        for no in ["ana#1234", "https://example.org/x", "stt.gg/", "stt.gg/a/b"] {
            assert_eq!(invite(no), None, "{no}");
        }
    }

    #[test]
    fn searches_the_server_takes() {
        let p = |w: &[&str]| phrase(&w.iter().map(|w| w.to_string()).collect::<Vec<_>>());
        assert_eq!(p(&["release notes", "beta"]), "\"release notes\" \"beta\"");
        assert_eq!(p(&[]), "");
        assert!(p(&["a", &"b".repeat(80)]).len() == 3 && p(&["b".repeat(80).as_str()]).len() == 64);
    }

    #[test]
    fn how_you_are() {
        let p = |state: &str, s: &str| Presence { state: state.into(), status: s.into(), ..Default::default() };
        assert_eq!(status(&p("dnd", " in a call ")), json!({"status": {"presence": "Busy", "text": "in a call"}}));
        assert_eq!(status(&p("online", "")), json!({"status": {"presence": "Online"}, "remove": ["StatusText"]}));
    }

    #[test]
    fn saved_whole_and_private() {
        let dir = std::env::temp_dir().join(format!("zeux-stoat-save-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = Saved { server: "stoat.chat".into(), token: Secret("t\"k".into()), shared: true, ..Default::default() };
        s.notify.insert("c".into(), "mute".into());
        save(&dir, &s).unwrap();
        save(&dir, &s).unwrap();
        let l = load(&dir).unwrap();
        assert_eq!((l.token.0.as_str(), l.shared, l.notify["c"].as_str()), ("t\"k", true, "mute"));
        assert!(!format!("{:?}", l.token).contains("t\"k"));
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(dir.join(FILE)).unwrap().permissions()) & 0o777, 0o600);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Stoat's own server, without an account: its addresses, and what it says to a session it
    /// doesn't know (`cargo test -p zeux-stoat -- --ignored`).
    #[tokio::test]
    #[ignore = "needs the network"]
    async fn stoats_own_server() {
        let nobody = Secret("zeux-test-of-no-session".into());
        let a = Api::find("stoat.chat", nobody.clone()).await.unwrap();
        assert!(a.ws.starts_with("wss://") && a.files.starts_with("https://") && a.proxy.starts_with("https://") && a.largest > 0);
        assert!(a.get("/users/@me").await.unwrap_err().ended());
        let mut s = socket(&a.ws, &nobody).await.unwrap();
        let mut w = World::new("stoat/a".into(), Saved::default());
        while let Some(Ok(Frame::Text(t))) = s.next().await {
            if let Some(turn) = w.event(&serde_json::from_str(&t).unwrap()) {
                return assert!(matches!(turn, Turn::Ended(_)), "{turn:?}");
            }
        }
        panic!("it said nothing we know");
    }

    #[test]
    fn the_manifest_is_right() {
        let m = manifest::Manifest::parse(include_str!("../plugin.toml"), Path::new("/p")).unwrap();
        assert_eq!((m.protocol.as_str(), m.login.len()), ("stoat", 2));
        assert!(m.capabilities.start_chat && m.capabilities.search && m.capabilities.uploads == Uploads::Any && m.capabilities.voice_messages && !m.capabilities.voice);
    }
}
