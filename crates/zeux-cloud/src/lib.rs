//! Cloud share links: what a public link to a Nextcloud, OpenCloud (or ownCloud Infinite
//! Scale) or ownCloud share points at, read from the server itself: the file's name, size and
//! type, a picture when the server makes one, and an address to stream it from.
//!
//! Asking the cloud server shows it your IP address, unlike link previews (which the
//! homeserver fetches), so the app only does it when Settings say so or you click.
//!
//! A share with a password is asked again with it (`Look::password`), which goes to that server
//! alone. A folder's files are listed, and its folders open the same way (`Look::path`).
//!
//! - `status.php` says which product the server is.
//! - OpenCloud / Infinite Scale: WebDAV `PROPFIND /dav/public-files/<token>`.
//! - Nextcloud: `/public.php/dav/files/<token>` (29 and later), else the older
//!   `/public.php/webdav` with the token as the user name (also ownCloud's).
//! - Seafile (`/f/<token>`, `/d/<token>`): the file's own headers, and its list of a folder.

pub mod fonts;
pub mod release;
pub mod server;

use std::path::{Path, PathBuf};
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
    /// What the server wants with every request for its files ("Authorization: …"; "": nothing).
    pub header: String,
    /// What a folder holds, the folders first (at most LISTED).
    pub list: Vec<Item>,
}

/// A file or folder in a shared folder.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Item {
    pub name: String,
    pub folder: bool,
    pub size: u64,
    pub mime: String,
    /// Where a file can be fetched from.
    pub url: String,
    /// What opens a folder (`Look::path`).
    pub path: String,
}

/// What to look up: a share link, with its password if it has one, or a folder in it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Look {
    pub url: String,
    pub password: String,
    /// A folder in it, as `Item::path` had it ("": the share itself).
    pub path: String,
}

/// Why a share couldn't be looked up.
#[derive(Clone, Debug, PartialEq)]
pub enum Miss {
    /// It has a password, or the one given isn't it.
    Password,
    Other(String),
}

impl From<String> for Miss {
    fn from(s: String) -> Self {
        Miss::Other(s)
    }
}

impl From<&str> for Miss {
    fn from(s: &str) -> Self {
        Miss::Other(s.into())
    }
}

/// How much of a folder is listed.
const LISTED: usize = 200;

/// A Seafile link: its server, token, and whether it's a folder's.
fn seafile_link(url: &str) -> Option<(String, String, bool)> {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?;
    let scheme = &url[..url.len() - rest.len()];
    let mut parts = rest.split(['?', '#']).next()?.trim_end_matches('/').split('/');
    let (host, kind, token) = (parts.next()?, parts.next()?, parts.next()?);
    // (20 hex digits, so other sites' /d/ and /f/ pages aren't taken for one)
    let ok = parts.next().is_none() && token.len() == 20 && token.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f'));
    (ok && !host.is_empty() && matches!(kind, "f" | "d")).then(|| (format!("{scheme}{host}"), token.to_string(), kind == "d"))
}

