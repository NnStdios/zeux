//! The gateway connection (docs/PLAN.md §7.3, "Gateway"): one WebSocket per account, as the
//! desktop client opens it.
//!
//! - `wss://gateway.discord.gg/?v=9&encoding=json&compress=zlib-stream`, one zlib stream for the
//!   whole connection, each message ending in `00 00 ff ff`.
//! - Identify with the client's properties, presence `unknown`, `capabilities`, `client_state`
//!   and `compress: false`; resume at `resume_gateway_url` with the session and the last
//!   sequence number when the connection drops.
//! - Heartbeats every `heartbeat_interval`, the first one at a random point of it. A heartbeat
//!   that isn't acknowledged before the next one is due means the connection is dead: it is
//!   dropped (never closed with 1000/1001, which would end the session) and resumed.
//! - Nothing is sent but Identify/Resume, heartbeats and the subscriptions for the channel on
//!   screen (op 37). Never op 8 (member scraping).

use crate::profile::{GATEWAY_URL, ORIGIN, Profile};
use crate::rest::jitter_ms;
use flate2::{Decompress, FlushDecompress};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::time::Instant;
use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, Role, frame::coding::CloseCode};
pub use tokio_tungstenite::tungstenite::Message;

pub type WebSocket = WebSocketStream<wreq::Upgraded>;

/// The handshake's headers in the order and spelling Chromium sends them for a page's
/// WebSocket (HTTP/1.1, where both show).
const HANDSHAKE_ORDER: [&str; 12] = [
    "Host",
    "Connection",
    "Pragma",
    "Cache-Control",
    "User-Agent",
    "Upgrade",
    "Origin",
    "Sec-WebSocket-Version",
    "Accept-Encoding",
    "Accept-Language",
    "Sec-WebSocket-Key",
    "Sec-WebSocket-Extensions",
];

/// The official client's gateway capabilities (docs.discord.food's Identify example; to confirm
/// against a capture, docs/PLAN.md §11.1). The READY parsing in `model` copes with either shape
/// of the fields these change.
pub const CAPABILITIES: u64 = 1734653;

/// The zlib stream of one connection.
pub struct Inflater {
    z: Decompress,
    buf: Vec<u8>,
}

impl Default for Inflater {
    fn default() -> Self {
        Inflater { z: Decompress::new(true), buf: Vec::new() }
    }
}

impl Inflater {
    /// Adds a binary message; a whole payload once one ends with the flush marker.
    pub fn push(&mut self, data: &[u8]) -> Result<Option<String>, String> {
        self.buf.extend_from_slice(data);
        if !self.buf.ends_with(&[0, 0, 0xff, 0xff]) {
            // a payload split over several messages; a runaway one is an error
            return if self.buf.len() > 64 << 20 { Err("payload too large".into()) } else { Ok(None) };
        }
        let input = std::mem::take(&mut self.buf);
        let mut out: Vec<u8> = Vec::with_capacity(input.len() * 6 + 1024);
        let mut pos = 0;
        loop {
            if out.capacity() - out.len() < 16 * 1024 {
                out.reserve(out.capacity().max(64 * 1024));
            }
            let (in0, out0) = (self.z.total_in(), self.z.total_out());
            self.z.decompress_vec(&input[pos..], &mut out, FlushDecompress::Sync).map_err(|e| format!("inflate: {e}"))?;
            pos += (self.z.total_in() - in0) as usize;
            let produced = self.z.total_out() - out0;
            if pos >= input.len() && out.len() < out.capacity() {
                break;
            }
            if produced == 0 && self.z.total_in() == in0 {
                break;
            }
        }
        String::from_utf8(out).map(Some).map_err(|_| "payload isn't UTF-8".into())
    }
}

/// What a received payload means for the account.
#[derive(Debug)]
pub enum Incoming {
    /// A dispatch: its name and data.
    Dispatch(String, Value),
    /// The server asks for a heartbeat now (op 1).
    BeatNow,
    /// Reconnect and resume (op 7).
    Reconnect,
    /// The session is gone (op 9): resume if `true`, else identify again.
    InvalidSession(bool),
    /// Hello (op 10): send Identify or Resume now.
    Hello,
    /// Nothing for the account (a heartbeat ack, a partial payload).
    Nothing,
}

