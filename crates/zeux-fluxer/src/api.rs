//! Fluxer's HTTP side: which addresses a server has, signing in from a browser, its API with
//! its limits kept to, and its files. The session token goes only in a header, only to the API.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reqwest::{Client, Method, Response, Url, redirect};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Semaphore;
use zeux_plugin::upload::{Counted, Progress};
use zeux_plugin::*;

use crate::model::{File, clean, list, text};

/// Past this a picture isn't fetched.
const PICTURE: usize = 64 << 20;
/// How often one request waits for its turn when the server says it came too soon.
const TURNS: u32 = 5;
/// What a gate for every request is called.
const ALL: &str = "*";

/// What an API call ended with instead of an answer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Fail {
    /// The server's name for it ("UNAUTHORIZED"); "" when it isn't the server's.
    pub kind: String,
    /// For the user.
    pub text: String,
    pub status: u16,
}

impl Fail {
    pub fn new(text: impl Into<String>) -> Fail {
        Fail { text: text.into(), ..Default::default() }
    }

    fn from_answer(status: u16, v: &Value) -> Fail {
        let first = v.pointer("/errors/0");
        let kind = match text(v, "code") {
            // (which field, and what is wrong with it)
            "INVALID_FORM_BODY" | "VALIDATION_ERROR" => first.map(|e| text(e, "code")).filter(|c| !c.is_empty()).unwrap_or("INVALID_FORM_BODY"),
            k => k,
        }
        .to_string();
        let said = first.map(|e| text(e, "message")).filter(|m| !m.is_empty()).unwrap_or(text(v, "message"));
        let words = match kind.as_str() {
            "UNAUTHORIZED" => "this session has ended".into(),
            "MISSING_PERMISSIONS" | "MISSING_ACCESS" => "you may not do that here".into(),
            "SLOWMODE_RATE_LIMITED" => format!("slow mode: you can send again in {} s", v.get("retry_after").and_then(Value::as_f64).unwrap_or(1.0).ceil().max(1.0)),
            "CANNOT_SEND_MESSAGES_TO_USER" => "one of you has blocked the other".into(),
            "UNKNOWN_USER" => "there's no such person".into(),
            "UNKNOWN_MESSAGE" => "that message isn't there any more".into(),
            "UNKNOWN_CHANNEL" | "UNKNOWN_GUILD" => "that isn't there, or isn't open to you".into(),
            "UNKNOWN_INVITE" => "that invite isn't valid any more".into(),
            "USER_BANNED_FROM_GUILD" | "USER_IP_BANNED_FROM_GUILD" => "you're banned there".into(),
            "FILE_SIZE_TOO_LARGE" => "the file is too large".into(),
            "COMMUNICATION_DISABLED" => "you're timed out there".into(),
            "RATE_LIMITED" => "too much at once: try again in a moment".into(),
            _ if !said.is_empty() => said.trim_end_matches('.').into(),
            "" if status == 401 => "this session has ended".into(),
            "" => format!("the server answered {status}"),
            k => k.to_lowercase().replace('_', " "),
        };
        Fail { kind, text: words, status }
    }

    /// The session is over: trying again changes nothing, and too many tries lock you out.
    pub fn ended(&self) -> bool {
        self.status == 401
    }
}

