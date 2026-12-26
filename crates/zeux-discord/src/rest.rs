//! The one way to Discord's REST API for an account (docs/PLAN.md §7.3, "Rate limits").
//!
//! - One request at a time per account, a short random pause between requests.
//! - Rate limits come from the answers (`X-RateLimit-*`), never from numbers written here: a
//!   bucket that is used up waits for its reset; a 429 waits exactly its `retry_after` (one
//!   more try after that, none if the wait is long).
//! - Invalid requests (401, 403, 429) are counted; well before Cloudflare's 10,000 in ten
//!   minutes the account stops.
//! - 401, a captcha, a demand to verify a phone or email (20013, 40002, 70007) or a Cloudflare
//!   block (40333): the account stops and the user is told plainly. Nothing is retried then,
//!   and a captcha is never solved.
//! - Every call goes in the safety log (method, route, status, time; never a token).

use crate::profile::{API_BASE, Profile};
use crate::safety::SafetyLog;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use zeux_core::Secret;

/// Invalid requests in ten minutes that stop the account: 0.5 % of Cloudflare's ban line.
const MAX_INVALID: usize = 50;
const INVALID_WINDOW: Duration = Duration::from_secs(600);
/// A 429 asking to wait longer than this isn't waited out: the request fails.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(30);
/// Discord's error codes that need the user, not a retry.
const STOP_CODES: [(u64, &str); 4] = [
    (20013, "Discord wants you to verify your account before this can be done"),
    (40002, "Discord wants you to verify your account"),
    (70007, "Discord wants a phone number verified on this account"),
    (40333, "Discord's network (Cloudflare) blocked the request"),
];

#[derive(Debug)]
pub enum RestError {
    /// The account must stop: why, in words for the user. Nothing goes out after this.
    Stop(String),
    /// The request failed (`code`: Discord's error code, 0 if none).
    Http { status: u16, code: u64, message: String },
    /// No answer (connection, timeout).
    Network(String),
}

impl std::fmt::Display for RestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RestError::Stop(s) => f.write_str(s),
            RestError::Http { status, code, message } if *code != 0 => write!(f, "{message} ({status}, {code})"),
            RestError::Http { status, message, .. } => write!(f, "{message} ({status})"),
            RestError::Network(s) => write!(f, "no answer from Discord: {s}"),
        }
    }
}

struct Bucket {
    remaining: u32,
    reset: Instant,
}

#[derive(Default)]
struct Limits {
    /// Route → its bucket's hash (from `X-RateLimit-Bucket`), else the route itself.
    bucket_of: HashMap<String, String>,
    buckets: HashMap<String, Bucket>,
    global_until: Option<Instant>,
    invalid: VecDeque<Instant>,
    last: Option<Instant>,
}

pub struct Rest {
    client: wreq::Client,
    profile: Profile,
    log: Arc<SafetyLog>,
    token: Mutex<Option<Secret>>,
    /// `X-Installation-ID`, once Discord gave one.
    installation: Mutex<Option<String>>,
    /// `client_heartbeat_session_id` and when it was made (a new one every 30 minutes).
    session: Mutex<(String, Instant)>,
    stopped: Mutex<Option<String>>,
    /// Held for a whole request, waits included: one request at a time.
    limits: tokio::sync::Mutex<Limits>,
}

impl Rest {
    pub fn new(client: wreq::Client, profile: Profile, log: Arc<SafetyLog>) -> Rest {
        Rest {
            client,
            profile,
            log,
            token: Mutex::new(None),
            installation: Mutex::new(None),
            session: Mutex::new((crate::profile::new_heartbeat_session(), Instant::now())),
            stopped: Mutex::new(None),
            limits: tokio::sync::Mutex::new(Limits::default()),
        }
    }

    pub fn profile(&self) -> &Profile {
        &self.profile
    }

    pub fn client(&self) -> &wreq::Client {
        &self.client
    }

    pub fn set_token(&self, token: Option<Secret>) {
        *self.token.lock().unwrap() = token;
    }

    pub fn set_installation(&self, id: Option<String>) {
        *self.installation.lock().unwrap() = id;
    }

    pub fn installation(&self) -> Option<String> {
        self.installation.lock().unwrap().clone()
    }

    /// Why the account stopped, if it did.
    pub fn stopped(&self) -> Option<String> {
        self.stopped.lock().unwrap().clone()
    }

    fn stop(&self, why: String) -> RestError {
        self.log.note(&format!("stopped: {why}"));
        *self.stopped.lock().unwrap() = Some(why.clone());
        RestError::Stop(why)
    }