/// Why a connection couldn't be made.
#[derive(Debug, PartialEq)]
pub enum ConnectError {
    /// Refused with an HTTP 4xx before the WebSocket opened (Cloudflare's block page, a rate
    /// limit): trying again on our own would look like a bot, so the account stops.
    Refused(u16),
    /// No connection (network, timeout, a broken handshake): tried again later.
    Failed(String),
}

impl std::fmt::Display for ConnectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConnectError::Refused(code) => write!(f, "refused (HTTP {code})"),
            ConnectError::Failed(e) => f.write_str(e),
        }
    }
}

/// How a connection ended and what to do next.
#[derive(Debug, PartialEq)]
pub enum Ended {
    /// Connect again and resume.
    Resume,
    /// Connect again with a new session.
    Identify,
    /// Too many tries: wait longer, then resume.
    Slow,
    /// Don't connect again; the text says why, for the user.
    Stop(String),
    /// Discord ended this sign-in: the token is dead, so it's forgotten and never sent again.
    Revoked,
}

/// What the user reads after [`Ended::Revoked`].
pub const REVOKED: &str = "Discord ended this account's sign-in. Zeux stopped and won't try again. Open the official Discord app first and look for an email, a warning or a password reset. Don't add the account again until that's clear.";

/// What Discord wants the user to do before going on (a new password, a verified email or
/// phone, new terms), from READY or USER_REQUIRED_ACTION_UPDATE. That's for the official app.
pub fn required_action<'a>(t: &str, d: &'a Value) -> Option<&'a str> {
    matches!(t, "READY" | "USER_REQUIRED_ACTION_UPDATE").then(|| d.get("required_action").and_then(Value::as_str)).flatten().filter(|a| !a.is_empty())
}

/// What to do after Discord closed the connection with `code` (docs.discord.food, Gateway
/// close event codes).
pub fn after_close(code: u16) -> Ended {
    match code {
        // 4003 after a sign-in that worked: Discord ended the session from its side. The official
        // client resumes and identifies once more, only to get 4004; Zeux takes the first no.
        4003 | 4004 => Ended::Revoked,
        4010..=4014 => Ended::Stop(format!("Discord refused the connection (close {code}). Zeux stopped this account; please report it.")),
        4007 | 4009 => Ended::Identify,
        4008 => Ended::Slow,
        _ => Ended::Resume,
    }
}

pub struct Gateway {
    ws: Option<WebSocket>,
    inflate: Inflater,
    pub seq: Option<u64>,
    pub session_id: Option<String>,
    pub resume_url: Option<String>,
    interval: Duration,
    /// When the next heartbeat is due (far away while not connected).
    pub beat_at: Instant,
    acked: bool,
    /// Hello came and Identify/Resume went out.
    pub hello: bool,
}

fn far() -> Instant {
    Instant::now() + Duration::from_secs(365 * 24 * 3600)
}

impl Default for Gateway {
    fn default() -> Self {
        Gateway { ws: None, inflate: Inflater::default(), seq: None, session_id: None, resume_url: None, interval: Duration::from_secs(41), beat_at: far(), acked: true, hello: false }
    }
}

impl Gateway {
    pub fn connected(&self) -> bool {
        self.ws.is_some()
    }

    /// Opens the WebSocket (to `resume_gateway_url` when resuming), with the headers Chromium
    /// sends for a page's WebSocket.
    pub async fn connect(&mut self, client: &wreq::Client, p: &Profile, resume: bool) -> Result<(), ConnectError> {
        self.drop_connection();
        let url = match (&self.resume_url, resume) {
            (Some(u), true) => format!("{}/?v=9&encoding=json&compress=zlib-stream", u.trim_end_matches('/')),
            _ => GATEWAY_URL.to_string(),
        };
        let ws = open(client, p, &url).await?;
        self.ws = Some(ws);
        self.inflate = Inflater::default();
        self.acked = true;
        self.hello = false;
        self.beat_at = far();
        Ok(())
    }

    /// Lets go of the connection without a close frame (the session stays resumable).
    pub fn drop_connection(&mut self) {
        self.ws = None;
        self.hello = false;
        self.beat_at = far();
    }

    /// Forgets the session: the next connection identifies.
    pub fn forget_session(&mut self) {
        self.seq = None;
        self.session_id = None;
        self.resume_url = None;
    }

