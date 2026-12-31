//! Discord as Zeux runs it, a plugin that has its page in the real browser, which is another
//! (this crate), with a Discord made up on this computer:
//! signed in to in its window, read, written to, called in, scrolled, left in the background, cut off
//! and taken up again, there after a restart, and signed out of. Nothing here ever reaches Discord: in this
//! build every address leads to the test's own server (`fake` in Cargo.toml).
//!
//! `scripts/build-web.ps1 -Test` runs it. A window opens for some seconds: the sign-in's, and later
//! the user's own.

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use rustls::pki_types::PrivateKeyDer;
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use serde_json::{Value, json};
use tungstenite::protocol::CloseFrame;
use tungstenite::{Message as Frame, WebSocket, accept};
use zeux_core::parts::{self, Parts};
use zeux_core::process::ProcessConnector;
use zeux_core::web::Sound;
use zeux_core::*;

const TOKEN: &str = "made.up.t0ken";
const ANA: &str = "201";
const GENERAL: &str = "110";
const DM: &str = "400";
const FORUM: &str = "140";
/// Two of its posts: an old one, which only the forum's own list has, and one that's going on.
const POSTS: [&str; 2] = ["1240000000000000000", "1241000000000000000"];
/// A channel nobody wrote in, one whose messages Discord doesn't give out, and one where the page
/// doesn't even ask for them.
const EMPTY: &str = "105";
const CLOSED: &str = "141";
const SILENT: &str = "142";
/// Two voice channels.
const LOUNGE: &str = "130";
const DEN: &str = "131";
const PICTURE: &str = "https://cdn.discordapp.com/avatars/201/abc.png?size=80";

/// An 8 × 8 PNG.
const DOT: &str = "iVBORw0KGgoAAAANSUhEUgAAAAgAAAAICAIAAABLbSncAAAAEUlEQVR42mOISP2EFTEMLQkA869rwYBglFUAAAAASUVORK5CYII=";

type Tls = StreamOwned<ServerConnection, TcpStream>;

struct Asked {
    host: String,
    what: String,
    head: String,
    body: String,
}

#[derive(Default)]
struct Site {
    /// "The user" has signed in on the page.
    signed_in: AtomicBool,
    /// The page isn't given out any more (403).
    shut: AtomicBool,
    /// How many messages were sent there.
    sent: AtomicU32,
    /// What was asked of anyone but Discord: the browser should have nothing to say to others.
    others: Mutex<Vec<String>>,
}

/// The number of a message in #general, as its id.
fn id(n: u32) -> String {
    format!("12000000000000{n:05}")
}

fn msg(channel: &str, id: &str, text: &str) -> Value {
    json!({"id": id, "channel_id": channel, "type": 0, "content": text, "timestamp": "2026-12-20T12:00:00.000000+00:00", "edited_timestamp": null,
        "author": {"id": ANA, "username": "friend1", "global_name": "Friend One", "avatar": "abc", "discriminator": "0"}, "attachments": [], "embeds": [], "mentions": [], "mention_roles": [], "pinned": false})
}

fn post(id: &str, name: &str, count: u32, archived: bool) -> Value {
    json!({"id": id, "guild_id": "100", "parent_id": FORUM, "owner_id": ANA, "type": 11, "name": name, "message_count": count, "last_message_id": id,
        "thread_metadata": {"archived": archived, "locked": false}})
}

/// An answer in the post that's going on.
fn reply(n: u32) -> String {
    format!("12410000000000{n:05}")
}

/// What was written in a chat, the oldest first: 60 messages in #general, one in the DM, one in the
/// old post, and 80 answers in the other.
fn written(channel: &str) -> Vec<(String, String)> {
    match channel {
        GENERAL => (1..=60).map(|n| (id(n), format!("message {n}"))).collect(),
        DM => vec![("1250000000000000000".into(), "psst".into())],
        _ if channel == POSTS[0] => vec![(channel.into(), "how do I?".into())],
        _ if channel == POSTS[1] => std::iter::once((channel.into(), "it won't start".into())).chain((1..=80).map(|n| (reply(n), format!("answer {n}")))).collect(),
        _ => vec![],
    }
}

/// A page of them, the newest first, as Discord gives it: the last ones, those before a message, or
/// those about one (half of them from before it).
fn messages(path: &str) -> (u16, Value) {
    let (path, query) = path.split_once('?').unwrap_or((path, ""));
    let channel = path.split('/').nth(4).unwrap_or("");
    if channel == CLOSED {
        return (403, json!({"message": "Missing Access", "code": 50001}));
    }
    let get = |k: &str| query.split('&').filter_map(|p| p.split_once('=')).find(|p| p.0 == k).map(|p| p.1.to_string());
    let limit: usize = get("limit").unwrap().parse().unwrap();
    let all = written(channel);
    let (from, to) = match (get("before"), get("around")) {
        (Some(b), _) => {
            let to = all.partition_point(|m| m.0 < b);
            (to.saturating_sub(limit), to)
        }
        (_, Some(a)) => {
            let at = all.partition_point(|m| m.0 < a);
            (at.saturating_sub(limit / 2), (at + limit / 2).min(all.len()))
        }
        _ => (all.len().saturating_sub(limit), all.len()),
    };
    (200, all[from..to].iter().rev().map(|(id, text)| msg(channel, id, text)).collect())
}

/// A message of our own, as Discord has it once it's sent there.
fn ours(channel: &str, id: &str, sent: &Value) -> Value {
    let mut m = msg(channel, id, sent["content"].as_str().unwrap_or(""));
    m["author"] = json!({"id": "200", "username": "tester", "global_name": "Tester", "avatar": null, "discriminator": "0"});
    m["nonce"] = sent["nonce"].clone();
    if let Some(files) = sent["attachments"].as_array() {
        m["attachments"] = files.iter().map(|f| json!({"id": "77", "filename": f["filename"], "size": 5, "url": "https://cdn.discordapp.com/attachments/1/77/x", "proxy_url": "https://media.discordapp.net/attachments/1/77/x"})).collect();
    }
    if let Some(r) = sent["message_reference"]["message_id"].as_str() {
        m["type"] = json!(19);
        m["message_reference"] = json!({"message_id": r, "channel_id": channel});
    }
    m
}

/// The id of the nth message sent there.
fn sent(n: u32) -> String {
    format!("12600000000000{n:05}")
}

/// What becomes of a message the page sends.
fn take(site: &Site, channel: &str, body: &str) -> (u16, Value) {
    let v: Value = serde_json::from_str(body).unwrap_or_default();
    match v["content"].as_str().unwrap_or("") {
        "not here" => return (403, json!({"message": "Cannot send messages in a voice channel", "code": 50008})),
        "are you sure" => return (400, json!({"captcha_key": ["captcha-required"], "captcha_sitekey": "x", "captcha_service": "hcaptcha"})),
        // (its event comes first)
        "slowly" => std::thread::sleep(Duration::from_secs(2)),
        _ => {}
    }
    if v["attachments"][0]["filename"].as_str().is_some_and(|f| f.contains("large")) {
        std::thread::sleep(Duration::from_secs(12));
    }
    (200, ours(channel, &sent(site.sent.fetch_add(1, SeqCst) + 1), &v))
}

/// A GIF of two frames, one pixel each: red, then blue.
fn moving_gif() -> Vec<u8> {
    let frame = |color: u8| [&[0x21, 0xf9, 4, 0, 10, 0, 0, 0, 0x2c, 0, 0, 0, 0, 1, 0, 1, 0, 0, 2, 2][..], &[0x44 + color * 8, 1, 0]].concat();
    [b"GIF89a\x01\x00\x01\x00\x80\x00\x00\xff\x00\x00\x00\x00\xff".to_vec(), frame(0), frame(1), vec![0x3b]].concat()
}

/// One request, answered.
fn answer(mut s: Tls, host: &str, site: &Site, seen: &Sender<Asked>) {
    let (mut all, mut buf) = (Vec::new(), [0u8; 8192]);
    while !all.windows(4).any(|w| w == b"\r\n\r\n") {
        match s.read(&mut buf) {
            Ok(n) if n > 0 => all.extend_from_slice(&buf[..n]),
            _ => return,
        }
    }
    let end = all.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
    let head = String::from_utf8_lossy(&all[..end]).to_string();
    let long = head.to_lowercase().lines().find_map(|l| l.strip_prefix("content-length:")?.trim().parse().ok()).unwrap_or(0);
    while all.len() < end + long {
        match s.read(&mut buf) {
            Ok(n) if n > 0 => all.extend_from_slice(&buf[..n]),
            _ => return,
        }
    }
    let said = String::from_utf8_lossy(&all[end..]).to_string();
    let what = head.lines().next().unwrap_or("").trim_end_matches(" HTTP/1.1").to_string();
    let path = what.split_once(' ').map_or("", |(_, p)| p).to_string();
    let sends = what.strip_prefix("POST /api/v9/channels/").and_then(|p| p.strip_suffix("/messages")).map(str::to_string);
    let _ = seen.send(Asked { host: host.into(), what, head, body: said.clone() });
    let html = include_str!("page.html").as_bytes().to_vec();
    let (status, kind, body) = match path.as_str() {
        _ if host == "media1.tenor.com" => (200, "image/gif", moving_gif()),
        p if p.contains("/gifs/search?q=nothing") => (200, "application/json", b"[]".to_vec()),
        p if p.contains("/gifs/search?") => {
            let found = json!([{"id": "1", "title": "Hello", "url": "https://tenor.com/view/hello-gif-1", "src": "https://media.tenor.com/xt7EN1zO8C4AAAPo/hello.mp4", "gif_src": "https://media1.tenor.com/m/xt7EN1zO8C4AAAAC/hello.gif", "width": 2, "height": 1, "preview": "x"},
                {"id": "2", "title": "Elsewhere", "url": "https://klipy.com/gifs/x", "gif_src": "https://evil.example/x.gif"}]);
            (200, "application/json", found.to_string().into_bytes())
        }
        _ if host == "cdn.discordapp.com" => (200, "image/png", base64::engine::general_purpose::STANDARD.decode(DOT).unwrap()),
        "/made-up/signed-in" => {
            let since = Instant::now();
            while !site.signed_in.load(SeqCst) && since.elapsed() < Duration::from_secs(60) {
                std::thread::sleep(Duration::from_millis(50));
            }
            (200, "text/plain", TOKEN.into())
        }
        _ if sends.is_some() => {
            let (status, answer) = take(site, &sends.unwrap(), &said);
            (status, "application/json", answer.to_string().into_bytes())
        }
        p if p.contains("/messages/pins?") => {
            let mut m = msg(GENERAL, &id(7), "message 7");
            m["pinned"] = json!(true);
            (200, "application/json", json!({"items": [{"pinned_at": "2026-12-21T12:00:00.000000+00:00", "message": m}], "has_more": false}).to_string().into_bytes())
        }
        p if p.contains(&format!("/channels/{FORUM}/threads/search?")) => {
            let found = json!({"threads": [post(POSTS[0], "Old question", 4, true)], "members": [], "has_more": false, "total_results": 1, "first_messages": [msg(POSTS[0], POSTS[0], "how do I?")]});
            (200, "application/json", found.to_string().into_bytes())
        }
        p if p.ends_with(&format!("/channels/{FORUM}/post-data")) => {
            let data = json!({"threads": {POSTS[1]: {"owner": null, "first_message": msg(POSTS[1], POSTS[1], "it won't start")}}});
            (200, "application/json", data.to_string().into_bytes())
        }
        p if p.starts_with("/api/") && p.contains("/messages?") => {
            let (status, said) = messages(p);
            (status, "application/json", said.to_string().into_bytes())
        }
        p if p.starts_with("/api/") => (204, "application/json", Vec::new()),
        "/login" => (200, "text/html", html),
        p if p.starts_with("/channels/") && site.shut.load(SeqCst) => (403, "text/html", b"no".to_vec()),
        p if p.starts_with("/channels/") => (200, "text/html", html),
        _ => (404, "text/plain", Vec::new()),
    };
    let _ = s.write_all(format!("HTTP/1.1 {status} x\r\ncontent-type: {kind}\r\nset-cookie: known=1; Secure; Path=/\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", body.len()).as_bytes());
    let _ = s.write_all(&body);
    s.conn.send_close_notify();
    let _ = s.flush();
}