fn here(u: &Url) -> bool {
    matches!(u.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
}

/// An address the token or your messages may go to: encrypted, or on this computer.
fn safe(address: &str, tls: &str, clear: &str) -> Option<Url> {
    let u = Url::parse(address).ok()?;
    (u.scheme() == tls || (u.scheme() == clear && here(&u))).then_some(u)
}

/// The address a server is asked at for what was typed.
fn place(typed: &str) -> Result<String, String> {
    let t = typed.trim().trim_end_matches('/');
    if t.is_empty() || t.contains(char::is_whitespace) {
        return Err("that isn't a server's address".into());
    }
    let a = if t.contains("://") { t.to_string() } else { format!("https://{t}") };
    let u = safe(&a, "https", "http").ok_or(if t.contains("://") { "the server's address has to start with https://" } else { "that isn't a server's address" })?;
    Ok(u.origin().ascii_serialization())
}

/// A server and a session on it.
#[derive(Clone)]
pub struct Api {
    http: Client,
    files_http: Client,
    pub base: String,
    pub ws: String,
    /// Pictures and attachments.
    pub media: String,
    /// The pages of its own client, and where its short invitations are.
    pub web: String,
    pub invite: String,
    /// Files can go up on their own, before the message they're in.
    ahead: bool,
    pub token: Secret,
    /// When a kind of request may be made again.
    gates: Arc<Mutex<HashMap<String, Instant>>>,
    pictures: Arc<Semaphore>,
}

fn client(r: redirect::Policy) -> Result<Client, Fail> {
    let b = Client::builder().user_agent("Zeux").connect_timeout(Duration::from_secs(15)).read_timeout(Duration::from_secs(40)).redirect(r);
    let b = match tls::roots() {
        Some(r) => b.tls_certs_only(r.iter().filter_map(|c| reqwest::Certificate::from_der(c).ok())),
        None => b,
    };
    b.build().map_err(|e| Fail::new(short(&e)))
}

fn clients() -> Result<(Client, Client), Fail> {
    // (a file never sends us to another server)
    let same = redirect::Policy::custom(|a| {
        let from = a.previous().first().map(|u| u.origin());
        if a.previous().len() < 4 && from == Some(a.url().origin()) { a.follow() } else { a.stop() }
    });
    Ok((client(redirect::Policy::none())?, client(same)?))
}

/// An error without the address in it (one can name a chat).
fn short(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        return "the server doesn't answer".into();
    }
    let mut at: &dyn std::error::Error = e;
    while let Some(s) = at.source() {
        at = s;
    }
    if e.is_connect() { format!("can't reach the server: {at}") } else { at.to_string() }
}

/// A sign-in that waits for you to enter its code where you're signed in.
#[derive(Clone)]
pub struct Handoff {
    pub code: String,
    secret: String,
    until: u64,
}

impl Api {
    /// Asks the server for its addresses.
    pub async fn find(typed: &str, token: Secret) -> Result<Api, Fail> {
        let (http, files_http) = clients()?;
        let origin = place(typed).map_err(Fail::new)?;
        // (where the server is may be told by another address of its own, as fluxer.app's is; the
        // question has nothing of the account in it. Never from an encrypted one to a plain one)
        let on = redirect::Policy::custom(|a| {
            let plain = a.url().scheme() != "https" && a.previous().iter().any(|u| u.scheme() == "https");
            if a.previous().len() > 4 || plain { a.stop() } else { a.follow() }
        });
        let r = client(on)?.get(format!("{origin}/.well-known/fluxer")).timeout(Duration::from_secs(20)).send().await.map_err(|e| Fail::new(short(&e)))?;
        let status = r.status().as_u16();
        let v: Value = serde_json::from_slice(&whole(r, 4 << 20).await?).unwrap_or_default();
        let at = |k: &str| v.pointer(&format!("/endpoints/{k}")).and_then(Value::as_str).unwrap_or("").trim_end_matches('/').to_string();
        let base = Some(at("api_public")).filter(|a| !a.is_empty()).unwrap_or_else(|| at("api"));
        if base.is_empty() || at("gateway").is_empty() {
            return Err(Fail { status, ..Fail::new("there's no Fluxer server at that address") });
        }
        if safe(&base, "https", "http").is_none() || safe(&at("gateway"), "wss", "ws").is_none() {
            return Err(Fail::new("the server's connection isn't encrypted"));
        }
        let web = |k: &str| Some(at(k)).filter(|a| safe(a, "https", "http").is_some()).unwrap_or_default();
        let ahead = v.pointer("/features/presigned_attachment_uploads").and_then(Value::as_bool).unwrap_or(false);
        Ok(Api { http, files_http, base, ws: at("gateway"), media: web("media"), web: web("webapp"), invite: web("invite"), ahead, token, gates: Arc::default(), pictures: Arc::new(Semaphore::new(6)) })
    }

    // -------------------------------------------------------------- signing in

    /// The page where the code is entered, once you're signed in there.
    pub fn code_page(&self) -> String {
        if !self.web.starts_with("https://") && !self.web.starts_with("http://") { String::new() } else { format!("{}/login?handoff=1", self.web) }
    }

    pub async fn handoff(&self) -> Result<Handoff, Fail> {
        let mut v = self.call(Method::POST, "/auth/handoff/initiate", Some(json!({}))).await?;
        clean(&mut v);
        let h = Handoff { code: text(&v, "code").into(), secret: text(&v, "poll_secret").into(), until: crate::model::when(text(&v, "expires_at")) };
        if h.code.is_empty() || h.code.contains('/') || h.secret.is_empty() { Err(Fail::new("the server gave no code to sign in with")) } else { Ok(h) }
    }