    /// Closes as the user signing out does (1000 ends the session on Discord's side).
    pub async fn close_for_logout(&mut self) {
        if let Some(mut ws) = self.ws.take() {
            let frame = CloseFrame { code: CloseCode::Normal, reason: "".into() };
            let _ = tokio::time::timeout(Duration::from_secs(3), ws.close(Some(frame))).await;
        }
        self.forget_session();
        self.beat_at = far();
    }

    /// The next message; never resolves while not connected.
    pub async fn recv(&mut self) -> Option<Result<Message, String>> {
        match self.ws.as_mut() {
            Some(ws) => ws.next().await.map(|r| r.map_err(|e| e.to_string())),
            None => std::future::pending().await,
        }
    }

    pub async fn send(&mut self, v: &Value) -> Result<(), String> {
        let ws = self.ws.as_mut().ok_or("not connected")?;
        ws.send(Message::text(v.to_string())).await.map_err(|e| e.to_string())
    }

    /// The heartbeat is due. Err: the last one wasn't acknowledged (the connection is dead).
    pub async fn beat(&mut self) -> Result<(), String> {
        if !self.acked {
            return Err("no heartbeat ack".into());
        }
        self.acked = false;
        self.beat_at = Instant::now() + self.interval;
        let seq = self.seq;
        self.send(&json!({"op": 1, "d": seq})).await
    }

    /// A heartbeat the server asked for (op 1), whatever the timer says.
    pub async fn beat_now(&mut self) -> Result<(), String> {
        self.acked = false;
        self.beat_at = Instant::now() + self.interval;
        let seq = self.seq;
        self.send(&json!({"op": 1, "d": seq})).await
    }

    /// A text or binary message → its payload's meaning. Err: the connection is broken.
    pub fn decode(&mut self, msg: Message) -> Result<Incoming, String> {
        let text = match msg {
            Message::Binary(b) => match self.inflate.push(&b)? {
                Some(t) => t,
                None => return Ok(Incoming::Nothing),
            },
            Message::Text(t) => t.as_str().to_string(),
            _ => return Ok(Incoming::Nothing),
        };
        let v: Value = serde_json::from_str(&text).map_err(|_| "a payload that isn't JSON".to_string())?;
        Ok(self.payload(v))
    }

    fn payload(&mut self, mut v: Value) -> Incoming {
        if let Some(s) = v.get("s").and_then(Value::as_u64) {
            self.seq = Some(s);
        }
        match v.get("op").and_then(Value::as_u64).unwrap_or(99) {
            0 => {
                let t = v.get("t").and_then(Value::as_str).unwrap_or("").to_string();
                let d = v.get_mut("d").map(Value::take).unwrap_or(Value::Null);
                if t == "READY" {
                    self.session_id = d.get("session_id").and_then(Value::as_str).map(str::to_string);
                    self.resume_url = d.get("resume_gateway_url").and_then(Value::as_str).map(str::to_string);
                }
                Incoming::Dispatch(t, d)
            }
            1 => Incoming::BeatNow,
            7 => Incoming::Reconnect,
            9 => Incoming::InvalidSession(v.get("d").and_then(Value::as_bool).unwrap_or(false)),
            10 => {
                let ms = v.pointer("/d/heartbeat_interval").and_then(Value::as_u64).unwrap_or(41_250).clamp(5_000, 120_000);
                self.interval = Duration::from_millis(ms);
                // the first beat at a random point of the interval
                self.beat_at = Instant::now() + Duration::from_millis(jitter_ms(ms));
                self.acked = true;
                self.hello = true;
                Incoming::Hello
            }
            11 => {
                self.acked = true;
                Incoming::Nothing
            }
            _ => Incoming::Nothing,
        }
    }

    /// Identify (op 2) or Resume (op 6), whichever the session allows.
    pub fn hello_reply(&self, token: &str, p: &Profile, heartbeat_session: &str) -> (bool, Value) {
        match (&self.session_id, self.seq) {
            (Some(sid), Some(seq)) => (true, json!({"op": 6, "d": {"token": token, "session_id": sid, "seq": seq}})),
            _ => (false, identify(token, p, heartbeat_session)),
        }
    }
}

