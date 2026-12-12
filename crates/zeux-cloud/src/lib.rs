//! Cloud share links: what a public link to a Nextcloud, OpenCloud (or ownCloud Infinite
//! Scale) or ownCloud share points at, read from the server itself: the file's name, size and
//! type, a picture when the server makes one, and an address to stream it from.
//!
//! Asking the cloud server shows it your IP address, unlike link previews (which the
//! homeserver fetches), so the app only does it when Settings say so or you click.
//!
//! - `status.php` says which product the server is.
//! - OpenCloud / Infinite Scale: WebDAV `PROPFIND /dav/public-files/<token>`.
//! - Nextcloud: `/public.php/dav/files/<token>` (29 and later), else the older
//!   `/public.php/webdav` with the token as the user name (also ownCloud's).

use std::sync::OnceLock;
use std::time::Duration;
use zeux_core::media::Picture;

/// What a share link points at.
#[derive(Clone, Debug, Default)]
pub struct Share {
    /// "OpenCloud", "Nextcloud", "ownCloud"…
    pub product: String,
    pub host: String,
    /// The file's name, or the folder's.
    pub name: String,
    pub folder: bool,
    /// A folder's files and folders.
    pub items: usize,
    pub size: u64,
    pub mime: String,
    /// Where the one file can be fetched (or streamed) from; "" for a folder.
    pub file_url: String,
    pub picture: Option<Picture>,
}

/// A share link's server address (with any path the cloud is under) and token, or `None`
/// when the link doesn't look like one: `…/s/<token>`, `…/index.php/s/<token>`.
pub fn parse_link(url: &str) -> Option<(String, String)> {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?;
    let scheme = &url[..url.len() - rest.len()];
    let rest = rest.split(['?', '#']).next()?.trim_end_matches('/');
    let rest = rest.strip_suffix("/download").unwrap_or(rest);
    let (before, token) = rest.rsplit_once("/s/")?;
    let ok = (8..=64).contains(&token.len()) && token.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    let (host, prefix) = before.split_once('/').unwrap_or((before, ""));
    let prefix = prefix.strip_suffix("index.php").unwrap_or(prefix).trim_end_matches('/');
    // a Reddit share (/r/<sub>/s/<id>) and the like aren't clouds
    if !ok || host.is_empty() || prefix.starts_with("r/") || prefix.contains("/r/") || prefix.split('/').count() > 3 {
        return None;
    }
    let base = if prefix.is_empty() { format!("{scheme}{host}") } else { format!("{scheme}{host}/{prefix}") };
    Some((base, token.to_string()))
}

fn runtime() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| tokio::runtime::Builder::new_multi_thread().worker_threads(1).thread_name("zeux-cloud").enable_all().build().expect("cloud runtime"))
}

/// Looks the link up on its own thread; `done` gets the answer there.
pub fn spawn(url: String, done: impl FnOnce(Result<Share, String>) + Send + 'static) {
    runtime().spawn(async move { done(fetch(&url).await) });
}

const PROPS: &str = r#"<?xml version="1.0"?><d:propfind xmlns:d="DAV:" xmlns:oc="http://owncloud.org/ns" xmlns:nc="http://nextcloud.org/ns"><d:prop><d:displayname/><d:getcontentlength/><d:getcontenttype/><d:resourcetype/><d:getetag/><oc:name/><oc:size/><oc:has-preview/><nc:has-preview/></d:prop></d:propfind>"#;

/// How much of an answer is read: a listing or a picture, never a whole file.
const MAX_BODY: usize = 6 << 20;

pub async fn fetch(url: &str) -> Result<Share, String> {
    let (base, token) = parse_link(url).ok_or("not a share link")?;
    let client = reqwest::Client::builder()
        .user_agent(concat!("Zeux/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::limited(4))
        .build()
        .map_err(|e| e.to_string())?;
    let host = base.split("://").nth(1).unwrap_or(&base).split('/').next().unwrap_or_default().to_string();
    let status = get(&client, &format!("{base}/status.php")).await.ok();
    let product = status
        .as_deref()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(b).ok())
        .and_then(|v| v.get("productname").and_then(|p| p.as_str()).map(str::to_string))
        .ok_or("the server doesn't say what it is (not a Nextcloud, OpenCloud or ownCloud)")?;
    let infinite = {
        let p = product.to_lowercase();
        p.contains("opencloud") || p.contains("infinite scale") || p.contains("ocis")
    };
    let mut share = if infinite { ocis(&client, &base, &token).await? } else { nextcloud(&client, &base, &token).await? };
    share.product = product;
    share.host = host;
    Ok(share)
}

async fn get(client: &reqwest::Client, url: &str) -> Result<Vec<u8>, String> {
    let r = client.get(url).send().await.map_err(|e| e.to_string())?;
    if !r.status().is_success() {
        return Err(format!("HTTP {}", r.status().as_u16()));
    }
    body(r).await
}

async fn body(mut r: reqwest::Response) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    while let Some(c) = r.chunk().await.map_err(|e| e.to_string())? {
        out.extend_from_slice(&c);
        if out.len() > MAX_BODY {
            return Err("the answer is too big".into());
        }
    }
    Ok(out)
}