    /// The session's token, once the code was entered. None: it ran out.
    pub async fn wait_handoff(&self, h: &Handoff) -> Result<Option<Secret>, Fail> {
        let until = if h.until > 0 { h.until } else { time::now_ms() + 300_000 };
        let mut lost = 0;
        while time::now_ms() < until {
            tokio::time::sleep(Duration::from_secs(2)).await;
            let v = match self.call(Method::POST, &format!("/auth/handoff/{}/status", percent(&h.code)), Some(json!({"poll_secret": h.secret}))).await {
                Ok(v) => v,
                // (one lost answer isn't the end of it)
                Err(e) if e.status == 0 && lost < 5 => {
                    lost += 1;
                    continue;
                }
                Err(e) => return Err(e),
            };
            match text(&v, "status") {
                "completed" if !text(&v, "token").is_empty() => return Ok(Some(Secret(text(&v, "token").into()))),
                "completed" => return Err(Fail::new("the server didn't sign us in, or say why")),
                "denied" => return Err(Fail::new("the sign-in was turned down")),
                "expired" => return Ok(None),
                _ => {}
            }
        }
        Ok(None)
    }

    /// Nobody waits for it any more.
    pub async fn drop_handoff(&self, h: &Handoff) {
        let _ = self.call(Method::DELETE, &format!("/auth/handoff/{}", percent(&h.code)), Some(json!({"poll_secret": h.secret}))).await;
    }

    // -------------------------------------------------------------- requests

    pub async fn get(&self, path: &str) -> Result<Value, Fail> {
        self.call(Method::GET, path, None).await
    }

    pub async fn call(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value, Fail> {
        self.request(method, path, "application/json", body.map(|b| b.to_string().into_bytes()), Duration::from_secs(40)).await
    }

    async fn request(&self, method: Method, path: &str, kind: &str, body: Option<Vec<u8>>, patience: Duration) -> Result<Value, Fail> {
        let gate = format!("{method} {}", path.split('?').next().unwrap_or(""));
        let mut turn = 0;
        loop {
            self.wait(&gate).await;
            let mut r = self.http.request(method.clone(), format!("{}/v1{path}", self.base)).timeout(patience);
            if !self.token.0.is_empty() {
                r = r.header("authorization", &self.token.0);
            }
            if let Some(b) = &body {
                r = r.header("content-type", kind).body(b.clone());
            }
            let r = r.send().await.map_err(|e| Fail::new(short(&e)))?;
            let status = r.status().as_u16();
            let after = r.headers().get("retry-after").and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<f64>().ok());
            let mut v: Value = serde_json::from_slice(&whole(r, 256 << 20).await?).unwrap_or_default();
            clean(&mut v);
            if status == 429 && turn < TURNS {
                turn += 1;
                let s = v.get("retry_after").and_then(Value::as_f64).or(after).unwrap_or(2.0).clamp(0.0, 60.0);
                let every = v.get("global").and_then(Value::as_bool).unwrap_or(false);
                self.close(if every { ALL } else { &gate }, Duration::from_secs_f64(s + 0.05));
                continue;
            }
            return if (200..300).contains(&status) { Ok(v) } else { Err(Fail::from_answer(status, &v)) };
        }
    }

    fn close(&self, gate: &str, long: Duration) {
        let mut g = self.gates.lock().unwrap_or_else(|e| e.into_inner());
        g.retain(|_, t| *t > Instant::now());
        g.insert(gate.into(), Instant::now() + long);
    }

    async fn wait(&self, gate: &str) {
        loop {
            let until = {
                let g = self.gates.lock().unwrap_or_else(|e| e.into_inner());
                g.get(gate).copied().max(g.get(ALL).copied())
            };
            match until {
                Some(t) if t > Instant::now() => tokio::time::sleep_until(t.into()).await,
                _ => return,
            }
        }
    }

    // -------------------------------------------------------------- files

    /// Only from the server's own two: an address in a message never gets a request from here.
    /// And whether it's the API's, which wants to know who asks.
    fn ours(&self, url: &str) -> Option<bool> {
        let under = |b: &str| !b.is_empty() && url.strip_prefix(b).is_some_and(|r| r.starts_with('/'));
        let api = under(&format!("{}/v1", self.base));
        (api || under(&self.media)).then_some(api)
    }

