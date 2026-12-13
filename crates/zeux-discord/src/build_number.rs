//! The web app's current `client_build_number` (docs/PLAN.md §7.3, "Identity"): read once per
//! start from discord.com/app and its scripts (what the desktop client loads itself), cached
//! next to the accounts (`accounts/discord/build.json`). A cached number is used when the
//! reading fails; [`FALLBACK_BUILD_NUMBER`] only when there is none.

use crate::profile::{FALLBACK_BUILD_NUMBER, ORIGIN, Profile};
use crate::safety::SafetyLog;
use serde::{Deserialize, Serialize};
use std::path::Path;
use tokio::sync::OnceCell;

/// Scripts read at most, looking for the number.
const MAX_SCRIPTS: usize = 8;

static CURRENT: OnceCell<Option<u32>> = OnceCell::const_new();

#[derive(Serialize, Deserialize)]
struct Cached {
    number: u32,
    /// Unix seconds.
    fetched: i64,
}

/// The number to claim, read at most once per start (`cache_dir`: `accounts/discord`).
/// `None`: not readable now, none cached, no fallback: don't connect.
pub async fn current(client: &wreq::Client, profile: &Profile, cache_dir: &Path, log: &SafetyLog) -> Option<u32> {
    *CURRENT
        .get_or_init(|| async {
            let file = cache_dir.join("build.json");
            match fetch(client, profile, log).await {
                Ok(n) => {
                    let c = Cached { number: n, fetched: chrono::Utc::now().timestamp() };
                    let _ = std::fs::create_dir_all(cache_dir);
                    let _ = std::fs::write(&file, serde_json::to_string(&c).unwrap_or_default());
                    log.note(&format!("client_build_number {n}"));
                    Some(n)
                }
                Err(e) => {
                    let cached = std::fs::read_to_string(&file).ok().and_then(|t| serde_json::from_str::<Cached>(&t).ok()).map(|c| c.number);
                    log.note(&format!("build number not read ({e}); using {}", cached.or(FALLBACK_BUILD_NUMBER).map(|n| n.to_string()).unwrap_or_else(|| "none".into())));
                    cached.or(FALLBACK_BUILD_NUMBER)
                }
            }
        })
        .await
}

async fn fetch(client: &wreq::Client, profile: &Profile, log: &SafetyLog) -> Result<u32, String> {
    let page = format!("{ORIGIN}/app");
    let html = get(client, &page, &navigation_headers(profile), log).await?;
    if let Some(n) = find_build_number(&html) {
        return Ok(n);
    }
    for src in script_sources(&html).into_iter().take(MAX_SCRIPTS) {
        let Some(url) = script_url(&src) else { continue };
        let js = get(client, &url, &script_headers(profile, &page), log).await?;
        if let Some(n) = find_build_number(&js) {
            return Ok(n);
        }
    }
    Err("no build number in the app's scripts".into())
}

