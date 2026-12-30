//! Stoat's HTTP side: which addresses a server has, signing in, its API with its limits kept
//! to, and its files. The session token goes only in a header, to the API and the file server.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reqwest::{Client, Method, Response, Url, redirect};
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::sync::Semaphore;
use zeux_plugin::upload::Progress;
use zeux_plugin::*;

use crate::model::{clean, text};

/// Past this a picture isn't fetched.
const PICTURE: usize = 64 << 20;
/// How often one request waits for its turn when the server says it came too soon.
const TURNS: u32 = 5;

/// What an API call ended with instead of an answer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Fail {
    /// The server's name for it ("InvalidSession"); "" when it isn't the server's.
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
        let kind = text(v, "type").to_string();
        let max = v.get("max").and_then(Value::as_u64).unwrap_or(0);
        let words = match kind.as_str() {
            "InvalidCredentials" => "the email, the password or the code is wrong".into(),
            "InvalidSession" | "InvalidToken" => "this session has ended".into(),
            "UnverifiedAccount" => "the account's email address isn't confirmed yet".into(),
            "LockedOut" => "too many tries: the account is locked for a while".into(),
            "DisabledAccount" => "the account is disabled".into(),
            "OnboardingNotFinished" => "the account has no username yet: finish setting it up in Stoat".into(),
            "MissingPermission" => format!("you may not do that here ({})", text(v, "permission")),
            "MissingUserPermission" => "they don't take messages from you: be friends on Stoat first".into(),
            "InSlowmode" => format!("slow mode: you can send again in {} s", v.get("retry_after").and_then(Value::as_u64).unwrap_or(0).max(1)),
            "Blocked" => "you've blocked them".into(),
            "BlockedByOther" => "they've blocked you".into(),
            "UnknownUser" => "there's no such person".into(),
            "UnknownMessage" => "that message isn't there any more".into(),
            "UnknownChannel" | "UnknownServer" => "that isn't there, or isn't open to you".into(),
            "InvalidInvite" | "UnknownInvite" => "that invite isn't valid any more".into(),
            "Banned" => "you're banned there".into(),
            "PayloadTooLarge" => "it's too long".into(),
            "FileTooLarge" | "FileTooLargeForUpload" => format!("the file is too large (the limit is {})", media::size_text(max)),
            "FileTypeNotAllowed" => "the server doesn't take that kind of file".into(),
            "TooManyServers" => format!("you're in {max} servers, as many as you can be"),
            "NotFound" if status == 404 => "it isn't there".into(),
            "" if status == 401 => "this session has ended".into(),
            "" => format!("the server answered {status}"),
            k => words(k),
        };
        Fail { kind, text: words, status }
    }

    /// The session is over: trying again changes nothing.
    pub fn ended(&self) -> bool {
        self.status == 401 || matches!(self.kind.as_str(), "InvalidSession" | "InvalidToken" | "OnboardingNotFinished" | "DisabledAccount")
    }
}

/// "CannotEditMessage" as "cannot edit message".
fn words(kind: &str) -> String {
    let mut out = String::new();
    for c in kind.chars() {
        if c.is_uppercase() && !out.is_empty() {
            out.push(' ');
        }
        out.extend(c.to_lowercase());
    }
    out
}