    /// What a player has to send along to be given a file.
    pub fn header_for(&self, url: &str) -> String {
        if self.ours(url) == Some(true) { format!("Authorization: {}", self.token.0) } else { String::new() }
    }

    async fn fetch(&self, url: &str) -> Result<Response, String> {
        let api = self.ours(url).ok_or("not one of the server's files")?;
        let mut r = self.files_http.get(url);
        if api {
            r = r.header("authorization", &self.token.0);
        }
        let r = r.send().await.map_err(|e| short(&e))?;
        if r.status().is_success() { Ok(r) } else { Err(format!("the file server answered {}", r.status().as_u16())) }
    }

    pub async fn picture(&self, url: &str) -> Result<Vec<u8>, String> {
        let _turn = self.pictures.acquire().await;
        whole(self.fetch(url).await?, PICTURE).await.map_err(|e| e.text)
    }

    /// An attachment's address that still works: they're only good for a day.
    pub async fn fresh(&self, url: &str) -> String {
        if !runs_out(url, time::now_ms() + 60_000) {
            return url.into();
        }
        let v = self.call(Method::POST, "/attachments/refresh-urls", Some(json!({"attachment_urls": [url]}))).await.unwrap_or_default();
        let new = v.pointer("/refreshed_urls/0/refreshed").and_then(Value::as_str).unwrap_or("");
        if new.is_empty() { url.into() } else { new.into() }
    }

    /// Into a file, whole or not at all.
    pub async fn save(&self, url: &str, path: &str) -> Result<(), String> {
        let mut r = self.fetch(url).await?;
        let tmp = format!("{path}.tmp");
        let write = async {
            let mut f = tokio::fs::File::create(&tmp).await.map_err(|e| e.to_string())?;
            while let Some(part) = r.chunk().await.map_err(|e| short(&e))? {
                f.write_all(&part).await.map_err(|e| e.to_string())?;
            }
            f.flush().await.map_err(|e| e.to_string())?;
            drop(f);
            tokio::fs::rename(&tmp, path).await.map_err(|e| e.to_string())
        };
        let done = write.await;
        if done.is_err() {
            let _ = tokio::fs::remove_file(&tmp).await;
        }
        done
    }

    /// Posts a message with a file. `about`: more to say of the file (a voice message's length).
    pub async fn post_file(&self, channel: &str, mut body: Value, name: &str, mime: &str, from: Bytes, about: Value, up: &Progress) -> Result<Value, Fail> {
        let path = format!("/channels/{channel}/messages");
        if self.ahead {
            match self.up_ahead(channel, name, mime, &from, up).await {
                Ok(mut file) => {
                    merge(&mut file, about);
                    body["attachments"] = json!([file]);
                    return self.call(Method::POST, &path, Some(body)).await;
                }
                Err(e) if e.kind == "FEATURE_TEMPORARILY_DISABLED" => {}
                Err(e) => return Err(e),
            }
        }
        let mut file = json!({"id": 0, "filename": name, "content_type": mime});
        merge(&mut file, about);
        body["attachments"] = json!([file]);
        let bytes = from.all().await?;
        let (kind, form) = form(&body.to_string(), name, mime, &bytes);
        drop(bytes);
        self.request(Method::POST, &path, &kind, Some(form), Duration::from_secs(900)).await
    }

    /// Puts a file where the server says: how the message names it then.
    async fn up_ahead(&self, channel: &str, name: &str, mime: &str, from: &Bytes, up: &Progress) -> Result<Value, Fail> {
        let size = from.len().await?;
        let ask = json!({"attachments": [{"id": 0, "filename": name, "file_size": size, "content_type": mime}]});
        let v = self.call(Method::POST, &format!("/channels/{channel}/attachments"), Some(ask)).await?;
        let plan = v.pointer("/attachments/0").cloned().unwrap_or_default();
        let kind = Some(text(&plan, "content_type")).filter(|k| !k.is_empty()).unwrap_or(mime).to_string();
        let key = text(&plan, "upload_filename");
        up.start(size);
        if text(&plan, "upload_mode") == "multipart" {
            let step = plan.get("part_size").and_then(Value::as_u64).filter(|s| *s > 0).ok_or_else(|| Fail::new("the server didn't say how to send the file"))?;
            let mut parts: Vec<Value> = list(plan.get("parts"));
            parts.sort_by_key(|p| p.get("part_number").and_then(Value::as_u64));
            for (i, p) in parts.iter().enumerate() {
                self.put(text(p, "upload_url"), "", up.body(from.part(i as u64 * step, step).await?)).await?;
            }
            let done = json!({"uploads": [{"upload_filename": key, "upload_id": text(&plan, "upload_id")}]});
            self.call(Method::POST, &format!("/channels/{channel}/attachments/complete"), Some(done)).await?;
        } else {
            self.put(text(&plan, "upload_url"), &kind, up.body(from.all().await?)).await?;
        }
        Ok(json!({"id": 0, "filename": name, "upload_filename": key, "file_size": size, "content_type": kind}))
    }

