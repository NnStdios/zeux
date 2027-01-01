//! Mumble for Zeux: the TLS control channel (channel tree, users, text chat).
//!
//! Identity is a client certificate (made with rcgen on first use, kept in the account
//! folder). The server's certificate is pinned on first use (TOFU), like Mumble does after
//! asking: a later different certificate stops the connection.
//!
//! An account is an identity: a user name and its certificate. Servers are added to it and
//! each is a connection of its own, made when the user opens the server (or at start, if it
//! was connected when Zeux closed). Channel and user ids are "{server key}/{id}", so the UI
//! can tell the servers of one account apart.
//!
//! Voice (`voice.rs`, `crypt.rs`; the sound itself is Zeux's, `Ctx::call`): until the user joins voice,
//! Zeux sits in its channel self-muted and self-deafened, so others see it can't hear them.
//! Joining starts the microphone and speakers; packets go over UDP, encrypted with the
//! keys from `CryptSetup`, or through the control connection while UDP doesn't get through.
//! Voice is on one server at a time.
//!
//! Account folder: `account.toml` (user; per server: host, port, server password, server
//! fingerprint, whether to connect at start), `cert.pem`, `key.pem`, `muted-{key}.txt`, and
//! `chat-{key}.db` for a server whose chat is kept (chatlog.rs), `picture.img` (your picture).

mod chatlog;
mod crypt;
pub mod favourites;
mod proto;
mod voice;

use proto::kind;
use prost::Message as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_rustls::rustls;
use zeux_core::*;

pub const DEFAULT_PORT: u16 = 64738;
const HISTORY: usize = 500;

pub struct MumbleConnector;

impl Connector for MumbleConnector {
    fn protocol(&self) -> &'static str {
        "mumble"
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            name: "Mumble".into(),
            uploads: Uploads::Pictures,
            voice: true,
            voice_in_every_channel: true,
            channel_order: true,
            saved_servers: true,
            readable_ids: true,
            ..Default::default()
        }
    }
    fn run(&self, ctx: Ctx, start: Start, rx: mpsc::UnboundedReceiver<AccountCommand>) -> BoxFuture {
        Box::pin(run(ctx, start, rx))
    }
}

#[derive(Serialize, Deserialize, Clone, Default)]
struct Saved {
    user: String,
    /// Which picture is in `picture.img` ("": you have none).
    #[serde(default)]
    picture: String,
    #[serde(default)]
    servers: Vec<SavedServer>,
    // a file from when an account was one server: that server
    #[serde(default, skip_serializing)]
    host: String,
    #[serde(default, skip_serializing)]
    port: u16,
    #[serde(default, skip_serializing)]
    password: String,
    #[serde(default, skip_serializing)]
    fingerprint: String,
}

#[derive(Serialize, Deserialize, Clone, Default)]
struct SavedServer {
    /// Stays the same while the server is saved: ids in it are "{key}/{id}".
    key: u32,
    host: String,
    port: u16,
    #[serde(default)]
    password: String,
    /// SHA-256 of the server's certificate, hex; empty until the first connection.
    #[serde(default)]
    fingerprint: String,
    /// Connect at start: it was connected when Zeux closed.
    #[serde(default)]
    auto: bool,
    /// What it called itself the last time (its root channel's name).
    #[serde(default)]
    name: String,
    /// Its chat is kept on this computer (chatlog.rs).
    #[serde(default)]
    keep: bool,
    /// Which of your pictures it was given last (`Saved::picture`).
    #[serde(default)]
    picture: String,
}

impl SavedServer {
    fn id(&self) -> String {
        format!("mumble:{}:{}", self.host, self.port)
    }
    fn address(&self) -> String {
        address(&self.host, self.port)
    }
}

fn address(host: &str, port: u16) -> String {
    if port == DEFAULT_PORT || port == 0 { format!("mumble://{host}") } else { format!("mumble://{host}:{port}") }
}

fn load(dir: &Path) -> Result<Saved, String> {
    let t = std::fs::read_to_string(dir.join("account.toml")).map_err(|e| format!("no account file: {e}"))?;
    let mut s: Saved = toml::from_str(&t).map_err(|e| format!("bad account file: {e}"))?;
    if s.servers.is_empty() && !s.host.is_empty() {
        s.servers.push(SavedServer {
            key: 0,
            host: std::mem::take(&mut s.host),
            port: if s.port == 0 { DEFAULT_PORT } else { s.port },
            password: std::mem::take(&mut s.password),
            fingerprint: std::mem::take(&mut s.fingerprint),
            auto: true,
            name: String::new(),
            keep: false,
            picture: String::new(),
        });
        let _ = std::fs::rename(dir.join("muted.txt"), dir.join("muted-0.txt"));
        store(dir, &s);
    }
    Ok(s)
}

fn store(dir: &Path, s: &Saved) {
    if let Ok(t) = toml::to_string(s) {
        let _ = std::fs::write(dir.join("account.toml"), t);
    }
}

/// The client certificate, made the first time.
fn identity(dir: &Path, user: &str) -> Result<(Vec<rustls_pki_types::CertificateDer<'static>>, rustls_pki_types::PrivateKeyDer<'static>), String> {
    use rustls_pki_types::pem::PemObject;
    let (cp, kp) = (dir.join("cert.pem"), dir.join("key.pem"));
    if !cp.exists() || !kp.exists() {
        let name = if user.trim().is_empty() { "zeux".to_string() } else { user.trim().to_string() };
        let ck = rcgen::generate_simple_self_signed(vec![name]).map_err(|e| format!("can't make a certificate: {e}"))?;
        std::fs::write(&kp, ck.signing_key.serialize_pem()).map_err(|e| e.to_string())?;
        std::fs::write(&cp, ck.cert.pem()).map_err(|e| e.to_string())?;
    }
    let certs = rustls_pki_types::CertificateDer::pem_file_iter(&cp)
        .map_err(|e| format!("bad certificate: {e}"))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("bad certificate: {e}"))?;
    let key = rustls_pki_types::PrivateKeyDer::from_pem_file(&kp).map_err(|e| format!("bad key: {e}"))?;
    Ok((certs, key))
}

fn pem(label: &str, der: &[u8]) -> String {
    use base64::Engine;
    let b = base64::engine::general_purpose::STANDARD.encode(der);
    let mut out = format!("-----BEGIN {label}-----\n");
    for line in b.as_bytes().chunks(64) {
        out.push_str(std::str::from_utf8(line).unwrap_or(""));
        out.push('\n');
    }
    out.push_str(&format!("-----END {label}-----\n"));
    out
}

/// Uses the certificate in `file` (.p12 / .pfx as Mumble exports them, or PEM with the
/// certificate and its key) for this account from now on.
pub fn import_identity(dir: &Path, file: &Path, password: &str) -> Result<(), String> {
    use rustls_pki_types::pem::PemObject;
    let data = std::fs::read(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let (cert_pem, key_pem) = if data.starts_with(b"-----BEGIN") || data.iter().take(64).all(|b| b.is_ascii()) && std::str::from_utf8(&data).is_ok_and(|t| t.contains("-----BEGIN")) {
        let certs = rustls_pki_types::CertificateDer::pem_slice_iter(&data).collect::<Result<Vec<_>, _>>().map_err(|e| format!("bad certificate: {e}"))?;
        if certs.is_empty() {
            return Err("no certificate in that file".into());
        }
        let key = rustls_pki_types::PrivateKeyDer::from_pem_slice(&data).map_err(|_| "no private key in that file".to_string())?;
        let label = match &key {
            rustls_pki_types::PrivateKeyDer::Pkcs1(_) => "RSA PRIVATE KEY",
            rustls_pki_types::PrivateKeyDer::Sec1(_) => "EC PRIVATE KEY",
            _ => "PRIVATE KEY",
        };
        (certs.iter().map(|c| pem("CERTIFICATE", c.as_ref())).collect::<String>(), pem(label, key.secret_der()))
    } else {
        let ks = p12_keystore::KeyStore::from_pkcs12(&data, password, p12_keystore::Pkcs12ImportPolicy::Relaxed)
            .map_err(|e| format!("can't open the .p12 (wrong password?): {e}"))?;
        let (_, chain) = ks.private_key_chain().ok_or("no certificate with a key in that file")?;
        if chain.certs().is_empty() {
            return Err("the key in that file has no certificate".into());
        }
        (chain.certs().iter().map(|c| pem("CERTIFICATE", c.as_der())).collect::<String>(), pem("PRIVATE KEY", chain.key().as_der()))
    };
    std::fs::write(dir.join("cert.pem"), cert_pem).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("key.pem"), key_pem).map_err(|e| e.to_string())?;
    Ok(())
}