/// The gateway's side of a connection.
struct Peer {
    ws: WebSocket<Tls>,
    z: zstd::stream::write::Encoder<'static, Vec<u8>>,
}

impl Peer {
    /// What the page says next with this number.
    #[track_caller]
    fn told(&mut self, op: u64) -> Value {
        loop {
            if let Frame::Text(t) = self.ws.read().expect("it says something") {
                let v: Value = serde_json::from_str(&t).unwrap();
                if v["op"] == op {
                    return v["d"].clone();
                }
            }
        }
    }

    /// As Discord packs it: one stream for the whole connection.
    fn say(&mut self, v: Value) {
        self.z.write_all(v.to_string().as_bytes()).unwrap();
        self.z.flush().unwrap();
        let packed = std::mem::take(self.z.get_mut());
        self.ws.send(Frame::binary(packed)).unwrap();
    }

    fn event(&mut self, name: &str, d: Value) {
        self.say(json!({"op": 0, "s": 1, "t": name, "d": d}));
    }

    /// What the page says of us in a call, which everybody is told: the channel ("" for none), and
    /// that we don't speak or hear.
    #[track_caller]
    fn voice(&mut self) -> (String, bool, bool) {
        let d = self.told(4);
        let (room, mute, deaf) = (d["channel_id"].as_str().unwrap_or("").to_string(), d["self_mute"] == true, d["self_deaf"] == true);
        self.we_are(&room, mute, deaf, d["self_stream"] == true, d["self_video"] == true);
        (room, mute, deaf)
    }

    fn we_are(&mut self, room: &str, mute: bool, deaf: bool, shares: bool, films: bool) {
        let (guild, room) = (Some("100").filter(|_| room != DM), Some(room).filter(|r| !r.is_empty()));
        self.event("VOICE_STATE_UPDATE", json!({"guild_id": guild, "channel_id": room, "user_id": "200", "session_id": "made-up-session", "self_mute": mute, "self_deaf": deaf, "self_stream": shares, "self_video": films, "mute": false, "deaf": false}));
    }

    /// Ana calls, or doesn't any longer: `t` is what Discord calls that.
    fn ana_calls(&mut self, t: &str, rings: bool) {
        let ringing: &[&str] = if rings { &["200"] } else { &[] };
        self.event(t, json!({"channel_id": DM, "message_id": "1250000000000000010", "region": "x", "ringing": ringing, "voice_states": [{"channel_id": DM, "user_id": ANA, "session_id": "hers"}]}));
        self.ws.send(Frame::text(json!({"rings": rings.then_some(DM)}).to_string())).unwrap();
    }

    /// A new message, for whoever listens and for the page.
    fn message(&mut self, channel: &str, id: &str, text: &str) {
        self.event("MESSAGE_CREATE", msg(channel, id, text));
        self.ws.send(Frame::text(json!({"channel": channel, "id": id, "content": text}).to_string())).unwrap();
    }
}

#[track_caller]
fn hello(peers: &Receiver<Peer>) -> Peer {
    let mut p = peers.recv_timeout(Duration::from_secs(40)).expect("the page connects");
    p.say(json!({"op": 10, "d": {"heartbeat_interval": 41250}}));
    p
}

/// A connection from the start: everything there is, is told.
#[track_caller]
fn welcome(peers: &Receiver<Peer>) -> Peer {
    let mut p = hello(peers);
    assert_eq!(p.told(2)["token"], TOKEN);
    let mut ready: Value = serde_json::from_str(include_str!("../../zeux-discord/tests/ready.json")).unwrap();
    ready["guilds"][0]["channels"][4]["last_message_id"] = json!(id(60));
    ready["guilds"][0]["channels"].as_array_mut().unwrap().push(json!({"id": FORUM, "type": 15, "name": "help", "position": 9, "parent_id": "120", "permission_overwrites": []}));
    for (channel, name) in [(CLOSED, "closed"), (SILENT, "silent")] {
        ready["guilds"][0]["channels"].as_array_mut().unwrap().push(json!({"id": channel, "type": 0, "name": name, "position": 9, "parent_id": "120", "last_message_id": id(9), "permission_overwrites": []}));
    }
    ready["guilds"][0]["channels"].as_array_mut().unwrap().push(json!({"id": DEN, "type": 2, "name": "Den", "position": 9, "parent_id": "121"}));
    // see, read back, write, attach, react, delete or pin anyone's, join and speak
    ready["guilds"][0]["roles"][0]["permissions"] = json!((1u64 << 10 | 1 << 16 | 1 << 11 | 1 << 15 | 1 << 6 | 1 << 13 | 1 << 20 | 1 << 21).to_string());
    ready["guilds"][0]["threads"] = json!([post(POSTS[1], "Broken", 80, false)]);
    ready["guilds"][0]["threads"][0]["last_message_id"] = json!(reply(80));
    p.event("READY", ready);
    p.ws.send(Frame::text("{}")).unwrap();
    p
}

fn site() -> (Arc<Site>, Receiver<Asked>, Receiver<Peer>) {
    let listen = TcpListener::bind("127.0.0.1:0").unwrap();
    // SAFETY: nothing else runs yet that reads it
    unsafe { std::env::set_var("ZEUX_WEB_FAKE", listen.local_addr().unwrap().port().to_string()) };
    let key = rcgen::generate_simple_self_signed(vec!["discord.com".into()]).unwrap();
    let config = ServerConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider())).with_safe_default_protocol_versions().unwrap();
    let private = PrivateKeyDer::Pkcs8(key.signing_key.serialize_der().into());
    let config = Arc::new(config.with_no_client_auth().with_single_cert(vec![key.cert.der().clone()], private).unwrap());
    let site = Arc::new(Site::default());
    let ((seen_tx, seen), (peer_tx, peers)) = (channel(), channel());
    let shared = site.clone();
    std::thread::spawn(move || {
        for mut s in listen.incoming().flatten() {
            let (config, site, seen, peers) = (config.clone(), shared.clone(), seen_tx.clone(), peer_tx.clone());
            std::thread::spawn(move || {
                let _ = s.set_read_timeout(Some(Duration::from_secs(90)));
                let mut first = [0u8; 1];
                match s.peek(&mut first) {
                    Ok(1) if first[0] == 0x16 => {}
                    Ok(1) => {
                        let mut b = [0u8; 600];
                        let n = s.read(&mut b).unwrap_or(0);
                        site.others.lock().unwrap().push(format!("without TLS: {}", String::from_utf8_lossy(&b[..n])));
                        return;
                    }
                    // (a connection made ahead, and not used)
                    _ => return,
                }
                let mut c = ServerConnection::new(config).unwrap();
                while c.is_handshaking() {
                    if c.complete_io(&mut s).is_err() {
                        return;
                    }
                }
                let host = c.server_name().unwrap_or("(no name)").to_string();
                let mut s = StreamOwned::new(c, s);
                if !["discord.com", "gateway.discord.gg", "cdn.discordapp.com", "media1.tenor.com"].contains(&host.as_str()) {
                    let mut b = [0u8; 600];
                    let n = s.read(&mut b).unwrap_or(0);
                    site.others.lock().unwrap().push(format!("{host}: {}", String::from_utf8_lossy(&b[..n])));
                    return;
                }
                if host == "gateway.discord.gg" {
                    if let Ok(ws) = accept(s) {
                        let _ = peers.send(Peer { ws, z: zstd::stream::write::Encoder::new(Vec::new(), 3).unwrap() });
                    }
                } else {
                    answer(s, &host, &site, &seen);
                }
            });
        }
    });
    (site, seen, peers)
}

/// What was sent to Discord, the next thing in a chat.
#[track_caller]
fn wrote(seen: &Receiver<Asked>, what: &str) -> Value {
    let a = asked(seen, &format!("{what} "));
    assert!(a.head.to_lowercase().contains("x-page: 1"), "{}", a.head);
    serde_json::from_str(&a.body).unwrap_or_default()
}

/// Up to a request that starts so.
#[track_caller]
fn asked(seen: &Receiver<Asked>, start: &str) -> Asked {
    let mut before = Vec::new();
    loop {
        match seen.recv_timeout(Duration::from_secs(20)) {
            Ok(a) if format!("{} ", a.what).starts_with(start) => return a,
            Ok(a) => before.push(a.what),
            Err(_) => panic!("no {start:?} in {before:#?}"),
        }
    }
}

/// What it's called, whatever comes after `start`.
fn asked_like(seen: &Receiver<Asked>, start: &str) -> String {
    loop {
        match seen.recv_timeout(Duration::from_secs(20)) {
            Ok(a) if a.what.starts_with(start) => return a.what,
            Ok(_) => {}
            Err(_) => panic!("no {start:?}"),
        }
    }
}

/// The two plugins' folders with everything they run on, in a new data folder. (Links, not copies:
/// it's 350 MB.)
fn installed(name: &str) -> PathBuf {
    let data = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-{}", std::process::id()));
    install(&data);
    data
}