pub fn identify(token: &str, p: &Profile, heartbeat_session: &str) -> Value {
    json!({
        "op": 2,
        "d": {
            "token": token,
            "capabilities": CAPABILITIES,
            "properties": p.identify_properties(heartbeat_session),
            "presence": {"status": "unknown", "since": 0, "activities": [], "afk": false},
            "compress": false,
            "client_state": {"guild_versions": {}}
        }
    })
}

/// Op 37 for the channel on screen: typing, threads and activities of its server, and the
/// first 100 of the member list beside it, as the client asks when a channel opens.
pub fn subscribe(guild: &str, channel: &str) -> Value {
    json!({
        "op": 37,
        "d": {"subscriptions": {guild: {"typing": true, "threads": true, "activities": true, "channels": {channel: [[0, 99]]}}}}
    })
}

/// Opens a WebSocket to one of Discord's gateways (the main one or the QR sign-in's) the way
/// Chromium does for a page: the upgrade by hand on wreq's HTTP/1.1, with Chromium's headers in
/// its order and spelling.
pub async fn open(client: &wreq::Client, p: &Profile, url: &str) -> Result<WebSocket, ConnectError> {
    // only Discord's gateways
    if !url.starts_with("wss://") || !host_of(url).is_some_and(|h| h == "discord.gg" || h.ends_with(".discord.gg")) {
        return Err(ConnectError::Failed("an unexpected gateway address".into()));
    }
    // the upgrade by hand: wreq's own WebSocket builder writes `Connection: upgrade` and
    // header names in lowercase, which Chromium doesn't
    let key = {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.encode(uuid::Uuid::new_v4().as_bytes())
    };
    let mut order = wreq::header::OrigHeaderMap::new();
    for h in HANDSHAKE_ORDER {
        order.insert(h);
    }
    let resp = client
        .get(url.replacen("wss://", "https://", 1))
        .version(wreq::Version::HTTP_11)
        .orig_headers(order)
        .header("connection", "Upgrade")
        .header("pragma", "no-cache")
        .header("cache-control", "no-cache")
        .header("user-agent", p.user_agent())
        .header("upgrade", "websocket")
        .header("origin", ORIGIN)
        .header("sec-websocket-version", "13")
        .header("accept-encoding", "gzip, deflate, br, zstd")
        .header("accept-language", p.host.locale.clone())
        .header("sec-websocket-key", key.clone())
        .header("sec-websocket-extensions", "permessage-deflate; client_max_window_bits")
        .send()
        .await
        .map_err(|e| ConnectError::Failed(crate::rest::short_error(&e)))?;
    let status = resp.status().as_u16();
    if (400..500).contains(&status) {
        return Err(ConnectError::Refused(status));
    }
    if status != 101 {
        return Err(ConnectError::Failed(format!("HTTP {status} instead of a WebSocket")));
    }
    let h = resp.headers();
    let has = |name: &str, want: &str| h.get(name).and_then(|v| v.to_str().ok()).is_some_and(|v| v.to_ascii_lowercase().contains(want));
    let accept = tokio_tungstenite::tungstenite::handshake::derive_accept_key(key.as_bytes());
    if !has("upgrade", "websocket") || !has("connection", "upgrade") || h.get("sec-websocket-accept").and_then(|v| v.to_str().ok()) != Some(accept.as_str()) {
        return Err(ConnectError::Failed("a broken WebSocket handshake".into()));
    }
    // compressed frames are something Zeux can't read yet: better no connection than a wrong one
    if h.contains_key("sec-websocket-extensions") {
        return Err(ConnectError::Failed("the gateway turned on permessage-deflate, which Zeux can't read yet".into()));
    }
    let upgraded = resp.upgrade().await.map_err(|e| ConnectError::Failed(crate::rest::short_error(&e)))?;
    Ok(WebSocketStream::from_raw_socket(upgraded, Role::Client, None).await)
}