/// Saves this account's certificate and key: a .p12 / .pfx (what Mumble imports, protected
/// by `password`, may be empty), or PEM for anything else.
pub fn export_identity(dir: &Path, file: &Path, password: &str) -> Result<(), String> {
    let (certs, key) = identity(dir, "")?;
    let ext = file.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let bytes = if ext == "p12" || ext == "pfx" {
        let key = p12_keystore::PrivateKey::from_der(key.secret_der()).map_err(|e| format!("key: {e}"))?;
        let certs = certs.iter().map(|c| p12_keystore::Certificate::from_der(c.as_ref())).collect::<Result<Vec<_>, _>>().map_err(|e| format!("certificate: {e}"))?;
        let id = Sha256::digest(certs[0].as_der()).to_vec();
        let mut ks = p12_keystore::KeyStore::new();
        ks.add_entry("zeux", p12_keystore::KeyStoreEntry::PrivateKeyChain(p12_keystore::PrivateKeyChain::new(id, key, certs)));
        ks.writer(password).write().map_err(|e| format!("can't write the .p12: {e}"))?
    } else {
        let mut s = certs.iter().map(|c| pem("CERTIFICATE", c.as_ref())).collect::<String>();
        s.push_str(&std::fs::read_to_string(dir.join("key.pem")).map_err(|e| e.to_string())?);
        s.into_bytes()
    };
    std::fs::write(file, bytes).map_err(|e| format!("{}: {e}", file.display()))
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Accepts the certificate the account was pinned to, or any on first use (and remembers it).
#[derive(Debug)]
struct Pin {
    expected: String,
    seen: Mutex<String>,
    /// `seen` was refused: it isn't `expected`, and no CA vouches for it.
    refused: AtomicBool,
    provider: Arc<rustls::crypto::CryptoProvider>,
}

/// A verifier over the system's CAs, built once (none when the system has no CAs to read).
fn web_verifier(provider: &Arc<rustls::crypto::CryptoProvider>) -> Option<Arc<rustls::client::WebPkiServerVerifier>> {
    static ROOTS: std::sync::OnceLock<Option<Arc<rustls::RootCertStore>>> = std::sync::OnceLock::new();
    let roots = ROOTS
        .get_or_init(|| {
            let mut store = rustls::RootCertStore::empty();
            store.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
            (!store.is_empty()).then(|| Arc::new(store))
        })
        .clone()?;
    rustls::client::WebPkiServerVerifier::builder_with_provider(roots, provider.clone()).build().ok()
}

impl rustls::client::danger::ServerCertVerifier for Pin {
    fn verify_server_cert(
        &self,
        end_entity: &rustls_pki_types::CertificateDer<'_>,
        intermediates: &[rustls_pki_types::CertificateDer<'_>],
        server_name: &rustls_pki_types::ServerName<'_>,
        ocsp_response: &[u8],
        now: rustls_pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        let fp = hex(&Sha256::digest(end_entity.as_ref()));
        *self.seen.lock().unwrap() = fp.clone();
        if !self.expected.is_empty() && self.expected != fp {
            // like Mumble: a new certificate a CA vouches for (a renewal, say Let's Encrypt's every
            // 90 days) is fine; only a self-signed one that changed is refused
            let vouched = web_verifier(&self.provider)
                .is_some_and(|v| v.verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now).is_ok());
            if !vouched {
                self.refused.store(true, Ordering::Relaxed);
                return Err(rustls::Error::General("the server's certificate changed since the last connection".into()));
            }
        }
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls_pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls_pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

// ------------------------------------------------------------------ text

/// Mumble text is a small HTML subset: keep the words and line breaks.
pub fn html_to_text(html: &str) -> String {
    html_text(html, true)
}

/// The same; `img_marks`: a picture shows as "[image]" (off when they're shown as pictures).
fn html_text(html: &str, img_marks: bool) -> String {
    let mut out = String::new();
    let mut tag = String::new();
    let mut in_tag = false;
    for ch in html.chars() {
        match (in_tag, ch) {
            (false, '<') => {
                in_tag = true;
                tag.clear();
            }
            (true, '>') => {
                in_tag = false;
                let t = tag.trim().trim_start_matches('/').to_ascii_lowercase();
                let name = t.split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or("");
                if matches!(name, "br" | "p" | "div" | "li" | "tr") && !out.is_empty() && !out.ends_with('\n') {
                    out.push('\n');
                }
                if name == "img" && img_marks {
                    out.push_str("[image]");
                }
            }
            (true, c) => tag.push(c),
            (false, c) => out.push(c),
        }
    }
    unescape(out.trim())
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let after = &rest[i..];
        let Some(end) = after.find(';').filter(|&e| e <= 10) else {
            out.push('&');
            rest = &after[1..];
            continue;
        };
        let ent = &after[1..end];
        let ch = match ent {
            "lt" => Some('<'),
            "gt" => Some('>'),
            "amp" => Some('&'),
            "quot" => Some('"'),
            "apos" | "#39" => Some('\''),
            "nbsp" => Some(' '),
            _ => ent
                .strip_prefix("#x")
                .or_else(|| ent.strip_prefix("#X"))
                .and_then(|h| u32::from_str_radix(h, 16).ok())
                .or_else(|| ent.strip_prefix('#').and_then(|d| d.parse().ok()))
                .and_then(char::from_u32),
        };
        match ch {
            Some(c) => {
                out.push(c);
                rest = &after[end + 1..];
            }
            None => {
                out.push('&');
                rest = &after[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// The pictures a message carries inline (`<img src="data:image/…;base64,…">`, the way
/// Mumble sends them), decoded; ones we can't show are left out.
pub fn inline_images(html: &str) -> Vec<Vec<u8>> {
    use base64::Engine;
    let b64 = base64::engine::GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        base64::engine::GeneralPurposeConfig::new().with_decode_padding_mode(base64::engine::DecodePaddingMode::Indifferent),
    );
    // ASCII lowercasing keeps every byte where it was
    let lower = html.to_ascii_lowercase();
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(i) = lower[at..].find("<img") {
        let start = at + i;
        let end = lower[start..].find('>').map_or(lower.len(), |e| start + e);
        at = end;
        let Some(d) = lower[start..end].find("data:image/").map(|d| start + d) else { continue };
        let Some(c) = lower[d..end].find("base64,").map(|c| d + c + 7) else { continue };
        let stop = html[c..end].find(['"', '\'', '>']).map_or(end, |s| c + s);
        let data: String = html[c..stop].replace("%2B", "+").replace("%2F", "/").replace("%3D", "=").split_whitespace().collect();
        if let Ok(bytes) = b64.decode(data.as_bytes()) {
            if media::sniff(&bytes).is_some_and(media::can_decode) {
                out.push(bytes);
            }
        }
    }
    out
}

/// A picture as Mumble sends it.
pub fn image_html(bytes: &[u8], mime: &str) -> String {
    use base64::Engine;
    format!("<img src=\"data:{mime};base64,{}\"/>", base64::engine::general_purpose::STANDARD.encode(bytes))
}

pub fn text_to_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '\n' => out.push_str("<br>"),
            c => out.push(c),
        }
    }
    out
}

/// `text` as the messages a server takes (`most` bytes of HTML each, 0: no limit).
fn fitting(text: String, most: u32) -> Vec<String> {
    let html = |t: &str| t.chars().map(|c| match c { '<' | '>' | '\n' => 4, '&' => 5, '"' => 6, c => c.len_utf8() }).sum::<usize>();
    let most = most as usize;
    if most == 0 || html(&text) <= most {
        return vec![text];
    }
    let mut bytes = most;
    loop {
        let parts = split::split(&text, split::Limit { chars: 0, bytes });
        if bytes < 64 || parts.iter().all(|p| html(p) <= most) {
            return parts;
        }
        bytes = bytes * 9 / 10;
    }
}

/// Opens a file with the app the system has for it.
fn open_file(path: &str) -> std::io::Result<()> {
    if zeux_core::opened(path) {
        return Ok(());
    }
    #[cfg(windows)]
    let mut c = std::process::Command::new("explorer");
    #[cfg(target_os = "macos")]
    let mut c = std::process::Command::new("open");
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut c = std::process::Command::new("xdg-open");
    c.arg(path).spawn().map(|_| ())
}

// ------------------------------------------------------------------ state

#[derive(Clone, Default)]
struct Chan {
    parent: Option<u32>,
    name: String,
    description: String,
    position: i32,
}

#[derive(Clone, Default)]
struct User {
    name: String,
    channel: u32,
    mute: bool,
    deaf: bool,
    self_mute: bool,
    self_deaf: bool,
    suppress: bool,
    /// Known to the server, which then keeps their picture.
    registered: bool,
    /// Their picture's name in `World::pictures` ("{key}/{hash}"), "" for none.
    picture: String,
}

#[derive(Default)]
struct World {
    channels: BTreeMap<u32, Chan>,
    users: HashMap<u32, User>,
    me: Option<u32>,
    history: HashMap<u32, Vec<MessageInfo>>,
    unread: HashMap<u32, (bool, u32)>,
    /// How many came in each of those since it was read.
    fresh: HashMap<u32, u32>,
    /// Who you have a private chat with, by its number (`private_id`): its messages are in
    /// `history` like a channel's.
    people: BTreeMap<u32, String>,
    /// Channels muted here (Mumble servers keep no such thing); saved in the account's folder.
    muted: HashSet<u32>,
    open: Option<u32>,
    welcome: String,
    seq: u64,
    /// Starts every message id, so they're unique across accounts and servers (the UI keeps
    /// pictures by message id).
    prefix: String,
    /// The pictures in the messages kept, by message id.
    images: HashMap<String, Arc<Vec<u8>>>,
    /// The users' pictures, by name.
    pictures: HashMap<String, Arc<Vec<u8>>>,
    /// Where the chat is kept on this computer, for a server the user chose it for.
    log: Option<chatlog::Log>,
}

fn load_muted(dir: &Path, key: u32) -> HashSet<u32> {
    std::fs::read_to_string(dir.join(format!("muted-{key}.txt"))).unwrap_or_default().split_whitespace().filter_map(|s| s.parse().ok()).collect()
}

fn save_muted(dir: &Path, key: u32, m: &HashSet<u32>) {
    let mut v: Vec<u32> = m.iter().copied().collect();
    v.sort();
    let _ = std::fs::write(dir.join(format!("muted-{key}.txt")), v.iter().map(|x| x.to_string()).collect::<Vec<_>>().join("\n"));
}

impl World {
    fn my_channel(&self) -> u32 {
        self.me.and_then(|m| self.users.get(&m)).map(|u| u.channel).unwrap_or(0)
    }
    fn my_name(&self) -> String {
        self.me.and_then(|m| self.users.get(&m)).map(|u| u.name.clone()).unwrap_or_default()
    }

    fn snapshot(&self, conn: &Conn) -> ServerInfo {
        let mut kids: HashMap<Option<u32>, Vec<u32>> = HashMap::new();
        for (id, c) in &self.channels {
            // the root has no parent; a channel whose parent we don't know hangs off the root
            let p = if *id == 0 { None } else { Some(c.parent.filter(|p| self.channels.contains_key(p)).unwrap_or(0)) };
            kids.entry(p).or_default().push(*id);
        }
        for v in kids.values_mut() {
            v.sort_by(|a, b| {
                let (ca, cb) = (&self.channels[a], &self.channels[b]);
                ca.position.cmp(&cb.position).then_with(|| ca.name.to_lowercase().cmp(&cb.name.to_lowercase()))
            });
        }
        let mut channels = Vec::new();
        let mut stack: Vec<(u32, i32)> = kids.get(&None).map(|v| v.iter().rev().map(|&c| (c, 0)).collect()).unwrap_or_default();
        while let Some((id, depth)) = stack.pop() {
            let c = &self.channels[&id];
            let mut users: Vec<VoiceUserInfo> = self
                .users
                .iter()
                .filter(|(_, u)| u.channel == id)
                .map(|(s, u)| VoiceUserInfo {
                    id: format!("{}/{s}", conn.key),
                    name: u.name.clone(),
                    avatar: self.picture_of(u),
                    muted: u.mute || u.self_mute || u.suppress,
                    deafened: u.deaf || u.self_deaf,
                    live: false,
                    camera: false,
                    is_me: Some(*s) == self.me,
                })
                .collect();
            users.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
            let (unread, mentions) = self.unread.get(&id).copied().unwrap_or((false, 0));
            channels.push(ChannelInfo {
                id: format!("{}/{id}", conn.key),
                name: if id == 0 && c.name.is_empty() { "Root".into() } else { c.name.clone() },
                avatar: String::new(),
                kind: ChannelKind::Voice,
                topic: html_to_text(&c.description).lines().next().unwrap_or("").to_string(),
                unread: unread && !self.muted.contains(&id),
                count: 0,
                mentions,
                preview: String::new(),
                last_event: String::new(),
                ts_ms: self.history.get(&id).and_then(|h| h.last()).map(|m| m.ts_ms).unwrap_or(0),
                muted: self.muted.contains(&id),
                mentions_only: false,
                encrypted: false,
                depth,
                users,
            });
            if let Some(k) = kids.get(&Some(id)) {
                for &k in k.iter().rev() {
                    stack.push((k, depth + 1));
                }
            }
        }
        let online = self.users.len();
        let mine = format!("{}/{}", conn.key, self.my_channel());
        let default_channel = channels.iter().position(|ch| ch.id == mine).unwrap_or(0);
        ServerInfo {
            id: format!("mumble:{}:{}", conn.host, conn.port),
            avatar: String::new(),
            name: self.name().unwrap_or_else(|| conn.host.clone()),
            meta: format!("{} · {online} online", address(&conn.host, conn.port)),
            topic: html_to_text(&self.welcome).trim().to_string(),
            channels,
            default_channel,
            offline: String::new(),
            connecting: false,
            bridged: false,
            kept: self.log.is_some(),
            takes_rooms: false,
        }
    }

    /// The number of the private chat with `name`, there from now on.
    fn private(&mut self, name: &str) -> u32 {
        let id = private_id(name);
        self.people.entry(id).or_insert_with(|| name.to_string());
        id
    }

    /// The private chats with something in them, or open.
    fn dms(&self, key: u32) -> Vec<DmInfo> {
        self.people
            .iter()
            .filter_map(|(&id, name)| {
                let last = self.history.get(&id).and_then(|h| h.last());
                if last.is_none() && self.open != Some(id) {
                    return None;
                }
                let on = self.users.values().find(|u| u.name == *name);
                Some(DmInfo {
                    room: format!("{key}/{id}"),
                    name: name.clone(),
                    user: name.clone(),
                    avatar: on.map(|u| self.picture_of(u)).unwrap_or_default(),
                    preview: last.map(|m| if m.text.is_empty() { "Picture".into() } else { m.text.clone() }).unwrap_or_default(),
                    last_event: last.map(|m| m.id.clone()).unwrap_or_default(),
                    ts_ms: last.map(|m| m.ts_ms).unwrap_or(0),
                    unread: self.unread.get(&id).map(|u| u.1.max(1)).unwrap_or(0),
                    muted: self.muted.contains(&id),
                    presence: if on.is_some() { "online" } else { "offline" }.into(),
                    status: on.and_then(|u| self.channels.get(&u.channel)).map(|c| format!("in {}", c.name)).unwrap_or_default(),
                    ..Default::default()
                })
            })
            .collect()
    }

    /// A text for a channel or a private chat; None: whom it's for isn't on the server.
    fn address(&self, ch: u32, message: String) -> Option<proto::TextMessage> {
        let message = Some(message);
        match self.people.get(&ch) {
            None => Some(proto::TextMessage { channel_id: vec![ch], message, ..Default::default() }),
            Some(name) => {
                let (s, _) = self.users.iter().find(|(_, u)| u.name == *name)?;
                Some(proto::TextMessage { session: vec![*s], message, ..Default::default() })
            }
        }
    }

    /// Keeps the chat on this computer from now on, with what's here already, and brings back
    /// what was kept before.
    fn keep(&mut self, dir: &Path, key: u32) -> rusqlite::Result<()> {
        let log = chatlog::Log::open(dir, key)?;
        let before = log.load()?;
        self.people.extend(log.people()?);
        let now = std::mem::take(&mut self.history);
        for (ch, mut m, picture) in before {
            m.id = self.next_id();
            if let Some(p) = picture {
                self.attach(&mut m, p);
            }
            self.push(ch, m);
        }
        self.log = Some(log);
        for (ch, messages) in now {
            for m in messages {
                self.push(ch, m);
            }
        }
        Ok(())
    }

    /// A user's picture, once it's here.
    fn picture_of(&self, u: &User) -> String {
        if self.pictures.contains_key(&u.picture) { u.picture.clone() } else { String::new() }
    }

    fn members(&self, key: u32, ch: u32) -> Vec<MemberInfo> {
        // a private chat's: the two of you
        let with = self.people.get(&ch);
        let mut v: Vec<(&u32, &User)> = self.users.iter().filter(|(s, u)| with.is_none_or(|n| *n == u.name || Some(**s) == self.me)).collect();
        v.sort_by_key(|(s, u)| (u.channel != ch, u.name.to_lowercase(), **s));
        v.into_iter()
            .map(|(s, u)| MemberInfo {
                id: format!("{key}/{s}"),
                name: u.name.clone(),
                avatar: self.picture_of(u),
                presence: "online".into(),
                status: self.channels.get(&u.channel).map(|c| format!("in {}", c.name)).unwrap_or_default(),
                ..Default::default()
            })
            .collect()
    }

    /// The server said something of a user's picture: the picture, or only its hash. True when
    /// it has to be asked for.
    fn picture_in(&mut self, key: u32, session: u32, bytes: Option<Vec<u8>>, hash: Option<Vec<u8>>) -> bool {
        let bytes = bytes.filter(|b| !b.is_empty());
        let hash = hash.filter(|h| !h.is_empty()).map(|h| format!("{key}/{}", hex(&h)));
        let Some(u) = self.users.get_mut(&session) else { return false };
        u.picture = match (&bytes, hash) {
            (_, Some(h)) => h,
            // the one asked for comes without its hash
            (Some(_), None) if !u.picture.is_empty() && !self.pictures.contains_key(&u.picture) => std::mem::take(&mut u.picture),
            (Some(b), None) => format!("{key}/{}", &hex(&Sha256::digest(b))[..40]),
            (None, None) => String::new(),
        };
        let name = u.picture.clone();
        if let Some(b) = bytes.filter(|b| b.len() <= 4 << 20) {
            self.pictures.insert(name.clone(), Arc::new(b));
            if self.pictures.len() > 300 {
                let used: HashSet<&String> = self.users.values().map(|u| &u.picture).collect();
                self.pictures.retain(|n, _| used.contains(n));
            }
        }
        !name.is_empty() && !self.pictures.contains_key(&name)
    }

    /// The server's own name: its root channel's, unless that is just "Root".
    fn name(&self) -> Option<String> {
        self.channels.get(&0).map(|c| c.name.clone()).filter(|n| !n.is_empty() && n != "Root")
    }

    fn push(&mut self, channel: u32, m: MessageInfo) {
        // (not the server's welcome: it says it again at every start)
        if let Some(log) = self.log.as_ref().filter(|_| m.kind != MsgKind::Notice && !m.failed) {
            if let Some(name) = self.people.get(&channel) {
                let _ = log.person(channel, name);
            }
            if let Err(e) = log.add(channel, &m, self.images.get(&m.id).map(|p| p.as_slice()), HISTORY) {
                eprintln!("zeux: can't keep a Mumble message: {e}");
            }
        }
        let h = self.history.entry(channel).or_default();
        h.push(m);
        if h.len() > HISTORY {
            let n = h.len() - HISTORY;
            for old in h.drain(..n) {
                self.images.remove(&old.id);
            }
        }
    }

    /// The server refused a text of yours (in `channel`, when it says so): the latest one of
    /// the last seconds not marked yet. The channel it's in.
    fn refused(&mut self, channel: Option<u32>, why: &str) -> Option<u32> {
        let recent = time::now_ms().saturating_sub(15_000);
        let (ch, i) = self
            .history
            .iter()
            // (a private text is refused by the channel its reader is in)
            .filter(|(c, _)| channel.is_none_or(|x| x == **c || self.people.get(c).is_some_and(|n| self.users.values().any(|u| u.name == *n && u.channel == x))))
            .filter_map(|(c, h)| h.iter().rposition(|m| m.own && !m.failed && m.ts_ms >= recent).map(|i| (*c, i)))
            .max_by_key(|(c, i)| self.history[c][*i].ts_ms)?;
        let m = &mut self.history.get_mut(&ch)?[i];
        m.failed = true;
        m.send_error = why.to_string();
        if let Some(log) = &self.log {
            let _ = log.refused(ch, &m.text);
        }
        Some(ch)
    }

    fn next_id(&mut self) -> String {
        self.seq += 1;
        format!("{}{}", self.prefix, self.seq)
    }

    /// `m` shows this picture.
    fn attach(&mut self, m: &mut MessageInfo, bytes: Vec<u8>) {
        let mime = media::sniff(&bytes).unwrap_or("image/jpeg");
        let (width, height) = media::dimensions(&bytes).unwrap_or((0, 0));
        m.file_name = format!("image.{}", if mime == "image/jpeg" { "jpg" } else { mime.trim_start_matches("image/") });
        m.file_size = media::size_text(bytes.len() as u64);
        m.media = Some(MediaInfo { kind: MediaKind::Image, mime: mime.into(), width, height, has_picture: true, ..Default::default() });
        self.images.insert(m.id.clone(), Arc::new(bytes));
    }
}

// ------------------------------------------------------------------ voice

/// What the user wants of voice; kept across reconnects.
#[derive(Default, Clone)]
struct Want {
    on: bool,
    mute: bool,
    deaf: bool,
    /// The connection dropped with voice on: the channel to go back to, and since when.
    back: Option<(u32, Instant)>,
}

/// How long a dropped connection's voice waits for it: after that you've left, and the others
/// don't hear you out of nowhere.
const VOICE_WAITS: Duration = Duration::from_secs(180);

/// One connection's voice side.
struct Rt {
    format: voice::Format,
    crypt: Option<crypt::CryptState>,
    udp: Option<Arc<tokio::net::UdpSocket>>,
    /// The server answered a UDP ping: voice can go over UDP.
    last_udp: Option<Instant>,
    call: Option<zeux_core::voice::Call>,
    /// Our frame counter (10 ms frames).
    seq: u64,
    ping_ms: u32,
    max_bandwidth: Option<u32>,
    /// The longest message with a picture the server takes (0: no limit).
    image_limit: u32,
    /// The longest text message, as HTML (0: no limit).
    text_limit: u32,
    sent: VoiceStatus,
}

impl Rt {
    fn new() -> Rt {
        Rt { format: voice::Format::Legacy, crypt: None, udp: None, last_udp: None, call: None, seq: 0, ping_ms: 0, max_bandwidth: None, image_limit: 131_072, text_limit: 5000, sent: VoiceStatus::default() }
    }

    fn udp_good(&self) -> bool {
        self.udp.is_some() && self.crypt.is_some() && self.last_udp.is_some_and(|t| t.elapsed() < Duration::from_secs(12))
    }

    /// Opus bitrate within the server's limit (which counts the packets' overhead too).
    fn bitrate(&self) -> i32 {
        let cap = self.max_bandwidth.map(|b| b as i32 - 18_000).unwrap_or(i32::MAX);
        48_000.min(cap).max(8_000)
    }

    /// The next packet of ours to send (never, without a call); None: the call is over.
    async fn mic(&mut self) -> Option<(Vec<u8>, bool)> {
        match &mut self.call {
            Some(c) => c.next().await,
            None => std::future::pending().await,
        }
    }

    /// The names of those on the server: what their volume for you is kept by.
    fn people(&mut self, key: u32, w: &World) {
        if let Some(c) = &mut self.call {
            for (session, u) in &w.users {
                c.person(&format!("{key}/{session}"), &u.name);
            }
        }
    }

    /// A decrypted (or tunnelled) packet from the server; the ping's timestamp if it was one.
    fn incoming(&mut self, key: u32, plain: &[u8]) -> Option<u64> {
        match voice::parse(self.format, plain)? {
            voice::Packet::Audio(a) => {
                if let Some(c) = &self.call {
                    c.hear(&format!("{key}/{}", a.session), a.seq, &a.opus, a.last);
                }
                None
            }
            voice::Packet::Ping(ts) => Some(ts),
        }
    }

    /// Tells the UI when something it shows changed.
    fn report(&mut self, ctx: &Ctx, error: String) {
        let s = VoiceStatus { on: self.call.is_some(), udp: self.udp_good(), ping_ms: self.ping_ms, error, ..Default::default() };
        if s != self.sent || !s.error.is_empty() {
            ctx.send(Event::Voice { account: ctx.id.clone(), status: s.clone() });
            self.sent = VoiceStatus { error: String::new(), ..s };
        }
    }
}

/// Our own mute / deafen as the server shows them; text only is both.
fn self_state(me: Option<u32>, want: &Want, live: bool) -> Vec<u8> {
    // the server mutes whoever deafens: a deafen that keeps the mic open stays ours alone
    let (mute, deaf) = if !live { (true, true) } else if want.deaf && !want.mute { (false, false) } else { (want.mute || want.deaf, want.deaf) };
    proto::frame(kind::USER_STATE, &proto::UserState { session: me, self_mute: Some(mute), self_deaf: Some(deaf), ..Default::default() })
}

// ------------------------------------------------------------------ connection

enum End {
    /// Stop for good (logout, or a login that failed).
    Stop,
    /// Try again later; the text says why.
    Retry(String),
    /// Someone removed you, or the server wants something else first: it stays off until you
    /// connect again.
    Out(String),
    /// The server showed another certificate than the one kept, this one: only the user can
    /// say whether to trust it.
    Cert(String),
}

async fn run(ctx: Ctx, start: Start, mut rx: mpsc::UnboundedReceiver<AccountCommand>) {
    let saved = match start {
        Start::Login(LoginRequest::Mumble { host, port, user, password, cert, cert_password }) => {
            let fail = |e: String| {
                ctx.send(Event::LoginFailed { protocol: "mumble", error: e });
                ctx.forget();
            };
            let user = user.trim().to_string();
            if user.is_empty() {
                return fail("enter a user name".into());
            }
            if !cert.trim().is_empty() {
                if let Err(e) = import_identity(&ctx.dir, Path::new(cert.trim()), &cert_password) {
                    return fail(e);
                }
            }
            if let Err(e) = identity(&ctx.dir, &user) {
                return fail(e);
            }
            let mut s = Saved { user, ..Default::default() };
            if !host.trim().is_empty() {
                let port = if port == 0 { DEFAULT_PORT } else { port };
                s.servers.push(SavedServer { key: 0, host: host.trim().to_string(), port, password, auto: true, ..Default::default() });
            }
            store(&ctx.dir, &s);
            // the account first: the dialog goes on to adding a server to it
            ctx.send(Event::Account(account_info(&ctx, &s)));
            ctx.send(Event::LoggedIn { account: ctx.id.clone() });
            s
        }
        Start::Login(_) => return,
        Start::Restore => match load(&ctx.dir) {
            Ok(s) => s,
            Err(e) => {
                let mut info = account_info(&ctx, &Saved::default());
                info.status = Status::Offline(e);
                ctx.send(Event::Account(info));
                while let Some(cmd) = rx.recv().await {
                    if let AccountCommand::Logout = cmd {
                        ctx.forget();
                        return;
                    }
                }
                return;
            }
        },
    };
    let acc: AccRef = Arc::new(Mutex::new(Acc { saved, dms: HashMap::new(), infos: HashMap::new() }));
    {
        let a = acc.lock().unwrap();
        ctx.send(Event::Account(account_info(&ctx, &a.saved)));
        publish_all(&ctx, &a);
    }
    // each connected server's commands
    let mut sessions: HashMap<u32, mpsc::UnboundedSender<AccountCommand>> = HashMap::new();
    // mute, deafen and the voice settings, for servers connected later
    let mut want = Want::default();
    // the server whose channel was joined last: voice goes there
    let mut voice: Option<u32> = None;
    let kept: Vec<u32> = acc.lock().unwrap().saved.servers.iter().filter(|s| s.keep).map(|s| s.key).collect();
    chatlog::sweep(&ctx.dir, &kept);
    let autos: Vec<u32> = acc.lock().unwrap().saved.servers.iter().filter(|s| s.auto).map(|s| s.key).collect();
    for k in autos {
        start_server(&ctx, &acc, &mut sessions, k, &want);
    }
    let forward = |sessions: &HashMap<u32, mpsc::UnboundedSender<AccountCommand>>, k: u32, cmd: AccountCommand| {
        if let Some(t) = sessions.get(&k) {
            let _ = t.send(cmd);
        }
    };
    while let Some(cmd) = rx.recv().await {
        match cmd {
            AccountCommand::Logout => {
                // dropping a session's sender ends it
                sessions.clear();
                ctx.forget();
                return;
            }
            AccountCommand::AddServer { host, port, password } => {
                let (host, port) = (host.trim().to_string(), if port == 0 { DEFAULT_PORT } else { port });
                let key = {
                    let mut a = acc.lock().unwrap();
                    if host.is_empty() {
                        None
                    } else if let Some(s) = a.saved.servers.iter_mut().find(|s| s.host.eq_ignore_ascii_case(&host) && s.port == port) {
                        // already saved: connect to it (with the new password, if one was given)
                        if !password.is_empty() {
                            s.password = password;
                        }
                        Some(s.key)
                    } else {
                        let key = a.saved.servers.iter().map(|s| s.key + 1).max().unwrap_or(0);
                        a.saved.servers.push(SavedServer { key, host, port, password, ..Default::default() });
                        Some(key)
                    }
                };
                if let Some(k) = key {
                    set_auto(&ctx, &acc, k, true);
                    sessions.remove(&k);
                    start_server(&ctx, &acc, &mut sessions, k, &want);
                }
            }
            AccountCommand::Connect { server, on } if server == "*" => {
                // the whole account: every server
                let keys: Vec<u32> = acc.lock().unwrap().saved.servers.iter().map(|s| s.key).collect();
                if keys.is_empty() {
                    // nothing to turn off: say so, or the switch would stay where it was put
                    ctx.send(Event::Account(account_info(&ctx, &acc.lock().unwrap().saved)));
                }
                for k in keys {
                    set_auto(&ctx, &acc, k, on);
                    if on {
                        if !sessions.get(&k).is_some_and(|t| !t.is_closed()) {
                            start_server(&ctx, &acc, &mut sessions, k, &want);
                        }
                    } else {
                        sessions.remove(&k);
                    }
                }
                if !on {
                    voice = None;
                }
            }
            AccountCommand::Connect { server, on } => {
                let Some(k) = key_of(&acc, &server) else { continue };
                set_auto(&ctx, &acc, k, on);
                if on {
                    if !sessions.get(&k).is_some_and(|t| !t.is_closed()) {
                        start_server(&ctx, &acc, &mut sessions, k, &want);
                    }
                } else {
                    sessions.remove(&k);
                    if voice == Some(k) {
                        voice = None;
                    }
                }
            }
            AccountCommand::TrustCert { server, fingerprint } => {
                let Some(k) = key_of(&acc, &server) else { continue };
                // exactly this one: another in its place is refused again
                if let Some(s) = acc.lock().unwrap().saved.servers.iter_mut().find(|s| s.key == k) {
                    s.fingerprint = fingerprint;
                }
                set_auto(&ctx, &acc, k, true);
                sessions.remove(&k);
                start_server(&ctx, &acc, &mut sessions, k, &want);
            }
            AccountCommand::RemoveServer { server } => {
                let Some(k) = key_of(&acc, &server) else { continue };
                // (its connection lets go of the kept chat and deletes it; without one, here)
                forward(&sessions, k, AccountCommand::KeepChat { server: String::new(), on: false });
                chatlog::delete(&ctx.dir, k);
                sessions.remove(&k);
                if voice == Some(k) {
                    voice = None;
                }
                let _ = std::fs::remove_file(ctx.dir.join(format!("muted-{k}.txt")));
                let mut a = acc.lock().unwrap();
                a.saved.servers.retain(|s| s.key != k);
                a.infos.remove(&k);
                a.dms.remove(&k);
                store(&ctx.dir, &a.saved);
                ctx.send(Event::Account(account_info(&ctx, &a.saved)));
                publish_all(&ctx, &a);
            }
            AccountCommand::KeepChat { server, on } => {
                let Some(k) = key_of(&acc, &server) else { continue };
                {
                    let mut a = acc.lock().unwrap();
                    if let Some(s) = a.saved.servers.iter_mut().find(|s| s.key == k) {
                        s.keep = on;
                    }
                    store(&ctx.dir, &a.saved);
                }
                if sessions.get(&k).is_some_and(|t| !t.is_closed()) {
                    forward(&sessions, k, AccountCommand::KeepChat { server, on });
                } else if !on {
                    chatlog::delete(&ctx.dir, k);
                }
                publish_all(&ctx, &acc.lock().unwrap());
            }
            AccountCommand::Profile(ProfileChange::Name(_)) => {}
            AccountCommand::Profile(ProfileChange::Picture(path)) => {
                let made = match path {
                    None => Ok(None),
                    Some(p) => tokio::task::spawn_blocking(move || own_picture(&p)).await.map_err(|e| e.to_string()).and_then(|r| r).map(Some),
                };
                let file = picture_path(&ctx.dir);
                let done = made.and_then(|m| match m {
                    Some(b) => std::fs::write(&file, &b).map(|()| hex(&Sha256::digest(&b))[..40].to_string()).map_err(|e| e.to_string()),
                    None => {
                        let _ = std::fs::remove_file(&file);
                        Ok(String::new())
                    }
                });
                match done {
                    Ok(name) => {
                        let mut a = acc.lock().unwrap();
                        a.saved.picture = name;
                        store(&ctx.dir, &a.saved);
                        ctx.send(Event::Account(account_info(&ctx, &a.saved)));
                        // the servers you're on get it now, the others when they're connected
                        for tx in sessions.values() {
                            let _ = tx.send(AccountCommand::Profile(ProfileChange::Picture(None)));
                        }
                    }
                    Err(e) => ctx.notice(format!("Mumble: couldn't change your picture: {e}")),
                }
            }
            AccountCommand::Avatar { url } => match picture_owner(&url) {
                None => send_picture(&ctx, url, std::fs::read(picture_path(&ctx.dir)).ok().map(Arc::new)),
                Some(k) => forward(&sessions, k, AccountCommand::Avatar { url }),
            },
            AccountCommand::SaveAvatar { url, path, then } => match picture_owner(&url) {
                None => save_picture(&ctx, std::fs::read(picture_path(&ctx.dir)).ok().map(Arc::new), path, then),
                Some(k) => forward(&sessions, k, AccountCommand::SaveAvatar { url, path, then }),
            },
            AccountCommand::ExportIdentity { path } => match export_identity(&ctx.dir, Path::new(&path), "") {
                Ok(()) => ctx.notice(format!("Certificate saved to {path}")),
                Err(e) => ctx.notice(format!("Export failed: {e}")),
            },
            AccountCommand::ImportIdentity { path, password } => match import_identity(&ctx.dir, Path::new(&path), &password) {
                Ok(()) => {
                    ctx.notice("Certificate imported: reconnecting with it");
                    let keys: Vec<u32> = sessions.keys().copied().collect();
                    sessions.clear();
                    for k in keys {
                        start_server(&ctx, &acc, &mut sessions, k, &want);
                    }
                }
                Err(e) => ctx.notice(format!("Import failed: {e}")),
            },
            AccountCommand::Open { room, read } => {
                if let Some((k, ch)) = split_id(&room) {
                    forward(&sessions, k, AccountCommand::Open { room: ch, read });
                }
            }
            AccountCommand::News { room, most } => {
                if let Some((k, ch)) = split_id(&room) {
                    forward(&sessions, k, AccountCommand::News { room: ch, most });
                }
            }
            // a private chat with someone on a server: "<server>\u{1f}<name>"
            AccountCommand::StartChat { target } => {
                let to = target.split_once('\u{1f}').and_then(|(s, name)| Some((key_of(&acc, s)?, name.to_string())));
                if let Some((k, name)) = to {
                    forward(&sessions, k, AccountCommand::StartChat { target: name });
                }
            }
            AccountCommand::Close => {
                for tx in sessions.values() {
                    let _ = tx.send(AccountCommand::Close);
                }
            }
            AccountCommand::Send { room, text, reply_to } => {
                if let Some((k, ch)) = split_id(&room) {
                    forward(&sessions, k, AccountCommand::Send { room: ch, text, reply_to });
                }
            }
            AccountCommand::SendFile { room, path, reply_to } => {
                if let Some((k, ch)) = split_id(&room) {
                    forward(&sessions, k, AccountCommand::SendFile { room: ch, path, reply_to });
                }
            }
            AccountCommand::Media { room, event, full, max_side } => match split_id(&room) {
                Some((k, ch)) if sessions.contains_key(&k) => forward(&sessions, k, AccountCommand::Media { room: ch, event, full, max_side }),
                _ => ctx.send(Event::Media { account: ctx.id.clone(), event, full, picture: None, animation: None, more: false, error: "not connected".into() }),
            },
            AccountCommand::SaveMedia { room, event, path, then } => {
                if let Some((k, ch)) = split_id(&room) {
                    forward(&sessions, k, AccountCommand::SaveMedia { room: ch, event, path, then });
                }
            }
            AccountCommand::Join { channel } => {
                let Some((k, ch)) = split_id(&channel) else { continue };
                if let Some(v) = voice.filter(|v| *v != k) {
                    forward(&sessions, v, AccountCommand::Voice { on: false });
                }
                voice = Some(k);
                forward(&sessions, k, AccountCommand::Join { channel: ch });
            }
            AccountCommand::Voice { on } => {
                if let Some(v) = voice {
                    forward(&sessions, v, AccountCommand::Voice { on });
                }
            }
            AccountCommand::SelfState { mute, deaf } => {
                want.mute = mute;
                want.deaf = deaf;
                for t in sessions.values() {
                    let _ = t.send(AccountCommand::SelfState { mute, deaf });
                }
            }
            AccountCommand::MarkRead { rooms } => {
                for (k, rooms) in by_server(&rooms) {
                    forward(&sessions, k, AccountCommand::MarkRead { rooms });
                }
            }
            AccountCommand::Mute { rooms, muted } => {
                for (k, rooms) in by_server(&rooms) {
                    forward(&sessions, k, AccountCommand::Mute { rooms, muted });
                }
            }
            _ => {}
        }
    }
}

/// "3/17" → (3, "17").
fn split_id(id: &str) -> Option<(u32, String)> {
    let (k, rest) = id.split_once('/')?;
    Some((k.parse().ok()?, rest.to_string()))
}

fn by_server(rooms: &[String]) -> BTreeMap<u32, Vec<String>> {
    let mut out: BTreeMap<u32, Vec<String>> = BTreeMap::new();
    for (k, ch) in rooms.iter().filter_map(|r| split_id(r)) {
        out.entry(k).or_default().push(ch);
    }
    out
}

/// A private chat's number, where a channel's goes: above the channels' own (31 bits), and the
/// same every time for the same name, as drafts and mutes are kept by it.
fn private_id(name: &str) -> u32 {
    let h = Sha256::digest(name);
    PRIVATE | u32::from_be_bytes([h[0], h[1], h[2], h[3]])
}
const PRIVATE: u32 = 0x8000_0000;

/// The account's saved servers and what each shows now.
struct Acc {
    saved: Saved,
    /// The private chats on each server.
    dms: HashMap<u32, Vec<DmInfo>>,
    /// A connected server's channels, or what stands in for them.
    infos: HashMap<u32, ServerInfo>,
}

type AccRef = Arc<Mutex<Acc>>;

fn key_of(acc: &AccRef, server: &str) -> Option<u32> {
    acc.lock().unwrap().saved.servers.iter().find(|s| s.id() == server).map(|s| s.key)
}

fn set_auto(ctx: &Ctx, acc: &AccRef, key: u32, on: bool) {
    let mut a = acc.lock().unwrap();
    if let Some(s) = a.saved.servers.iter_mut().find(|s| s.key == key) {
        s.auto = on;
    }
    store(&ctx.dir, &a.saved);
    ctx.send(Event::Account(account_info(ctx, &a.saved)));
    publish_all(ctx, &a);
}

/// A server that isn't connected: its name, and `offline` in place of its channels.
fn placeholder(s: &SavedServer, offline: &str, connecting: bool) -> ServerInfo {
    ServerInfo {
        id: s.id(),
        name: if s.name.is_empty() { s.host.clone() } else { s.name.clone() },
        avatar: String::new(),
        meta: format!("{} · {}", s.address(), offline.to_lowercase()),
        topic: String::new(),
        channels: Vec::new(),
        default_channel: 0,
        offline: offline.to_string(),
        connecting,
        bridged: false,
        kept: s.keep,
        takes_rooms: false,
    }
}

fn publish_all(ctx: &Ctx, a: &Acc) {
    let servers = a.saved.servers.iter().map(|s| a.infos.get(&s.key).cloned().unwrap_or_else(|| placeholder(s, "Not connected", false))).collect();
    let dms = a.saved.servers.iter().filter_map(|s| a.dms.get(&s.key)).flatten().cloned().collect();
    ctx.send(Event::Servers { account: ctx.id.clone(), servers, dms });
}

/// Server `key` shows `info` now (None: "Not connected").
fn set_info(ctx: &Ctx, acc: &AccRef, key: u32, info: Option<ServerInfo>) {
    let mut a = acc.lock().unwrap();
    match info {
        Some(i) => a.infos.insert(key, i),
        None => a.infos.remove(&key),
    };
    publish_all(ctx, &a);
}

/// The same server in placeholder form: `offline`, or "Not connected" when it's None.
fn show_offline(ctx: &Ctx, acc: &AccRef, key: u32, offline: Option<(&str, bool)>) {
    let s = {
        let mut a = acc.lock().unwrap();
        for d in a.dms.get_mut(&key).into_iter().flatten() {
            d.presence = "offline".into();
            d.status.clear();
        }
        a.saved.servers.iter().find(|s| s.key == key).cloned()
    };
    if let Some(s) = s {
        set_info(ctx, acc, key, offline.map(|(t, c)| placeholder(&s, t, c)));
    }
}

fn start_server(ctx: &Ctx, acc: &AccRef, sessions: &mut HashMap<u32, mpsc::UnboundedSender<AccountCommand>>, key: u32, want: &Want) {
    let (tx, rx) = mpsc::unbounded_channel();
    sessions.insert(key, tx);
    let want = Want { on: false, back: None, ..want.clone() };
    tokio::spawn(server_loop(ctx.clone(), acc.clone(), key, rx, want));
}

/// One server: connects, and again after a drop, until its sender is dropped.
async fn server_loop(ctx: Ctx, acc: AccRef, key: u32, mut rx: mpsc::UnboundedReceiver<AccountCommand>, mut want: Want) {
    let mut failures = 0u32;
    let mut ever_connected = false;
    let prefix = format!("mb-{}-{key}-", ctx.id);
    let mut world = World { muted: load_muted(&ctx.dir, key), prefix, ..Default::default() };
    if acc.lock().unwrap().saved.servers.iter().any(|s| s.key == key && s.keep) {
        if let Err(e) = world.keep(&ctx.dir, key) {
            ctx.notice(format!("Mumble: the kept chat can't be opened: {e}"));
        }
    }
    let world = Arc::new(Mutex::new(world));
    loop {
        let conn = {
            let a = acc.lock().unwrap();
            a.saved.servers.iter().find(|s| s.key == key).map(|s| Conn {
                key,
                user: a.saved.user.clone(),
                host: s.host.clone(),
                port: s.port,
                password: s.password.clone(),
                fingerprint: s.fingerprint.clone(),
            })
        };
        let Some(mut conn) = conn else { return };
        show_offline(&ctx, &acc, key, Some(("Connecting…", true)));
        let end = session(&ctx, &acc, &mut conn, &world, &mut rx, &mut ever_connected, &mut want).await;
        if want.on {
            let (ch, since) = want.back.unwrap_or_else(|| (world.lock().unwrap().my_channel(), Instant::now()));
            if matches!(end, End::Retry(_)) && ever_connected && since.elapsed() < VOICE_WAITS {
                // it dropped: voice comes back with it
                want.back = Some((ch, since));
                ctx.send(Event::Voice { account: ctx.id.clone(), status: VoiceStatus { waiting: true, ..Default::default() } });
            } else {
                // voice ended with the connection: the UI leaves it
                ctx.send(Event::Voice { account: ctx.id.clone(), status: VoiceStatus { error: "left the server".into(), ..Default::default() } });
                want.on = false;
                want.back = None;
            }
        }
        match end {
            End::Stop => {
                show_offline(&ctx, &acc, key, None);
                return;
            }
            End::Cert(new) => {
                // no use trying again: it waits for `AccountCommand::TrustCert`, or to be opened
                // again (which asks again)
                show_offline(&ctx, &acc, key, Some(("Its certificate changed", false)));
                let s = acc.lock().unwrap().saved.servers.iter().find(|s| s.key == key).cloned();
                if let Some(s) = s {
                    ctx.send(Event::CertChanged { account: ctx.id.clone(), server: s.id(), old: s.fingerprint, new });
                }
                return;
            }
            End::Out(why) => {
                show_offline(&ctx, &acc, key, Some((&why, false)));
                let name = acc.lock().unwrap().saved.servers.iter().find(|s| s.key == key).map(|s| if s.name.is_empty() { s.host.clone() } else { s.name.clone() });
                ctx.notice(format!("{}: {why}", name.unwrap_or_default()));
                return;
            }
            End::Retry(why) => {
                // never got in: say why and stop (opening it again tries again)
                if !ever_connected {
                    show_offline(&ctx, &acc, key, Some((&format!("Can't connect: {why}"), false)));
                    return;
                }
                failures += 1;
                show_offline(&ctx, &acc, key, Some((&format!("Reconnecting ({why})"), true)));
                let wait = Duration::from_secs((2u64 << failures.min(5)).min(60));
                let deadline = tokio::time::sleep(wait);
                tokio::pin!(deadline);
                loop {
                    tokio::select! {
                        _ = &mut deadline => break,
                        cmd = rx.recv() => match cmd {
                            None => {
                                show_offline(&ctx, &acc, key, None);
                                return;
                            }
                            Some(AccountCommand::SelfState { mute, deaf }) => { want.mute = mute; want.deaf = deaf; }
                            // left while it was away
                            Some(AccountCommand::Voice { on: false }) => { want.on = false; want.back = None; }
                            Some(AccountCommand::KeepChat { on, .. }) => keep_chat(&ctx, &world, key, on),
                            Some(AccountCommand::Send { .. } | AccountCommand::SendFile { .. }) => ctx.notice("Not sent: the server isn't connected"),
                            Some(_) => {}
                        }
                    }
                }
            }
        }
        failures = failures.min(1);
    }
}

/// A connected server's chat is kept from now on, or what was kept goes.
fn keep_chat(ctx: &Ctx, world: &Mutex<World>, key: u32, on: bool) {
    let mut w = world.lock().unwrap();
    if !on {
        w.log = None;
        if !chatlog::delete(&ctx.dir, key) {
            ctx.notice("Mumble: the kept chat couldn't be deleted now; it goes at the next start");
        }
    } else if w.log.is_none() {
        if let Err(e) = w.keep(&ctx.dir, key) {
            ctx.notice(format!("Mumble: the chat can't be kept: {e}"));
        }
    }
}

fn picture_path(dir: &Path) -> PathBuf {
    dir.join("picture.img")
}

/// The server whose user's picture this is ("{key}/{hash}"); None: your own ("me/{hash}").
fn picture_owner(url: &str) -> Option<u32> {
    url.split_once('/').and_then(|(k, _)| k.parse().ok())
}

/// A file made ready to be your picture: upright, at most 600 px (as Mumble's own client makes
/// them), and small enough for a server's usual limit.
fn own_picture(path: &str) -> Result<Vec<u8>, String> {
    let file = std::fs::read(path).map_err(|e| e.to_string())?;
    let (b, _) = media::profile_picture(&file, 600)?;
    Ok(media::shrink_to(&b, 96_000)?.0)
}

/// Tells the server your picture, when it doesn't have it: it keeps a registered user's, and
/// forgets anyone else's once they leave.
fn tell_picture(ctx: &Ctx, acc: &AccRef, key: u32, w: &World, limit: u32) -> Option<Vec<u8>> {
    let me = w.me.and_then(|m| w.users.get(&m))?;
    let mut a = acc.lock().unwrap();
    let now = a.saved.picture.clone();
    let s = a.saved.servers.iter_mut().find(|s| s.key == key)?;
    if s.picture == now && (me.registered || now.is_empty()) {
        return None;
    }
    let texture = if now.is_empty() { Vec::new() } else { std::fs::read(picture_path(&ctx.dir)).ok()? };
    let texture = match limit as usize {
        l if l == 0 || texture.len() <= l => texture,
        l => media::shrink_to(&texture, l).ok()?.0,
    };
    s.picture = now;
    store(&ctx.dir, &a.saved);
    Some(proto::frame(kind::USER_STATE, &proto::UserState { session: w.me, texture: Some(texture), ..Default::default() }))
}

/// Answers `AccountCommand::Avatar`.
fn send_picture(ctx: &Ctx, url: String, bytes: Option<Arc<Vec<u8>>>) {
    let (ev, account) = (ctx.events.clone(), ctx.id.clone());
    tokio::task::spawn_blocking(move || {
        let picture = bytes.as_ref().and_then(|b| media::decode(b, 128).ok());
        let animation = bytes.as_ref().and_then(|b| media::decode_animation(b, 128));
        ev.send(Event::Avatar { account, url, picture, animation });
    });
}

/// Saves a picture to a file, and says so.
fn save_picture(ctx: &Ctx, bytes: Option<Arc<Vec<u8>>>, path: String, then: AfterSave) {
    let (text, then) = match bytes.map(|b| std::fs::write(&path, b.as_slice())) {
        Some(Ok(())) => match then {
            AfterSave::Open => match open_file(&path) {
                Ok(()) => (String::new(), then),
                Err(e) => (format!("Saved to {path}, but couldn't open it: {e}"), AfterSave::Toast),
            },
            AfterSave::Toast => (format!("Saved to {path}"), then),
            _ => (String::new(), then),
        },
        Some(Err(e)) => (format!("Couldn't save it: {e}"), AfterSave::Toast),
        None => ("That picture is gone".into(), AfterSave::Toast),
    };
    ctx.send(Event::Saved { account: ctx.id.clone(), text, path, then });
}

fn account_info(ctx: &Ctx, s: &Saved) -> AccountInfo {
    let n = s.servers.len();
    AccountInfo {
        id: ctx.id.clone(),
        protocol: "mumble",
        handle: s.user.clone(),
        display_name: s.user.clone(),
        avatar: if s.picture.is_empty() { String::new() } else { format!("me/{}", s.picture) },
        server: match n {
            0 => "no servers yet".into(),
            1 => s.servers[0].address().trim_start_matches("mumble://").to_string(),
            _ => format!("{n} servers"),
        },
        // the identity itself is always there; each server says how it's doing
        status: Status::Connected,
        note: "certificate".into(),
        off: n > 0 && s.servers.iter().all(|x| !x.auto),
    }
}

/// One server's connection details.
#[derive(Default)]
struct Conn {
    key: u32,
    user: String,
    host: String,
    port: u16,
    password: String,
    fingerprint: String,
}

async fn session(
    ctx: &Ctx,
    acc: &AccRef,
    conn: &mut Conn,
    world: &Arc<Mutex<World>>,
    rx: &mut mpsc::UnboundedReceiver<AccountCommand>,
    ever_connected: &mut bool,
    want: &mut Want,
) -> End {
    let (certs, key) = match identity(&ctx.dir, &conn.user) {
        Ok(x) => x,
        Err(e) => return End::Retry(e),
    };
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let pin = Arc::new(Pin { expected: conn.fingerprint.clone(), seen: Mutex::new(String::new()), refused: AtomicBool::new(false), provider: provider.clone() });
    let config = match rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map(|b| b.dangerous().with_custom_certificate_verifier(pin.clone()).with_client_auth_cert(certs, key))
    {
        Ok(Ok(c)) => c,
        Ok(Err(e)) | Err(e) => return End::Retry(format!("TLS setup: {e}")),
    };
    let addr = format!("{}:{}", conn.host, conn.port);
    let tcp = match tokio::time::timeout(Duration::from_secs(15), TcpStream::connect(&addr)).await {
        Ok(Ok(t)) => t,
        Ok(Err(e)) => return End::Retry(format!("{addr}: {e}")),
        Err(_) => return End::Retry(format!("{addr}: no answer")),
    };
    let _ = tcp.set_nodelay(true);
    let peer = tcp.peer_addr().ok();
    let name = rustls_pki_types::ServerName::try_from(conn.host.clone()).unwrap_or_else(|_| rustls_pki_types::ServerName::try_from("mumble.invalid").expect("valid name"));
    let tls = match tokio::time::timeout(Duration::from_secs(15), tokio_rustls::TlsConnector::from(Arc::new(config)).connect(name, tcp)).await {
        Ok(Ok(t)) => t,
        Ok(Err(_)) if pin.refused.load(Ordering::Relaxed) => return End::Cert(pin.seen.lock().unwrap().clone()),
        Ok(Err(e)) => return End::Retry(format!("TLS: {e}")),
        Err(_) => return End::Retry("TLS: no answer".into()),
    };
    let fp = pin.seen.lock().unwrap().clone();
    // the first connection, or a renewed certificate that passed: remember this one
    if conn.fingerprint != fp && !fp.is_empty() {
        conn.fingerprint = fp.clone();
        let mut a = acc.lock().unwrap();
        if let Some(s) = a.saved.servers.iter_mut().find(|s| s.key == conn.key) {
            s.fingerprint = fp;
        }
        store(&ctx.dir, &a.saved);
    }
    let (mut rd, mut wr) = tokio::io::split(tls);

    let os = if cfg!(windows) { "Windows" } else { "Linux" };
    let mut hello = proto::frame(
        kind::VERSION,
        &proto::Version {
            version_v1: Some((1 << 16) | (5 << 8)),
            version_v2: Some((1u64 << 48) | (5u64 << 32)),
            release: Some(format!("Zeux {}", env!("CARGO_PKG_VERSION"))),
            os: Some(os.into()),
            os_version: Some(String::new()),
        },
    );
    hello.extend(proto::frame(
        kind::AUTHENTICATE,
        &proto::Authenticate {
            username: Some(conn.user.clone()),
            password: (!conn.password.is_empty()).then(|| conn.password.clone()),
            opus: Some(true),
            client_type: Some(0),
            ..Default::default()
        },
    ));
    if let Err(e) = wr.write_all(&hello).await {
        return End::Retry(format!("send: {e}"));
    }

    // frames from the reader task
    let (ftx, mut frx) = mpsc::unbounded_channel::<Result<(u16, Vec<u8>), String>>();
    let reader = tokio::spawn(async move {
        loop {
            let mut head = [0u8; 6];
            if let Err(e) = rd.read_exact(&mut head).await {
                let _ = ftx.send(Err(format!("connection closed: {e}")));
                return;
            }
            let k = u16::from_be_bytes([head[0], head[1]]);
            let len = u32::from_be_bytes([head[2], head[3], head[4], head[5]]) as usize;
            if len > 8 << 20 {
                let _ = ftx.send(Err("bad frame from the server".into()));
                return;
            }
            let mut body = vec![0u8; len];
            if let Err(e) = rd.read_exact(&mut body).await {
                let _ = ftx.send(Err(format!("connection closed: {e}")));
                return;
            }
            if ftx.send(Ok((k, body))).is_err() {
                return;
            }
        }
    });
    struct AbortOnDrop(tokio::task::JoinHandle<()>);
    impl Drop for AbortOnDrop {
        fn drop(&mut self) {
            self.0.abort();
        }
    }
    let _reader = AbortOnDrop(reader);

    {
        let mut w = world.lock().unwrap();
        let (history, open, seq, muted) = (std::mem::take(&mut w.history), w.open, w.seq, std::mem::take(&mut w.muted));
        let (prefix, images, log) = (std::mem::take(&mut w.prefix), std::mem::take(&mut w.images), w.log.take());
        let (unread, fresh, people) = (std::mem::take(&mut w.unread), std::mem::take(&mut w.fresh), std::mem::take(&mut w.people));
        *w = World { history, open, seq, muted, prefix, images, log, unread, fresh, people, ..Default::default() };
    }
    let mut ping = tokio::time::interval(Duration::from_secs(15));
    ping.tick().await;
    let mut rt = Rt::new();
    // UDP datagrams as they come
    let (utx, mut urx) = mpsc::unbounded_channel::<Vec<u8>>();
    // pictures to send, made small enough off this loop: (channel, picture or why not)
    let (ptx, mut prx) = mpsc::unbounded_channel::<(u32, Result<(Vec<u8>, &'static str), String>)>();
    let mut _udp_reader: Option<AbortOnDrop> = None;
    let mut vtick = tokio::time::interval(Duration::from_millis(100));
    vtick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut ticks = 0u32;
    let mut synced = false;
    let mut dirty = false;
    // voice is being joined from text only: the server hasn't said yet that you're in
    let mut joining = false;
    // it said no, maybe before "voice on" got here
    let mut kept_out = false;
    // asked for before the server let us in: gone to then
    let mut join_first: Option<u32> = None;
    let key = conn.key;
    let publish = |w: &World, c: &Conn| {
        acc.lock().unwrap().dms.insert(c.key, w.dms(c.key));
        set_info(ctx, acc, c.key, Some(w.snapshot(c)));
        send_members(ctx, c.key, w);
    };
    loop {
        tokio::select! {
            f = frx.recv() => {
                let Some(f) = f else { return End::Retry("connection closed".into()) };
                let (k, body) = match f {
                    Ok(x) => x,
                    Err(e) => return End::Retry(e),
                };
                let mut out = Vec::new();
                match k {
                    kind::UDP_TUNNEL => {
                        rt.incoming(key, &body);
                        continue;
                    }
                    kind::VERSION => {
                        if let Ok(v) = proto::Version::decode(body.as_slice()) {
                            rt.format = voice::Format::for_server(v.version_v2, v.version_v1);
                        }
                        continue;
                    }
                    kind::PING => {
                        if let Some(ts) = proto::Ping::decode(body.as_slice()).ok().and_then(|p| p.timestamp) {
                            rt.ping_ms = time::now_ms().saturating_sub(ts).min(10_000) as u32;
                            rt.report(ctx, String::new());
                        }
                        continue;
                    }
                    kind::CRYPT_SETUP => {
                        let c = proto::CryptSetup::decode(body.as_slice()).unwrap_or_default();
                        let arr = |v: &Option<Vec<u8>>| v.as_deref().and_then(|b| <[u8; 16]>::try_from(b).ok());
                        match (arr(&c.key), arr(&c.client_nonce), arr(&c.server_nonce)) {
                            (Some(k), Some(cn), Some(sn)) => {
                                rt.crypt = Some(crypt::CryptState::new(k, cn, sn));
                                // ping over UDP on the next tick
                                ticks = 0;
                                if rt.udp.is_none() {
                                    if let Some(peer) = peer {
                                        let local = if peer.is_ipv6() { "[::]:0" } else { "0.0.0.0:0" };
                                        if let Ok(sock) = tokio::net::UdpSocket::bind(local).await {
                                            if sock.connect(peer).await.is_ok() {
                                                let sock = Arc::new(sock);
                                                let (s2, tx2) = (sock.clone(), utx.clone());
                                                _udp_reader = Some(AbortOnDrop(tokio::spawn(async move {
                                                    let mut buf = vec![0u8; 2048];
                                                    while let Ok(n) = s2.recv(&mut buf).await {
                                                        if tx2.send(buf[..n].to_vec()).is_err() {
                                                            return;
                                                        }
                                                    }
                                                })));
                                                rt.udp = Some(sock);
                                            }
                                        }
                                    }
                                }
                            }
                            // the server resyncs its nonce
                            (_, _, Some(sn)) => {
                                if let Some(c) = rt.crypt.as_mut() {
                                    c.decrypt_iv = sn;
                                }
                            }
                            // it asks for ours
                            _ => {
                                if let Some(c) = &rt.crypt {
                                    let m = proto::CryptSetup { client_nonce: Some(c.encrypt_iv.to_vec()), ..Default::default() };
                                    if let Err(e) = wr.write_all(&proto::frame(kind::CRYPT_SETUP, &m)).await {
                                        return End::Retry(format!("send: {e}"));
                                    }
                                }
                            }
                        }
                        continue;
                    }
                    kind::SERVER_CONFIG => {
                        if let Ok(c) = proto::ServerConfig::decode(body.as_slice()) {
                            if let Some(b) = c.max_bandwidth {
                                rt.max_bandwidth = Some(b);
                                let rate = rt.bitrate();
                                if let Some(c) = &mut rt.call {
                                    c.bitrate(rate);
                                }
                            }
                            if let Some(l) = c.message_length {
                                rt.text_limit = l;
                            }
                            if let Some(l) = c.image_message_length {
                                rt.image_limit = l;
                            }
                        }
                        continue;
                    }
                    _ => {}
                }
                let mut start_voice = false;
                {
                let mut w = world.lock().unwrap();
                match k {
                    kind::REJECT => {
                        let r = proto::Reject::decode(body.as_slice()).unwrap_or_default();
                        let why = proto::reject_reason(&r);
                        return if proto::reject_stays(&r) { End::Out(format!("Can't connect: {why}")) } else { End::Retry(why) };
                    }
                    kind::CHANNEL_STATE => {
                        let Ok(c) = proto::ChannelState::decode(body.as_slice()) else { continue };
                        let Some(id) = c.channel_id else { continue };
                        let e = w.channels.entry(id).or_default();
                        if let Some(p) = c.parent { e.parent = Some(p); }
                        if let Some(n) = c.name { e.name = n; }
                        if let Some(d) = c.description { e.description = d; }
                        if let Some(p) = c.position { e.position = p; }
                        dirty = true;
                    }
                    kind::CHANNEL_REMOVE => {
                        if let Ok(c) = proto::ChannelRemove::decode(body.as_slice()) {
                            if let Some(id) = c.channel_id { w.channels.remove(&id); dirty = true; }
                        }
                    }
                    kind::USER_STATE => {
                        let Ok(u) = proto::UserState::decode(body.as_slice()) else { continue };
                        let Some(s) = u.session else { continue };
                        if u.channel_id.is_some() && Some(s) == w.me { joining = false; }
                        let e = w.users.entry(s).or_default();
                        if let Some(n) = u.name { e.name = n; }
                        if let Some(c) = u.channel_id { e.channel = c; }
                        if let Some(v) = u.mute { e.mute = v; }
                        if let Some(v) = u.deaf { e.deaf = v; }
                        if let Some(v) = u.self_mute { e.self_mute = v; }
                        if let Some(v) = u.self_deaf { e.self_deaf = v; }
                        if let Some(v) = u.suppress { e.suppress = v; }
                        if u.user_id.is_some() { e.registered = true; }
                        if u.texture.is_some() || u.texture_hash.is_some() {
                            if w.picture_in(key, s, u.texture, u.texture_hash) {
                                out.extend(proto::frame(kind::REQUEST_BLOB, &proto::RequestBlob { session_texture: vec![s] }));
                            } else if let Some(ch) = w.open {
                                // on their messages too
                                send_timeline(ctx, key, &w, ch);
                            }
                        }
                        dirty = true;
                    }
                    kind::USER_REMOVE => {
                        if let Ok(u) = proto::UserRemove::decode(body.as_slice()) {
                            if let Some(s) = u.session {
                                if Some(s) == w.me {
                                    // (coming back by itself would be ignoring whoever did it)
                                    let by = u.actor.and_then(|a| w.users.get(&a)).map(|a| format!(" by {}", a.name)).unwrap_or_default();
                                    let what = if u.ban == Some(true) { "You were banned from the server" } else { "You were removed from the server" };
                                    let why = u.reason.filter(|r| !r.is_empty()).map(|r| format!(": {r}")).unwrap_or_default();
                                    return End::Out(format!("{what}{by}{why}"));
                                }
                                w.users.remove(&s);
                                if let Some(c) = &mut rt.call {
                                    c.gone(&format!("{key}/{s}"));
                                }
                                dirty = true;
                            }
                        }
                    }
                    kind::SERVER_SYNC => {
                        let s = proto::ServerSync::decode(body.as_slice()).unwrap_or_default();
                        w.me = s.session;
                        w.welcome = s.welcome_text.unwrap_or_default();
                        if s.max_bandwidth.is_some() {
                            rt.max_bandwidth = s.max_bandwidth;
                        }
                        synced = true;
                        *ever_connected = true;
                        // back after a drop, to the channel you were talking in, unless it's
                        // gone, or you've been away too long
                        let from = w.my_channel();
                        if let Some((ch, since)) = want.back.take().filter(|_| want.on) {
                            if !w.channels.contains_key(&ch) || since.elapsed() >= VOICE_WAITS {
                                want.on = false;
                                rt.report(ctx, "you've left the channel while the server was away".into());
                            } else if ch != from {
                                out.extend(proto::frame(kind::USER_STATE, &proto::UserState { session: s.session, channel_id: Some(ch), ..Default::default() }));
                                joining = true;
                            }
                        }
                        // text only until the user joins voice: tell the others we can't hear them
                        out.extend(self_state(s.session, want, false));
                        start_voice = want.on;
                        // a server puts you back in the channel you were last in: without voice
                        // that's a channel you never joined, so the connection waits in the
                        // root, as it does after leaving a call
                        if let Some(ch) = join_first.take() {
                            joining = ch != from;
                            out.extend(proto::frame(kind::USER_STATE, &proto::UserState { session: s.session, channel_id: Some(ch), ..Default::default() }));
                        } else if !want.on && from != 0 {
                            out.extend(proto::frame(kind::USER_STATE, &proto::UserState { session: s.session, channel_id: Some(0), ..Default::default() }));
                        }
                        out.extend(tell_picture(ctx, acc, key, &w, rt.image_limit).unwrap_or_default());
                        // keep its name for when it isn't connected
                        let name = w.name().unwrap_or_default();
                        {
                            let mut a = acc.lock().unwrap();
                            if let Some(s) = a.saved.servers.iter_mut().find(|s| s.key == key && s.name != name) {
                                s.name = name;
                                store(&ctx.dir, &a.saved);
                            }
                        }
                        publish(&w, conn);
                        dirty = false;
                        let welcome = html_to_text(&w.welcome);
                        let ch = if want.on { from } else { 0 };
                        if !welcome.is_empty() {
                            let id = w.next_id();
                            let m = MessageInfo { id, sender: "Server".into(), ts_ms: time::now_ms(), text: welcome, kind: MsgKind::Notice, ..Default::default() };
                            w.push(ch, m);
                            send_timeline(ctx, key, &w, ch);
                        }
                    }
                    kind::TEXT_MESSAGE => {
                        let Ok(t) = proto::TextMessage::decode(body.as_slice()) else { continue };
                        let html = t.message.as_deref().unwrap_or("");
                        let pictures = inline_images(html);
                        let text = html_text(html, pictures.is_empty());
                        let from = t.actor.and_then(|a| w.users.get(&a)).map(|u| u.name.clone());
                        // to you alone: the chat with whoever wrote it (the server itself has
                        // none: in your channel)
                        let private = t.channel_id.is_empty() && t.tree_id.is_empty();
                        let ch = match from.as_ref().filter(|_| private) {
                            Some(name) => w.private(name),
                            None => t.channel_id.first().or(t.tree_id.first()).copied().unwrap_or_else(|| w.my_channel()),
                        };
                        let to_channel = private && from.is_none();
                        let actor = from.unwrap_or_else(|| "Server".into());
                        let me = w.my_name();
                        let id = w.next_id();
                        let m = MessageInfo {
                            id,
                            sender_id: t.actor.map(|a| format!("{key}/{a}")).unwrap_or_default(),
                            sender: actor,
                            ts_ms: time::now_ms(),
                            mentions_me: to_channel || (!me.is_empty() && text.to_lowercase().contains(&me.to_lowercase())),
                            text: if to_channel { format!("(private) {text}") } else { text },
                            ..Default::default()
                        };
                        let mention = private || m.mentions_me;
                        let mut pictures = pictures.into_iter();
                        let mut m = m;
                        if let Some(p) = pictures.next() {
                            w.attach(&mut m, p);
                        }
                        // more than one: each after it on its own
                        let more: Vec<MessageInfo> = pictures
                            .map(|p| {
                                let mut x = MessageInfo { id: w.next_id(), sender_id: m.sender_id.clone(), sender: m.sender.clone(), ts_ms: m.ts_ms, ..Default::default() };
                                w.attach(&mut x, p);
                                x
                            })
                            .collect();
                        let came = 1 + more.len() as u32;
                        w.push(ch, m);
                        for x in more {
                            w.push(ch, x);
                        }
                        if w.open != Some(ch) {
                            let before = if w.unread.contains_key(&ch) { w.fresh.get(&ch).copied().unwrap_or(0) } else { 0 };
                            w.fresh.insert(ch, before + came);
                            let e = w.unread.entry(ch).or_insert((false, 0));
                            e.0 = true;
                            if mention { e.1 += 1; }
                            dirty = true;
                        }
                        // (its line in the list, open or not)
                        dirty |= ch >= PRIVATE;
                        send_timeline(ctx, key, &w, ch);
                    }
                    kind::PERMISSION_DENIED => {
                        let p = proto::PermissionDenied::decode(body.as_slice()).unwrap_or_default();
                        let channel = p.channel_id.and_then(|c| w.channels.get(&c)).map(|c| c.name.clone()).unwrap_or_default();
                        let why = proto::denied(&p, &channel);
                        let kind = p.r#type.unwrap_or(1);
                        // a text of yours: it's in the chat already, as the server only speaks
                        // up when it refuses one
                        let text = kind == 4 || (kind == 1 && p.permission == Some(0x200));
                        if let Some(ch) = text.then(|| w.refused(p.channel_id, &why)).flatten() {
                            send_timeline(ctx, key, &w, ch);
                        }
                        // not let into the channel you joined voice with: not into voice either,
                        // where you'd be heard in the channel you're still in
                        if joining && (kind == 9 || (kind == 1 && matches!(p.permission, Some(0x2 | 0x4)))) {
                            joining = false;
                            kept_out = true;
                            want.on = false;
                            rt.call = None;
                            out.extend(self_state(w.me, want, false));
                            rt.report(ctx, why);
                        } else {
                            ctx.notice(format!("Mumble: {why}"));
                        }
                        // the voice card says where you are, not where you wanted to go
                        dirty = true;
                    }
                    _ => {}
                }
                if synced && dirty && frx.is_empty() {
                    publish(&w, conn);
                    dirty = false;
                }
                }
                if !out.is_empty() {
                    if let Err(e) = wr.write_all(&out).await {
                        return End::Retry(format!("send: {e}"));
                    }
                }
                if start_voice {
                    let me = world.lock().unwrap().me;
                    match ctx.call(rt.bitrate()).await {
                        Ok(c) => {
                            rt.call = Some(c);
                            rt.people(key, &world.lock().unwrap());
                            if let Err(e) = wr.write_all(&self_state(me, want, true)).await {
                                return End::Retry(format!("send: {e}"));
                            }
                            rt.report(ctx, String::new());
                        }
                        Err(e) => {
                            want.on = false;
                            rt.report(ctx, e);
                        }
                    }
                }
            }
            d = urx.recv() => {
                let Some(d) = d else { continue };
                let Some(plain) = rt.crypt.as_mut().and_then(|c| c.decrypt(&d)) else { continue };
                // anything that decrypts proves UDP gets through both ways
                let was = rt.udp_good();
                rt.incoming(key, &plain);
                rt.last_udp = Some(Instant::now());
                if was != rt.udp_good() {
                    rt.report(ctx, String::new());
                }
            }
            p = prx.recv() => {
                let Some((ch, picture)) = p else { continue };
                let (bytes, mime) = match picture {
                    Ok(x) => x,
                    Err(e) => {
                        ctx.notice(format!("Not sent: {e}"));
                        continue;
                    }
                };
                let Some(msg) = world.lock().unwrap().address(ch, image_html(&bytes, mime)) else {
                    ctx.notice("Not sent: they aren't on the server now");
                    continue;
                };
                if let Err(e) = wr.write_all(&proto::frame(kind::TEXT_MESSAGE, &msg)).await {
                    return End::Retry(format!("send: {e}"));
                }
                let mut w = world.lock().unwrap();
                let (me, sid) = (w.my_name(), w.me.map(|s| format!("{key}/{s}")).unwrap_or_default());
                let mut m = MessageInfo { id: w.next_id(), sender_id: sid, sender: me, ts_ms: time::now_ms(), own: true, ..Default::default() };
                w.attach(&mut m, bytes);
                w.push(ch, m);
                if ch >= PRIVATE {
                    publish(&w, conn);
                }
                send_timeline(ctx, key, &w, ch);
            }
            p = rt.mic() => {
                let Some((opus, last)) = p else {
                    // the sound is gone (a device that can't be opened), or you left: then the
                    // command that says so comes too
                    let why = rt.call.take().map(|c| c.why().to_string()).unwrap_or_default();
                    if !why.is_empty() {
                        want.on = false;
                        let me = world.lock().unwrap().me;
                        if let Err(e) = wr.write_all(&self_state(me, want, false)).await {
                            return End::Retry(format!("send: {e}"));
                        }
                        rt.report(ctx, why);
                    }
                    continue;
                };
                let pkt = voice::audio(rt.format, rt.seq, &opus, last);
                rt.seq += (zeux_core::voice::FRAME / 480) as u64;
                if rt.udp_good() {
                    if let (Some(c), Some(u)) = (rt.crypt.as_mut(), rt.udp.as_ref()) {
                        let _ = u.send(&c.encrypt(&pkt)).await;
                    }
                } else if let Err(e) = wr.write_all(&proto::raw_frame(kind::UDP_TUNNEL, &pkt)).await {
                    return End::Retry(format!("send: {e}"));
                }
            }
            _ = vtick.tick() => {
                ticks = ticks.wrapping_add(1);
                // a UDP ping every 5 s: an answer is what lets voice use UDP
                if ticks % 50 == 1 {
                    if let (Some(c), Some(u)) = (rt.crypt.as_mut(), rt.udp.as_ref()) {
                        let _ = u.send(&c.encrypt(&voice::ping(rt.format, time::now_ms()))).await;
                    }
                    rt.report(ctx, String::new());
                }
                rt.people(key, &world.lock().unwrap());
            }
            _ = ping.tick() => {
                let p = proto::Ping { timestamp: Some(time::now_ms()), ..Default::default() };
                if let Err(e) = wr.write_all(&proto::frame(kind::PING, &p)).await {
                    return End::Retry(format!("send: {e}"));
                }
            }
            cmd = rx.recv() => {
                let Some(cmd) = cmd else { return End::Stop };
                match cmd {
                    AccountCommand::Open { room, read } => {
                        let Ok(ch) = room.parse::<u32>() else { continue };
                        let mut w = world.lock().unwrap();
                        w.open = read.then_some(ch);
                        if read && w.unread.remove(&ch).is_some() {
                            publish(&w, conn);
                        }
                        send_members(ctx, key, &w);
                        send_timeline(ctx, key, &w, ch);
                    }
                    AccountCommand::News { room, most } => {
                        let Ok(ch) = room.parse::<u32>() else { continue };
                        let w = world.lock().unwrap();
                        let new = w.fresh.get(&ch).copied().unwrap_or(1).min(most);
                        let messages = zeux_core::news(w.history.get(&ch).map_or(&[], |h| h), new as usize, |_| false);
                        ctx.send(Event::News { account: ctx.id.clone(), room: format!("{key}/{ch}"), messages });
                    }
                    AccountCommand::KeepChat { on, .. } => {
                        keep_chat(ctx, world, key, on);
                        let w = world.lock().unwrap();
                        publish(&w, conn);
                        if let Some(ch) = w.open {
                            send_timeline(ctx, key, &w, ch);
                        }
                    }
                    AccountCommand::StartChat { target } => {
                        let mut w = world.lock().unwrap();
                        let id = w.private(&target);
                        // (listed, though it's empty: open)
                        w.open = Some(id);
                        publish(&w, conn);
                        ctx.send(Event::ChatReady { account: ctx.id.clone(), room: format!("{key}/{id}") });
                    }
                    // what comes in now counts as unread (not in front of you)
                    AccountCommand::Close => world.lock().unwrap().open = None,
                    AccountCommand::MarkRead { rooms } => {
                        let mut w = world.lock().unwrap();
                        let mut any = false;
                        for ch in rooms.iter().filter_map(|r| r.parse::<u32>().ok()) {
                            any |= w.unread.remove(&ch).is_some();
                        }
                        if any {
                            publish(&w, conn);
                        }
                    }
                    AccountCommand::Mute { rooms, muted } => {
                        let mut w = world.lock().unwrap();
                        for ch in rooms.iter().filter_map(|r| r.parse::<u32>().ok()) {
                            if muted { w.muted.insert(ch); } else { w.muted.remove(&ch); }
                        }
                        save_muted(&ctx.dir, key, &w.muted);
                        publish(&w, conn);
                    }
                    AccountCommand::Send { room, text, .. } => {
                        let Ok(ch) = room.parse::<u32>() else { continue };
                        for text in fitting(text, rt.text_limit) {
                            let msg = world.lock().unwrap().address(ch, text_to_html(&text));
                            let away = msg.is_none();
                            if let Some(msg) = msg {
                                if let Err(e) = wr.write_all(&proto::frame(kind::TEXT_MESSAGE, &msg)).await {
                                    return End::Retry(format!("send: {e}"));
                                }
                            }
                            // the server doesn't echo our own messages
                            let mut w = world.lock().unwrap();
                            let (me, sid) = (w.my_name(), w.me.map(|s| format!("{key}/{s}")).unwrap_or_default());
                            let id = w.next_id();
                            let send_error = if away { format!("{} isn't on the server now", w.people.get(&ch).cloned().unwrap_or_default()) } else { String::new() };
                            w.push(ch, MessageInfo { id, sender_id: sid, sender: me, ts_ms: time::now_ms(), text, own: true, failed: away, send_error, ..Default::default() });
                            if ch >= PRIVATE {
                                publish(&w, conn);
                            }
                            send_timeline(ctx, key, &w, ch);
                        }
                    }
                    AccountCommand::SendFile { room, path, .. } => {
                        let Ok(ch) = room.parse::<u32>() else { continue };
                        // the whole message has to fit, base64 and the tag around it too
                        let max = if rt.image_limit == 0 { 4 << 20 } else { (rt.image_limit as usize).saturating_sub(64) / 4 * 3 };
                        let ptx = ptx.clone();
                        tokio::task::spawn_blocking(move || {
                            let name = Path::new(&path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                            let r = match std::fs::read(&path).map(zeux_core::details::to_send) {
                                Ok(b) if media::sniff(&b).is_some_and(media::can_decode) => media::shrink_to(&b, max).map_err(|e| format!("{name}: {e}")),
                                Ok(_) => Err(format!("{name}: Mumble only takes pictures")),
                                Err(e) => Err(format!("{name}: {e}")),
                            };
                            let _ = ptx.send((ch, r));
                        });
                    }
                    AccountCommand::Media { event, full, max_side, .. } => {
                        let bytes = world.lock().unwrap().images.get(&event).cloned();
                        let (ev, id) = (ctx.events.clone(), ctx.id.clone());
                        let Some(bytes) = bytes else {
                            ev.send(Event::Media { account: id, event, full, picture: None, animation: None, more: false, error: "it's gone".into() });
                            continue;
                        };
                        tokio::task::spawn_blocking(move || {
                            // the still, then the frames when it moves
                            let (ev2, id2, event2) = (ev.clone(), id.clone(), event.clone());
                            let send = move |picture, animation, more| ev2.send(Event::Media { account: id2.clone(), event: event2.clone(), full, picture, animation, more, error: String::new() });
                            let side = if full { 4096 } else { max_side };
                            if let Err(error) = media::in_steps(&bytes, side, full, send) {
                                ev.send(Event::Media { account: id, event, full, picture: None, animation: None, more: false, error });
                            }
                        });
                    }
                    AccountCommand::SaveMedia { event, path, then, .. } => {
                        let bytes = world.lock().unwrap().images.get(&event).cloned();
                        save_picture(ctx, bytes, path, then);
                    }
                    AccountCommand::Avatar { url } => {
                        let bytes = world.lock().unwrap().pictures.get(&url).cloned();
                        send_picture(ctx, url, bytes);
                    }
                    AccountCommand::SaveAvatar { url, path, then } => {
                        let bytes = world.lock().unwrap().pictures.get(&url).cloned();
                        save_picture(ctx, bytes, path, then);
                    }
                    // your picture changed (the account has it)
                    AccountCommand::Profile(_) => {
                        let frame = tell_picture(ctx, acc, key, &world.lock().unwrap(), rt.image_limit);
                        if let Some(f) = frame {
                            if let Err(e) = wr.write_all(&f).await {
                                return End::Retry(format!("send: {e}"));
                            }
                        }
                    }
                    AccountCommand::Join { channel } => {
                        let Ok(ch) = channel.parse::<u32>() else { continue };
                        if !synced {
                            join_first = Some(ch);
                            kept_out = false;
                            continue;
                        }
                        let (me, from) = { let w = world.lock().unwrap(); (w.me, w.my_channel()) };
                        joining = !want.on && ch != from;
                        kept_out = false;
                        let u = proto::UserState { session: me, channel_id: Some(ch), ..Default::default() };
                        if let Err(e) = wr.write_all(&proto::frame(kind::USER_STATE, &u)).await {
                            return End::Retry(format!("send: {e}"));
                        }
                    }
                    AccountCommand::Voice { on: true } if kept_out => kept_out = false,
                    AccountCommand::Voice { on } => {
                        want.on = on;
                        if !synced {
                            // (started once we're in)
                            if !on {
                                join_first = None;
                            }
                            continue;
                        }
                        let me = world.lock().unwrap().me;
                        if on && rt.call.is_none() {
                            match ctx.call(rt.bitrate()).await {
                                Ok(c) => {
                                    rt.call = Some(c);
                                    rt.people(key, &world.lock().unwrap());
                                }
                                Err(e) => {
                                    want.on = false;
                                    rt.report(ctx, e);
                                    continue;
                                }
                            }
                        } else if !on {
                            rt.call = None;
                        }
                        if let Err(e) = wr.write_all(&self_state(me, want, rt.call.is_some())).await {
                            return End::Retry(format!("send: {e}"));
                        }
                        // leaving the call is leaving its channel: back to the root, where
                        // the connection waits for text (there's no "nowhere" on Mumble)
                        if !on && world.lock().unwrap().my_channel() != 0 {
                            let u = proto::UserState { session: me, channel_id: Some(0), ..Default::default() };
                            if let Err(e) = wr.write_all(&proto::frame(kind::USER_STATE, &u)).await {
                                return End::Retry(format!("send: {e}"));
                            }
                        }
                        rt.report(ctx, String::new());
                    }
                    AccountCommand::SelfState { mute, deaf } => {
                        want.mute = mute;
                        want.deaf = deaf;
                        // (Zeux mutes the microphone itself: this is for the others)
                        if rt.call.is_some() {
                            let me = world.lock().unwrap().me;
                            if let Err(e) = wr.write_all(&self_state(me, want, true)).await {
                                return End::Retry(format!("send: {e}"));
                            }
                        }
                    }
                    AccountCommand::React { .. } | AccountCommand::Vote { .. } | AccountCommand::EndPoll { .. } | AccountCommand::NewPoll { .. } | AccountCommand::Redact { .. } | AccountCommand::Report { .. } | AccountCommand::Resend { .. } | AccountCommand::Edit { .. } | AccountCommand::MarkUnread { .. } | AccountCommand::Edits { .. } | AccountCommand::Directory { .. } | AccountCommand::Sessions | AccountCommand::EndSession { .. } | AccountCommand::Pin { .. } | AccountCommand::Pins { .. } | AccountCommand::Watch { .. } | AccountCommand::Threads { .. } | AccountCommand::Common { .. } | AccountCommand::Block { .. } | AccountCommand::Forward { .. } | AccountCommand::Notify { .. } | AccountCommand::LoadOlder { .. } | AccountCommand::OpenAt { .. } | AccountCommand::AtDate { .. } | AccountCommand::LoadNewer { .. } | AccountCommand::Search { .. } | AccountCommand::StopSearch | AccountCommand::SendVoice { .. } | AccountCommand::E2ee(_) | AccountCommand::RoomSettings { .. } | AccountCommand::ChangeRoom { .. } | AccountCommand::CreateRoom(_) | AccountCommand::TellOrder { .. } | AccountCommand::TellRail { .. } | AccountCommand::Browse { .. } | AccountCommand::JoinRoom { .. } | AccountCommand::AnswerInvite { .. }
                    | AccountCommand::Preview { .. }
                    | AccountCommand::StreamUrl { .. }
                    | AccountCommand::MuteServer { .. }
                    | AccountCommand::MoreMembers { .. }
                    | AccountCommand::PersonVolume { .. }
                    | AccountCommand::OwnPage { .. }
                    | AccountCommand::Decline { .. }
                    | AccountCommand::Share { .. }
                    | AccountCommand::Camera { .. }
                    | AccountCommand::Cameras
                    | AccountCommand::Gifs { .. }
                    | AccountCommand::See { .. }
                    | AccountCommand::Logout
                    // (these stay in Zeux)
                    | AccountCommand::Ptt(_)
                    | AccountCommand::VoiceConfig(_)
                    | AccountCommand::Typing { .. }
                    | AccountCommand::ExportIdentity { .. }
                    | AccountCommand::ImportIdentity { .. }
                    | AccountCommand::AddServer { .. }
                    | AccountCommand::Connect { .. }
                    | AccountCommand::TrustCert { .. }
                    | AccountCommand::RemoveServer { .. } => {}
                }
            }
        }
    }
}

/// The open channel's member list: everyone on the server, those in the channel first, each
/// with the channel they're in.
fn send_members(ctx: &Ctx, key: u32, w: &World) {
    let Some(ch) = w.open else { return };
    ctx.send(Event::Members { account: ctx.id.clone(), room: format!("{key}/{ch}"), members: w.members(key, ch), groups: vec![], many: Default::default() });
}

fn send_timeline(ctx: &Ctx, key: u32, w: &World, ch: u32) {
    let mut messages = w.history.get(&ch).cloned().unwrap_or_default();
    for m in &mut messages {
        // (a session's number can be someone else's after a reconnect)
        let who = m.sender_id.rsplit('/').next().and_then(|s| s.parse().ok()).and_then(|s: u32| w.users.get(&s));
        m.sender_avatar = who.filter(|u| u.name == m.sender).map(|u| w.picture_of(u)).unwrap_or_default();
    }
    ctx.send(Event::Timeline { account: ctx.id.clone(), room: format!("{key}/{ch}"), messages, at_start: true });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_texts_fit_as_html() {
        assert_eq!(fitting("a\nb".into(), 5000), ["a\nb"]);
        let long = "a < b && c\n".repeat(900);
        let parts = fitting(long.clone(), 5000);
        assert!(parts.len() > 2 && parts.iter().all(|p| text_to_html(p).len() <= 5000));
        assert_eq!(fitting(long.clone(), 0), [long]);
    }

    #[test]
    fn html_round_trip() {
        assert_eq!(html_to_text("hi <b>there</b><br>a &lt;3 &amp; b"), "hi there\na <3 & b");
        assert_eq!(html_to_text("<p>one</p><p>two</p>"), "one\ntwo");
        assert_eq!(html_to_text("x &#128512; &#x41; &bogus; &"), "x 😀 A &bogus; &");
        assert_eq!(text_to_html("a<b>&\"\nc"), "a&lt;b&gt;&amp;&quot;<br>c");
        assert_eq!(html_to_text(&text_to_html("<tag> & \"quote\"\nline")), "<tag> & \"quote\"\nline");
        // a picture, the way Mumble sends one, and back
        let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        let html = format!("look {}", image_html(&png, "image/png"));
        assert_eq!(inline_images(&html), vec![png.clone()]);
        assert_eq!(html_text(&html, false), "look");
        assert_eq!(html_to_text(&html), "look [image]");
        assert_eq!(inline_images("<IMG SRC='data:image/png;base64,iVBORw0KGgoAAAANSUhEUg' >").len(), 1);
        assert!(inline_images("<img src=\"https://example.com/a.png\">").is_empty());
    }

    #[test]
    fn tree_order_and_depth() {
        let mut w = World::default();
        let mut add = |id, parent: Option<u32>, name: &str, pos| {
            w.channels.insert(id, Chan { parent, name: name.into(), description: String::new(), position: pos });
        };
        add(0, None, "Root", 0);
        add(1, Some(0), "Lobby", 0);
        add(2, Some(0), "AFK", 10);
        add(3, Some(1), "Games", 0);
        w.users.insert(7, User { name: "ana".into(), channel: 3, ..Default::default() });
        w.me = Some(7);
        let conn = Conn { key: 4, host: "voice.example.net".into(), port: DEFAULT_PORT, ..Default::default() };
        let s = w.snapshot(&conn);
        let names: Vec<(&str, i32)> = s.channels.iter().map(|c| (c.name.as_str(), c.depth)).collect();
        assert_eq!(names, vec![("Root", 0), ("Lobby", 1), ("Games", 2), ("AFK", 1)]);
        assert_eq!(s.channels[2].users.len(), 1);
        assert!(s.channels[2].users[0].is_me);
        assert_eq!(s.default_channel, 2);
        assert_eq!(s.meta, "mumble://voice.example.net · 1 online");
        assert_eq!(s.channels[2].id, "4/3");
        assert_eq!(s.channels[2].users[0].id, "4/7");
    }

    #[test]
    fn who_is_on_the_server() {
        let mut w = World::default();
        w.channels.insert(0, Chan { name: "Root".into(), ..Default::default() });
        w.channels.insert(4, Chan { name: "Games".into(), ..Default::default() });
        for (s, name, channel) in [(1, "ana", 0), (2, "Zoki", 4), (3, "Bora", 4)] {
            w.users.insert(s, User { name: name.into(), channel, ..Default::default() });
        }
        let got: Vec<_> = w.members(9, 4).into_iter().map(|m| (m.id, m.name, m.status)).collect();
        let want = [("9/3", "Bora", "in Games"), ("9/2", "Zoki", "in Games"), ("9/1", "ana", "in Root")];
        assert_eq!(got, want.map(|(a, b, c)| (a.to_string(), b.to_string(), c.to_string())));
    }

    #[test]
    fn a_refused_text_says_so() {
        let mut w = World::default();
        let mine = |id: &str, ago: u64, text: &str| MessageInfo { id: id.into(), own: true, text: text.into(), ts_ms: time::now_ms() - ago, ..Default::default() };
        w.push(1, mine("old", 60_000, "from before"));
        w.push(1, mine("a", 900, "one"));
        w.push(1, mine("b", 500, "two"));
        w.push(1, MessageInfo { id: "c".into(), text: "someone's".into(), ts_ms: time::now_ms(), ..Default::default() });
        w.push(2, mine("d", 700, "elsewhere"));
        let failed = |w: &World| w.history.values().flatten().filter(|m| m.failed).map(|m| m.id.clone()).collect::<Vec<_>>();
        // where it says, the latest of yours; two refusals are two texts
        assert_eq!(w.refused(Some(1), "no"), Some(1));
        assert_eq!(failed(&w), ["b"]);
        assert_eq!(w.refused(Some(1), "no"), Some(1));
        // one from a minute ago went through long since
        assert_eq!(w.refused(Some(1), "no"), None);
        // no channel said: the latest anywhere
        assert_eq!(w.refused(None, "too long"), Some(2));
        assert_eq!(w.history[&2][0].send_error, "too long");
    }

    #[test]
    fn private_chats() {
        let mut w = World::default();
        w.channels.insert(1, Chan { name: "Lobby".into(), ..Default::default() });
        w.users.insert(5, User { name: "me".into(), ..Default::default() });
        w.users.insert(9, User { name: "ana".into(), channel: 1, ..Default::default() });
        w.me = Some(5);
        let ana = w.private("ana");
        // the same number the next time too, and never a channel's
        assert_eq!(ana, private_id("ana"));
        assert!(ana >= PRIVATE && private_id("luka") != ana);
        // nothing in it and not open: not in the list
        assert!(w.dms(3).is_empty());
        w.push(ana, MessageInfo { id: "m1".into(), text: "psst".into(), ts_ms: time::now_ms(), own: true, ..Default::default() });
        w.unread.insert(ana, (true, 2));
        let d = &w.dms(3)[0];
        assert_eq!((d.name.as_str(), d.preview.as_str(), d.unread, d.presence.as_str(), d.status.as_str()), ("ana", "psst", 2, "online", "in Lobby"));
        assert_eq!(d.room, format!("3/{ana}"));
        // it goes to her alone; a channel's text to the channel
        assert_eq!(w.address(ana, "x".into()).unwrap().session, [9]);
        assert_eq!(w.address(1, "x".into()).unwrap().channel_id, [1]);
        let who: Vec<_> = w.members(3, ana).into_iter().map(|m| m.name).collect();
        assert_eq!(who, ["ana", "me"]);
        // the channel she's in takes no texts from you
        assert_eq!(w.refused(Some(1), "no"), Some(ana));
        w.users.remove(&9);
        assert!(w.address(ana, "x".into()).is_none());
        assert_eq!(w.dms(3)[0].presence, "offline");
    }

    #[test]
    fn what_was_denied() {
        let p = |t: i32, bit: u32, reason: &str| proto::PermissionDenied { r#type: Some(t), permission: (bit > 0).then_some(bit), reason: (!reason.is_empty()).then(|| reason.into()), ..Default::default() };
        assert_eq!(proto::denied(&p(1, 0x200, ""), "Lobby"), "you may not write in Lobby");
        assert_eq!(proto::denied(&p(1, 0x4, ""), "Team A"), "you may not go into Team A");
        assert_eq!(proto::denied(&p(9, 0, ""), "Team A"), "Team A is full");
        assert_eq!(proto::denied(&p(0, 0, "not today"), ""), "not today");
        assert_eq!(proto::denied(&p(1, 0x8000, ""), ""), "permission denied");
        // no use trying again with a wrong password; a name in use frees up
        let r = |t| proto::reject_stays(&proto::Reject { r#type: Some(t), reason: None });
        assert!(r(3) && r(4) && !r(5) && !r(6));
    }

    #[test]
    fn peoples_pictures() {
        let mut w = World::default();
        w.users.insert(7, User { name: "ana".into(), ..Default::default() });
        let shown = |w: &World| w.picture_of(&w.users[&7]);
        // a small one comes by itself
        assert!(!w.picture_in(3, 7, Some(b"small".to_vec()), None));
        assert!(shown(&w).starts_with("3/"));
        // a large one: its hash, then (asked for) the picture without the hash
        assert!(w.picture_in(3, 7, None, Some(vec![0xab, 0xcd])));
        assert_eq!(shown(&w), "");
        assert!(!w.picture_in(3, 7, Some(b"large".to_vec()), None));
        assert_eq!(shown(&w), "3/abcd");
        // the same hash again: nothing to ask for; and gone
        assert!(!w.picture_in(3, 7, None, Some(vec![0xab, 0xcd])));
        assert!(!w.picture_in(3, 7, Some(vec![]), None));
        assert_eq!((shown(&w).as_str(), picture_owner("3/abcd"), picture_owner("me/abcd")), ("", Some(3), None));
        // someone who left
        assert!(!w.picture_in(3, 8, None, Some(vec![1])));
    }

    #[test]
    fn a_kept_chat_comes_back() {
        let dir = std::env::temp_dir().join(format!("zeux-mumble-keep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut w = World { prefix: "a-".into(), ..Default::default() };
        let say = |w: &mut World, t: &str, kind| {
            let m = MessageInfo { id: w.next_id(), sender: "ana".into(), text: t.into(), kind, ..Default::default() };
            w.push(0, m);
        };
        // chosen after a message came: that one is kept too, the server's own words aren't
        say(&mut w, "before", MsgKind::Text);
        w.keep(&dir, 1).unwrap();
        say(&mut w, "Welcome!", MsgKind::Notice);
        say(&mut w, "after", MsgKind::Text);
        let mut m = MessageInfo { id: w.next_id(), own: true, ..Default::default() };
        w.attach(&mut m, b"\x89PNG\r\n\x1a\n".to_vec());
        w.push(0, m);
        assert_eq!(w.history[&0].len(), 4);
        drop(w);
        // the next start: the same messages once, with ids of their own and the picture
        for _ in 0..2 {
            let mut w = World { prefix: "b-".into(), ..Default::default() };
            w.keep(&dir, 1).unwrap();
            let h = &w.history[&0];
            assert_eq!(h.iter().map(|m| (m.id.as_str(), m.text.as_str(), m.own)).collect::<Vec<_>>(), [("b-1", "before", false), ("b-2", "after", false), ("b-3", "", true)]);
            assert!(h[2].media.is_some() && w.images.contains_key("b-3"));
        }
        assert!(chatlog::delete(&dir, 1));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn changed_certificate_is_refused_until_trusted() {
        use rustls::client::danger::ServerCertVerifier;
        let ck = rcgen::generate_simple_self_signed(vec!["voice.example.net".to_string()]).unwrap();
        let cert = ck.cert.der();
        let fp = hex(&Sha256::digest(cert.as_ref()));
        let check = |expected: &str| {
            let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
            let pin = Pin { expected: expected.into(), seen: Mutex::new(String::new()), refused: AtomicBool::new(false), provider };
            let name = rustls_pki_types::ServerName::try_from("voice.example.net").unwrap();
            let ok = pin.verify_server_cert(cert, &[], &name, &[], rustls_pki_types::UnixTime::now()).is_ok();
            assert_eq!(*pin.seen.lock().unwrap(), fp);
            assert_eq!(pin.refused.load(Ordering::Relaxed), !ok);
            ok
        };
        // the first time, and the one kept: fine; another one: not until it's the one kept
        assert!(check(""));
        assert!(check(&fp));
        assert!(!check(&"ab".repeat(32)));
    }

    #[test]
    fn old_single_server_file_becomes_a_list() {
        let dir = std::env::temp_dir().join(format!("zeux-mumble-old-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("account.toml"), "host = \"h.net\"\nport = 64738\nuser = \"ana\"\nfingerprint = \"ab\"\n").unwrap();
        std::fs::write(dir.join("muted.txt"), "3").unwrap();
        let s = load(&dir).unwrap();
        assert_eq!(s.user, "ana");
        assert_eq!(s.servers.len(), 1);
        assert_eq!((s.servers[0].host.as_str(), s.servers[0].fingerprint.as_str(), s.servers[0].auto), ("h.net", "ab", true));
        assert_eq!(load_muted(&dir, 0).len(), 1);
        // stored the new way: loads the same
        let again = load(&dir).unwrap();
        assert_eq!(again.servers.len(), 1);
        assert!(!std::fs::read_to_string(dir.join("account.toml")).unwrap().starts_with("host"));
        assert_eq!(split_id("2/17"), Some((2, "17".into())));
        assert_eq!(split_id("17"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn certificate_export_import_round_trip() {
        let base = std::env::temp_dir().join(format!("zeux-mumble-rt-{}", std::process::id()));
        let (a, b) = (base.join("a"), base.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let (ca, ka) = identity(&a, "tester").unwrap();
        for (name, pw) in [("id.p12", "secret"), ("id.p12", ""), ("id.pem", "")] {
            let f = base.join(name);
            export_identity(&a, &f, pw).unwrap();
            let _ = std::fs::remove_file(b.join("cert.pem"));
            import_identity(&b, &f, pw).unwrap();
            let (cb, kb) = identity(&b, "x").unwrap();
            assert_eq!(ca, cb, "{name}");
            assert_eq!(ka.secret_der(), kb.secret_der(), "{name}");
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn makes_and_reuses_a_certificate() {
        let dir = std::env::temp_dir().join(format!("zeux-mumble-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (c1, _) = identity(&dir, "tester").unwrap();
        let (c2, _) = identity(&dir, "tester").unwrap();
        assert_eq!(c1, c2);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