async fn propfind(client: &reqwest::Client, url: &str, user: Option<&str>) -> Result<Vec<Entry>, String> {
    let method = reqwest::Method::from_bytes(b"PROPFIND").map_err(|e| e.to_string())?;
    let mut req = client.request(method, url).header("Depth", "1").header("Content-Type", "application/xml").body(PROPS);
    if let Some(u) = user {
        req = req.header("Authorization", format!("Basic {}", base64(format!("{u}:").as_bytes())));
    }
    let r = req.send().await.map_err(|e| e.to_string())?;
    match r.status().as_u16() {
        207 => {}
        401 | 403 => return Err("the share has a password".into()),
        404 => return Err("the share doesn't exist (any more)".into()),
        s => return Err(format!("HTTP {s}")),
    }
    let b = body(r).await?;
    parse_multistatus(&String::from_utf8_lossy(&b))
}

/// One file or folder of a WebDAV listing.
#[derive(Clone, Debug, Default, PartialEq)]
struct Entry {
    href: String,
    name: String,
    folder: bool,
    size: u64,
    mime: String,
    etag: String,
    preview: bool,
}

fn parse_multistatus(xml: &str) -> Result<Vec<Entry>, String> {
    let doc = roxmltree::Document::parse(xml).map_err(|e| format!("the server's answer isn't readable: {e}"))?;
    let mut out = Vec::new();
    for resp in doc.descendants().filter(|n| n.tag_name().name() == "response") {
        let mut e = Entry::default();
        if let Some(h) = resp.children().find(|n| n.tag_name().name() == "href") {
            e.href = h.text().unwrap_or_default().trim().to_string();
        }
        for ps in resp.children().filter(|n| n.tag_name().name() == "propstat") {
            let ok = ps.children().find(|n| n.tag_name().name() == "status").and_then(|s| s.text()).is_some_and(|s| s.contains(" 200"));
            if !ok {
                continue;
            }
            let Some(prop) = ps.children().find(|n| n.tag_name().name() == "prop") else { continue };
            for p in prop.children().filter(|n| n.is_element()) {
                let t = p.text().unwrap_or_default().trim();
                match p.tag_name().name() {
                    "displayname" if !t.is_empty() => e.name = t.to_string(),
                    "name" if !t.is_empty() && e.name.is_empty() => e.name = t.to_string(),
                    "getcontentlength" => e.size = t.parse().unwrap_or(e.size),
                    "size" if e.size == 0 => e.size = t.parse().unwrap_or(0),
                    "getcontenttype" => e.mime = t.to_string(),
                    "getetag" => e.etag = t.trim_matches('"').to_string(),
                    "has-preview" => e.preview |= t == "1" || t == "true",
                    "resourcetype" => e.folder = p.children().any(|c| c.tag_name().name() == "collection"),
                    _ => {}
                }
            }
        }
        if e.name.is_empty() {
            e.name = unescape(e.href.trim_end_matches('/').rsplit('/').next().unwrap_or_default());
        }
        out.push(e);
    }
    if out.is_empty() {
        return Err("the share is empty".into());
    }
    Ok(out)
}

/// The server's origin (`https://host`), for a listing's absolute paths.
fn origin(base: &str) -> &str {
    let after = base.find("://").map(|i| i + 3).unwrap_or(0);
    match base[after..].find('/') {
        Some(i) => &base[..after + i],
        None => base,
    }
}

