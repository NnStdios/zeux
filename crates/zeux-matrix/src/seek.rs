//! Seeking in an encrypted video while it still downloads: a small HTTP server on this
//! computer (127.0.0.1, an address nobody can guess) that a player reads like any other
//! stream. What has already come is read from the growing file; a place further on is asked
//! from the homeserver by itself (a range request) and decrypted from there: AES-CTR can start
//! at any byte. A homeserver without range requests: that place waits for the download.
//!
//! The file's hash is checked by the download, at the end, so parts played before that are
//! unchecked, like everything played while it downloads.

use aes::Aes256;
use ctr::cipher::{KeyIvInit, StreamCipher, StreamCipherSeek};
use matrix_sdk::reqwest;
use std::collections::VecDeque;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

type Aes256Ctr = ctr::Ctr128BE<Aes256>;

/// How far ahead of the download a place may be to wait for it, rather than ask for it.
const NEAR: u64 = 2 << 20;
/// How many files the server knows at most (the oldest goes).
const KEPT: usize = 16;

/// Where the encrypted file is: its address and the login header.
pub type Remote = (String, String);

/// A file on its way.
pub struct Item {
    /// the growing, decrypted file, and what it's called once it's whole
    part: PathBuf,
    whole: PathBuf,
    total: u64,
    key: [u8; 32],
    iv: [u8; 16],
    remote: Remote,
    /// how much of it has come
    have: AtomicU64,
    done: AtomicBool,
    failed: AtomicBool,
    /// the homeserver answers range requests with the whole file
    no_ranges: AtomicBool,
}

impl Item {
    pub fn new(whole: &Path, part: &Path, total: u64, key: [u8; 32], iv: [u8; 16], remote: Remote) -> Arc<Item> {
        Arc::new(Item {
            part: part.into(),
            whole: whole.into(),
            total,
            key,
            iv,
            remote,
            have: AtomicU64::new(0),
            done: AtomicBool::new(false),
            failed: AtomicBool::new(false),
            no_ranges: AtomicBool::new(false),
        })
    }
    /// More of the download is in the part.
    pub fn came(&self, have: u64) {
        self.have.store(have, Ordering::Release);
    }
    /// It ended: whole and under its own name, or not.
    pub fn ended(&self, ok: bool) {
        if ok {
            self.done.store(true, Ordering::Release);
        } else {
            self.failed.store(true, Ordering::Release);
        }
    }
    fn path(&self) -> &Path {
        // (it has its own name a moment before `done` says so)
        if self.done.load(Ordering::Acquire) || !self.part.exists() { &self.whole } else { &self.part }
    }
}

struct Server {
    port: u16,
    /// by the secret in their address
    items: Arc<Mutex<VecDeque<(String, Arc<Item>)>>>,
}

/// The address a player reads `item` at. The server starts with the first one.
pub async fn serve(item: Arc<Item>) -> Result<String, String> {
    static SERVER: OnceLock<tokio::sync::Mutex<Option<Server>>> = OnceLock::new();
    let mut server = SERVER.get_or_init(Default::default).lock().await;
    if server.is_none() {
        let l = TcpListener::bind(("127.0.0.1", 0)).await.map_err(|e| e.to_string())?;
        let port = l.local_addr().map_err(|e| e.to_string())?.port();
        let items: Arc<Mutex<VecDeque<(String, Arc<Item>)>>> = Default::default();
        let known = items.clone();
        tokio::spawn(async move {
            loop {
                match l.accept().await {
                    Ok((s, _)) => {
                        let known = known.clone();
                        tokio::spawn(async move {
                            // (a player that seeks just hangs up)
                            let _ = answer(s, &known).await;
                        });
                    }
                    Err(_) => tokio::time::sleep(Duration::from_millis(200)).await,
                }
            }
        });
        *server = Some(Server { port, items });
    }
    let s = server.as_ref().ok_or("no server")?;
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|e| e.to_string())?;
    let secret: String = b.iter().map(|x| format!("{x:02x}")).collect();
    let name = item.whole.file_name().map(|n| escape(&n.to_string_lossy())).unwrap_or_default();
    let url = format!("http://127.0.0.1:{}/{secret}/{name}", s.port);
    let mut items = s.items.lock().unwrap();
    if items.len() >= KEPT {
        items.pop_front();
    }
    items.push_back((secret, item));
    Ok(url)
}

