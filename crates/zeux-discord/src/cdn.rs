//! Pictures and files from Discord's CDN (avatars, server icons, attachments), fetched as the
//! client's renderer fetches an `<img>`: no token, Chromium's image headers. Only Discord's
//! own CDN hosts; nothing else is ever fetched from here.

use crate::profile::Profile;
use std::time::Duration;

/// Past this a download stops (a picture for the timeline, or a file to save).
const MAX_BYTES: usize = 200 << 20;

/// Discord's CDN hosts, the only ones this fetches from: its CDN, its media proxy, and the
/// proxy for other sites' pictures in link cards (images-ext-1, images-ext-2 …), which the
/// client loads them through.
pub fn allowed(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else { return false };
    let host = rest.split(['/', '?', '#', ':']).next().unwrap_or("");
    let ext = host.strip_prefix("images-ext-").and_then(|h| h.strip_suffix(".discordapp.net")).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    ext || matches!(host, "cdn.discordapp.com" | "media.discordapp.net")
}

/// Whether an attachment's address (they are signed, for a day or so) isn't good any more.
pub fn expired(url: &str, now_ms: u64) -> bool {
    let until = url.split(['?', '&']).find_map(|p| p.strip_prefix("ex=")).and_then(|h| u64::from_str_radix(h, 16).ok());
    until.is_some_and(|t| t * 1000 < now_ms)
}

/// A thumbnail address for an attachment's picture (the media proxy scales it, as the client
/// asks for the size it shows).
pub fn thumbnail(proxy_url: &str, width: u32, height: u32, max_side: u32) -> String {
    let (w, h) = if width == 0 || height == 0 {
        (max_side, max_side)
    } else {
        let scale = (max_side as f64 / width.max(height) as f64).min(1.0);
        (((width as f64 * scale).round() as u32).max(1), ((height as f64 * scale).round() as u32).max(1))
    };
    let sep = if proxy_url.contains('?') { '&' } else { '?' };
    format!("{proxy_url}{sep}format=webp&quality=lossless&width={w}&height={h}")
}

pub async fn get(client: &wreq::Client, p: &Profile, url: &str) -> Result<Vec<u8>, String> {
    if !allowed(url) {
        return Err("not a Discord picture address".into());
    }
    let req = client
        .get(url)
        .header("sec-ch-ua-platform", format!("\"{}\"", p.host.os))
        .header("user-agent", p.user_agent())
        .header("sec-ch-ua", p.sec_ch_ua())
        .header("sec-ch-ua-mobile", "?0")
        .header("accept", "image/avif,image/webp,image/apng,image/svg+xml,image/*,*/*;q=0.8")
        .header("sec-fetch-site", "cross-site")
        .header("sec-fetch-mode", "no-cors")
        .header("sec-fetch-dest", "image")
        .header("referer", "https://discord.com/")
        .header("accept-encoding", "gzip, deflate, br, zstd")
        .header("accept-language", p.host.locale.clone())
        .header("priority", "i")
        .timeout(Duration::from_secs(60));
    let resp = req.send().await.map_err(|e| crate::rest::short_error(&e))?;
    let status = resp.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(format!("HTTP {status}"));
    }
    let bytes = resp.bytes().await.map_err(|e| crate::rest::short_error(&e))?;
    if bytes.len() > MAX_BYTES {
        return Err("too large".into());
    }
    Ok(bytes.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_discords_cdn() {
        assert!(allowed("https://cdn.discordapp.com/avatars/1/a.webp?size=80"));
        assert!(allowed("https://media.discordapp.net/attachments/1/2/x.png?ex=1"));
        assert!(!allowed("http://cdn.discordapp.com/x"));
        assert!(!allowed("https://cdn.discordapp.com.evil.example/x"));
        assert!(!allowed("https://discord.com/api/v9/users/@me"));
        assert!(allowed("https://images-ext-1.discordapp.net/external/abc/https/i.ytimg.com/vi/x/hq.jpg"));
        assert!(!allowed("https://images-ext-.discordapp.net/x"));
        assert!(!allowed("https://images-ext-1x.discordapp.net/x"));
        assert!(!allowed("https://images-ext-1.discordapp.net.evil.example/x"));
    }

    #[test]
    fn addresses_that_ran_out() {
        let at = |url: &str| expired(url, 0x6950_0000 * 1000);
        assert!(at("https://cdn.discordapp.com/attachments/1/2/x.png?ex=694fffff&is=1&hm=2&"));
        assert!(!at("https://cdn.discordapp.com/attachments/1/2/x.png?ex=69500001&is=1&hm=2&"));
        assert!(!at("https://cdn.discordapp.com/avatars/1/a.webp?size=80"));
    }

    #[test]
    fn thumbnails_keep_the_shape() {
        assert_eq!(thumbnail("https://media.discordapp.net/a/b.png?ex=1", 800, 400, 400), "https://media.discordapp.net/a/b.png?ex=1&format=webp&quality=lossless&width=400&height=200");
        assert_eq!(thumbnail("https://media.discordapp.net/a/b.png", 100, 50, 400), "https://media.discordapp.net/a/b.png?format=webp&quality=lossless&width=100&height=50");
    }
}