fn here(u: &Url) -> bool {
    matches!(u.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
}

/// An address the token or your messages may go to: encrypted, or on this computer.
fn safe(address: &str, tls: &str, clear: &str) -> Option<Url> {
    let u = Url::parse(address).ok()?;
    (u.scheme() == tls || (u.scheme() == clear && here(&u))).then_some(u)
}

/// Where a server's API may be, for what was typed as its address.
fn places(typed: &str) -> Result<Vec<String>, String> {
    let t = typed.trim().trim_end_matches('/');
    if t.is_empty() || t.contains(char::is_whitespace) {
        return Err("that isn't a server's address".into());
    }
    if t.contains("://") {
        safe(t, "https", "http").ok_or("the server's address has to start with https://")?;
        return Ok(vec![t.into(), format!("{t}/api")]);
    }
    let bare = t.strip_prefix("www.").or_else(|| t.strip_prefix("app.")).unwrap_or(t);
    if matches!(bare, "stoat.chat" | "revolt.chat" | "api.stoat.chat" | "api.revolt.chat") {
        return Ok(vec!["https://api.stoat.chat".into()]);
    }
    // (a server of one's own has it under /api)
    let v = vec![format!("https://{t}/api"), format!("https://api.{t}"), format!("https://{t}")];
    if v.iter().any(|a| safe(a, "https", "https").is_none()) {
        return Err("that isn't a server's address".into());
    }
    Ok(v)
}

/// A server and a session on it.
#[derive(Clone)]
pub struct Api {
    http: Client,
    files_http: Client,
    pub base: String,
    pub ws: String,
    /// The file server, and the one other sites' pictures come through.
    pub files: String,
    pub proxy: String,
    /// The largest attachment it takes (0: it didn't say).
    pub largest: u64,
    pub token: Secret,
    /// When a kind of request may be made again.
    gates: Arc<Mutex<HashMap<String, Instant>>>,
    pictures: Arc<Semaphore>,
}

fn clients() -> Result<(Client, Client), Fail> {
    let build = |r: redirect::Policy| {
        let b = Client::builder().user_agent("Zeux").connect_timeout(Duration::from_secs(15)).read_timeout(Duration::from_secs(40)).redirect(r);
        let b = match tls::roots() {
            Some(r) => b.tls_certs_only(r.iter().filter_map(|c| reqwest::Certificate::from_der(c).ok())),
            None => b,
        };
        b.build().map_err(|e| Fail::new(short(&e)))
    };
    // a file's preview sends on to the file itself, on the same server; nothing goes further
    let same = redirect::Policy::custom(|a| {
        let from = a.previous().first().map(|u| u.origin());
        if a.previous().len() < 4 && from == Some(a.url().origin()) { a.follow() } else { a.stop() }
    });
    Ok((build(redirect::Policy::none())?, build(same)?))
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

impl Api {
    /// Asks the server for its addresses.
    pub async fn find(typed: &str, token: Secret) -> Result<Api, Fail> {
        let (http, files_http) = clients()?;
        let mut why = Fail::new("that server doesn't answer");
        for base in places(typed).map_err(Fail::new)? {
            let r = async {
                let r = http.get(format!("{base}/")).timeout(Duration::from_secs(20)).send().await.map_err(|e| Fail::new(short(&e)))?;
                let status = r.status().as_u16();
                let v: Value = serde_json::from_slice(&whole(r, 1 << 20).await?).unwrap_or_default();
                if !v.get("ws").is_some_and(Value::is_string) {
                    return Err(Fail { status, ..Fail::new("there's no Stoat server at that address") });
                }
                Ok(v)
            };
            match r.await {
                Ok(v) => {
                    let at = |p: &str| v.pointer(p).and_then(Value::as_str).unwrap_or("").trim_end_matches('/').to_string();
                    let (ws, files, proxy) = (at("/ws"), at("/features/autumn/url"), at("/features/january/url"));
                    safe(&ws, "wss", "ws").ok_or_else(|| Fail::new("the server's connection isn't encrypted"))?;
                    let files = safe(&files, "https", "http").map(|_| files).unwrap_or_default();
                    let proxy = safe(&proxy, "https", "http").map(|_| proxy).unwrap_or_default();
                    let largest = v.pointer("/features/limits/default/file_upload_size_limits/attachments").and_then(Value::as_u64).unwrap_or(0);
                    return Ok(Api { http, files_http, base, ws, files, proxy, largest, token, gates: Arc::default(), pictures: Arc::new(Semaphore::new(6)) });
                }
                Err(e) => why = e,
            }
        }
        Err(why)
    }

    /// Signs in: the session's token.
    pub async fn login(&self, email: &str, password: &Secret, code: &str) -> Result<Secret, Fail> {
        let name = "Zeux";
        let mut v = self.call(Method::POST, "/auth/session/login", Some(json!({"email": email, "password": password.0, "friendly_name": name}))).await?;
        if text(&v, "result") == "MFA" {
            let code: String = code.chars().filter(|c| !c.is_whitespace()).collect();
            if code.is_empty() {
                return Err(Fail::new("this account has two-factor sign-in: fill in the code too"));
            }
            let totp = code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit());
            let answer = if totp { json!({"totp_code": code}) } else { json!({"recovery_code": code}) };
            v = self.call(Method::POST, "/auth/session/login", Some(json!({"mfa_ticket": text(&v, "ticket"), "mfa_response": answer, "friendly_name": name}))).await?;
        }
        match text(&v, "result") {
            "Disabled" => Err(Fail::new("the account is disabled")),
            _ if !text(&v, "token").is_empty() => Ok(Secret(text(&v, "token").into())),
            _ => Err(Fail::new("the server didn't sign us in, or say why")),
        }
    }

    pub async fn get(&self, path: &str) -> Result<Value, Fail> {
        self.call(Method::GET, path, None).await
    }

    pub async fn call(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value, Fail> {
        self.call_once(method, path, body, "").await
    }

    /// `key`: a request with the same one again isn't done twice.
    pub async fn call_once(&self, method: Method, path: &str, body: Option<Value>, key: &str) -> Result<Value, Fail> {
        let gate = gate(&method, path);
        let mut turn = 0;
        loop {
            self.wait(&gate).await;
            let mut r = self.http.request(method.clone(), format!("{}{path}", self.base)).timeout(Duration::from_secs(40));
            if !self.token.0.is_empty() {
                r = r.header("x-session-token", &self.token.0);
            }
            if !key.is_empty() {
                r = r.header("idempotency-key", key);
            }
            if let Some(b) = &body {
                r = r.header("content-type", "application/json").body(b.to_string());
            }
            let r = r.send().await.map_err(|e| Fail::new(short(&e)))?;
            let status = r.status().as_u16();
            let number = |h: &str| r.headers().get(h).and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok());
            let reset = number("x-ratelimit-reset-after");
            if number("x-ratelimit-remaining") == Some(0) {
                self.close(&gate, reset.unwrap_or(1000));
            }
            let mut v: Value = serde_json::from_slice(&whole(r, 256 << 20).await?).unwrap_or_default();
            clean(&mut v);
            if status == 429 && turn < TURNS {
                turn += 1;
                self.close(&gate, v.get("retry_after").and_then(Value::as_u64).or(reset).unwrap_or(2000));
                continue;
            }
            return if (200..300).contains(&status) { Ok(v) } else { Err(Fail::from_answer(status, &v)) };
        }
    }

    fn close(&self, gate: &str, ms: u64) {
        let until = Instant::now() + Duration::from_millis(ms.min(60_000) + 50);
        self.gates.lock().unwrap_or_else(|e| e.into_inner()).insert(gate.into(), until);
    }

    async fn wait(&self, gate: &str) {
        loop {
            let until = self.gates.lock().unwrap_or_else(|e| e.into_inner()).get(gate).copied();
            match until {
                Some(t) if t > Instant::now() => tokio::time::sleep_until(t.into()).await,
                _ => return,
            }
        }
    }

    // -------------------------------------------------------------- files

    pub fn file(&self, tag: &str, id: &str) -> String {
        if self.files.is_empty() || id.is_empty() { String::new() } else { format!("{}/{tag}/{id}", self.files) }
    }

    /// Only from the server's own two: an address in a message never gets a request from here.
    fn ours(&self, url: &str) -> bool {
        [&self.files, &self.proxy].iter().any(|b| !b.is_empty() && url.strip_prefix(b.as_str()).is_some_and(|r| r.starts_with('/')))
    }

    pub async fn picture(&self, url: &str) -> Result<Vec<u8>, String> {
        if !self.ours(url) {
            return Err("not one of the server's pictures".into());
        }
        let _turn = self.pictures.acquire().await;
        let r = self.files_http.get(url).send().await.map_err(|e| short(&e))?;
        if !r.status().is_success() {
            return Err(format!("the file server answered {}", r.status().as_u16()));
        }
        whole(r, PICTURE).await.map_err(|e| e.text)
    }

    /// Into a file, whole or not at all.
    pub async fn save(&self, url: &str, path: &str) -> Result<(), String> {
        if !self.ours(url) {
            return Err("not one of the server's files".into());
        }
        let mut r = self.files_http.get(url).send().await.map_err(|e| short(&e))?;
        if !r.status().is_success() {
            return Err(format!("the file server answered {}", r.status().as_u16()));
        }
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

    /// Puts a file on the file server: its id there.
    pub async fn upload(&self, tag: &str, name: &str, mime: &str, bytes: &[u8], up: &Progress) -> Result<String, Fail> {
        if self.files.is_empty() {
            return Err(Fail::new("this server takes no files"));
        }
        let (kind, body) = form(name, mime, bytes);
        up.start(body.len() as u64);
        let r = self.http.post(format!("{}/{tag}", self.files)).header("x-session-token", &self.token.0).header("content-type", kind).timeout(Duration::from_secs(900)).body(reqwest::Body::wrap(up.body(body))).send().await.map_err(|e| Fail::new(short(&e)))?;
        let status = r.status().as_u16();
        let v: Value = serde_json::from_slice(&whole(r, 1 << 20).await?).unwrap_or_default();
        match text(&v, "id") {
            id if (200..300).contains(&status) && !id.is_empty() => Ok(id.into()),
            _ => Err(Fail::from_answer(status, &v)),
        }
    }
}

/// The requests that share a limit: by the first part of the path, sending messages apart.
fn gate(method: &Method, path: &str) -> String {
    let mut p = path.split(['/', '?']).skip(1);
    let first = p.next().unwrap_or("");
    let sends = first == "channels" && *method == Method::POST && p.nth(1) == Some("messages") && p.next().is_none();
    let changes = first == "users" && *method == Method::PATCH;
    format!("{first}{}", if sends || changes { "!" } else { "" })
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

/// A form with one file in it: its content type and body.
fn form(name: &str, mime: &str, bytes: &[u8]) -> (String, Vec<u8>) {
    let mut line = format!("zeux{}", crate::model::ulid(time::now_ms()));
    // (it may not be in the file)
    while bytes.windows(line.len()).any(|w| w == line.as_bytes()) {
        line.push('x');
    }
    let name: String = name.chars().map(|c| if c.is_control() { '_' } else { c }).collect::<String>().replace('"', "%22");
    let mut b = format!("--{line}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: {mime}\r\n\r\n").into_bytes();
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
        assert_eq!(places("stoat.chat").unwrap(), ["https://api.stoat.chat"]);
        assert_eq!(places(" app.revolt.chat/ ").unwrap(), ["https://api.stoat.chat"]);
        assert_eq!(places("chat.example.org").unwrap()[0], "https://chat.example.org/api");
        assert_eq!(places("http://127.0.0.1:80").unwrap()[0], "http://127.0.0.1:80");
        for bad in ["", "a b", "http://example.org", "ftp://example.org", "http://localhost.example.org"] {
            assert!(places(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn errors_in_words() {
        let f = |s, v: Value| Fail::from_answer(s, &v);
        assert_eq!(f(403, json!({"type": "CannotEditMessage"})).text, "cannot edit message");
        assert!(f(401, Value::Null).ended() && f(403, json!({"type": "InvalidSession"})).ended());
        assert!(!f(403, json!({"type": "MissingPermission", "permission": "SendMessage"})).ended());
    }

    #[test]
    fn limits_are_shared_as_the_server_has_them() {
        let g = |m, p| gate(&m, p);
        assert_eq!(g(Method::GET, "/channels/1/messages?limit=5"), g(Method::PUT, "/channels/2/ack/3"));
        assert_ne!(g(Method::GET, "/channels/1/messages"), g(Method::POST, "/channels/1/messages"));
        assert_eq!(g(Method::POST, "/channels/1/messages/2/pin"), "channels");
    }

    #[test]
    fn a_form_with_a_file() {
        let (kind, body) = form("a\"b\r\n.png", "image/png", b"\x00\r\n--x");
        let line = kind.split_once("boundary=").unwrap().1;
        let s = String::from_utf8_lossy(&body);
        assert!(s.starts_with(&format!("--{line}\r\n")) && s.ends_with(&format!("\r\n--{line}--\r\n")));
        assert!(s.contains("filename=\"a%22b__.png\"\r\n"));
        assert_eq!(percent("👍 a/b"), "%F0%9F%91%8D%20a%2Fb");
    }
}