async fn get(client: &wreq::Client, url: &str, headers: &[(&'static str, String)], log: &SafetyLog) -> Result<String, String> {
    let mut req = client.get(url);
    for (k, v) in headers {
        req = req.header(*k, v);
    }
    let resp = req.send().await.map_err(|e| {
        log.rest("GET", url, 0, "no answer");
        crate::rest::short_error(&e)
    })?;
    let status = resp.status().as_u16();
    log.rest("GET", url, status, "");
    if status != 200 {
        return Err(format!("HTTP {status}"));
    }
    resp.text().await.map_err(|e| crate::rest::short_error(&e))
}

/// The renderer loading the app page.
fn navigation_headers(p: &Profile) -> Vec<(&'static str, String)> {
    vec![
        ("sec-ch-ua", p.sec_ch_ua()),
        ("sec-ch-ua-mobile", "?0".into()),
        ("sec-ch-ua-platform", format!("\"{}\"", p.host.os)),
        ("upgrade-insecure-requests", "1".into()),
        ("user-agent", p.user_agent()),
        ("accept", "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,image/apng,*/*;q=0.8,application/signed-exchange;v=b3;q=0.7".into()),
        ("sec-fetch-site", "none".into()),
        ("sec-fetch-mode", "navigate".into()),
        ("sec-fetch-dest", "document".into()),
        ("accept-encoding", "gzip, deflate, br, zstd".into()),
        ("accept-language", p.host.locale.clone()),
        ("priority", "u=0, i".into()),
    ]
}

/// The page loading one of its scripts.
fn script_headers(p: &Profile, referer: &str) -> Vec<(&'static str, String)> {
    vec![
        ("sec-ch-ua-platform", format!("\"{}\"", p.host.os)),
        ("user-agent", p.user_agent()),
        ("sec-ch-ua", p.sec_ch_ua()),
        ("sec-ch-ua-mobile", "?0".into()),
        ("accept", "*/*".into()),
        ("sec-fetch-site", "same-origin".into()),
        ("sec-fetch-mode", "no-cors".into()),
        ("sec-fetch-dest", "script".into()),
        ("referer", referer.into()),
        ("accept-encoding", "gzip, deflate, br, zstd".into()),
        ("accept-language", p.host.locale.clone()),
    ]
}

/// A script's address, if it is discord.com's own ("https://discord.com.example/" is not).
pub fn script_url(src: &str) -> Option<String> {
    let url = if src.starts_with('/') && !src.starts_with("//") { format!("{ORIGIN}{src}") } else { src.to_string() };
    url.starts_with(&format!("{ORIGIN}/")).then_some(url)
}

/// The page's own scripts (`/assets/….js`), in page order.
pub fn script_sources(html: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = html;
    while let Some(i) = rest.find("<script") {
        rest = &rest[i + 7..];
        let tag = &rest[..rest.find('>').unwrap_or(rest.len())];
        if let Some(s) = tag.find("src=") {
            let v = &tag[s + 4..];
            let q = v.chars().next().unwrap_or(' ');
            let v = if q == '"' || q == '\'' { v[1..].split(q).next().unwrap_or("") } else { v.split([' ', '>']).next().unwrap_or("") };
            if v.contains("/assets/") && v.ends_with(".js") && !out.iter().any(|o| o == v) {
                out.push(v.to_string());
            }
        }
    }
    out
}

/// `build_number:"123456"`, `buildNumber:"123456"`, `"buildNumber",123456` and the like.
pub fn find_build_number(text: &str) -> Option<u32> {
    for key in ["build_number", "buildNumber", "BUILD_NUMBER"] {
        let mut from = 0;
        while let Some(i) = text[from..].find(key) {
            let at = from + i + key.len();
            from = at;
            // a few separator characters, then the digits
            let after: String = text[at..].chars().take(8).collect();
            let sep: String = after.chars().take_while(|c| matches!(c, '"' | '\'' | ':' | ',' | '=' | ' ')).collect();
            if sep.is_empty() || sep.len() > 4 {
                continue;
            }
            let digits: String = text[at + sep.len()..].chars().take_while(|c| c.is_ascii_digit()).collect();
            if (5..=7).contains(&digits.len()) {
                if let Ok(n) = digits.parse() {
                    return Some(n);
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_number() {
        assert_eq!(find_build_number(r#"x,release:"stable",build_number:"501234",versionHash:"ab""#), Some(501234));
        assert_eq!(find_build_number(r#"e.buildNumber="498765""#), Some(498765));
        assert_eq!(find_build_number(r#"["buildNumber",477000]"#), Some(477000));
        assert_eq!(find_build_number(r#"buildNumber:e.buildNumber,x"#), None);
        assert_eq!(find_build_number("nothing"), None);
    }

    #[test]
    fn only_discords_own_scripts() {
        let html = r#"<script src="https://discord.com.example.org/assets/x.js"></script><script src="//evil.example/assets/y.js"></script>"#;
        for src in script_sources(html) {
            assert_eq!(script_url(&src), None, "{src}");
        }
        assert_eq!(script_url("/assets/web.1.js").as_deref(), Some("https://discord.com/assets/web.1.js"));
    }

    #[test]
    fn finds_scripts() {
        let html = r#"<head><script nonce="x">window.GLOBAL_ENV={}</script><script src="/assets/web.abc123.js" defer></script>
            <script defer src='/assets/sentry.def.js'></script><script src="https://example.org/x.js"></script></head>"#;
        assert_eq!(script_sources(html), vec!["/assets/web.abc123.js".to_string(), "/assets/sentry.def.js".to_string()]);
    }
}