fn host_of(url: &str) -> Option<&str> {
    url.split_once("://")?.1.split(['/', '?', ':']).next()
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::ZlibEncoder;
    use std::io::Write;

    /// What Discord sends: one zlib stream, each payload sync-flushed.
    fn stream(payloads: &[&str]) -> Vec<Vec<u8>> {
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        let mut out = Vec::new();
        for p in payloads {
            enc.write_all(p.as_bytes()).unwrap();
            enc.flush().unwrap();
            out.push(std::mem::take(enc.get_mut()));
        }
        out
    }

    #[test]
    fn identify_in_the_clients_key_order() {
        let p = crate::profile::Profile::new(crate::profile::Build::stable(1), crate::profile::Host::detect());
        let text = identify("t", &p, "h").to_string();
        assert!(text.starts_with(r#"{"op":2,"d":{"token":"t","capabilities":"#), "{text}");
        assert!(text.contains(r#""properties":{"os":"#), "{text}");
        assert!(text.ends_with(r#""presence":{"status":"unknown","since":0,"activities":[],"afk":false},"compress":false,"client_state":{"guild_versions":{}}}}"#), "{text}");
    }

    #[test]
    fn inflates_a_shared_stream() {
        let big = format!("{{\"op\":0,\"t\":\"READY\",\"s\":1,\"d\":{{\"x\":\"{}\"}}}}", "a".repeat(300_000));
        let parts = stream(&["{\"op\":10,\"d\":{\"heartbeat_interval\":41250}}", &big, "{\"op\":11}"]);
        let mut inf = Inflater::default();
        assert_eq!(inf.push(&parts[0]).unwrap().unwrap(), "{\"op\":10,\"d\":{\"heartbeat_interval\":41250}}");
        // a payload split in two messages
        let (a, b) = parts[1].split_at(parts[1].len() / 2);
        assert_eq!(inf.push(a).unwrap(), None);
        assert_eq!(inf.push(b).unwrap().unwrap(), big);
        assert_eq!(inf.push(&parts[2]).unwrap().unwrap(), "{\"op\":11}");
    }

    #[test]
    fn hello_ready_and_heartbeats() {
        let mut g = Gateway::default();
        assert!(matches!(g.payload(json!({"op": 10, "d": {"heartbeat_interval": 41250}})), Incoming::Hello));
        assert!(g.hello && g.beat_at <= Instant::now() + Duration::from_millis(41250));
        let r = g.payload(json!({"op": 0, "t": "READY", "s": 1, "d": {"session_id": "abc", "resume_gateway_url": "wss://gateway-us-east1-b.discord.gg"}}));
        assert!(matches!(r, Incoming::Dispatch(ref t, _) if t == "READY"));
        assert_eq!((g.seq, g.session_id.as_deref()), (Some(1), Some("abc")));
        assert!(matches!(g.payload(json!({"op": 9, "d": true})), Incoming::InvalidSession(true)));
        let p = Profile::new(crate::profile::Build::stable(1), crate::profile::Host::detect());
        let (resume, v) = g.hello_reply("t", &p, "h");
        assert!(resume);
        assert_eq!(v["op"], 6);
        assert_eq!(v["d"]["seq"], 1);
        g.forget_session();
        let (resume, v) = g.hello_reply("t", &p, "h");
        assert!(!resume);
        assert_eq!(v["d"]["presence"]["status"], "unknown");
        assert_eq!(v["d"]["compress"], false);
        assert_eq!(v["d"]["capabilities"], CAPABILITIES);
    }

    #[test]
    fn required_actions() {
        let d = serde_json::json!({"required_action": "UPDATE_PASSWORD"});
        assert_eq!(required_action("READY", &d), Some("UPDATE_PASSWORD"));
        assert_eq!(required_action("USER_REQUIRED_ACTION_UPDATE", &d), Some("UPDATE_PASSWORD"));
        assert_eq!(required_action("MESSAGE_CREATE", &d), None);
        assert_eq!(required_action("READY", &serde_json::json!({"required_action": null})), None);
        assert_eq!(required_action("READY", &serde_json::json!({})), None);
    }

    #[test]
    fn close_codes() {
        assert_eq!(after_close(4004), Ended::Revoked);
        assert_eq!(after_close(4003), Ended::Revoked);
        assert_eq!(after_close(4009), Ended::Identify);
        assert_eq!(after_close(4000), Ended::Resume);
        assert_eq!(after_close(1006), Ended::Resume);
        assert_eq!(host_of("wss://gateway-us-east1-b.discord.gg/?v=9"), Some("gateway-us-east1-b.discord.gg"));
    }
}