/// A file name as part of an address.
fn escape(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// `bytes=from-to` of a file `total` long, as from..end. `None`: nothing we can give.
fn range(v: &str, total: u64) -> Option<(u64, u64)> {
    let (a, b) = v.trim().strip_prefix("bytes=")?.split_once('-')?;
    let (from, end) = match (a.trim(), b.trim()) {
        ("", n) => (total.saturating_sub(n.parse().ok()?), total),
        (a, "") => (a.parse().ok()?, total),
        (a, b) => (a.parse().ok()?, b.parse::<u64>().ok()?.saturating_add(1).min(total)),
    };
    (from < end).then_some((from, end))
}

async fn answer(mut s: TcpStream, items: &Mutex<VecDeque<(String, Arc<Item>)>>) -> std::io::Result<()> {
    let mut head = Vec::new();
    let mut buf = [0u8; 2048];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = s.read(&mut buf).await?;
        if n == 0 || head.len() > 32 << 10 {
            return Ok(());
        }
        head.extend_from_slice(&buf[..n]);
    }
    let head = String::from_utf8_lossy(&head);
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or("").split(' ');
    let (method, path) = (first.next().unwrap_or(""), first.next().unwrap_or(""));
    let secret = path.trim_start_matches('/').split('/').next().unwrap_or("");
    let item = items.lock().unwrap().iter().find(|(k, _)| k == secret).map(|x| x.1.clone());
    let Some(item) = item.filter(|_| method == "GET" || method == "HEAD") else {
        return s.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
    };
    let asked = lines.filter_map(|l| l.split_once(':')).find(|(k, _)| k.eq_ignore_ascii_case("range")).map(|(_, v)| v);
    let total = item.total;
    let (from, end) = match asked {
        None => (0, total),
        Some(v) => match range(v, total) {
            Some(r) => r,
            None => {
                let no = format!("HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{total}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                return s.write_all(no.as_bytes()).await;
            }
        },
    };
    let mime = zeux_core::media::mime_of_name(&item.whole.to_string_lossy());
    let mut h = format!("HTTP/1.1 {}\r\nContent-Type: {mime}\r\nAccept-Ranges: bytes\r\nContent-Length: {}\r\nConnection: close\r\n", if asked.is_some() { "206 Partial Content" } else { "200 OK" }, end - from);
    if asked.is_some() {
        h.push_str(&format!("Content-Range: bytes {from}-{}/{total}\r\n", end - 1));
    }
    h += "\r\n";
    s.write_all(h.as_bytes()).await?;
    if method == "HEAD" {
        return Ok(());
    }
    send(&mut s, &item, from, end).await
}

/// Bytes `at..end` of the file, from what has come or from the homeserver.
async fn send(s: &mut TcpStream, item: &Item, mut at: u64, end: u64) -> std::io::Result<()> {
    let mut buf = vec![0u8; 128 << 10];
    let mut file: Option<std::fs::File> = None;
    while at < end {
        // (`done` first: then `have` is all of it)
        let done = item.done.load(Ordering::Acquire);
        let have = if done { item.total } else { item.have.load(Ordering::Acquire) };
        if at < have {
            // (an open file reads on when the part gets its own name)
            let f = match &mut file {
                Some(f) => f,
                None => file.insert(open(item)?),
            };
            let n = usize::try_from((have.min(end) - at).min(buf.len() as u64)).unwrap_or(buf.len());
            f.seek(SeekFrom::Start(at))?;
            let n = f.read(&mut buf[..n])?;
            if n == 0 {
                return Err(std::io::ErrorKind::UnexpectedEof.into());
            }
            s.write_all(&buf[..n]).await?;
            at += n as u64;
            continue;
        }
        let failed = item.failed.load(Ordering::Acquire);
        if (failed || at > have + NEAR) && !item.no_ranges.load(Ordering::Acquire) {
            let sent = from_afar(s, item, at, end).await?;
            at += sent;
            if sent > 0 {
                continue;
            }
        }
        if failed {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    s.shutdown().await
}

fn open(item: &Item) -> std::io::Result<std::fs::File> {
    // (it may get its own name just now)
    std::fs::File::open(item.path()).or_else(|_| std::fs::File::open(&item.whole))
}

/// Bytes `at..end` from the homeserver, decrypted; how many it gave (0: none, it doesn't do
/// ranges or didn't answer).
async fn from_afar(s: &mut TcpStream, item: &Item, at: u64, end: u64) -> std::io::Result<u64> {
    static HTTP: OnceLock<reqwest::Client> = OnceLock::new();
    let (url, auth) = &item.remote;
    let r = HTTP.get_or_init(reqwest::Client::new).get(url).header("Authorization", auth).header("Range", format!("bytes={at}-{}", end - 1)).send().await;
    let mut r = match r {
        Ok(r) if r.status().as_u16() == 206 && starts_at(&r, at) => r,
        Ok(_) => {
            item.no_ranges.store(true, Ordering::Release);
            return Ok(0);
        }
        // the network: the download has the same trouble, and says so
        Err(_) => {
            tokio::time::sleep(Duration::from_secs(1)).await;
            return Ok(0);
        }
    };
    let mut aes = Aes256Ctr::new((&item.key).into(), (&item.iv).into());
    aes.seek(at);
    let mut sent = 0;
    while let Ok(Some(b)) = r.chunk().await {
        let n = usize::try_from((end - at - sent).min(b.len() as u64)).unwrap_or(b.len());
        let mut b = b[..n].to_vec();
        aes.apply_keystream(&mut b);
        s.write_all(&b).await?;
        sent += n as u64;
        if at + sent >= end {
            break;
        }
    }
    Ok(sent)
}

fn starts_at(r: &reqwest::Response, at: u64) -> bool {
    r.headers().get("content-range").and_then(|v| v.to_str().ok()).is_some_and(|v| v.trim().strip_prefix("bytes ").is_some_and(|v| v.split('-').next() == Some(at.to_string().as_str())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges() {
        assert_eq!(range("bytes=0-", 10), Some((0, 10)));
        assert_eq!(range(" bytes=3-5", 10), Some((3, 6)));
        assert_eq!(range("bytes=3-500", 10), Some((3, 10)));
        assert_eq!(range("bytes=-4", 10), Some((6, 10)));
        assert_eq!(range("bytes=10-", 10), None);
        assert_eq!(range("lines=1-2", 10), None);
        assert_eq!(escape("a b/č.mp4"), "a%20b%2F%C4%8D.mp4");
    }

    /// A homeserver with one file, which may know ranges.
    async fn homeserver(file: Arc<Vec<u8>>, ranges: bool) -> (String, Arc<AtomicU64>) {
        let l = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("http://{}/file", l.local_addr().unwrap());
        let asked = Arc::new(AtomicU64::new(0));
        let count = asked.clone();
        tokio::spawn(async move {
            loop {
                let (mut s, _) = l.accept().await.unwrap();
                let mut b = [0u8; 4096];
                let n = s.read(&mut b).await.unwrap();
                let head = String::from_utf8_lossy(&b[..n]).to_lowercase();
                assert!(head.contains("authorization: bearer t"));
                count.fetch_add(1, Ordering::SeqCst);
                let total = file.len() as u64;
                let r = head.lines().find_map(|l| l.strip_prefix("range:")).and_then(|v| range(v, total)).filter(|_| ranges);
                let (a, e) = r.unwrap_or((0, total));
                let mut h = format!("HTTP/1.1 {}\r\nContent-Length: {}\r\nConnection: close\r\n", if r.is_some() { "206 Partial Content" } else { "200 OK" }, e - a);
                if r.is_some() {
                    h.push_str(&format!("Content-Range: bytes {a}-{}/{total}\r\n", e - 1));
                }
                let _ = s.write_all((h + "\r\n").as_bytes()).await;
                let _ = s.write_all(&file[a as usize..e as usize]).await;
                let _ = s.shutdown().await;
            }
        });
        (url, asked)
    }

    async fn get(url: &str, range: &str) -> (u16, Vec<u8>) {
        let r = reqwest::Client::new().get(url).header("Range", range).send().await.unwrap();
        (r.status().as_u16(), r.bytes().await.unwrap().to_vec())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn seeks_in_an_encrypted_file() {
        let plain: Vec<u8> = (0..6u32 << 20).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
        let (key, iv) = ([7u8; 32], [0xffu8; 16]);
        let mut secret = plain.clone();
        Aes256Ctr::new((&key).into(), (&iv).into()).apply_keystream(&mut secret);
        let secret = Arc::new(secret);
        let dir = std::env::temp_dir().join(format!("zeux-seek-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for ranges in [true, false] {
            let (remote, asked) = homeserver(secret.clone(), ranges).await;
            let (whole, part) = (dir.join(format!("a {ranges}.mp4")), dir.join(format!("a {ranges}.mp4.part")));
            // the first megabyte has come
            std::fs::write(&part, &plain[..1 << 20]).unwrap();
            let item = Item::new(&whole, &part, plain.len() as u64, key, iv, (remote, "Bearer t".into()));
            item.came(1 << 20);
            let url = serve(item.clone()).await.unwrap();
            assert_eq!(get(&url, "bytes=1000-1999").await, (206, plain[1000..2000].to_vec()));
            assert_eq!(asked.load(Ordering::SeqCst), 0);
            // the rest comes a moment later
            let (p, it, d) = (plain.clone(), item.clone(), (whole.clone(), part.clone()));
            let rest = tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(if ranges { 1500 } else { 400 })).await;
                std::fs::write(&d.1, &p).unwrap();
                std::fs::rename(&d.1, &d.0).unwrap();
                it.came(p.len() as u64);
                it.ended(true);
            });
            // far ahead, not on a block's edge: asked for by itself, before the rest is there
            let at = (5usize << 20) + 5;
            assert_eq!(get(&url, &format!("bytes={at}-")).await, (206, plain[at..].to_vec()));
            assert_eq!(item.done.load(Ordering::SeqCst), !ranges);
            assert_eq!(asked.load(Ordering::SeqCst), 1);
            rest.await.unwrap();
            let (code, all) = get(&url, "bytes=0-").await;
            assert!(code == 206 && all == plain);
        }
        // an address nobody was given
        let item = Item::new(&dir.join("b"), &dir.join("b.part"), 1, key, iv, (String::new(), String::new()));
        let url = serve(item).await.unwrap();
        // (its end only: the secret may start with a b too, right after the port)
        let wrong = format!("{}0/b", url.strip_suffix("/b").unwrap());
        assert_eq!(get(&wrong, "bytes=0-").await.0, 404);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