fn install(data: &Path) {
    let built = std::env::current_exe().unwrap().ancestors().nth(2).unwrap().to_path_buf();
    let link = |from: PathBuf, to: PathBuf| std::fs::hard_link(&from, &to).unwrap_or_else(|e| panic!("{}: {e}", from.display()));
    let folder = |name: &str, manifest: &str, icon: &str| {
        let dir = manifest::plugins_dir(data).join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("plugin.toml"), manifest).unwrap();
        std::fs::write(dir.join("icon.svg"), icon).unwrap();
        dir
    };
    let dir = folder("discord-web", include_str!("../../zeux-discord-web/plugin.toml"), include_str!("../../zeux-discord-web/icon.svg"));
    let program = format!("zeux-discord-web{}", std::env::consts::EXE_SUFFIX);
    link(built.join("examples").join(&program), dir.join(program));
    let dir = folder("web", include_str!("../plugin.toml"), include_str!("../icon.svg"));
    // (as scripts/electron.py laid it out)
    let electron = PathBuf::from(std::env::var("ZEUX_ELECTRON").expect("scripts/build-web.ps1 -Test runs this"));
    let mut all = Vec::new();
    files(&electron, &mut all);
    for f in all {
        let to = dir.join("browser").join(f.strip_prefix(&electron).unwrap());
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        link(f, to);
    }
    link(PathBuf::from(env!("CARGO_BIN_EXE_zeux-web")), dir.join(format!("zeux_web{}", std::env::consts::EXE_SUFFIX)));
}

struct Zeux(Hub, VecDeque<Event>);

/// What Zeux finds in its folder: the two.
fn plugins(data: &Path) -> [manifest::Manifest; 2] {
    let (found, bad) = manifest::find(data);
    assert!(bad.is_empty(), "{bad:?}");
    found.try_into().unwrap()
}

impl Zeux {
    fn start(data: &Path) -> Zeux {
        let ([discord, web], parts) = (plugins(data), Arc::new(Parts::default()));
        assert!(web.part && !discord.part);
        let all: Vec<Box<dyn Connector>> = vec![Box::new(ProcessConnector::new(discord.plugin(data)).with(&parts)), parts.add(web.plugin(data))];
        Zeux(Hub::start(Some(data.to_path_buf()), all, vec![], || {}), VecDeque::new())
    }

    fn login(&self, data: &Path) {
        self.0.send(Command::Login(plugins(data)[0].login(0, &[]).unwrap()));
    }