async fn ocis(client: &reqwest::Client, base: &str, token: &str) -> Result<Share, String> {
    let list = propfind(client, &format!("{base}/dav/public-files/{token}"), None).await?;
    let (root, kids) = list.split_first().ok_or("the share is empty")?;
    let files: Vec<&Entry> = kids.iter().collect();
    // a link to one file is a folder holding just it, with no name of its own
    let single = root.folder && files.len() == 1 && !files[0].folder && (root.name.is_empty() || root.name == token);
    if single || !root.folder {
        let f = if single { files[0] } else { root };
        let file_url = format!("{}{}", origin(base), f.href);
        let mut s = Share { name: f.name.clone(), size: f.size, mime: f.mime.clone(), file_url: file_url.clone(), ..Default::default() };
        if f.preview || f.mime.starts_with("image/") {
            let q = if file_url.contains('?') { '&' } else { '?' };
            s.picture = picture(client, &format!("{file_url}{q}preview=1&x=640&y=360&a=1&scalingup=0&c={}", f.etag)).await;
        }
        return Ok(s);
    }
    Ok(Share { name: if root.name == token { "Shared folder".into() } else { root.name.clone() }, folder: true, items: files.len(), size: root.size, ..Default::default() })
}

async fn nextcloud(client: &reqwest::Client, base: &str, token: &str) -> Result<Share, String> {
    let list = match propfind(client, &format!("{base}/public.php/dav/files/{token}/"), None).await {
        Ok(l) => l,
        // older servers (and ownCloud): the token is the user name
        Err(e) if e.contains("password") => return Err(e),
        Err(_) => propfind(client, &format!("{base}/public.php/webdav/"), Some(token)).await?,
    };
    let (root, kids) = list.split_first().ok_or("the share is empty")?;
    if root.folder {
        return Ok(Share { name: if root.name.is_empty() || root.name == token || root.name == "webdav" { "Shared folder".into() } else { root.name.clone() }, folder: true, items: kids.len(), size: root.size, ..Default::default() });
    }
    let mut s = Share { name: root.name.clone(), size: root.size, mime: root.mime.clone(), file_url: format!("{base}/s/{token}/download"), ..Default::default() };
    if root.preview || root.mime.starts_with("image/") || root.mime.starts_with("video/") {
        s.picture = picture(client, &format!("{base}/index.php/apps/files_sharing/publicpreview/{token}?x=640&y=360&a=1")).await;
    }
    Ok(s)
}

async fn picture(client: &reqwest::Client, url: &str) -> Option<Picture> {
    let b = get(client, url).await.ok()?;
    tokio::task::spawn_blocking(move || zeux_core::media::decode(&b, 640).ok()).await.ok().flatten()
}

fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn base64(input: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in input.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for k in 0..4 {
            if k <= c.len() {
                out.push(T[(n >> (18 - 6 * k)) as usize & 63] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links() {
        assert_eq!(parse_link("https://cloud.example.com/s/GXhcpmnBoneTaWL"), Some(("https://cloud.example.com".into(), "GXhcpmnBoneTaWL".into())));
        assert_eq!(parse_link("https://ex.org/nextcloud/index.php/s/AbCdEf123456/download"), Some(("https://ex.org/nextcloud".into(), "AbCdEf123456".into())));
        assert_eq!(parse_link("https://ex.org/s/AbCdEf123456?dir=/"), Some(("https://ex.org".into(), "AbCdEf123456".into())));
        assert_eq!(parse_link("https://www.reddit.com/r/rust/s/AbCdEf1234"), None);
        assert_eq!(parse_link("https://ex.org/s/ab"), None);
        assert_eq!(parse_link("https://ex.org/blog/post"), None);
    }

    #[test]
    fn listing() {
        let xml = r#"<d:multistatus xmlns:d="DAV:" xmlns:oc="http://owncloud.org/ns"><d:response><d:href>/dav/public-files/T/</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat><d:propstat><d:prop><oc:has-preview></oc:has-preview></d:prop><d:status>HTTP/1.1 404 Not Found</d:status></d:propstat></d:response><d:response><d:href>/dav/public-files/T/A%20b.mkv</d:href><d:propstat><d:prop><oc:name>A b.mkv</oc:name><d:getetag>"99"</d:getetag><d:resourcetype></d:resourcetype><d:getcontentlength>3557699</d:getcontentlength><d:getcontenttype>video/x-matroska</d:getcontenttype><oc:has-preview>0</oc:has-preview></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"#;
        let l = parse_multistatus(xml).unwrap();
        assert_eq!(l.len(), 2);
        assert!(l[0].folder);
        assert_eq!(l[0].name, "T");
        assert_eq!(l[1], Entry { href: "/dav/public-files/T/A%20b.mkv".into(), name: "A b.mkv".into(), folder: false, size: 3557699, mime: "video/x-matroska".into(), etag: "99".into(), preview: false });
        assert_eq!(origin("https://h.org/cloud"), "https://h.org");
        assert_eq!(base64(b"tok:"), "dG9rOg==");
        assert_eq!(unescape("A%20b"), "A b");
    }
}