    /// The current `client_heartbeat_session_id`.
    pub fn heartbeat_session(&self) -> String {
        let mut s = self.session.lock().unwrap();
        if s.1.elapsed() > Duration::from_secs(30 * 60) {
            *s = (crate::profile::new_heartbeat_session(), Instant::now());
        }
        s.0.clone()
    }

    pub async fn get(&self, path: &str, referer: &str) -> Result<serde_json::Value, RestError> {
        self.send(wreq::Method::GET, path, None, referer).await
    }

    pub async fn post(&self, path: &str, body: &serde_json::Value, referer: &str) -> Result<serde_json::Value, RestError> {
        self.send(wreq::Method::POST, path, Some(body), referer).await
    }

    /// One call: `path` under `/api/v9` ("/users/@me"), `referer` the page it's made from.
    pub async fn send(&self, method: wreq::Method, path: &str, body: Option<&serde_json::Value>, referer: &str) -> Result<serde_json::Value, RestError> {
        self.send_from(method, path, body, referer, None).await
    }

    /// A message sent from the chat box: the client names where it was sent from
    /// (`X-Context-Properties: {"location":"chat_input"}`, base64).
    pub async fn post_from(&self, path: &str, body: &serde_json::Value, referer: &str, location: &str) -> Result<serde_json::Value, RestError> {
        self.send_from(wreq::Method::POST, path, Some(body), referer, Some(location)).await
    }

    async fn send_from(&self, method: wreq::Method, path: &str, body: Option<&serde_json::Value>, referer: &str, location: Option<&str>) -> Result<serde_json::Value, RestError> {
        let mut limits = self.limits.lock().await;
        let route = route_key(method.as_str(), path);
        let url = format!("{API_BASE}{path}");
        let mut tries_429 = 0;
        let mut tries_5xx = 0;
        loop {
            if let Some(why) = self.stopped() {
                return Err(RestError::Stop(why));
            }
            // wait for the global limit, the route's bucket, and a short human pause
            let now = Instant::now();
            let mut until = limits.global_until.filter(|t| *t > now);
            if let Some(b) = limits.bucket_of.get(&route).and_then(|h| limits.buckets.get(h)) {
                if b.remaining == 0 && b.reset > now {
                    until = until.max(Some(b.reset));
                }
            }
            if let Some(last) = limits.last {
                until = until.max(Some(last + Duration::from_millis(120 + jitter_ms(250))));
            }
            // a long wait (a slow mode, say) isn't waited out: it would hold up every other
            // request of the account too
            if let Some(secs) = too_long(until, Instant::now()) {
                return Err(RestError::Http { status: 429, code: 0, message: format!("Discord asked to slow down; try again in {secs} s") });
            }
            if let Some(t) = until.filter(|t| *t > Instant::now()) {
                tokio::time::sleep_until(t.into()).await;
            }
            limits.last = Some(Instant::now());

            let mut req = self.client.request(method.clone(), &url);
            for (k, v) in self.headers(body.is_some(), referer, location) {
                req = req.header(k, v);
            }
            if let Some(b) = body {
                req = req.body(serde_json::to_vec(b).unwrap_or_default());
            } else if matches!(method, wreq::Method::POST | wreq::Method::PUT | wreq::Method::PATCH) {
                // Chromium sends `content-length: 0` for a fetch without a body (typing, reactions)
                req = req.header("content-length", "0").body(Vec::new());
            }
            let resp = match req.send().await {
                Ok(r) => r,
                Err(e) => {
                    self.log.rest(method.as_str(), &url, 0, "no answer");
                    return Err(RestError::Network(short_error(&e)));
                }
            };
            let status = resp.status().as_u16();
            let headers = resp.headers().clone();
            let text = resp.text().await.unwrap_or_default();
            let json: serde_json::Value = serde_json::from_str(&text).unwrap_or(serde_json::Value::Null);
            update_bucket(&mut limits, &route, &headers);

            if matches!(status, 401 | 403 | 429) && header(&headers, "x-ratelimit-scope") != Some("shared") {
                let now = Instant::now();
                limits.invalid.push_back(now);
                while limits.invalid.front().is_some_and(|t| now.duration_since(*t) > INVALID_WINDOW) {
                    limits.invalid.pop_front();
                }
            }
            let code = json.get("code").and_then(|c| c.as_u64()).unwrap_or(0);
            let message = json.get("message").and_then(|m| m.as_str()).unwrap_or("").to_string();

            if (200..300).contains(&status) {
                self.log.rest(method.as_str(), &url, status, "");
                return Ok(json);
            }
            if status == 429 {
                let wait = json.get("retry_after").and_then(|r| r.as_f64()).or_else(|| header(&headers, "retry-after").and_then(|r| r.parse().ok())).unwrap_or(5.0);
                let global = json.get("global").and_then(|g| g.as_bool()).unwrap_or(false) || header(&headers, "x-ratelimit-global").is_some();
                let wait = Duration::from_secs_f64(wait.clamp(0.0, 3600.0)) + Duration::from_millis(50 + jitter_ms(200));
                let until = Instant::now() + wait;
                if global {
                    limits.global_until = Some(until);
                } else {
                    let h = limits.bucket_of.get(&route).cloned().unwrap_or_else(|| route.clone());
                    limits.buckets.insert(h, Bucket { remaining: 0, reset: until });
                }
                self.log.rest(method.as_str(), &url, status, &format!("retry {:.1}s{}", wait.as_secs_f64(), if global { " global" } else { "" }));
                if let Some(e) = self.too_many_invalid(&limits) {
                    return Err(e);
                }
                if json.get("captcha_key").is_some() {
                    return Err(self.stop(captcha_text()));
                }
                tries_429 += 1;
                if tries_429 > 1 || wait > MAX_RETRY_AFTER {
                    return Err(RestError::Http { status, code, message: format!("Discord asks to slow down; try again in {} s", wait.as_secs().max(1)) });
                }
                continue;
            }
            self.log.rest(method.as_str(), &url, status, &if code != 0 { format!("code {code}") } else { String::new() });
            if status == 401 {
                return Err(self.stop("Discord signed this account out (401). Remove it and add it again to sign in.".into()));
            }
            if json.get("captcha_key").is_some() || json.get("captcha_sitekey").is_some() {
                return Err(self.stop(captcha_text()));
            }
            if let Some((_, why)) = STOP_CODES.iter().find(|(c, _)| *c == code) {
                return Err(self.stop(format!("{why} (error {code}). Zeux stopped this account and won't retry: sort it out in the official Discord app, then remove and add the account again.")));
            }
            if let Some(e) = self.too_many_invalid(&limits) {
                return Err(e);
            }
            if matches!(status, 502 | 504 | 507 | 522 | 523 | 524) && tries_5xx < 2 {
                tries_5xx += 1;
                tokio::time::sleep(Duration::from_millis(1000 * (1 << tries_5xx) + jitter_ms(500))).await;
                continue;
            }
            return Err(RestError::Http { status, code, message: if message.is_empty() { format!("HTTP {status}") } else { message } });
        }
    }

