//! Mumble for Zeux: the TLS control channel (channel tree, users, text chat).
//!
//! Identity is a client certificate (made with rcgen on first use, kept in the account
//! folder). The server's certificate is pinned on first use (TOFU), like Mumble does after
//! asking: a later different certificate stops the connection.
//!
//! Voice (`voice.rs`, `crypt.rs`, the engine in zeux-voice): until the user joins voice,
//! Zeux sits in its channel self-muted and self-deafened, so others see it can't hear them.
//! Joining starts the microphone and speakers; packets go over UDP, encrypted with the
//! keys from `CryptSetup`, or through the control connection while UDP doesn't get through.
//!
//! Account folder: `account.toml` (host, port, user, server password, server fingerprint),
//! `cert.pem`, `key.pem`.

mod crypt;
mod proto;
mod voice;

use proto::kind;
use prost::Message as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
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
    fn run(&self, ctx: Ctx, start: Start, rx: mpsc::UnboundedReceiver<AccountCommand>) -> BoxFuture {
        Box::pin(run(ctx, start, rx))
    }
}

#[derive(Serialize, Deserialize, Clone, Default)]
struct Saved {
    host: String,
    port: u16,
    user: String,
    #[serde(default)]
    password: String,
    /// SHA-256 of the server's certificate, hex; empty until the first connection.
    #[serde(default)]
    fingerprint: String,
}