/// The link looks like a cloud's share.
pub fn is_link(url: &str) -> bool {
    parse_link(url).is_some() || seafile_link(url).is_some()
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
pub fn spawn(look: Look, done: impl FnOnce(Result<Share, Miss>) + Send + 'static) {
    runtime().spawn(async move { done(fetch(&look).await) });
}

/// Fetches a file to `path`, in place of any there (the user picked it). It comes in beside it
/// first, so a download that fails leaves what was there.
pub fn download(url: String, header: String, path: PathBuf, done: impl FnOnce(Result<(), String>) + Send + 'static) {
    runtime().spawn(async move { done(save(&url, &header, &path).await) });
}

async fn save(url: &str, header: &str, path: &Path) -> Result<(), String> {
    use std::io::Write;
    // (no limit on the whole: a big file takes as long as it takes)
    let client = builder().connect_timeout(Duration::from_secs(15)).read_timeout(Duration::from_secs(60)).build().map_err(|e| e.to_string())?;
    let mut r = with(client.get(url), header).send().await.map_err(|e| e.to_string())?;
    if !r.status().is_success() {
        return Err(format!("HTTP {}", r.status().as_u16()));
    }
    let (part, mut file) = part_of(path)?;
    let res = async {
        while let Some(c) = r.chunk().await.map_err(|e| e.to_string())? {
            file.write_all(&c).map_err(|e| e.to_string())?;
        }
        file.sync_all().map_err(|e| e.to_string())
    }
    .await;
    drop(file);
    let res = res.and_then(|_| std::fs::rename(&part, path).map_err(|e| e.to_string()));
    if res.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    res
}

/// A new file beside `path` for what has come so far ("a.txt.part", "a.txt.2.part" …), never
/// one that was there.
fn part_of(path: &Path) -> Result<(PathBuf, std::fs::File), String> {
    let name = path.file_name().ok_or("no file name")?.to_string_lossy().into_owned();
    for i in 1..1000 {
        let part = path.with_file_name(if i == 1 { format!("{name}.part") } else { format!("{name}.{i}.part") });
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&part) {
            Ok(f) => return Ok((part, f)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Err("there are too many unfinished downloads of it".into())
}

fn builder() -> reqwest::ClientBuilder {
    let b = reqwest::Client::builder().user_agent(concat!("Zeux/", env!("CARGO_PKG_VERSION"))).redirect(reqwest::redirect::Policy::limited(4));
    match zeux_core::tls::roots() {
        Some(r) => b.tls_certs_only(r.iter().filter_map(|c| reqwest::Certificate::from_der(c).ok())),
        None => b,
    }
}

/// The request with a share's header (reqwest leaves it out when it's sent on to another host).
fn with(r: reqwest::RequestBuilder, header: &str) -> reqwest::RequestBuilder {
    match header.split_once(": ") {
        Some((k, v)) => r.header(k, v),
        None => r,
    }
}

fn basic(user: &str, password: &str) -> String {
    format!("Authorization: Basic {}", base64(format!("{user}:{password}").as_bytes()))
}

const PROPS: &str = r#"<?xml version="1.0"?><d:propfind xmlns:d="DAV:" xmlns:oc="http://owncloud.org/ns" xmlns:nc="http://nextcloud.org/ns"><d:prop><d:displayname/><d:getcontentlength/><d:getcontenttype/><d:resourcetype/><d:getetag/><oc:name/><oc:size/><oc:has-preview/><nc:has-preview/></d:prop></d:propfind>"#;

/// How much of an answer is read: a listing or a picture, never a whole file.
const MAX_BODY: usize = 6 << 20;

pub async fn fetch(look: &Look) -> Result<Share, Miss> {
    let client = builder().timeout(Duration::from_secs(15)).build().map_err(|e| e.to_string())?;
    let host = |base: &str| base.split("://").nth(1).unwrap_or(base).split('/').next().unwrap_or_default().to_string();
    if let Some((base, token, folder)) = seafile_link(&look.url) {
        let mut share = seafile(&client, &base, &token, folder, look).await?;
        share.product = "Seafile".into();
        share.host = host(&base);
        return Ok(share);
    }
    let (base, token) = parse_link(&look.url).ok_or("not a share link")?;
    // (a folder's address came from the server's own list: never one that leads elsewhere)
    if !look.path.is_empty() && (!look.path.starts_with('/') || look.path.starts_with("//")) {
        return Err("not a folder of that share".into());
    }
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
    let mut share = if infinite { ocis(&client, &base, &token, look).await? } else { nextcloud(&client, &base, &token, look).await? };
    share.product = product;
    share.host = host(&base);
    Ok(share)
}

async fn get(client: &reqwest::Client, url: &str) -> Result<Vec<u8>, String> {
    get_with(client, url, "").await
}

async fn get_with(client: &reqwest::Client, url: &str, header: &str) -> Result<Vec<u8>, String> {
    let r = with(client.get(url), header).send().await.map_err(|e| e.to_string())?;
    if !r.status().is_success() {
        return Err(format!("HTTP {}", r.status().as_u16()));
    }
    body(r, MAX_BODY).await
}

async fn body(mut r: reqwest::Response, max: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    while let Some(c) = r.chunk().await.map_err(|e| e.to_string())? {
        out.extend_from_slice(&c);
        if out.len() > max {
            return Err("the answer is too big".into());
        }
    }
    Ok(out)
}

async fn propfind(client: &reqwest::Client, url: &str, header: &str) -> Result<Vec<Entry>, Miss> {
    let method = reqwest::Method::from_bytes(b"PROPFIND").map_err(|e| e.to_string())?;
    let req = client.request(method, url).header("Depth", "1").header("Content-Type", "application/xml").body(PROPS);
    let r = with(req, header).send().await.map_err(|e| e.to_string())?;
    match r.status().as_u16() {
        207 => {}
        401 | 403 => return Err(Miss::Password),
        404 => return Err("the share doesn't exist (any more)".into()),
        s => return Err(format!("HTTP {s}").into()),
    }
    let b = body(r, MAX_BODY).await?;
    Ok(parse_multistatus(&String::from_utf8_lossy(&b))?)
}

/// A listing's files and folders, as the card shows them: the folders first, then by name.
fn items(base: &str, kids: &[Entry]) -> Vec<Item> {
    let mut v: Vec<Item> = kids
        .iter()
        // (addresses on the server itself, as WebDAV gives them)
        .filter(|e| e.href.starts_with('/') && !e.href.starts_with("//"))
        .map(|e| Item {
            name: e.name.clone(),
            folder: e.folder,
            size: e.size,
            mime: e.mime.clone(),
            url: if e.folder { String::new() } else { format!("{}{}", origin(base), e.href) },
            path: if e.folder { e.href.clone() } else { String::new() },
        })
        .collect();
    v.sort_by_cached_key(|i| (!i.folder, i.name.to_lowercase()));
    v.truncate(LISTED);
    v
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

async fn ocis(client: &reqwest::Client, base: &str, token: &str, look: &Look) -> Result<Share, Miss> {
    let header = if look.password.is_empty() { String::new() } else { basic("public", &look.password) };
    let at = if look.path.is_empty() { format!("{base}/dav/public-files/{token}") } else { format!("{}{}", origin(base), look.path) };
    let list = propfind(client, &at, &header).await?;
    let (root, kids) = list.split_first().ok_or("the share is empty")?;
    let files: Vec<&Entry> = kids.iter().collect();
    // a link to one file is a folder holding just it, with no name of its own
    let single = look.path.is_empty() && root.folder && files.len() == 1 && !files[0].folder && (root.name.is_empty() || root.name == token);
    if single || !root.folder {
        let f = if single { files[0] } else { root };
        let file_url = format!("{}{}", origin(base), f.href);
        let mut s = Share { name: f.name.clone(), size: f.size, mime: f.mime.clone(), file_url: file_url.clone(), header: header.clone(), ..Default::default() };
        if f.preview || f.mime.starts_with("image/") {
            let q = if file_url.contains('?') { '&' } else { '?' };
            s.picture = picture(client, &format!("{file_url}{q}preview=1&x=640&y=360&a=1&scalingup=0&c={}", f.etag), &header).await;
        }
        return Ok(s);
    }
    let name = if root.name == token { "Shared folder".into() } else { root.name.clone() };
    Ok(Share { name, folder: true, items: kids.len(), size: root.size, header, list: items(base, kids), ..Default::default() })
}

async fn nextcloud(client: &reqwest::Client, base: &str, token: &str, look: &Look) -> Result<Share, Miss> {
    let old = basic(token, &look.password);
    let mut header = if look.password.is_empty() { String::new() } else { old.clone() };
    let list = if look.path.is_empty() {
        match propfind(client, &format!("{base}/public.php/dav/files/{token}/"), &header).await {
            Ok(l) => l,
            Err(Miss::Password) => return Err(Miss::Password),
            // older servers (and ownCloud): the token is the user name
            Err(_) => {
                header = old;
                propfind(client, &format!("{base}/public.php/webdav/"), &header).await?
            }
        }
    } else {
        if look.path.contains("/public.php/webdav/") {
            header = old;
        }
        propfind(client, &format!("{}{}", origin(base), look.path), &header).await?
    };
    let (root, kids) = list.split_first().ok_or("the share is empty")?;
    if root.folder {
        let name = if root.name.is_empty() || root.name == token || root.name == "webdav" { "Shared folder".into() } else { root.name.clone() };
        return Ok(Share { name, folder: true, items: kids.len(), size: root.size, header, list: items(base, kids), ..Default::default() });
    }
    // (the link's own download wants the browser's session once there's a password)
    let file_url = if look.password.is_empty() { format!("{base}/s/{token}/download") } else { format!("{}{}", origin(base), root.href) };
    let mut s = Share { name: root.name.clone(), size: root.size, mime: root.mime.clone(), file_url, header: header.clone(), ..Default::default() };
    if root.preview || root.mime.starts_with("image/") || root.mime.starts_with("video/") {
        s.picture = picture(client, &format!("{base}/index.php/apps/files_sharing/publicpreview/{token}?x=640&y=360&a=1"), &header).await;
    }
    Ok(s)
}

async fn seafile(client: &reqwest::Client, base: &str, token: &str, folder: bool, look: &Look) -> Result<Share, Miss> {
    if get(client, &format!("{base}/api2/ping/")).await.ok().as_deref().map(|b| b.trim_ascii()) != Some(b"\"pong\"") {
        return Err("the server isn't a Seafile".into());
    }
    if folder {
        let path = if look.path.is_empty() { "/" } else { &look.path };
        let r = client.get(format!("{base}/api/v2.1/share-links/{token}/dirents/?path={}", escape(path))).send().await.map_err(|e| e.to_string())?;
        match r.status().as_u16() {
            200 => {}
            // (its password goes through a page of its own)
            400 | 401 | 403 => return Err("the share has a password: open it in the browser".into()),
            404 => return Err("the share doesn't exist (any more)".into()),
            s => return Err(format!("HTTP {s}").into()),
        }
        let v: serde_json::Value = serde_json::from_slice(&body(r, MAX_BODY).await?).map_err(|e| format!("the server's answer isn't readable: {e}"))?;
        let mut list = dirents(&v, base, token);
        let items = list.len();
        list.truncate(LISTED);
        let name = path.trim_end_matches('/').rsplit('/').next().filter(|n| !n.is_empty()).unwrap_or("Shared folder").to_string();
        return Ok(Share { name, folder: true, items, list, ..Default::default() });
    }
    // the file's headers say what it is; its body isn't read here
    let file_url = format!("{base}/f/{token}/?dl=1");
    let r = client.get(&file_url).send().await.map_err(|e| e.to_string())?;
    if !r.status().is_success() {
        return Err(if r.status().as_u16() == 404 { "the share doesn't exist (any more)".into() } else { format!("HTTP {}", r.status().as_u16()).into() });
    }
    let h = |k: &str| r.headers().get(k).map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned()).unwrap_or_default();
    let Some(name) = attached_name(&h("content-disposition")) else {
        return Err("the share has a password: open it in the browser".into());
    };
    let size = h("content-length").parse().unwrap_or(0);
    let mime = mime_of(&name, &h("content-type"));
    let picture = if mime.starts_with("image/") && size < MAX_BODY as u64 { picture(client, &file_url, "").await } else { None };
    Ok(Share { name, size, mime, file_url, picture, ..Default::default() })
}

/// Seafile's list of a folder.
fn dirents(v: &serde_json::Value, base: &str, token: &str) -> Vec<Item> {
    let s = |e: &serde_json::Value, k: &str| e.get(k).and_then(|x| x.as_str()).unwrap_or_default().to_string();
    let mut out: Vec<Item> = v
        .get("dirent_list")
        .and_then(|l| l.as_array())
        .into_iter()
        .flatten()
        .map(|e| {
            let folder = e.get("is_dir").and_then(|d| d.as_bool()).unwrap_or(false);
            if folder {
                return Item { name: s(e, "folder_name"), folder, path: s(e, "folder_path"), ..Default::default() };
            }
            let name = s(e, "file_name");
            Item {
                mime: mime_of(&name, ""),
                size: e.get("size").and_then(|n| n.as_u64()).unwrap_or(0),
                url: format!("{base}/d/{token}/files/?p={}&dl=1", escape(&s(e, "file_path"))),
                name,
                ..Default::default()
            }
        })
        .filter(|i| !i.name.is_empty())
        .collect();
    out.sort_by_cached_key(|i| (!i.folder, i.name.to_lowercase()));
    out
}

/// The file's name in a `Content-Disposition` (`filename*=utf-8''…`, else `filename="…"`).
fn attached_name(h: &str) -> Option<String> {
    let part = |k: &str| h.split(';').map(str::trim).find_map(|p| p.strip_prefix(k)).map(|v| v.trim_matches('"').to_string());
    let star = part("filename*=").and_then(|v| Some(unescape(v.split_once("''")?.1)));
    star.or_else(|| part("filename=").map(|n| unescape(&n))).filter(|n| !n.is_empty())
}

/// A file's type by its name, where the server only says it's a file.
fn mime_of(name: &str, said: &str) -> String {
    if ["video/", "audio/", "image/"].iter().any(|k| said.starts_with(k)) {
        return said.to_string();
    }
    let ext = name.rsplit('.').next().unwrap_or_default().to_lowercase();
    let kind = match ext.as_str() {
        "mp4" | "mkv" | "webm" | "mov" | "m4v" | "avi" => "video",
        "mp3" | "ogg" | "opus" | "flac" | "m4a" | "wav" | "aac" => "audio",
        "png" | "jpg" | "jpeg" | "gif" | "webp" => "image",
        _ => return said.to_string(),
    };
    format!("{kind}/{ext}")
}

/// For a query: everything but the plainest characters as %XX (a path keeps its slashes).
fn escape(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~') { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

async fn picture(client: &reqwest::Client, url: &str, header: &str) -> Option<Picture> {
    let b = get_with(client, url, header).await.ok()?;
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
        assert_eq!(seafile_link("https://sea.example.com/f/0a1b2c3d4e5f6a7b8c9d/"), Some(("https://sea.example.com".into(), "0a1b2c3d4e5f6a7b8c9d".into(), false)));
        assert_eq!(seafile_link("https://sea.example.com/d/0a1b2c3d4e5f6a7b8c9d/?p=/a").map(|l| l.2), Some(true));
        assert_eq!(seafile_link("https://docs.example.com/d/1x2Y3zAbCdEfGhIjKlMn/edit"), None);
        assert_eq!(seafile_link("https://ex.org/d/0a1b2c3d4e5f6a7b8c9d/more"), None);
        assert!(is_link("https://ex.org/s/AbCdEf123456") && !is_link("https://ex.org/f/abc"));
    }

    #[test]
    fn folders() {
        let e = |href: &str, name: &str, folder: bool| Entry { href: href.into(), name: name.into(), folder, ..Default::default() };
        let v = items("https://h.org/cloud", &[e("/dav/T/b.txt", "b.txt", false), e("/dav/T/Zoo/", "Zoo", true), e("/dav/T/A.txt", "A.txt", false), e("https://evil.org/x", "x", false), e("//evil.org/x", "y", false)]);
        assert_eq!(v.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(), ["Zoo", "A.txt", "b.txt"]);
        assert_eq!((v[0].path.as_str(), v[0].url.as_str(), v[1].url.as_str()), ("/dav/T/Zoo/", "", "https://h.org/dav/T/A.txt"));
        let v = serde_json::json!({"dirent_list": [
            {"is_dir": false, "file_name": "a b.mp4", "file_path": "/x/a b.mp4", "size": 7},
            {"is_dir": true, "folder_name": "in", "folder_path": "/x/in/"}]});
        let v = dirents(&v, "https://s.org", "T");
        assert_eq!((v[0].path.as_str(), v[1].mime.as_str(), v[1].size), ("/x/in/", "video/mp4", 7));
        assert_eq!(v[1].url, "https://s.org/d/T/files/?p=/x/a%20b.mp4&dl=1");
    }

    #[test]
    fn names() {
        assert_eq!(attached_name("attachment;filename*=utf-8''na%C4%8Din.pdf;filename=\"x.pdf\"").as_deref(), Some("na\u{10d}in.pdf"));
        assert_eq!(attached_name("attachment; filename=\"a b.pdf\"").as_deref(), Some("a b.pdf"));
        assert_eq!(attached_name("inline"), None);
        assert_eq!(basic("tok", "p"), "Authorization: Basic dG9rOnA=");
        assert_eq!((mime_of("a.MKV", "application/octet-stream").as_str(), mime_of("a.bin", "x/y").as_str()), ("video/mkv", "x/y"));
    }

    #[test]
    fn parts() {
        let dir = std::env::temp_dir().join(format!("zeux-cloud-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let name = |r: Result<(PathBuf, std::fs::File), String>| r.unwrap().0.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(name(part_of(&dir.join("a.txt"))), "a.txt.part");
        assert_eq!(name(part_of(&dir.join("a.txt"))), "a.txt.2.part");
        std::fs::remove_dir_all(&dir).unwrap();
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