    fn too_many_invalid(&self, limits: &Limits) -> Option<RestError> {
        (limits.invalid.len() >= MAX_INVALID).then(|| self.stop(format!("{} refused requests in ten minutes. Zeux stopped this account to keep it safe.", limits.invalid.len())))
    }

    /// The renderer's headers, in its order, with `Authorization` and `Content-Type` where
    /// Chromium puts a page's own headers (to confirm against a capture: docs/PLAN.md §11.1).
    fn headers(&self, json_body: bool, referer: &str, location: Option<&str>) -> Vec<(&'static str, String)> {
        let mut h = self.profile.rest_headers(&self.heartbeat_session(), referer);
        if let Some(t) = self.token.lock().unwrap().as_ref() {
            h.insert(1, ("authorization", t.0.clone()));
        }
        // after the super properties, as the client sets them
        if let Some(id) = self.installation.lock().unwrap().clone() {
            let at = h.iter().position(|(k, _)| *k == "x-super-properties").map_or(h.len(), |i| i + 1);
            h.insert(at, ("x-installation-id", id));
        }
        // the client sets it on the request before its own headers (Authorization …)
        if let Some(l) = location {
            use base64::Engine;
            h.insert(1, ("x-context-properties", base64::engine::general_purpose::STANDARD.encode(serde_json::json!({"location": l}).to_string())));
        }
        if json_body {
            let at = h.iter().position(|(k, _)| *k == "accept").unwrap_or(h.len());
            h.insert(at, ("content-type", "application/json".into()));
        }
        h
    }
}

/// The seconds until `until`, when that's longer than a request waits.
fn too_long(until: Option<Instant>, now: Instant) -> Option<u64> {
    until.map(|t| t.saturating_duration_since(now)).filter(|d| *d > MAX_RETRY_AFTER).map(|d| d.as_secs() + 1)
}

fn captcha_text() -> String {
    "Discord asked for a captcha. Zeux never solves captchas: it stopped this account. Open the official Discord app, do what it asks there, then remove and add the account again.".into()
}