    /// (the address is the key to it: no token goes there)
    async fn put(&self, url: &str, kind: &str, bytes: Counted) -> Result<(), Fail> {
        safe(url, "https", "http").ok_or_else(|| Fail::new("the server didn't say where to send the file"))?;
        let mut r = self.http.put(url).timeout(Duration::from_secs(900)).body(reqwest::Body::wrap(bytes));
        if !kind.is_empty() {
            r = r.header("content-type", kind);
        }
        let r = r.send().await.map_err(|e| Fail::new(short(&e)))?;
        let status = r.status().as_u16();
        if r.status().is_success() { Ok(()) } else { Err(Fail { status: 0, ..Fail::new(format!("the file didn't go up: the server answered {status}")) }) }
    }
}

/// What is sent as a file: one on the disk, read a part at a time, or what is in memory.
pub enum Bytes {
    Path(String),
    Memory(Vec<u8>),
}

impl Bytes {
    /// The file at `path`: a photo without where and when it was taken (`details::read`), the
    /// rest as it is.
    pub async fn file(path: String) -> Bytes {
        match media::mime_of_name(&path).starts_with("image/") {
            // (one that can't be read says so when it goes up)
            true => details::read(&path).await.map_or(Bytes::Path(path), Bytes::Memory),
            false => Bytes::Path(path),
        }
    }

    async fn len(&self) -> Result<u64, Fail> {
        match self {
            Bytes::Path(p) => Ok(tokio::fs::metadata(p).await.ok().filter(|m| m.is_file()).ok_or_else(|| Fail::new("the file can't be read"))?.len()),
            Bytes::Memory(b) => Ok(b.len() as u64),
        }
    }

    async fn all(&self) -> Result<Vec<u8>, Fail> {
        match self {
            Bytes::Path(p) => tokio::fs::read(p).await.map_err(|e| Fail::new(format!("the file can't be read: {e}"))),
            Bytes::Memory(b) => Ok(b.clone()),
        }
    }

    async fn part(&self, at: u64, most: u64) -> Result<Vec<u8>, Fail> {
        match self {
            Bytes::Path(p) => {
                use tokio::io::AsyncSeekExt;
                let no = |e: std::io::Error| Fail::new(format!("the file can't be read: {e}"));
                let mut f = tokio::fs::File::open(p).await.map_err(no)?;
                f.seek(std::io::SeekFrom::Start(at)).await.map_err(no)?;
                let mut out = Vec::new();
                f.take(most).read_to_end(&mut out).await.map_err(no)?;
                Ok(out)
            }
            Bytes::Memory(b) => Ok(b.iter().skip(at as usize).take(most as usize).copied().collect()),
        }
    }
}

fn merge(into: &mut Value, more: Value) {
    if let (Value::Object(a), Value::Object(b)) = (into, more) {
        a.extend(b);
    }
}

/// Whether a signed address is over by then (`ex`: seconds, in hexadecimal).
fn runs_out(url: &str, by_ms: u64) -> bool {
    let ex = url.split_once('?').and_then(|(_, q)| q.split('&').find_map(|p| p.strip_prefix("ex=")));
    ex.and_then(|e| u64::from_str_radix(e, 16).ok()).is_some_and(|s| s > 0 && s.saturating_mul(1000) < by_ms)
}

/// A picture's address with a small copy asked for, unless it moves: the whole file then.
pub fn smaller(f: &File, side: u32) -> String {
    if f.width.max(f.height) <= side || matches!(f.content_type.as_str(), "image/gif" | "image/webp" | "image/apng") {
        return f.url.clone();
    }
    let across = if f.width >= f.height { side } else { (side as u64 * f.width as u64 / f.height.max(1) as u64).max(1) as u32 };
    with(&f.url, &format!("width={across}"))
}

pub fn with(url: &str, more: &str) -> String {
    format!("{url}{}{more}", if url.contains('?') { '&' } else { '?' })
}

