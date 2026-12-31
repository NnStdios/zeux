//! Addresses of pictures and files on Discord's CDN (avatars, server icons, attachments).

/// Discord's CDN hosts, the only ones pictures are fetched from: its CDN, its media proxy, and the
/// proxy for other sites' pictures in link cards (images-ext-1, images-ext-2 …), which the
/// client loads them through.
pub fn allowed(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else { return false };
    let host = rest.split(['/', '?', '#', ':']).next().unwrap_or("");
    let ext = host.strip_prefix("images-ext-").and_then(|h| h.strip_suffix(".discordapp.net")).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    ext || matches!(host, "cdn.discordapp.com" | "media.discordapp.net")
}

/// Where the GIFs come from that people send there (Tenor, Giphy, Klipy). Discord itself only passes
/// on a still picture or a video of most of them, so Zeux gets the GIF, and nothing else, from there.
pub fn gif_host(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else { return false };
    let host = rest.split(['/', '?', '#', ':']).next().unwrap_or("");
    let giphy = host.strip_suffix(".giphy.com").is_some_and(|h| h == "i" || h.strip_prefix("media").is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit())));
    giphy || matches!(host, "media.tenor.com" | "media1.tenor.com" | "media.tenor.co" | "c.tenor.com" | "static.klipy.com")
}

/// The GIF (or moving WebP) that is the same as a video of theirs: links to GIFs come with a video
/// instead, which is smaller. Where that is known only: Klipy's have nothing to do with each other.
pub fn gif_of(video: &str) -> Option<String> {
    let url = video.split(['?', '#']).next().filter(|u| gif_host(u))?;
    let (dir, file) = url.rsplit_once('/')?;
    let name = file.strip_suffix(".mp4").or_else(|| file.strip_suffix(".webm"))?;
    if url.contains(".giphy.com/") {
        return Some(format!("{dir}/giphy.webp"));
    }
    // (Tenor: its id, then five letters that say in what form)
    let id = dir.rsplit('/').next().filter(|d| d.is_ascii() && d.len() > 8 && url.contains(".tenor.co"))?;
    Some(format!("https://media1.tenor.com/m/{}AAAAC/{name}.gif", &id[..id.len() - 5]))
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
    fn gifs_of_others() {
        assert!(gif_host("https://media.tenor.com/x/y.gif") && gif_host("https://media4.giphy.com/media/x/giphy.gif") && gif_host("https://static.klipy.com/ii/a.gif"));
        assert!(!gif_host("https://tenor.com/view/x") && !gif_host("https://media.tenor.com.evil.example/x.gif") && !gif_host("https://mediax.giphy.com/a") && !gif_host("http://media.tenor.com/a"));
        assert_eq!(gif_of("https://media.tenor.com/xt7EN1zO8C4AAAPo/hello.mp4").as_deref(), Some("https://media1.tenor.com/m/xt7EN1zO8C4AAAAC/hello.gif"));
        assert_eq!(gif_of("https://media4.giphy.com/media/v1.abc/ID/giphy.mp4?cid=1").as_deref(), Some("https://media4.giphy.com/media/v1.abc/ID/giphy.webp"));
        assert_eq!(gif_of("https://static.klipy.com/ii/a/b/c/d.mp4"), None);
        assert_eq!(gif_of("https://example.com/a/b.mp4"), None);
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