fn load(dir: &Path) -> Result<Saved, String> {
    let s = std::fs::read_to_string(dir.join("account.toml")).map_err(|e| format!("no account file: {e}"))?;
    toml::from_str(&s).map_err(|e| format!("bad account file: {e}"))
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
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl rustls::client::danger::ServerCertVerifier for Pin {
    fn verify_server_cert(
        &self,
        end_entity: &rustls_pki_types::CertificateDer<'_>,
        _intermediates: &[rustls_pki_types::CertificateDer<'_>],
        _server_name: &rustls_pki_types::ServerName<'_>,
        _ocsp_response: &[u8],
        _now: rustls_pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        let fp = hex(&Sha256::digest(end_entity.as_ref()));
        *self.seen.lock().unwrap() = fp.clone();
        if !self.expected.is_empty() && self.expected != fp {
            return Err(rustls::Error::General("the server's certificate changed since the last connection".into()));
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
                if name == "img" {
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
}

#[derive(Default)]
struct World {
    channels: BTreeMap<u32, Chan>,
    users: HashMap<u32, User>,
    me: Option<u32>,
    history: HashMap<u32, Vec<MessageInfo>>,
    unread: HashMap<u32, (bool, u32)>,
    /// Channels muted here (Mumble servers keep no such thing); saved in the account's folder.
    muted: HashSet<u32>,
    open: Option<u32>,
    welcome: String,
    seq: u64,
}

fn load_muted(dir: &Path) -> HashSet<u32> {
    std::fs::read_to_string(dir.join("muted.txt")).unwrap_or_default().split_whitespace().filter_map(|s| s.parse().ok()).collect()
}

fn save_muted(dir: &Path, m: &HashSet<u32>) {
    let mut v: Vec<u32> = m.iter().copied().collect();
    v.sort();
    let _ = std::fs::write(dir.join("muted.txt"), v.iter().map(|x| x.to_string()).collect::<Vec<_>>().join("\n"));
}

impl World {
    fn my_channel(&self) -> u32 {
        self.me.and_then(|m| self.users.get(&m)).map(|u| u.channel).unwrap_or(0)
    }
    fn my_name(&self) -> String {
        self.me.and_then(|m| self.users.get(&m)).map(|u| u.name.clone()).unwrap_or_default()
    }

    fn snapshot(&self, saved: &Saved) -> ServerInfo {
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
                    id: s.to_string(),
                    name: u.name.clone(),
                    muted: u.mute || u.self_mute || u.suppress,
                    deafened: u.deaf || u.self_deaf,
                    is_me: Some(*s) == self.me,
                })
                .collect();
            users.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
            let (unread, mentions) = self.unread.get(&id).copied().unwrap_or((false, 0));
            channels.push(ChannelInfo {
                id: id.to_string(),
                name: if id == 0 && c.name.is_empty() { "Root".into() } else { c.name.clone() },
                kind: ChannelKind::Voice,
                topic: html_to_text(&c.description).lines().next().unwrap_or("").to_string(),
                unread: unread && !self.muted.contains(&id),
                mentions,
                ts_ms: self.history.get(&id).and_then(|h| h.last()).map(|m| m.ts_ms).unwrap_or(0),
                muted: self.muted.contains(&id),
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
        let default_channel = channels.iter().position(|c| c.id == self.my_channel().to_string()).unwrap_or(0);
        ServerInfo {
            id: format!("mumble:{}:{}", saved.host, saved.port),
            avatar: String::new(),
            name: self.channels.get(&0).map(|c| c.name.clone()).filter(|n| !n.is_empty() && n != "Root").unwrap_or_else(|| saved.host.clone()),
            meta: format!("mumble://{}{} · {online} online", saved.host, if saved.port == DEFAULT_PORT { String::new() } else { format!(":{}", saved.port) }),
            topic: html_to_text(&self.welcome).trim().to_string(),
            channels,
            default_channel,
        }
    }

    fn push(&mut self, channel: u32, m: MessageInfo) {
        let h = self.history.entry(channel).or_default();
        h.push(m);
        if h.len() > HISTORY {
            let n = h.len() - HISTORY;
            h.drain(..n);
        }
    }

    fn next_id(&mut self) -> String {
        self.seq += 1;
        format!("mb{}", self.seq)
    }
}

// ------------------------------------------------------------------ voice

/// What the user wants of voice; kept across reconnects.
#[derive(Default)]
struct Want {
    on: bool,
    mute: bool,
    deaf: bool,
    config: VoiceConfig,
}

/// One connection's voice side.
struct Rt {
    format: voice::Format,
    crypt: Option<crypt::CryptState>,
    udp: Option<Arc<tokio::net::UdpSocket>>,
    /// The server answered a UDP ping: voice can go over UDP.
    last_udp: Option<Instant>,
    engine: Option<zeux_voice::Engine>,
    /// Our frame counter (10 ms frames).
    seq: u64,
    talking: (Vec<String>, bool),
    ping_ms: u32,
    max_bandwidth: Option<u32>,
    sent: VoiceStatus,
}

impl Rt {
    fn new() -> Rt {
        Rt { format: voice::Format::Legacy, crypt: None, udp: None, last_udp: None, engine: None, seq: 0, talking: (Vec::new(), false), ping_ms: 0, max_bandwidth: None, sent: VoiceStatus::default() }
    }

    fn udp_good(&self) -> bool {
        self.udp.is_some() && self.crypt.is_some() && self.last_udp.is_some_and(|t| t.elapsed() < Duration::from_secs(12))
    }

    /// Opus bitrate within the server's limit (which counts the packets' overhead too).
    fn bitrate(&self) -> i32 {
        let cap = self.max_bandwidth.map(|b| b as i32 - 18_000).unwrap_or(i32::MAX);
        48_000.min(cap).max(8_000)
    }

    fn settings(&self, c: &VoiceConfig) -> zeux_voice::Settings {
        zeux_voice::Settings {
            ptt: c.ptt,
            sensitivity: c.sensitivity,
            noise_suppression: c.noise_suppression,
            bitrate: self.bitrate(),
            input: (!c.input.is_empty()).then(|| c.input.clone()),
            output: (!c.output.is_empty()).then(|| c.output.clone()),
        }
    }

    /// A decrypted (or tunnelled) packet from the server; the ping's timestamp if it was one.
    fn incoming(&mut self, plain: &[u8]) -> Option<u64> {
        match voice::parse(self.format, plain)? {
            voice::Packet::Audio(a) => {
                if let Some(e) = &self.engine {
                    e.receive(a.session, a.seq, &a.opus, a.last);
                }
                None
            }
            voice::Packet::Ping(ts) => Some(ts),
        }
    }

    /// Tells the UI when something it shows changed.
    fn report(&mut self, ctx: &Ctx, error: String) {
        let s = VoiceStatus { on: self.engine.is_some(), udp: self.udp_good(), ping_ms: self.ping_ms, error };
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

async fn start_engine(rt: &Rt, want: &Want, tx: &mpsc::UnboundedSender<(Vec<u8>, bool)>) -> Result<zeux_voice::Engine, String> {
    let settings = rt.settings(&want.config);
    let tx = tx.clone();
    let e = tokio::task::spawn_blocking(move || zeux_voice::Engine::start(settings, Box::new(move |p, last| {
        let _ = tx.send((p, last));
    })))
    .await
    .map_err(|e| e.to_string())??;
    e.set_muted(want.mute);
    e.set_deafened(want.deaf);
    Ok(e)
}

// ------------------------------------------------------------------ connection

enum End {
    /// Stop for good (logout, or a login that failed).
    Stop,
    /// Try again later; the text says why.
    Retry(String),
}

async fn run(ctx: Ctx, start: Start, mut rx: mpsc::UnboundedReceiver<AccountCommand>) {
    let (mut saved, first_login) = match start {
        Start::Login(LoginRequest::Mumble { host, port, user, password, cert, cert_password }) => {
            if !cert.trim().is_empty() {
                if let Err(e) = import_identity(&ctx.dir, Path::new(cert.trim()), &cert_password) {
                    ctx.send(Event::LoginFailed { protocol: "mumble", error: e });
                    ctx.forget();
                    return;
                }
            }
            let s = Saved { host: host.trim().to_string(), port: if port == 0 { DEFAULT_PORT } else { port }, user: user.trim().to_string(), password, fingerprint: String::new() };
            store(&ctx.dir, &s);
            (s, true)
        }
        Start::Login(_) => return,
        Start::Restore => match load(&ctx.dir) {
            Ok(s) => (s, false),
            Err(e) => {
                ctx.send(Event::Account(account_info(&ctx, &Saved::default(), Status::Offline(e))));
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
    let mut failures = 0u32;
    let mut ever_connected = false;
    let world = Arc::new(Mutex::new(World { muted: load_muted(&ctx.dir), ..Default::default() }));
    let mut want = Want::default();
    loop {
        ctx.send(Event::Account(account_info(&ctx, &saved, Status::Connecting)));
        let end = session(&ctx, &mut saved, &world, &mut rx, &mut ever_connected, &mut want).await;
        if want.on {
            ctx.send(Event::Voice { account: ctx.id.clone(), status: VoiceStatus::default() });
        }
        match end {
            End::Stop => return,
            End::Retry(why) => {
                if first_login && !ever_connected {
                    ctx.send(Event::LoginFailed { protocol: "mumble", error: why });
                    ctx.forget();
                    return;
                }
                failures += 1;
                ctx.send(Event::Account(account_info(&ctx, &saved, Status::Offline(why))));
                let wait = Duration::from_secs((2u64 << failures.min(5)).min(60));
                // wait, but still answer a logout
                let deadline = tokio::time::sleep(wait);
                tokio::pin!(deadline);
                loop {
                    tokio::select! {
                        _ = &mut deadline => break,
                        cmd = rx.recv() => match cmd {
                            None => return,
                            Some(AccountCommand::Logout) => { ctx.forget(); return; }
                            Some(AccountCommand::Voice { on }) => want.on = on,
                            Some(AccountCommand::SelfState { mute, deaf }) => { want.mute = mute; want.deaf = deaf; }
                            Some(AccountCommand::VoiceConfig(c)) => want.config = c,
                            Some(_) => {}
                        }
                    }
                }
            }
        }
        if ever_connected {
            failures = failures.min(1);
        }
    }
}

fn account_info(ctx: &Ctx, s: &Saved, status: Status) -> AccountInfo {
    AccountInfo {
        id: ctx.id.clone(),
        protocol: "mumble",
        handle: s.user.clone(),
        display_name: s.user.clone(),
        avatar: String::new(),
        server: if s.port == DEFAULT_PORT || s.port == 0 { s.host.clone() } else { format!("{}:{}", s.host, s.port) },
        status,
        note: if s.fingerprint.is_empty() { "certificate".into() } else { format!("certificate · server {}…", &s.fingerprint[..12.min(s.fingerprint.len())]) },
    }
}

async fn session(
    ctx: &Ctx,
    saved: &mut Saved,
    world: &Arc<Mutex<World>>,
    rx: &mut mpsc::UnboundedReceiver<AccountCommand>,
    ever_connected: &mut bool,
    want: &mut Want,
) -> End {
    let (certs, key) = match identity(&ctx.dir, &saved.user) {
        Ok(x) => x,
        Err(e) => return End::Retry(e),
    };
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let pin = Arc::new(Pin { expected: saved.fingerprint.clone(), seen: Mutex::new(String::new()), provider: provider.clone() });
    let config = match rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map(|b| b.dangerous().with_custom_certificate_verifier(pin.clone()).with_client_auth_cert(certs, key))
    {
        Ok(Ok(c)) => c,
        Ok(Err(e)) | Err(e) => return End::Retry(format!("TLS setup: {e}")),
    };
    let addr = format!("{}:{}", saved.host, saved.port);
    let tcp = match tokio::time::timeout(Duration::from_secs(15), TcpStream::connect(&addr)).await {
        Ok(Ok(t)) => t,
        Ok(Err(e)) => return End::Retry(format!("{addr}: {e}")),
        Err(_) => return End::Retry(format!("{addr}: no answer")),
    };
    let _ = tcp.set_nodelay(true);
    let peer = tcp.peer_addr().ok();
    let name = rustls_pki_types::ServerName::try_from(saved.host.clone()).unwrap_or_else(|_| rustls_pki_types::ServerName::try_from("mumble.invalid").expect("valid name"));
    let tls = match tokio::time::timeout(Duration::from_secs(15), tokio_rustls::TlsConnector::from(Arc::new(config)).connect(name, tcp)).await {
        Ok(Ok(t)) => t,
        Ok(Err(e)) => return End::Retry(format!("TLS: {e}")),
        Err(_) => return End::Retry("TLS: no answer".into()),
    };
    let fp = pin.seen.lock().unwrap().clone();
    if saved.fingerprint.is_empty() && !fp.is_empty() {
        saved.fingerprint = fp;
        store(&ctx.dir, saved);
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
            username: Some(saved.user.clone()),
            password: (!saved.password.is_empty()).then(|| saved.password.clone()),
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
        *w = World { history, open, seq, muted, ..Default::default() };
    }
    let mut ping = tokio::time::interval(Duration::from_secs(15));
    ping.tick().await;
    let mut rt = Rt::new();
    // the engine's packets to send; UDP datagrams as they come
    let (vtx, mut vrx) = mpsc::unbounded_channel::<(Vec<u8>, bool)>();
    let (utx, mut urx) = mpsc::unbounded_channel::<Vec<u8>>();
    let mut _udp_reader: Option<AbortOnDrop> = None;
    let mut vtick = tokio::time::interval(Duration::from_millis(100));
    vtick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut ticks = 0u32;
    let mut synced = false;
    let mut dirty = false;
    let publish = |w: &World, saved: &Saved| {
        ctx.send(Event::Servers { account: ctx.id.clone(), servers: vec![w.snapshot(saved)], dms: vec![] });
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
                        rt.incoming(&body);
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
                        if let Some(b) = proto::ServerConfig::decode(body.as_slice()).ok().and_then(|c| c.max_bandwidth) {
                            rt.max_bandwidth = Some(b);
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
                        return End::Retry(proto::reject_reason(&r));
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
                        let e = w.users.entry(s).or_default();
                        if let Some(n) = u.name { e.name = n; }
                        if let Some(c) = u.channel_id { e.channel = c; }
                        if let Some(v) = u.mute { e.mute = v; }
                        if let Some(v) = u.deaf { e.deaf = v; }
                        if let Some(v) = u.self_mute { e.self_mute = v; }
                        if let Some(v) = u.self_deaf { e.self_deaf = v; }
                        if let Some(v) = u.suppress { e.suppress = v; }
                        dirty = true;
                    }
                    kind::USER_REMOVE => {
                        if let Ok(u) = proto::UserRemove::decode(body.as_slice()) {
                            if let Some(s) = u.session {
                                if Some(s) == w.me {
                                    let why = u.reason.filter(|r| !r.is_empty()).map(|r| format!("removed from the server: {r}")).unwrap_or_else(|| "removed from the server".into());
                                    return End::Retry(why);
                                }
                                w.users.remove(&s);
                                if let Some(e) = &rt.engine {
                                    e.forget(s);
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
                        // text only until the user joins voice: tell the others we can't hear them
                        out.extend(self_state(s.session, want, false));
                        start_voice = want.on;
                        ctx.send(Event::Account(account_info(ctx, saved, Status::Connected)));
                        publish(&w, saved);
                        dirty = false;
                        let welcome = html_to_text(&w.welcome);
                        let ch = w.my_channel();
                        if !welcome.is_empty() {
                            let id = w.next_id();
                            let m = MessageInfo { id, sender: "Server".into(), ts_ms: time::now_ms(), text: welcome, kind: MsgKind::Notice, ..Default::default() };
                            w.push(ch, m);
                            send_timeline(ctx, &w, ch);
                        }
                    }
                    kind::TEXT_MESSAGE => {
                        let Ok(t) = proto::TextMessage::decode(body.as_slice()) else { continue };
                        let text = html_to_text(t.message.as_deref().unwrap_or(""));
                        let actor = t.actor.and_then(|a| w.users.get(&a)).map(|u| u.name.clone()).unwrap_or_else(|| "Server".into());
                        let private = t.channel_id.is_empty() && t.tree_id.is_empty();
                        let ch = t.channel_id.first().or(t.tree_id.first()).copied().unwrap_or_else(|| w.my_channel());
                        let me = w.my_name();
                        let id = w.next_id();
                        let m = MessageInfo {
                            id,
                            sender_id: t.actor.map(|a| a.to_string()).unwrap_or_default(),
                            sender: actor,
                            ts_ms: time::now_ms(),
                            mentions_me: private || (!me.is_empty() && text.to_lowercase().contains(&me.to_lowercase())),
                            text: if private { format!("(private) {text}") } else { text },
                            ..Default::default()
                        };
                        let mention = m.mentions_me;
                        w.push(ch, m);
                        if w.open != Some(ch) {
                            let e = w.unread.entry(ch).or_insert((false, 0));
                            e.0 = true;
                            if mention { e.1 += 1; }
                            dirty = true;
                        }
                        send_timeline(ctx, &w, ch);
                    }
                    kind::PERMISSION_DENIED => {
                        let p = proto::PermissionDenied::decode(body.as_slice()).unwrap_or_default();
                        let why = p.reason.filter(|r| !r.is_empty()).unwrap_or_else(|| "permission denied".into());
                        ctx.notice(format!("Mumble: {why}"));
                    }
                    _ => {}
                }
                if synced && dirty && frx.is_empty() {
                    publish(&w, saved);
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
                    match start_engine(&rt, want, &vtx).await {
                        Ok(e) => {
                            rt.engine = Some(e);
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
                rt.incoming(&plain);
                rt.last_udp = Some(Instant::now());
                if was != rt.udp_good() {
                    rt.report(ctx, String::new());
                }
            }
            p = vrx.recv() => {
                let Some((opus, last)) = p else { continue };
                if rt.engine.is_none() {
                    continue;
                }
                let pkt = voice::audio(rt.format, rt.seq, &opus, last);
                rt.seq += (zeux_voice::FRAME / 480) as u64;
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
                if let Some(e) = &rt.engine {
                    let mut users: Vec<String> = e.speaking().iter().map(|s| s.to_string()).collect();
                    users.sort();
                    let now = (users, e.talking());
                    if now != rt.talking {
                        rt.talking = now.clone();
                        ctx.send(Event::Talking { account: ctx.id.clone(), users: now.0, me: now.1 });
                    }
                }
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
                    AccountCommand::Logout => {
                        let _ = wr.shutdown().await;
                        ctx.forget();
                        return End::Stop;
                    }
                    AccountCommand::Open { room } => {
                        let Ok(ch) = room.parse::<u32>() else { continue };
                        let mut w = world.lock().unwrap();
                        w.open = Some(ch);
                        if w.unread.remove(&ch).is_some() {
                            publish(&w, saved);
                        }
                        send_timeline(ctx, &w, ch);
                    }
                    AccountCommand::MarkRead { rooms } => {
                        let mut w = world.lock().unwrap();
                        let mut any = false;
                        for ch in rooms.iter().filter_map(|r| r.parse::<u32>().ok()) {
                            any |= w.unread.remove(&ch).is_some();
                        }
                        if any {
                            publish(&w, saved);
                        }
                    }
                    AccountCommand::Mute { rooms, muted } => {
                        let mut w = world.lock().unwrap();
                        for ch in rooms.iter().filter_map(|r| r.parse::<u32>().ok()) {
                            if muted { w.muted.insert(ch); } else { w.muted.remove(&ch); }
                        }
                        save_muted(&ctx.dir, &w.muted);
                        publish(&w, saved);
                    }
                    AccountCommand::Send { room, text, .. } => {
                        let Ok(ch) = room.parse::<u32>() else { continue };
                        let msg = proto::TextMessage { channel_id: vec![ch], message: Some(text_to_html(&text)), ..Default::default() };
                        if let Err(e) = wr.write_all(&proto::frame(kind::TEXT_MESSAGE, &msg)).await {
                            return End::Retry(format!("send: {e}"));
                        }
                        // the server doesn't echo our own messages
                        let mut w = world.lock().unwrap();
                        let (me, sid) = (w.my_name(), w.me.map(|s| s.to_string()).unwrap_or_default());
                        let id = w.next_id();
                        w.push(ch, MessageInfo { id, sender_id: sid, sender: me, ts_ms: time::now_ms(), text, own: true, ..Default::default() });
                        send_timeline(ctx, &w, ch);
                    }
                    AccountCommand::Join { channel } => {
                        let Ok(ch) = channel.parse::<u32>() else { continue };
                        let me = world.lock().unwrap().me;
                        let u = proto::UserState { session: me, channel_id: Some(ch), ..Default::default() };
                        if let Err(e) = wr.write_all(&proto::frame(kind::USER_STATE, &u)).await {
                            return End::Retry(format!("send: {e}"));
                        }
                    }
                    AccountCommand::ExportIdentity { path } => match export_identity(&ctx.dir, Path::new(&path), "") {
                        Ok(()) => ctx.notice(format!("Certificate saved to {path}")),
                        Err(e) => ctx.notice(format!("Export failed: {e}")),
                    },
                    AccountCommand::ImportIdentity { path, password } => match import_identity(&ctx.dir, Path::new(&path), &password) {
                        Ok(()) => {
                            ctx.notice("Certificate imported: reconnecting with it");
                            return End::Retry("reconnecting with the new certificate".into());
                        }
                        Err(e) => ctx.notice(format!("Import failed: {e}")),
                    },
                    AccountCommand::Voice { on } => {
                        want.on = on;
                        let me = world.lock().unwrap().me;
                        if on && rt.engine.is_none() {
                            match start_engine(&rt, want, &vtx).await {
                                Ok(e) => rt.engine = Some(e),
                                Err(e) => {
                                    want.on = false;
                                    rt.report(ctx, e);
                                    continue;
                                }
                            }
                        } else if !on {
                            rt.engine = None;
                            if rt.talking != (Vec::new(), false) {
                                rt.talking = (Vec::new(), false);
                                ctx.send(Event::Talking { account: ctx.id.clone(), users: Vec::new(), me: false });
                            }
                        }
                        if let Err(e) = wr.write_all(&self_state(me, want, rt.engine.is_some())).await {
                            return End::Retry(format!("send: {e}"));
                        }
                        rt.report(ctx, String::new());
                    }
                    AccountCommand::SelfState { mute, deaf } => {
                        want.mute = mute;
                        want.deaf = deaf;
                        if let Some(e) = &rt.engine {
                            e.set_muted(mute);
                            e.set_deafened(deaf);
                            let me = world.lock().unwrap().me;
                            if let Err(e) = wr.write_all(&self_state(me, want, true)).await {
                                return End::Retry(format!("send: {e}"));
                            }
                        }
                    }
                    AccountCommand::Ptt(down) => {
                        if let Some(e) = &rt.engine {
                            e.set_ptt(down);
                        }
                    }
                    AccountCommand::VoiceConfig(c) => {
                        let devices_changed = c.input != want.config.input || c.output != want.config.output;
                        want.config = c;
                        if let Some(e) = &rt.engine {
                            e.set_settings(rt.settings(&want.config));
                        }
                        if devices_changed && rt.engine.is_some() {
                            rt.engine = None;
                            match start_engine(&rt, want, &vtx).await {
                                Ok(e) => rt.engine = Some(e),
                                Err(e) => {
                                    want.on = false;
                                    let me = world.lock().unwrap().me;
                                    let _ = wr.write_all(&self_state(me, want, false)).await;
                                    rt.report(ctx, e);
                                }
                            }
                        }
                    }
                    AccountCommand::React { .. } | AccountCommand::LoadOlder { .. } | AccountCommand::E2ee(_) | AccountCommand::StartChat { .. } | AccountCommand::AnswerInvite { .. }
                    | AccountCommand::Media { .. }
                    | AccountCommand::Avatar { .. }
                    | AccountCommand::SaveMedia { .. }
                    | AccountCommand::SendFile { .. }
                    | AccountCommand::Preview { .. }
                    | AccountCommand::StreamUrl { .. } => {}
                }
            }
        }
    }
}

fn send_timeline(ctx: &Ctx, w: &World, ch: u32) {
    let messages = w.history.get(&ch).cloned().unwrap_or_default();
    ctx.send(Event::Timeline { account: ctx.id.clone(), room: ch.to_string(), messages, at_start: true });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_round_trip() {
        assert_eq!(html_to_text("hi <b>there</b><br>a &lt;3 &amp; b"), "hi there\na <3 & b");
        assert_eq!(html_to_text("<p>one</p><p>two</p>"), "one\ntwo");
        assert_eq!(html_to_text("x &#128512; &#x41; &bogus; &"), "x 😀 A &bogus; &");
        assert_eq!(text_to_html("a<b>&\"\nc"), "a&lt;b&gt;&amp;&quot;<br>c");
        assert_eq!(html_to_text(&text_to_html("<tag> & \"quote\"\nline")), "<tag> & \"quote\"\nline");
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
        let saved = Saved { host: "voice.example.net".into(), port: DEFAULT_PORT, ..Default::default() };
        let s = w.snapshot(&saved);
        let names: Vec<(&str, i32)> = s.channels.iter().map(|c| (c.name.as_str(), c.depth)).collect();
        assert_eq!(names, vec![("Root", 0), ("Lobby", 1), ("Games", 2), ("AFK", 1)]);
        assert_eq!(s.channels[2].users.len(), 1);
        assert!(s.channels[2].users[0].is_me);
        assert_eq!(s.default_channel, 2);
        assert_eq!(s.meta, "mumble://voice.example.net · 1 online");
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