/// What Discord wants of the user themself before it does more, from the body of a refusal: never
/// something to try again, or to get round.
pub fn wants_the_user(body: &serde_json::Value) -> Option<String> {
    if body.get("captcha_key").is_some() || body.get("captcha_sitekey").is_some() {
        return Some("Discord asked for a captcha, and Zeux never solves captchas".into());
    }
    let code = body.get("code").and_then(|c| c.as_u64())?;
    STOP_CODES.iter().find(|(c, _)| *c == code).map(|(_, why)| format!("{why} (error {code})"))
}

fn header<'a>(h: &'a wreq::header::HeaderMap, name: &str) -> Option<&'a str> {
    h.get(name).and_then(|v| v.to_str().ok())
}

fn update_bucket(limits: &mut Limits, route: &str, h: &wreq::header::HeaderMap) {
    let Some(remaining) = header(h, "x-ratelimit-remaining").and_then(|v| v.parse::<u32>().ok()) else { return };
    let after = header(h, "x-ratelimit-reset-after").and_then(|v| v.parse::<f64>().ok()).unwrap_or(1.0);
    let hash = header(h, "x-ratelimit-bucket").map(|b| format!("{b}:{}", major_of(route))).unwrap_or_else(|| route.to_string());
    limits.bucket_of.insert(route.to_string(), hash.clone());
    limits.buckets.insert(hash, Bucket { remaining, reset: Instant::now() + Duration::from_secs_f64(after.clamp(0.0, 3600.0)) });
}

/// A route as Discord's limits see it: the method and path, ids replaced except the major
/// ones (channel, guild, webhook), the query left out.
pub fn route_key(method: &str, path: &str) -> String {
    let path = path.split(['?', '#']).next().unwrap_or("");
    let mut out = String::new();
    let mut prev = "";
    for seg in path.split('/').filter(|s| !s.is_empty()) {
        out.push('/');
        let id = seg.bytes().all(|b| b.is_ascii_digit());
        if id && !matches!(prev, "channels" | "guilds" | "webhooks") {
            out.push_str(":id");
        } else if prev == "reactions" {
            out.push_str(":emoji");
        } else {
            out.push_str(seg);
        }
        prev = seg;
    }
    format!("{method} {out}")
}

/// The major parameter of a route key ("/channels/123"), so one bucket hash on two channels
/// stays two buckets.
fn major_of(route: &str) -> &str {
    let path = route.split_once(' ').map(|(_, p)| p).unwrap_or(route);
    for major in ["/channels/", "/guilds/", "/webhooks/"] {
        if let Some(i) = path.find(major) {
            let rest = &path[i + major.len()..];
            let end = rest.find('/').map(|e| i + major.len() + e).unwrap_or(path.len());
            return &path[i..end];
        }
    }
    ""
}

/// 0..max milliseconds, random enough for spacing requests.
pub fn jitter_ms(max: u64) -> u64 {
    (uuid::Uuid::new_v4().as_u128() % (max as u128 + 1)) as u64
}

/// An error without its address (addresses can carry signed queries).
pub fn short_error(e: &wreq::Error) -> String {
    if e.is_timeout() {
        "timed out".into()
    } else if e.is_connect() {
        "couldn't connect".into()
    } else {
        let s = e.to_string();
        s.split(" for url").next().unwrap_or(&s).chars().take(160).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_keys_keep_major_ids() {
        assert_eq!(route_key("GET", "/channels/123/messages?limit=50"), "GET /channels/123/messages");
        assert_eq!(route_key("PUT", "/channels/123/messages/456/reactions/%F0%9F%91%8D/@me"), "PUT /channels/123/messages/:id/reactions/:emoji/@me");
        assert_eq!(route_key("POST", "/users/@me/remote-auth/login"), "POST /users/@me/remote-auth/login");
        assert_eq!(route_key("GET", "/users/80351110224678912/profile"), "GET /users/:id/profile");
        assert_eq!(major_of("GET /channels/123/messages"), "/channels/123");
        assert_eq!(major_of("GET /guilds/9"), "/guilds/9");
        assert_eq!(major_of("GET /users/@me"), "");
    }

    #[test]
    fn long_waits_arent_waited_out() {
        let now = Instant::now();
        assert_eq!(too_long(None, now), None);
        assert_eq!(too_long(Some(now), now), None);
        assert_eq!(too_long(Some(now + Duration::from_secs(5)), now), None);
        assert_eq!(too_long(Some(now + Duration::from_secs(3600)), now), Some(3601));
    }

    #[test]
    fn jitter_stays_in_range() {
        for _ in 0..200 {
            assert!(jitter_ms(250) <= 250);
        }
    }
}