async fn whole(mut r: Response, most: usize) -> Result<Vec<u8>, Fail> {
    let mut out = Vec::new();
    while let Some(part) = r.chunk().await.map_err(|e| Fail::new(short(&e)))? {
        if out.len() + part.len() > most {
            return Err(Fail::new("too large"));
        }
        out.extend_from_slice(&part);
    }
    Ok(out)
}

/// A form with a message and its file: its content type and body.
fn form(message: &str, name: &str, mime: &str, bytes: &[u8]) -> (String, Vec<u8>) {
    let mut line = format!("zeux{:x}", time::now_ms());
    // (it may not be in either)
    while bytes.windows(line.len()).any(|w| w == line.as_bytes()) || message.contains(&line) {
        line.push('x');
    }
    let name: String = name.chars().map(|c| if c.is_control() { '_' } else { c }).collect::<String>().replace('"', "%22");
    let mut b = format!("--{line}\r\nContent-Disposition: form-data; name=\"payload_json\"\r\nContent-Type: application/json\r\n\r\n{message}\r\n--{line}\r\nContent-Disposition: form-data; name=\"files[0]\"; filename=\"{name}\"\r\nContent-Type: {mime}\r\n\r\n").into_bytes();
    b.extend_from_slice(bytes);
    b.extend_from_slice(format!("\r\n--{line}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={line}"), b)
}

/// For a path or a query.
pub fn percent(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out += &format!("%{b:02X}"),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn where_a_server_is() {
        assert_eq!(place(" fluxer.app/ ").unwrap(), "https://fluxer.app");
        assert_eq!(place("https://chat.example.org/channels/@me").unwrap(), "https://chat.example.org");
        assert_eq!(place("http://127.0.0.1:80").unwrap(), "http://127.0.0.1");
        for bad in ["", "a b", "http://example.org", "ftp://example.org", "http://localhost.example.org"] {
            assert!(place(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn errors_in_words() {
        let f = |s, v: Value| Fail::from_answer(s, &v);
        let e = f(400, json!({"code": "INVALID_FORM_BODY", "message": "Input Validation Error", "errors": [{"path": "content", "code": "CONTENT_EXCEEDS_MAX_LENGTH", "message": "It's too long."}]}));
        assert_eq!((e.kind.as_str(), e.text.as_str()), ("CONTENT_EXCEEDS_MAX_LENGTH", "It's too long"));
        assert_eq!(f(400, json!({"code": "SLOWMODE_RATE_LIMITED", "retry_after": 2.2})).text, "slow mode: you can send again in 3 s");
        assert_eq!(f(418, json!({"code": "SOMETHING_ELSE"})).text, "something else");
        assert!(f(401, Value::Null).ended() && !f(403, json!({"code": "MISSING_PERMISSIONS"})).ended());
    }

    #[test]
    fn addresses_of_files() {
        let u = "https://m/attachments/1/2/a.png?ex=65000000&is=1&hm=ab";
        assert!(runs_out(u, 0x65000000 * 1000 + 1) && !runs_out(u, 0x65000000 * 1000 - 1));
        assert!(!runs_out("https://m/a.png", u64::MAX) && !runs_out("https://m/a.png?ex=0", u64::MAX));
        let f = |mime: &str, width, height| File { url: u.into(), content_type: mime.into(), width, height, ..Default::default() };
        assert_eq!(smaller(&f("image/png", 1000, 2000), 500), format!("{u}&width=250"));
        assert_eq!(smaller(&f("image/gif", 1000, 2000), 500), u);
        assert_eq!(smaller(&f("image/png", 100, 200), 500), u);
        assert_eq!(with("https://m/a", "size=1"), "https://m/a?size=1");
    }

    #[test]
    fn a_form_with_a_file() {
        let (kind, body) = form("{\"content\":\"hi\"}", "a\"b\r\n.png", "image/png", b"\x00\r\n--x");
        let line = kind.split_once("boundary=").unwrap().1;
        let s = String::from_utf8_lossy(&body);
        assert!(s.starts_with(&format!("--{line}\r\n")) && s.ends_with(&format!("\r\n--{line}--\r\n")));
        assert!(s.contains("filename=\"a%22b__.png\"\r\n") && s.contains("\r\n\r\n{\"content\":\"hi\"}\r\n"));
        assert_eq!(percent("👍 a/b"), "%F0%9F%91%8D%20a%2Fb");
    }
}