    #[track_caller]
    fn wait<T>(&mut self, mut f: impl FnMut(Event) -> Option<T>) -> T {
        let mut seen = Vec::new();
        for _ in 0..8000 {
            self.1.extend(self.0.drain());
            while let Some(e) = self.1.pop_front() {
                let mut said = format!("{e:?}");
                // what only the page has to know doesn't come to Zeux
                assert!(!said.contains(TOKEN), "{said}");
                said.truncate(said.char_indices().nth(400).map_or(said.len(), |(i, _)| i));
                seen.push(said);
                if let Some(t) = f(e) {
                    return t;
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("it didn't come; there was {seen:#?}");
    }

    #[track_caller]
    fn offline(&mut self, why: &str) {
        self.wait(|e| matches!(e, Event::Account(a) if matches!(&a.status, Status::Offline(w) if w.contains(why))).then_some(()));
    }
}

fn connected(e: Event) -> Option<String> {
    match e {
        Event::Account(a) if a.status == Status::Connected && a.display_name == "Tester" => Some(a.id),
        _ => None,
    }
}

/// The chat on screen: how many messages, its first and last, and whether it begins there.
fn chat(e: Event, room: &str) -> Option<(usize, String, String, bool)> {
    match e {
        Event::Timeline { room: r, messages, at_start, .. } if r == room && !messages.is_empty() => Some((messages.len(), messages[0].text.clone(), messages.last()?.text.clone(), at_start)),
        _ => None,
    }
}

fn is(n: usize, first: &str, last: &str, at_start: bool) -> impl Fn((usize, String, String, bool)) -> Option<()> {
    let want = (n, first.to_string(), last.to_string(), at_start);
    move |c| (c == want).then_some(())
}

/// The call, once it's so.
#[track_caller]
fn call(z: &mut Zeux, so: impl Fn(&VoiceStatus) -> bool) {
    z.wait(|e| matches!(e, Event::Voice { status, .. } if so(&status)).then_some(()));
}

/// Calls: the page joins and leaves them, and has the microphone only in one.
fn calls(z: &mut Zeux, p: &mut Peer, peers: &Receiver<Peer>, seen: &Receiver<Asked>, account: &str) {
    let send = |z: &Zeux, cmd| z.0.send(Command::Account { account: account.into(), cmd });
    let hush = |z: &Zeux, mute, deaf| send(z, AccountCommand::SelfState { mute, deaf });
    let join = |z: &Zeux, room: &str, mute| {
        send(z, AccountCommand::Join { channel: room.into() });
        hush(z, mute, false);
        send(z, AccountCommand::Voice { on: true });
    };
    let is = |room: &str, mute, deaf| (room.to_string(), mute, deaf);
    let (out, on) = (is("", true, false), |s: &VoiceStatus| s.on);

    // with the microphone off: nobody hears a word
    join(z, LOUNGE, true);
    call(z, |s| s.waiting && !s.on);
    assert_eq!(p.voice(), is(LOUNGE, true, false));
    call(z, on);
    hush(z, false, false);
    assert_eq!(p.voice(), is(LOUNGE, false, false));
    // no sound: the microphone goes off first
    hush(z, true, true);
    assert_eq!([p.voice(), p.voice()], [is(LOUNGE, true, false), is(LOUNGE, true, true)]);
    hush(z, false, false);
    assert_eq!([p.voice(), p.voice()], [is(LOUNGE, true, false), is(LOUNGE, false, false)]);

    // the page doesn't take the shortcut: it has a switch for it too
    let numb = |p: &mut Peer, n: u8| p.ws.send(Frame::text(json!({"numb": n}).to_string())).unwrap();
    numb(p, 1);
    hush(z, true, false);
    assert_eq!(p.voice(), is(LOUNGE, true, false));
    // nor that: the call goes on all the same, and the user is told
    numb(p, 0);
    hush(z, false, false);
    assert_eq!(p.voice(), is(LOUNGE, false, false));
    numb(p, 2);
    hush(z, true, false);
    z.wait(|e| {
        assert!(!matches!(&e, Event::Voice { status, .. } if !status.on), "the call was left");
        matches!(e, Event::Notice { text, .. } if text.contains("Nobody hears you")).then_some(())
    });
    numb(p, 0);
    hush(z, false, false);

    // meanwhile everything else goes on
    send(z, AccountCommand::Send { room: GENERAL.into(), text: "from a call".into(), reply_to: None });
    assert_eq!(wrote(seen, &format!("POST /api/v9/channels/{GENERAL}/messages"))["content"], "from a call");

    // to another channel: out of the one, into the other
    send(z, AccountCommand::Join { channel: DEN.into() });
    assert_eq!([p.voice().0, p.voice().0], ["", DEN]);
    call(z, on);
    // somebody moves us back, and somebody puts us out
    p.we_are(LOUNGE, false, false, false, false);
    p.we_are("", false, false, false, false);
    call(z, |s| s.error.contains("Discord ended it"));
    assert_eq!(p.voice(), out);
    // out of the call the page can't have the microphone (nor could it before the first)
    asked(seen, "GET /made-up/refused/audio/NotAllowedError");

    // a call doesn't wait for a file on its way
    let file = std::env::temp_dir().join(format!("zeux large {}.txt", std::process::id()));
    std::fs::write(&file, "hello").unwrap();
    send(z, AccountCommand::SendFile { room: GENERAL.into(), path: file.to_string_lossy().into(), reply_to: None });
    wrote(seen, &format!("POST /api/v9/channels/{GENERAL}/messages"));
    join(z, LOUNGE, false);
    assert_eq!(p.voice(), is(LOUNGE, false, false));
    let sent = |e: Event| matches!(e, Event::Timeline { room, messages, .. } if room == GENERAL && messages.last().is_some_and(|m| !m.pending && !m.failed && m.file_name.contains("large"))).then_some(());
    z.wait(|e| {
        assert!(!matches!(&e, Event::Timeline { .. } if sent(e.clone()).is_some()), "the file was there first");
        matches!(e, Event::Voice { status, .. } if status.on).then_some(())
    });
    z.wait(sent);
    let _ = std::fs::remove_file(&file);

    // the user leaves
    send(z, AccountCommand::Voice { on: false });
    assert_eq!(p.voice(), out);
    call(z, |s| *s == VoiceStatus::default());

    // a call on the phone ends the one here
    join(z, LOUNGE, true);
    assert_eq!(p.voice().0, LOUNGE);
    call(z, on);
    p.event("VOICE_STATE_UPDATE", json!({"guild_id": "100", "channel_id": DEN, "user_id": "200", "session_id": "the phone", "self_mute": false, "self_deaf": false}));
    call(z, |s| s.error.contains("another device"));
    assert_eq!(p.voice(), out);

    direct_calls(z, p, seen, account);

    // the page doesn't leave: it's closed, and another one opened
    join(z, LOUNGE, true);
    p.voice();
    call(z, on);
    p.ws.send(Frame::text(json!({"stuck": true}).to_string())).unwrap();
    send(z, AccountCommand::Voice { on: false });
    *p = welcome(peers);
    z.wait(connected);
}

/// Calls in a DM: ours, one that's taken, one that isn't, and one that stops ringing.
fn direct_calls(z: &mut Zeux, p: &mut Peer, seen: &Receiver<Asked>, account: &str) {
    let send = |z: &Zeux, cmd| z.0.send(Command::Account { account: account.into(), cmd });
    let rings = |z: &mut Zeux, so: bool| z.wait(|e| matches!(e, Event::Ring { room, on, .. } if room == DM && on == so).then_some(()));
    let there = |z: &mut Zeux, who: &[&str]| z.wait(|e| matches!(e, Event::Servers { dms, .. } if dms.iter().any(|d| d.room == DM && d.call.iter().map(|u| &u.name).eq(who))).then_some(()));
    let call_her = |z: &Zeux| {
        send(z, AccountCommand::Join { channel: DM.into() });
        send(z, AccountCommand::SelfState { mute: false, deaf: false });
        send(z, AccountCommand::Voice { on: true });
    };
    let done = |how: &str| format!("GET /made-up/call/{DM}/{how}");
    let (on, out) = (|s: &VoiceStatus| s.on, ("".to_string(), true, false));

    // the user calls
    call_her(z);
    asked(seen, &done("begun"));
    assert_eq!(p.voice(), (DM.to_string(), false, false));
    call(z, on);
    p.event("VOICE_STATE_UPDATE", json!({"guild_id": null, "channel_id": DM, "user_id": ANA, "session_id": "hers"}));
    there(z, &["Friend One"]);
    // who talks: she and the user, then only the user, then nobody, then someone without a picture
    let talks = |z: &mut Zeux, who: &[&str], mine: bool| {
        z.wait(|e| matches!(e, Event::Talking { users, me, .. } if users == who && me == mine).then_some(()));
    };
    let speaks = |p: &mut Peer, who: Value| p.ws.send(Frame::text(json!({"talking": who}).to_string())).unwrap();
    speaks(p, json!([["201", true], ["200", true]]));
    talks(z, &[ANA], true);
    speaks(p, json!([["201", false], ["200", true]]));
    talks(z, &[], true);
    speaks(p, json!([["201", false], ["200", false]]));
    talks(z, &[], false);
    p.event("VOICE_STATE_UPDATE", json!({"guild_id": null, "channel_id": DM, "user_id": "203", "session_id": "theirs"}));
    speaks(p, json!([["201", false], [null, true]]));
    talks(z, &["203"], false);
    p.event("VOICE_STATE_UPDATE", json!({"guild_id": null, "channel_id": null, "user_id": "203", "session_id": "theirs"}));
    // how loud she is for the user, and that they don't hear her, in the page's own menu
    let loud = |z: &Zeux, volume: f32, muted| send(z, AccountCommand::PersonVolume { user: ANA.into(), volume, muted });
    loud(z, 0.5, false);
    asked(seen, "GET /made-up/loud/50/false");
    loud(z, 0.5, true);
    asked(seen, "GET /made-up/loud/50/true");
    // (more than once in a moment, as a slider does: only what it comes to counts)
    (0..20).for_each(|i| loud(z, 1.0 + i as f32 / 20.0, false));
    loud(z, 1.51, false);
    let last = asked_like(seen, "GET /made-up/loud/");
    if !last.starts_with("GET /made-up/loud/150/false") && !last.starts_with("GET /made-up/loud/152/false") {
        asked(seen, "GET /made-up/loud/15");
    }
    // nobody who is there
    send(z, AccountCommand::PersonVolume { user: "203".into(), volume: 1.0, muted: false });
    z.wait(|e| matches!(e, Event::Notice { text, .. } if text.contains("in a call with them")).then_some(()));
    shares(z, p, seen, account);
    shown(z, p, seen, account);
    // from there to a voice channel
    send(z, AccountCommand::Join { channel: LOUNGE.into() });
    assert_eq!([p.voice().0, p.voice().0], ["", LOUNGE]);
    call(z, on);
    p.event("CALL_DELETE", json!({"channel_id": DM}));
    there(z, &[]);

    // she calls, and is told no; the other call goes on
    p.ana_calls("CALL_CREATE", true);
    rings(z, true);
    there(z, &["Friend One"]);
    send(z, AccountCommand::Decline { room: DM.into() });
    asked(seen, &done("declined"));
    p.ana_calls("CALL_UPDATE", false);
    rings(z, false);
    // once more, and it's taken: that ends the other call
    p.ana_calls("CALL_UPDATE", true);
    rings(z, true);
    call_her(z);
    asked(seen, &done("taken"));
    assert_eq!([p.voice().0, p.voice().0], ["", DM]);
    call(z, on);
    p.ana_calls("CALL_UPDATE", false);
    rings(z, false);
    send(z, AccountCommand::Voice { on: false });
    assert_eq!(p.voice(), out);
    // she gives up; what no longer rings isn't declined
    p.ana_calls("CALL_CREATE", true);
    rings(z, true);
    p.event("CALL_DELETE", json!({"channel_id": DM}));
    p.ws.send(Frame::text(json!({"rings": null}).to_string())).unwrap();
    rings(z, false);
    send(z, AccountCommand::Decline { room: DM.into() });
    // the rest is as before
    send(z, AccountCommand::Send { room: GENERAL.into(), text: "after the calls".into(), reply_to: None });
    assert_eq!(wrote(seen, &format!("POST /api/v9/channels/{GENERAL}/messages"))["content"], "after the calls");
}

/// The screen in the call: all of it, one screen of it, and with somebody else's there. (Runs only
/// where there is a screen.)
fn shares(z: &mut Zeux, p: &mut Peer, seen: &Receiver<Asked>, account: &str) {
    let share_as = |z: &Zeux, what: Option<&str>, sound, height, fps| z.0.send(Command::Account { account: account.into(), cmd: AccountCommand::Share { what: what.map(Into::into), sound, quality: ShareQuality { height, fps } } });
    let share_with = |z: &Zeux, what: Option<&str>, sound| share_as(z, what, sound, 0, 0);
    let share = |z: &Zeux, what| share_with(z, what, Sound::None);
    let shared = |z: &mut Zeux, so: bool| call(z, |s| s.on && s.sharing == so);
    // what the page got: what it's called, its size, whether it has sound, whether its own function
    // for it was another one when it asked, and still is after
    let got = |seen: &Receiver<Asked>| {
        let line = asked_like(seen, "GET /made-up/screen/");
        eprintln!("the page shares {line}");
        line
    };
    share(z, Some(""));
    assert!(got(seen).ends_with("/0/false/false"));
    p.voice();
    shared(z, true);
    share(z, None);
    p.voice();
    shared(z, false);

    share(z, Some("screen:0:0"));
    let line = got(seen);
    assert!(line.ends_with("/0/true/false"), "{line}");
    p.voice();
    shared(z, true);
    share(z, None);
    p.voice();
    shared(z, false);

    // as good as it was picked, but never more than Discord gives this account (it has no Nitro)
    let high = |line: &str| line.rsplit('/').nth(3).and_then(|s| s.split_once('x')).and_then(|(w, h)| Some((w.parse::<u32>().ok()?, h.parse::<u32>().ok()?)));
    for (what, height, box_of) in [("screen:0:0", 480, (854, 480)), ("screen:0:0", 2160, (1280, 720)), ("", 480, (854, 480))] {
        share_as(z, Some(what), Sound::None, height, 60);
        let line = got(seen);
        let (w, h) = high(&line).expect("a size");
        assert!(w <= box_of.0 && h <= box_of.1 && (w + 2 >= box_of.0 || h + 2 >= box_of.1), "{line}");
        p.voice();
        call(z, |s| s.on && s.sharing && s.share_most == ShareQuality { height: 720, fps: 30 } && !s.share_note.is_empty());
        share(z, None);
        p.voice();
        shared(z, false);
    }

    // somebody else shares theirs: there's a menu first
    p.ws.send(Frame::text(json!({"others": true}).to_string())).unwrap();
    share(z, Some("screen:0:0"));
    assert!(got(seen).ends_with("/0/true/false"));
    p.voice();
    shared(z, true);
    share(z, None);
    p.voice();
    shared(z, false);
    p.ws.send(Frame::text(json!({"others": false}).to_string())).unwrap();

    // what the computer plays goes along (a tone, for the tests), and the others hear it as it is
    for what in ["screen:0:0", ""] {
        share_with(z, Some(what), Sound::Of(vec![1]));
        let line = got(seen);
        assert!(line.ends_with("/1/true/false"), "{line}");
        p.voice();
        shared(z, true);
        let line = asked_like(seen, "GET /made-up/heard/");
        eprintln!("the others hear {line}");
        let n: Vec<f32> = line.rsplit('/').take(2).filter_map(|n| n.parse().ok()).collect();
        assert!((0.15..0.35).contains(&n[0]) && (430.0..450.0).contains(&n[1]), "{line}");
        share(z, None);
        p.voice();
        shared(z, false);
    }
    // it can't be had: then only the picture
    share_with(z, Some("screen:0:0"), Sound::Of(vec![2]));
    assert!(got(seen).ends_with("/0/true/false"));
    p.voice();
    z.wait(|e| matches!(e, Event::Notice { text, .. } if text.contains("without its sound")).then_some(()));
    share(z, None);
    p.voice();
    shared(z, false);

    // a browser without H.264: the page isn't even asked, and the call goes on
    p.ws.send(Frame::text(json!({"h264": false}).to_string())).unwrap();
    share(z, Some("screen:0:0"));
    z.wait(|e| matches!(e, Event::Notice { text, .. } if text.contains("H.264")).then_some(()));
    shared(z, false);
    p.ws.send(Frame::text(json!({"h264": true}).to_string())).unwrap();

    // a window that isn't there
    share(z, Some("window:1:0"));
    assert!(asked_like(seen, "GET /made-up/screen/").ends_with("Error"));
    z.wait(|e| matches!(e, Event::Notice { text, .. } if text.contains("isn't shared")).then_some(()));
}

/// A JPEG's width and height, as its header has them.
fn size_of(jpeg: &[u8]) -> (u16, u16) {
    let mut i = 2;
    while jpeg[i] == 0xff {
        let at = |n: usize| u16::from_be_bytes([jpeg[i + n], jpeg[i + n + 1]]);
        if (0xc0..=0xc2).contains(&jpeg[i + 1]) {
            return (at(7), at(5));
        }
        i += 2 + usize::from(at(2));
    }
    panic!("not a JPEG")
}

/// What Ana shows in the call, and our own camera: in Zeux, whichever chat the page is at.
fn shown(z: &mut Zeux, p: &mut Peer, seen: &Receiver<Asked>, account: &str) {
    let send = |z: &Zeux, cmd| z.0.send(Command::Account { account: account.into(), cmd });
    let watch = |z: &Zeux, camera, on| send(z, AccountCommand::See { user: ANA.into(), camera, on });
    let she = |p: &mut Peer, screen: bool, camera: bool| {
        p.ws.send(Frame::text(json!({"shows": {"screen": screen, "camera": camera}, "others": screen}).to_string())).unwrap();
        p.event("VOICE_STATE_UPDATE", json!({"guild_id": null, "channel_id": DM, "user_id": ANA, "session_id": "hers", "self_stream": screen, "self_video": camera}));
    };
    // so many pictures of it, one after the other, of this size
    let come = |z: &mut Zeux, who: &str, cam: bool, size: (u16, u16), n: usize| {
        let mut all: Vec<Vec<u8>> = vec![];
        z.wait(|e| {
            if let Event::Video { user, camera, picture, .. } = e
                && user == who
                && camera == cam
            {
                assert!(!picture.is_empty(), "it ended");
                assert_eq!(size_of(&picture), size);
                all.push(picture);
            }
            (all.len() == n).then_some(())
        });
        assert_ne!(all[0], all[n - 1], "nothing moves");
    };
    let over = |z: &mut Zeux, who: &str, cam: bool| z.wait(|e| matches!(e, Event::Video { user, camera, picture, .. } if user == who && camera == cam && picture.is_empty()).then_some(()));
    let there = |z: &mut Zeux, screen: bool, cam: bool| z.wait(|e| matches!(e, Event::Servers { dms, .. } if dms.iter().any(|d| d.room == DM && d.call.iter().any(|u| u.id == ANA && u.live == screen && u.camera == cam))).then_some(()));
    let filmed = |z: &mut Zeux, so: bool| call(z, |s| s.on && s.camera == so);

    // nothing to see there
    watch(z, false, true);
    over(z, ANA, false);
    she(p, true, true);
    there(z, true, true);
    // her screen; it goes on while the page is at another chat, and something is written there
    watch(z, false, true);
    asked(seen, "GET /made-up/watched");
    let from = Instant::now();
    come(z, ANA, false, (1280, 720), 20);
    eprintln!("20 pictures of a screen in {:?}", from.elapsed());
    send(z, AccountCommand::Send { room: GENERAL.into(), text: "I see it".into(), reply_to: None });
    assert_eq!(wrote(seen, &format!("POST /api/v9/channels/{GENERAL}/messages"))["content"], "I see it");
    come(z, ANA, false, (1280, 720), 20);
    // her camera instead: the page doesn't watch the screen any longer
    watch(z, true, true);
    over(z, ANA, false);
    asked(seen, "GET /made-up/unwatched");
    come(z, ANA, true, (640, 360), 20);
    watch(z, true, false);
    over(z, ANA, true);
    // the screen once more, until she ends it
    watch(z, false, true);
    asked(seen, "GET /made-up/watched");
    come(z, ANA, false, (1280, 720), 5);
    she(p, false, true);
    over(z, ANA, false);
    there(z, false, true);

    // ours: the page asks first, and Zeux has a small picture of it
    send(z, AccountCommand::Camera { on: true, name: String::new() });
    asked(seen, "GET /made-up/camera/on");
    p.voice();
    filmed(z, true);
    come(z, "", true, (480, 270), 10);
    // both
    watch(z, true, true);
    come(z, ANA, true, (640, 360), 10);
    come(z, "", true, (480, 270), 10);
    send(z, AccountCommand::Camera { on: false, name: String::new() });
    p.voice();
    filmed(z, false);
    over(z, "", true);
    // the other camera, as the user picked it; and then the first one in its place
    send(z, AccountCommand::Cameras);
    let names = z.wait(|e| match e {
        Event::Cameras { names, .. } => Some(names),
        _ => None,
    });
    let [first, second] = &names[..] else { panic!("{names:?}") };
    let film = |z: &Zeux, name: &str| send(z, AccountCommand::Camera { on: true, name: name.into() });
    film(z, second);
    assert_eq!(asked_like(seen, "GET /made-up/camera/on"), format!("GET /made-up/camera/on/{second}/true"));
    p.voice();
    filmed(z, true);
    come(z, "", true, (480, 270), 3);
    film(z, first);
    over(z, "", true);
    p.voice();
    filmed(z, false);
    assert_eq!(asked_like(seen, "GET /made-up/camera/on"), format!("GET /made-up/camera/on/{first}/true"));
    p.voice();
    filmed(z, true);
    come(z, "", true, (480, 270), 3);
    // one that isn't there: none is on, and nothing else is taken for it
    film(z, "made-up camera");
    over(z, "", true);
    p.voice();
    z.wait(|e| matches!(e, Event::Notice { text, .. } if text.contains("“made-up camera” isn't connected")).then_some(()));
    // the usual one again, as the page has it by itself
    film(z, "");
    assert!(asked_like(seen, "GET /made-up/camera/on").ends_with("/false"));
    p.voice();
    filmed(z, true);
    send(z, AccountCommand::Camera { on: false, name: String::new() });
    p.voice();
    filmed(z, false);
    // she leaves the call
    p.event("VOICE_STATE_UPDATE", json!({"guild_id": null, "channel_id": null, "user_id": ANA, "session_id": "hers"}));
    over(z, ANA, true);
    p.ws.send(Frame::text(json!({"shows": {}, "others": false}).to_string())).unwrap();
}

/// Writing, all of it: done by the page itself, which is asked with keys, and shown as it goes.
fn writes(z: &mut Zeux, p: &mut Peer, peers: &Receiver<Peer>, seen: &Receiver<Asked>, account: &str) {
    let send = |z: &Zeux, cmd| z.0.send(Command::Account { account: account.into(), cmd });
    let text = |s: &str, reply: Option<String>| AccountCommand::Send { room: GENERAL.into(), text: s.into(), reply_to: reply };
    let to = format!("/api/v9/channels/{GENERAL}/messages");
    // the last message of the chat, once it's so
    let last = |z: &mut Zeux, so: &dyn Fn(&MessageInfo) -> bool| {
        z.wait(|e| match e {
            Event::Timeline { room, messages, .. } if room == GENERAL => messages.last().filter(|m| so(m)).cloned().map(|m| (messages.len(), m)),
            _ => None,
        })
    };
    let notice = |z: &mut Zeux, has: &str| z.wait(|e| matches!(e, Event::Notice { text, .. } if text.contains(has)).then_some(()));
    send(z, AccountCommand::Open { room: GENERAL.into(), read: true });
    // (first as it was with the page before, all sixty; then as this page has it)
    let before = z.wait(|e| match e {
        Event::Timeline { room, messages, .. } if room == GENERAL && messages.first().is_some_and(|m| m.text != "message 1") => Some(messages.len()),
        _ => None,
    });

    // not before the user turned it on
    send(z, text("too early", None));
    notice(z, "Write to Discord");
    set_discord_writing(true);
    std::thread::sleep(Duration::from_millis(500));

    // at once in the chat, on its way; then it's Discord's
    send(z, text("hello *there*\nsecond line @fri", None));
    last(z, &|m| m.pending && m.own);
    let body = wrote(seen, &format!("POST {to}"));
    assert_eq!(body["content"], "hello *there*\nsecond line @fri", "{body}");
    let (n, m) = last(z, &|m| !m.pending && !m.failed && m.id == sent(1));
    assert_eq!((n, m.own), (before + 1, true));
    // its event comes too: still one
    p.event("MESSAGE_CREATE", ours(GENERAL, &sent(1), &body));

    // an answer to a message, whose event is there before Discord's answer is
    send(z, text("slowly", Some(id(60))));
    let body = wrote(seen, &format!("POST {to}"));
    assert_eq!(body["message_reference"]["message_id"], id(60), "{body}");
    p.event("MESSAGE_CREATE", ours(GENERAL, &sent(2), &body));
    let (n, m) = last(z, &|m| !m.pending && m.id == sent(2));
    assert_eq!((n, m.text.as_str()), (before + 2, "slowly"));

    // two at once: one after the other
    send(z, text("one", None));
    send(z, text("two", None));
    assert_eq!([wrote(seen, &format!("POST {to}"))["content"].clone(), wrote(seen, &format!("POST {to}"))["content"].clone()], ["one", "two"]);
    assert_eq!(last(z, &|m| !m.pending && m.id == sent(4)).0, before + 4);

    // no waiting about: it's with Discord as soon as it's sent, also right after we were seen typing
    let mut slowest = Duration::ZERO;
    for n in 5..=9u32 {
        if n % 2 == 0 {
            send(z, AccountCommand::Typing { room: GENERAL.into(), typing: true });
            std::thread::sleep(Duration::from_millis(400));
        }
        let since = Instant::now();
        send(z, text(&format!("quick {n}, see https://example.org/"), None));
        wrote(seen, &format!("POST {to}"));
        let there = since.elapsed();
        assert_eq!(last(z, &|m| !m.pending && m.id == sent(n)).0, before + n as usize);
        println!("a message is with Discord after {there:?}, and shown so after {:?}", since.elapsed());
        slowest = slowest.max(there);
    }
    assert!(slowest < Duration::from_millis(500), "{slowest:?}");
    for n in 5..=9 {
        send(z, AccountCommand::Redact { room: GENERAL.into(), event: sent(n) });
        wrote(seen, &format!("DELETE {to}/{}", sent(n)));
        p.event("MESSAGE_DELETE", json!({"id": sent(n), "channel_id": GENERAL, "guild_id": "100"}));
    }
    last(z, &|m| m.id == sent(4));

    // changed, reacted to, the reaction taken back, pinned, deleted
    let mine = sent(4);
    send(z, AccountCommand::Edit { room: GENERAL.into(), event: mine.clone(), text: "two, better".into() });
    assert_eq!(wrote(seen, &format!("PATCH {to}/{mine}"))["content"], "two, better");
    let mut changed = ours(GENERAL, &mine, &json!({"content": "two, better"}));
    changed["edited_timestamp"] = json!("2026-12-20T12:01:00.000000+00:00");
    p.event("MESSAGE_UPDATE", changed);
    last(z, &|m| m.text == "two, better" && m.edited);
    let reacted = json!({"channel_id": GENERAL, "guild_id": "100", "message_id": mine, "user_id": "200", "emoji": {"id": null, "name": "🎉"}});
    let react = AccountCommand::React { room: GENERAL.into(), event: mine.clone(), key: "🎉".into() };
    send(z, react.clone());
    wrote(seen, &format!("PUT {to}/{mine}/reactions/%F0%9F%8E%89/%40me"));
    p.event("MESSAGE_REACTION_ADD", reacted.clone());
    last(z, &|m| m.reactions.iter().any(|r| r.mine));
    send(z, react);
    wrote(seen, &format!("DELETE {to}/{mine}/reactions/%F0%9F%8E%89/%40me"));
    p.event("MESSAGE_REACTION_REMOVE", reacted);
    last(z, &|m| m.reactions.is_empty());
    send(z, AccountCommand::Pin { room: GENERAL.into(), event: mine.clone(), pin: true });
    wrote(seen, &format!("PUT {to}/pins/{mine}"));
    send(z, AccountCommand::Redact { room: GENERAL.into(), event: mine.clone() });
    wrote(seen, &format!("DELETE {to}/{mine}"));
    p.event("MESSAGE_DELETE", json!({"id": mine, "channel_id": GENERAL, "guild_id": "100"}));
    last(z, &|m| m.id == sent(3));

    // one that the page has to go back for, as it keeps only so many
    send(z, AccountCommand::LoadOlder { room: GENERAL.into() });
    z.wait(|e| chat(e, GENERAL).filter(|c| c.1 == "message 1"));
    send(z, AccountCommand::React { room: GENERAL.into(), event: id(60), key: "👍".into() });
    asked(seen, &format!("GET {to}?around={}", id(60)));
    wrote(seen, &format!("PUT {to}/{}/reactions/%F0%9F%91%8D/%40me", id(60)));

    // a file
    let file = std::env::temp_dir().join(format!("zeux note {}.txt", std::process::id()));
    std::fs::write(&file, "hello").unwrap();
    send(z, AccountCommand::SendFile { room: GENERAL.into(), path: file.to_string_lossy().into(), reply_to: None });
    let name = file.file_name().unwrap().to_str().unwrap();
    assert_eq!(wrote(seen, &format!("POST {to}"))["attachments"][0]["filename"], name);
    last(z, &|m| !m.pending && m.id == sent(10) && m.file_name == name);
    let _ = std::fs::remove_file(&file);
    // one that Discord doesn't take isn't left in the page's box
    let file = std::env::temp_dir().join(format!("zeux too big {}.txt", std::process::id()));
    std::fs::write(&file, "hello").unwrap();
    send(z, AccountCommand::SendFile { room: GENERAL.into(), path: file.to_string_lossy().into(), reply_to: None });
    notice(z, "too powerful");
    let failed = last(z, &|m| m.failed).1;
    send(z, AccountCommand::Redact { room: GENERAL.into(), event: failed.id });
    send(z, text("without it", None));
    let body = wrote(seen, &format!("POST {to}"));
    assert!(body["content"] == "without it" && body["attachments"].is_null(), "{body}");
    last(z, &|m| !m.pending && m.id == sent(11));
    let _ = std::fs::remove_file(&file);

    // GIFs: the page looks for them, and their pictures come from where they are
    let gifs = |z: &mut Zeux, query: &str| {
        send(z, AccountCommand::Gifs { room: GENERAL.into(), query: query.into() });
        z.wait(|e| match e {
            Event::Gifs { query: q, gifs, error, .. } if q == query => Some((gifs, error)),
            _ => None,
        })
    };
    let (found, error) = gifs(z, "hello there");
    asked(seen, "GET /api/v9/gifs/search?q=hello%20there");
    assert_eq!((found.iter().map(|g| (g.url.as_str(), g.title.as_str())).collect::<Vec<_>>(), error.as_str()), (vec![("https://tenor.com/view/hello-gif-1", "Hello"), ("https://klipy.com/gifs/x", "Elsewhere")], ""));
    let frames = z.wait(|e| match e {
        Event::GifPicture { url, animation, .. } => Some((url, animation.frames.len())),
        _ => None,
    });
    assert_eq!(frames, ("https://tenor.com/view/hello-gif-1".into(), 2));
    assert_eq!(gifs(z, "nothing"), (vec![], String::new()));
    // one that somebody sent moves in the chat
    let gif = json!({"type": "gifv", "url": "https://tenor.com/view/hello-gif-1", "thumbnail": {"url": "https://media.tenor.com/a.png", "proxy_url": "https://cdn.discordapp.com/a.png", "width": 1, "height": 1}, "video": {"url": "https://media.tenor.com/xt7EN1zO8C4AAAPo/hello.mp4"}});
    let mut m = msg(GENERAL, "1260000000000099999", "https://tenor.com/view/hello-gif-1");
    m["embeds"] = json!([gif]);
    p.event("MESSAGE_CREATE", m);
    last(z, &|m| m.id == "1260000000000099999");
    send(z, AccountCommand::Preview { url: "https://tenor.com/view/hello-gif-1".into() });
    z.wait(|e| matches!(e, Event::Preview { preview: Some(p), .. } if p.bare && p.animation.as_ref().is_some_and(|a| a.frames.len() == 2)).then_some(()));
    p.event("MESSAGE_DELETE", json!({"id": "1260000000000099999", "channel_id": GENERAL, "guild_id": "100"}));

    // the pinned messages, asked for once
    for _ in 0..2 {
        send(z, AccountCommand::Pins { room: GENERAL.into() });
        z.wait(|e| matches!(e, Event::Pins { messages, loading: false, .. } if messages.len() == 1 && messages[0].text == "message 7").then_some(()));
    }

    // others see that the user types, and an unsent text isn't left there
    send(z, AccountCommand::Typing { room: GENERAL.into(), typing: true });
    wrote(seen, &format!("POST /api/v9/channels/{GENERAL}/typing"));

    // Discord says no: it stays there, not sent, and goes only when the user says so
    send(z, text("not here", None));
    notice(z, "Cannot send messages in a voice channel");
    let failed = last(z, &|m| m.failed).1;
    asked(seen, &format!("POST {to}"));
    send(z, AccountCommand::Resend { room: GENERAL.into(), event: failed.id });
    asked(seen, &format!("POST {to}"));
    let failed = last(z, &|m| m.failed).1;
    send(z, AccountCommand::Redact { room: GENERAL.into(), event: failed.id });
    last(z, &|m| m.id == sent(11));

    // another chat's news are marked read, by going there; this one stays on screen
    p.message(DM, "1250000000000000009", "look");
    z.wait(|e| matches!(e, Event::Servers { dms, .. } if dms[0].unread > 0).then_some(()));
    send(z, AccountCommand::MarkRead { rooms: vec![DM.into()] });
    asked(seen, &format!("POST /api/v9/channels/{DM}/messages/"));
    z.wait(|e| matches!(e, Event::Servers { dms, .. } if dms[0].unread == 0).then_some(()));

    // it's muted in Zeux, and Discord isn't told (the page is back at the chat on screen first)
    asked(seen, &format!("POST /api/v9/channels/{GENERAL}/messages/"));
    send(z, AccountCommand::Mute { rooms: vec![DM.into()], muted: true });
    notice(z, "Muted in Zeux");
    z.wait(|e| matches!(e, Event::Servers { dms, .. } if dms[0].muted).then_some(()));
    send(z, AccountCommand::Mute { rooms: vec![DM.into()], muted: false });
    z.wait(|e| matches!(e, Event::Servers { dms, .. } if !dms[0].muted).then_some(()));
    let told: Vec<String> = seen.try_iter().map(|a| a.what).filter(|a| !a.starts_with("GET")).collect();
    assert!(told.is_empty(), "{told:?}");

    calls(z, p, peers, seen, account);

    // Discord wants the user themself: nothing more is written
    send(z, text("are you sure", None));
    notice(z, "never solves captchas");
    last(z, &|m| m.failed);
    while seen.try_recv().is_ok() {}
    send(z, text("again", None));
    notice(z, "until then it writes nothing");
    assert!(std::iter::from_fn(|| seen.recv_timeout(Duration::from_secs(2)).ok()).all(|a| !a.what.starts_with("POST")));

    #[cfg(windows)]
    in_a_window(z, p, peers, seen, account);
}

/// The user sees to it on Discord's own page, in a window; once they closed it, Zeux writes again.
#[cfg(windows)]
fn in_a_window(z: &mut Zeux, p: &mut Peer, peers: &Receiver<Peer>, seen: &Receiver<Asked>, account: &str) {
    let send = |z: &Zeux, cmd| z.0.send(Command::Account { account: account.into(), cmd });
    // (one the user of this computer has open isn't ours)
    let others = windows::called("Discord (discord.com)");
    send(z, AccountCommand::OwnPage { room: DM.into() });
    let mut theirs = welcome(peers);
    asked(seen, &format!("GET /api/v9/channels/{DM}/messages?"));
    // asked for once more: the same one, at another chat
    send(z, AccountCommand::OwnPage { room: GENERAL.into() });
    asked(seen, &format!("GET /api/v9/channels/{GENERAL}/messages?"));
    assert!(peers.recv_timeout(Duration::from_secs(1)).is_err());
    let ours: Vec<_> = windows::called("Discord (discord.com)").into_iter().filter(|w| !others.contains(w)).collect();
    assert_eq!(ours.len(), 1);
    // it's open: still nothing is written
    let text = |s: &str| AccountCommand::Send { room: GENERAL.into(), text: s.into(), reply_to: None };
    send(z, text("not yet"));
    z.wait(|e| matches!(e, Event::Notice { text, .. } if text.contains("until then it writes nothing")).then_some(()));
    windows::close(ours[0]);
    while theirs.ws.read().is_ok() {}
    // the page that asked is another one now
    *p = welcome(peers);
    z.wait(connected);
    send(z, AccountCommand::Open { room: GENERAL.into(), read: true });
    z.wait(|e| chat(e, GENERAL).map(|_| ()));
    send(z, text("thank you"));
    assert_eq!(wrote(seen, &format!("POST /api/v9/channels/{GENERAL}/messages"))["content"], "thank you");
    z.wait(|e| matches!(e, Event::Timeline { room, messages, .. } if room == GENERAL && messages.last().is_some_and(|m| m.text == "thank you" && !m.pending && !m.failed)).then_some(()));
}

/// The windows on this screen, as the user has them.
#[cfg(windows)]
mod windows {
    use std::ffi::c_void;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn FindWindowExW(parent: *mut c_void, after: *mut c_void, class: *const u16, title: *const u16) -> *mut c_void;
        fn PostMessageW(window: *mut c_void, message: u32, w: usize, l: isize) -> i32;
    }

    pub fn called(title: &str) -> Vec<usize> {
        let title: Vec<u16> = title.encode_utf16().chain([0]).collect();
        let mut last = std::ptr::null_mut();
        std::iter::from_fn(|| {
            // SAFETY: the title ends with a zero, and nothing is written
            last = unsafe { FindWindowExW(std::ptr::null_mut(), last, std::ptr::null(), title.as_ptr()) };
            (!last.is_null()).then_some(last as usize)
        })
        .collect()
    }

    /// As its × does.
    pub fn close(window: usize) {
        const WM_CLOSE: u32 = 0x10;
        // SAFETY: a message; if the window is gone, nothing happens
        unsafe { PostMessageW(window as *mut c_void, WM_CLOSE, 0, 0) };
    }
}

fn files(dir: &Path, all: &mut Vec<PathBuf>) {
    for f in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        match f.path() {
            p if p.is_dir() => files(&p, all),
            p => all.push(p),
        }
    }
}

/// How many accounts have a browser profile.
fn profiles(data: &Path) -> usize {
    let web = std::fs::read_dir(parts::folder(data, "web")).unwrap().flatten();
    web.filter(|f| f.file_name().to_string_lossy().starts_with("discord-web-")).count()
}

#[test]
fn an_account_from_its_sign_in_to_its_end() {
    let (site, seen, peers) = site();
    let data = installed("discord-web");
    let mut z = Zeux::start(&data);
    let window = |e: Event| matches!(e, Event::LoginProgress { step: LoginStep::Waiting(w), .. } if w.contains("window")).then(|| ());

    // a sign-in given up on leaves nothing behind
    z.login(&data);
    let account = z.wait(|e| match e {
        Event::LoginProgress { step: LoginStep::Waiting(w), account, .. } if w.contains("window") => Some(account),
        _ => None,
    });
    asked(&seen, "GET /made-up/signed-in");
    z.0.send(Command::Account { account, cmd: AccountCommand::Logout });
    z.wait(|e| matches!(e, Event::AccountGone(_)).then_some(()));
    assert!(saved_accounts(&data, "discord-web").is_empty());

    // one whose connection can't be read says so, and doesn't leave the window waiting
    z.login(&data);
    z.wait(window);
    asked(&seen, "GET /made-up/signed-in");
    site.signed_in.store(true, SeqCst);
    let mut p = hello(&peers);
    p.ws.send(Frame::binary(b"what's this".to_vec())).unwrap();
    z.wait(|e| matches!(e, Event::LoginFailed { error, .. } if error.contains("Zeux can't read")).then_some(()));
    z.wait(|e| matches!(e, Event::AccountGone(_)).then_some(()));
    assert!(saved_accounts(&data, "discord-web").is_empty());
    drop(p);

    z.login(&data);
    z.wait(window);
    asked(&seen, "GET /made-up/signed-in");
    let in_the_window = welcome(&peers);
    // the window goes, and the page that's never seen takes its place with the same sign-in
    let mut p = welcome(&peers);
    drop(in_the_window);
    let account = z.wait(connected);
    let folder = saved_accounts(&data, "discord-web")[0].1.clone();
    z.wait(|e| matches!(e, Event::Servers { servers, dms, .. } if servers[0].channels[2].unread && dms[0].name == "Friend One").then_some(()));
    let send = |z: &Zeux, cmd| z.0.send(Command::Account { account: account.clone(), cmd });

    // what's new in a chat that isn't open: for the notifications
    p.message(DM, "1250000000000000001", "are you there?");
    z.wait(|e| matches!(e, Event::Servers { dms, .. } if dms[0].unread == 2).then_some(()));
    send(&z, AccountCommand::News { room: DM.into(), most: 5 });
    z.wait(|e| matches!(e, Event::News { messages, .. } if messages.len() == 1 && messages[0].text == "are you there?").then_some(()));

    // a chat is opened: the page goes there, and marks it read as it's in front of the user
    send(&z, AccountCommand::Open { room: GENERAL.into(), read: true });
    let since = Instant::now();
    z.wait(|e| chat(e, GENERAL).and_then(is(30, "message 31", "message 60", false)));
    println!("a chat is there after {:?}", since.elapsed());
    asked(&seen, &format!("POST /api/v9/channels/{GENERAL}/messages/{}/ack", id(60)));
    // scrolled up in Zeux, until there's nothing more
    send(&z, AccountCommand::LoadOlder { room: GENERAL.into() });
    z.wait(|e| chat(e, GENERAL).and_then(is(60, "message 1", "message 60", false)));
    send(&z, AccountCommand::LoadOlder { room: GENERAL.into() });
    z.wait(|e| chat(e, GENERAL).and_then(is(60, "message 1", "message 60", true)));
    p.message(GENERAL, &id(61), "hello");
    z.wait(|e| chat(e, GENERAL).and_then(is(61, "message 1", "hello", true)));
    asked(&seen, &format!("POST /api/v9/channels/{GENERAL}/messages/{}/ack", id(61)));
    p.event("TYPING_START", json!({"channel_id": GENERAL, "guild_id": "100", "user_id": ANA, "timestamp": 1766230000}));
    z.wait(|e| matches!(e, Event::Typing { names, .. } if names == ["Friend One"]).then_some(()));

    // no member list comes: the page has it put away, and it's brought back
    asked(&seen, "GET /made-up/list/true");
    let list = |guild: &str, from: usize, n: usize| {
        let who = |i: usize| json!({"member": {"user": {"id": (5000 + i).to_string(), "username": format!("person {i}")}, "presence": {"status": "online"}}});
        let items: Vec<Value> = (from..from + n).map(|i| if i == 0 { json!({"group": {"id": "online", "count": 1000}}) } else { who(i) }).collect();
        json!({"guild_id": guild, "id": "everyone", "member_count": 30000, "online_count": 1000, "groups": [{"id": "online", "count": 1000}], "ops": [{"op": "SYNC", "range": [from, from + 99], "items": items}]})
    };
    let there = |z: &mut Zeux, n: usize| z.wait(|e| matches!(e, Event::Members { room, members, .. } if room == GENERAL && members.len() == n).then_some(()));
    p.event("GUILD_MEMBER_LIST_UPDATE", list("100", 0, 100));
    there(&mut z, 99);
    // (how many there are is known from the first piece on)
    p.event("GUILD_MEMBER_LIST_UPDATE", json!({"guild_id": "100", "id": "everyone", "member_count": 30001, "online_count": 1001, "groups": [{"id": "online", "count": 1001}], "ops": []}));
    z.wait(|e| matches!(e, Event::Members { room, members, many, .. } if room == GENERAL && members.len() == 99 && (many.all, many.online) == (30001, 1001)).then_some(()));
    // a large one comes piece by piece, as it's scrolled; another server's is none of its business
    p.event("GUILD_MEMBER_LIST_UPDATE", list("900", 0, 5));
    send(&z, AccountCommand::MoreMembers { room: GENERAL.into(), have: 99 });
    asked(&seen, "GET /made-up/list/at/4100");
    p.event("GUILD_MEMBER_LIST_UPDATE", list("100", 100, 100));
    there(&mut z, 199);

    // Zeux isn't looked at: what comes is shown, but nothing is marked read
    send(&z, AccountCommand::Close);
    std::thread::sleep(Duration::from_millis(500));
    p.message(GENERAL, &id(62), "anyone?");
    z.wait(|e| chat(e, GENERAL).and_then(is(62, "message 1", "anyone?", true)));
    let quiet: Vec<_> = std::iter::from_fn(|| seen.recv_timeout(Duration::from_secs(2)).ok()).map(|a| a.what).collect();
    assert!(quiet.iter().all(|w| !w.contains("/ack")), "{quiet:?}");
    // and now it is
    send(&z, AccountCommand::Open { room: GENERAL.into(), read: true });
    asked(&seen, &format!("POST /api/v9/channels/{GENERAL}/messages/{}/ack", id(62)));

    send(&z, AccountCommand::Open { room: DM.into(), read: true });
    z.wait(|e| chat(e, DM).filter(|c| c.1 == "psst"));

    // a forum: its posts, as the page was told of them, and one of them opened
    send(&z, AccountCommand::Open { room: FORUM.into(), read: true });
    z.wait(|e| chat(e, FORUM).and_then(is(2, "## Old question\nhow do I?", "## Broken\nit won't start", true)));
    let thread = format!("{FORUM}{THREAD}{}", POSTS[1]);
    send(&z, AccountCommand::Open { room: thread.clone(), read: true });
    // (the page shows a post from its start the first time; Zeux has it go on to the end)
    asked(&seen, &format!("GET /api/v9/channels/{}/messages?around={}", POSTS[1], POSTS[1]));
    asked(&seen, &format!("GET /api/v9/channels/{}/messages?around={}", POSTS[1], reply(80)));
    z.wait(|e| chat(e, &thread).filter(|c| c.2 == "answer 80" && !c.3));
    // (a page that doesn't take the scrolling is taken to the oldest message there is)
    let oldest = z.wait(|e| chat(e, &thread)).1;
    p.ws.send(Frame::text(json!({"lazy": true}).to_string())).unwrap();
    send(&z, AccountCommand::LoadOlder { room: thread.clone() });
    asked(&seen, &format!("GET /api/v9/channels/{}/messages?around={}", POSTS[1], reply(oldest["answer ".len()..].parse().unwrap())));
    let there = z.wait(|e| chat(e, &thread).filter(|c| c.1 != oldest));
    assert_eq!((there.2.as_str(), there.3), ("answer 80", false));
    // (and from there it's scrolled)
    p.ws.send(Frame::text(json!({"lazy": false}).to_string())).unwrap();
    send(&z, AccountCommand::LoadOlder { room: thread.clone() });
    z.wait(|e| chat(e, &thread).filter(|c| c.0 > there.0 && c.2 == "answer 80"));
    let old = format!("{FORUM}{THREAD}{}", POSTS[0]);
    send(&z, AccountCommand::Open { room: old.clone(), read: true });
    z.wait(|e| chat(e, &old).and_then(is(1, "how do I?", "how do I?", true)));

    // chats without messages don't stay loading, whatever the reason: these are empty at once
    let nothing = |e: Event, r: &str| matches!(e, Event::Timeline { room, messages, at_start: true, .. } if room == r && messages.is_empty()).then_some(());
    for (room, most) in [(EMPTY, 1000), (LOUNGE, 1000), (CLOSED, 4000), (SILENT, 12_000)] {
        let since = Instant::now();
        send(&z, AccountCommand::Open { room: room.into(), read: true });
        z.wait(|e| nothing(e, room));
        println!("{room} is known to be empty after {:?}", since.elapsed());
        assert!(since.elapsed() < Duration::from_millis(most));
    }
    send(&z, AccountCommand::Open { room: DM.into(), read: true });
    z.wait(|e| chat(e, DM).filter(|c| c.1 == "psst"));

    // a picture comes through the browser too, without the account
    send(&z, AccountCommand::Avatar { url: PICTURE.into() });
    z.wait(|e| matches!(e, Event::Avatar { url, picture: Some(_), .. } if url == PICTURE).then_some(()));
    let a = asked(&seen, "GET /avatars/201/abc.png");
    let head = a.head.to_lowercase();
    assert!(a.host == "cdn.discordapp.com" && !head.contains("cookie:") && !head.contains("authorization:"), "{head}");
    // from nowhere else
    send(&z, AccountCommand::Avatar { url: "https://example.org/x.png".into() });
    z.wait(|e| matches!(e, Event::Avatar { url, picture: None, .. } if url.contains("example.org")).then_some(()));

    writes(&mut z, &mut p, &peers, &seen, &account);

    // (the page is another one since the calls)
    send(&z, AccountCommand::Open { room: DM.into(), read: true });
    z.wait(|e| chat(e, DM).filter(|c| c.1 == "psst"));

    // the connection breaks: the page takes the session up again by itself
    drop(p);
    z.wait(|e| matches!(e, Event::Account(a) if a.status == Status::Connecting).then_some(()));
    let mut p = hello(&peers);
    assert_eq!(p.told(6)["session_id"], "s1");
    p.message(DM, "1250000000000000012", "missed me?");
    p.event("RESUMED", json!({}));
    z.wait(connected);
    send(&z, AccountCommand::Open { room: DM.into(), read: true });
    z.wait(|e| chat(e, DM).filter(|c| c.2 == "missed me?"));
    // (what the next page isn't given, so it shows which of the two is on screen then)
    p.message(GENERAL, &id(63), "since then");
    z.wait(|e| matches!(e, Event::Servers { servers, .. } if servers[0].channels.iter().any(|c| c.id == GENERAL && c.unread)).then_some(()));

    // Zeux is closed and started again: still signed in
    drop(z);
    drop(p);
    let mut z = Zeux::start(&data);
    let p = welcome(&peers);
    assert_eq!(z.wait(connected), account);
    let send = |z: &Zeux, cmd| z.0.send(Command::Account { account: account.clone(), cmd });

    // a chat of last time is there before Discord answers, then as Discord has it now
    let since = Instant::now();
    send(&z, AccountCommand::Open { room: GENERAL.into(), read: true });
    let kept = z.wait(|e| chat(e, GENERAL));
    println!("a chat of last time is there after {:?}", since.elapsed());
    assert_ne!(kept.2, "message 60");
    z.wait(|e| chat(e, GENERAL).and_then(is(30, "message 31", "message 60", false)));
    asked(&seen, &format!("POST /api/v9/channels/{GENERAL}/messages/{}/ack", id(60)));
    // the browser is gone for a while: what the user does meanwhile, the next page is told
    z.0.send(Command::Platform { protocol: "web".into(), change: PlatformChange::Restart });
    z.offline("Opening it again");
    drop(p);
    send(&z, AccountCommand::Open { room: DM.into(), read: true });
    send(&z, AccountCommand::Avatar { url: PICTURE.into() });
    z.wait(|e| matches!(e, Event::Avatar { url, picture: None, .. } if url == PICTURE).then_some(()));
    let p = welcome(&peers);
    z.wait(connected);
    z.wait(|e| chat(e, DM).filter(|c| c.1 == "psst"));
    asked(&seen, &format!("POST /api/v9/channels/{DM}/messages/1250000000000000000/ack"));

    // no network when Zeux starts: it says so, and tries again by itself
    drop(z);
    drop(p);
    let port = std::env::var("ZEUX_WEB_FAKE").unwrap();
    // SAFETY: only the plugins that are started from here read it, and none is being started
    unsafe { std::env::remove_var("ZEUX_WEB_FAKE") };
    let mut z = Zeux::start(&data);
    z.offline("ERR_NAME_NOT_RESOLVED). Opening it again");
    drop(z);
    unsafe { std::env::set_var("ZEUX_WEB_FAKE", port) };
    let mut z = Zeux::start(&data);
    let mut p = welcome(&peers);
    z.wait(connected);
    p.message(DM, "1250000000000000013", "back?");
    z.wait(|e| matches!(e, Event::Servers { dms, .. } if dms[0].unread > 0).then_some(()));

    // signed out from elsewhere: it says so, and leaves it at that
    let sign_out = |p: &mut Peer| {
        p.ws.close(Some(CloseFrame { code: 4004.into(), reason: "Authentication failed.".into() })).unwrap();
        let _ = p.ws.flush();
    };
    sign_out(&mut p);
    z.offline("signed out by Discord");
    assert!(peers.recv_timeout(Duration::from_secs(4)).is_err());
    // the user signs in again, in a window that goes by itself then
    z.0.send(Command::Account { account: account.clone(), cmd: AccountCommand::OwnPage { room: String::new() } });
    let mut in_the_window = welcome(&peers);
    let mut p = welcome(&peers);
    while in_the_window.ws.read().is_ok() {}
    z.wait(connected);
    sign_out(&mut p);
    z.offline("signed out by Discord");
    drop(z);

    // it isn't let in at all: once is enough
    while seen.try_recv().is_ok() {}
    site.shut.store(true, SeqCst);
    let mut z = Zeux::start(&data);
    z.offline("HTTP 403");
    std::thread::sleep(Duration::from_secs(4));
    let tries = std::iter::from_fn(|| seen.try_recv().ok()).filter(|a| a.what.starts_with("GET /channels/")).count();
    assert_eq!(tries, 1);

    // removed: its folder goes, and its browser profile with the sign-in
    assert_eq!(profiles(&data), 1);
    z.0.send(Command::Account { account: account.clone(), cmd: AccountCommand::Logout });
    z.wait(|e| matches!(e, Event::AccountGone(_)).then_some(()));
    assert!(!folder.exists());
    // (emptied at once, and gone when the browser is, which ends when nobody has a page any more)
    let since = Instant::now();
    while profiles(&data) > 0 {
        assert!(since.elapsed() < Duration::from_secs(60), "the browser profile is still there");
        std::thread::sleep(Duration::from_millis(250));
    }
    eprintln!("the browser profile is gone after {:?}", since.elapsed());
    drop(z);

    // it never tripped over itself
    let log = std::fs::read_to_string(parts::folder(&data, "web").join("browser.log")).unwrap_or_default();
    assert!(!log.contains("Check failed"), "{log}");
    // (wpad: Windows' own search for a proxy, on the local network)
    let others: Vec<String> = site.others.lock().unwrap().iter().filter(|o| !o.contains("Host: wpad\r\n")).cloned().collect();
    assert!(others.is_empty(), "the browser went elsewhere too: {others:#?}");
    let mut all = Vec::new();
    files(&data, &mut all);
    // (the programs are links to what was built)
    for f in all.iter().filter(|f| !f.starts_with(manifest::plugins_dir(&data))) {
        let b = std::fs::read(f).unwrap_or_default();
        assert!(!b.windows(TOKEN.len()).any(|w| w == TOKEN.as_bytes()), "the token is in {}", f.display());
    }
    gone(&data);
}

/// Nothing of it runs any more, so its folder can go.
fn gone(data: &Path) {
    let since = Instant::now();
    while let Err(e) = std::fs::remove_dir_all(data) {
        assert!(since.elapsed() < Duration::from_secs(15), "{}: {e}", data.display());
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// Ten minutes in the background, where a browser slows pages down: the connection is kept alive
/// often enough, and what comes is there at once.
#[test]
#[ignore = "takes ten minutes"]
fn news_come_however_long_it_is_hidden() {
    let (site, _seen, peers) = site();
    let data = installed("discord-web-long");
    let mut z = Zeux::start(&data);
    z.login(&data);
    site.signed_in.store(true, SeqCst);
    let in_the_window = welcome(&peers);
    let mut p = welcome(&peers);
    drop(in_the_window);
    z.wait(connected);
    p.ws.get_mut().sock.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let (start, mut last, mut longest, mut slowest, mut n) = (Instant::now(), Instant::now(), Duration::ZERO, Duration::ZERO, 0u64);
    while start.elapsed() < Duration::from_secs(600) {
        match p.ws.read() {
            Ok(Frame::Text(t)) if t.contains("\"op\":1,") => {
                println!("{:4} s: alive, {:.1} s after the last", start.elapsed().as_secs(), last.elapsed().as_secs_f32());
                longest = longest.max(last.elapsed());
                last = Instant::now();
                p.say(json!({"op": 11}));
            }
            Ok(_) => {}
            Err(tungstenite::Error::Io(e)) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(e) => panic!("the page is gone after {:?}: {e}", start.elapsed()),
        }
        n += 1;
        let (text, sent) = (format!("number {n}"), Instant::now());
        p.message(DM, &format!("13000000000000{n:05}"), &text);
        z.wait(|e| matches!(e, Event::Servers { dms, .. } if dms[0].unread as u64 > n).then_some(()));
        slowest = slowest.max(sent.elapsed());
    }
    println!("longest between signs of life: {longest:?}; slowest news: {slowest:?}");
    assert!(longest < Duration::from_secs(45) && slowest < Duration::from_secs(2));
    drop(z);
    drop(p);
    gone(&data);
}

/// The made-up Discord for a Zeux one looks at: opened with LOCALAPPDATA (XDG_DATA_HOME) and
/// ZEUX_WEB_FAKE set to what this prints. Someone writes every few
/// seconds, and calls after half a minute.
#[test]
#[ignore = "runs until it's stopped"]
fn to_look_at() {
    let home = PathBuf::from(std::env::var("ZEUX_LOOK").expect("ZEUX_LOOK: a new folder, on the disk of the build"));
    let (site, seen, peers) = site();
    install(&home.join(if cfg!(windows) { "Zeux" } else { "zeux" }));
    println!("data in {}\nZEUX_WEB_FAKE={}", home.display(), std::env::var("ZEUX_WEB_FAKE").unwrap());
    // the sign-in, as if by someone who took a few seconds for it
    seen.iter().find(|a| a.what == "GET /made-up/signed-in").unwrap();
    std::thread::sleep(Duration::from_secs(5));
    site.signed_in.store(true, SeqCst);
    std::thread::spawn(move || seen.iter().for_each(|a| println!("{} {}", a.host, a.what)));
    // (for as long as it's wanted: nobody connects while Zeux is closed)
    for (n, peer) in peers.iter().enumerate() {
        let (tx, one) = channel();
        tx.send(peer).unwrap();
        let mut p = welcome(&one);
        std::thread::spawn(move || {
            let _ = p.ws.get_mut().sock.set_read_timeout(Some(Duration::from_secs(6)));
            for i in 0u64.. {
                match p.ws.read() {
                    Ok(Frame::Text(t)) if t.contains("\"op\":1,") => p.say(json!({"op": 11})),
                    // a call from Zeux: she's in it, and we both talk
                    Ok(Frame::Text(t)) if t.contains("\"op\":4,") => {
                        let v: Value = serde_json::from_str(&t).unwrap();
                        let room = v["d"]["channel_id"].as_str().unwrap_or("").to_string();
                        p.we_are(&room, v["d"]["self_mute"] == true, v["d"]["self_deaf"] == true, v["d"]["self_stream"] == true, v["d"]["self_video"] == true);
                        if room == DM {
                            p.ana_calls("CALL_CREATE", false);
                            p.ws.send(Frame::text(json!({"talking": [["201", true], ["200", true]]}).to_string())).unwrap();
                        }
                    }
                    Ok(_) => {}
                    Err(tungstenite::Error::Io(e)) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                        match i {
                            4 => p.ana_calls("CALL_CREATE", true),
                            10 => p.ana_calls("CALL_UPDATE", false),
                            _ => {}
                        }
                        p.message(if i % 3 == 2 { GENERAL } else { DM }, &format!("14{n:02}0000000000{i:05}"), &format!("made up, number {i}"));
                    }
                    Err(_) => return,
                }
            }
        });
    }
}
