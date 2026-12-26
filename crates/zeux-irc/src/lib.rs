//! IRC for Zeux, as a plugin (docs/PLAN.md §9.1): an account is a nickname on one network,
//! shown as a server with its channels; people you talk with are direct messages.
//!
//! - `proto`: the lines; `world`: what is known of the network, and what each line and
//!   command does to it; here: the connection, kept up and made again when it drops.
//! - TLS, with the system's certificate authorities. `irc://host` asks for a connection in the
//!   clear; passwords don't go over one, except to this computer.
//! - A password signs in with SASL PLAIN. It is in `account.toml` in the account's folder,
//!   which only you can read.
//! - IRC keeps nothing: what was said before you came is only there if the network has
//!   `draft/chathistory`, and what isn't goes when Zeux closes.

mod proto;
mod world;

use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_rustls::rustls;
use zeux_plugin::*;

use world::{Saved, SavedChannel, Turn, World};

const FILE: &str = "account.toml";
/// Lines that may go at once, and how often another one may: networks throw out who is faster.
const BURST: f32 = 6.0;
const EVERY: f32 = 0.8;
/// Quiet for this long: it's asked whether it's there. For as long again: it isn't.
const QUIET: Duration = Duration::from_secs(75);
/// A connection has this long to open, and then to sign in.
const PATIENCE: Duration = Duration::from_secs(30);
/// What the UI is shown again waits this long for more to come.
const GAP: Duration = Duration::from_millis(120);

pub struct Irc;

impl Connector for Irc {
    fn protocol(&self) -> &'static str {
        "irc"
    }

    // (Zeux reads them from plugin.toml)
    fn capabilities(&self) -> Capabilities {
        Capabilities::default()
    }

    fn run(&self, ctx: Ctx, start: Start, rx: Commands) -> BoxFuture {
        Box::pin(run(ctx, start, rx))
    }
}

/// `host`, `host:port`, `[::1]:port`, `ircs://…`, or `irc://…` for no encryption.
fn server(s: &str) -> Result<(String, u16, bool), String> {
    let s = s.trim().trim_end_matches('/');
    let (s, tls) = match s.split_once("://") {
        Some(("irc", r)) => (r, false),
        Some(("ircs", r)) => (r, true),
        Some((k, _)) => return Err(format!("{k}:// isn't an IRC address")),
        None => (s, true),
    };
    let usual = if tls { 6697 } else { 6667 };
    let (host, port) = match s.strip_prefix('[').and_then(|r| r.split_once(']')) {
        Some((h, p)) => (h, p.strip_prefix(':')),
        None if s.matches(':').count() == 1 => s.split_once(':').map(|(h, p)| (h, Some(p))).unwrap_or((s, None)),
        None => (s, None),
    };
    if host.is_empty() || host.contains(char::is_whitespace) {
        return Err("that isn't a server's address".into());
    }
    let port = match port {
        // (some write a TLS port with a +)
        Some(p) => p.trim_start_matches('+').parse().map_err(|_| format!("{p} isn't a port"))?,
        None => usual,
    };
    Ok((host.into(), port, tls))
}

fn from_login(req: LoginRequest) -> Result<Saved, String> {
    let LoginRequest::Plugin { fields, .. } = req else { return Err("not an IRC sign-in".into()) };
    let get = |k: &str| fields.get(k).cloned().unwrap_or_default();
    let (host, port, tls) = server(&get("server").0)?;
    let nick = get("nick").0;
    if nick.is_empty() || !nick.chars().all(proto::in_nick) || nick.starts_with(|c: char| c.is_ascii_digit() || c == '-') {
        return Err("a nickname is letters, digits and _-[]{}|^`, and doesn't start with a digit".into());
    }
    let (password, server_password) = (get("password"), get("server_password"));
    let here = matches!(host.as_str(), "localhost" | "127.0.0.1" | "::1");
    if !tls && !here && !(password.0.is_empty() && server_password.0.is_empty()) {
        return Err("a password would go in the clear over irc://. Use the server's encrypted port".into());
    }
    let channels = get("channels").0.split([',', ' ']).filter(|c| !c.is_empty()).map(|c| SavedChannel { name: if c.starts_with(['#', '&']) { c.into() } else { format!("#{c}") }, ..Default::default() }).collect();
    Ok(Saved { host, port, tls, nick, account: get("account").0, password, server_password, channels, ..Default::default() })
}

fn load(dir: &Path) -> Result<Saved, String> {
    let s = std::fs::read_to_string(dir.join(FILE)).map_err(|e| e.to_string())?;
    // (the error would quote the line, and it can be the one with the password)
    toml::from_str(&s).map_err(|_| format!("{FILE} is damaged"))
}

/// Whole or not at all, and nobody else's to read.
fn save(dir: &Path, s: &Saved) -> std::io::Result<()> {
    use std::io::Write;
    let text = toml::to_string(s).map_err(std::io::Error::other)?;
    let tmp = dir.join("account.toml.new");
    let _ = std::fs::remove_file(&tmp);
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let mut f = o.open(&tmp)?;
    f.write_all(text.as_bytes())?;
    f.sync_all()?;
    std::fs::rename(tmp, dir.join(FILE))
}

trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Stream for T {}

fn tls() -> Result<tokio_rustls::TlsConnector, String> {
    static CONFIG: OnceLock<Option<Arc<rustls::ClientConfig>>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let mut roots = rustls::RootCertStore::empty();
            roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
            let b = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider())).with_safe_default_protocol_versions().ok()?;
            (!roots.is_empty()).then(|| Arc::new(b.with_root_certificates(roots).with_no_client_auth()))
        })
        .clone()
        .map(tokio_rustls::TlsConnector::from)
        .ok_or_else(|| "this system has no certificate authorities to check the server with".into())
}

async fn connect(host: String, port: u16, encrypted: bool) -> Result<Box<dyn Stream>, String> {
    let go = async {
        let tcp = TcpStream::connect((host.as_str(), port)).await.map_err(|e| format!("can't reach {host}:{port}: {e}"))?;
        let _ = tcp.set_nodelay(true);
        if !encrypted {
            return Ok(Box::new(tcp) as Box<dyn Stream>);
        }
        let name = rustls::pki_types::ServerName::try_from(host.clone()).map_err(|_| format!("{host} isn't a server's name"))?;
        let s = tls()?.connect(name, tcp).await.map_err(|e| format!("no encrypted connection to {host}:{port}: {e}"))?;
        Ok(Box::new(s) as Box<dyn Stream>)
    };
    tokio::time::timeout(PATIENCE, go).await.unwrap_or_else(|_| Err(format!("{host}:{port} doesn't answer")))
}

/// The lines as they come, until the connection ends or sends one no server would.
async fn read(mut from: impl AsyncRead + Unpin, to: mpsc::Sender<String>) {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];
    while let Ok(n @ 1..) = from.read(&mut chunk).await {
        for part in chunk[..n].split_inclusive(|b| *b == b'\n') {
            buf.extend_from_slice(part);
            if part.ends_with(b"\n") {
                if to.send(proto::decode(&buf)).await.is_err() {
                    return;
                }
                buf.clear();
            }
        }
        if buf.len() > 64 * 1024 {
            return;
        }
    }
}

/// What ends a wait or a connection, beside the network.
enum End {
    On,
    Off,
    Logout,
    /// Zeux closes.
    Closed,
}

/// Shows what changed, not more often than it's worth.
struct Screen {
    ctx: Ctx,
    status: Status,
    last: Instant,
}

impl Screen {
    fn status(&mut self, w: &World, s: Status) {
        self.status = s;
        self.account(w);
    }

    fn account(&self, w: &World) {
        let s = &w.saved;
        self.ctx.send(Event::Account(AccountInfo {
            id: self.ctx.id.clone(),
            protocol: "irc",
            handle: w.nick.clone(),
            display_name: w.nick.clone(),
            avatar: String::new(),
            server: s.host.clone(),
            status: self.status.clone(),
            note: format!("{}{}", w.network(), if s.tls { "" } else { " · not encrypted" }),
            off: s.off,
        }));
    }

    fn dirty(w: &World) -> bool {
        w.list || w.timeline || w.members || w.save
    }

    fn show(&mut self, w: &mut World) {
        for e in w.events.drain(..) {
            self.ctx.send(e);
        }
        if !Self::dirty(w) || self.last.elapsed() < GAP {
            return;
        }
        self.now(w);
    }

    fn now(&mut self, w: &mut World) {
        self.last = Instant::now();
        if std::mem::take(&mut w.save) {
            if let Err(e) = save(&self.ctx.dir, &w.saved) {
                self.ctx.notice(format!("IRC: this account's settings can't be saved: {e}"));
            }
            self.account(w);
        }
        if std::mem::take(&mut w.list) {
            self.ctx.send(w.servers());
        }
        if std::mem::take(&mut w.timeline) {
            w.shown().into_iter().for_each(|e| self.ctx.send(e));
        }
        if std::mem::take(&mut w.members) {
            w.people().into_iter().for_each(|e| self.ctx.send(e));
        }
    }
}

fn take(w: &mut World, cmd: Option<AccountCommand>) -> Option<End> {
    match cmd {
        None => Some(End::Closed),
        Some(AccountCommand::Logout) => Some(End::Logout),
        Some(AccountCommand::Connect { on, .. }) => Some(if on { End::On } else { End::Off }),
        Some(c) => {
            w.command(c);
            None
        }
    }
}

/// "Away" on IRC, for how you are in Zeux; it has nothing for invisible.
fn away(p: &Presence) -> Option<String> {
    match p.state.as_str() {
        "idle" | "dnd" => Some(if !p.status.trim().is_empty() { p.status.clone() } else if p.state == "dnd" { "Do not disturb".into() } else { "Away".into() }),
        _ => None,
    }
}

async fn run(ctx: Ctx, start: Start, mut rx: Commands) {
    let (saved, mut login) = match start {
        Start::Restore => match load(&ctx.dir) {
            Ok(s) => (s, false),
            Err(e) => {
                ctx.send(Event::Account(AccountInfo {
                    id: ctx.id.clone(),
                    protocol: "irc",
                    handle: String::new(),
                    display_name: "IRC".into(),
                    avatar: String::new(),
                    server: String::new(),
                    status: Status::Offline(format!("signed out: what was saved can't be read ({e})")),
                    note: String::new(),
                    off: false,
                }));
                while let Some(c) = rx.recv().await {
                    if let AccountCommand::Logout = c {
                        return ctx.forget();
                    }
                }
                return;
            }
        },
        Start::Login(req) => match from_login(req) {
            Ok(s) => (s, true),
            Err(error) => {
                ctx.send(Event::LoginFailed { protocol: "irc", error });
                return ctx.forget();
            }
        },
    };
    let mut w = World::new(ctx.id.clone(), saved);
    let mut screen = Screen { ctx: ctx.clone(), status: Status::Connecting, last: Instant::now() - GAP };
    let mut wait = Duration::from_secs(2);
    // why it isn't trying: turned off, or the network said no
    let mut stopped = w.saved.off.then(|| "turned off".to_string());
    loop {
        let end = match &stopped {
            Some(why) => {
                screen.status(&w, Status::Offline(why.clone()));
                screen.now(&mut w);
                idle(&mut w, &mut screen, &mut rx, None).await
            }
            None => {
                if !login {
                    screen.status(&w, Status::Connecting);
                    screen.now(&mut w);
                }
                let since = Instant::now();
                let (end, why) = session(&mut w, &mut screen, &mut rx, &mut login).await;
                w.lost();
                if login {
                    match end {
                        Some(End::Closed) => {}
                        _ => ctx.send(Event::LoginFailed { protocol: "irc", error: why }),
                    }
                    return ctx.forget();
                }
                match end {
                    Some(e) => e,
                    None if why.starts_with(REFUSED) => {
                        stopped = Some(why[REFUSED.len()..].into());
                        continue;
                    }
                    None => {
                        if since.elapsed() > Duration::from_secs(60) {
                            wait = Duration::from_secs(2);
                        }
                        screen.status(&w, Status::Offline(why));
                        screen.now(&mut w);
                        let e = idle(&mut w, &mut screen, &mut rx, Some(wait)).await;
                        wait = (wait * 2).min(Duration::from_secs(120));
                        e
                    }
                }
            }
        };
        match end {
            End::Closed => return,
            End::Logout => return ctx.forget(),
            End::On | End::Off => {
                let off = matches!(end, End::Off);
                if w.saved.off != off {
                    w.saved.off = off;
                    w.save = true;
                }
                stopped = off.then(|| "turned off".into());
            }
        }
    }
}

/// Not connected: commands still work on what is known. `wait`: for so long.
async fn idle(w: &mut World, screen: &mut Screen, rx: &mut Commands, wait: Option<Duration>) -> End {
    let until = tokio::time::Instant::now() + wait.unwrap_or(Duration::from_secs(u32::MAX as u64));
    loop {
        tokio::select! {
            _ = tokio::time::sleep_until(until), if wait.is_some() => return End::On,
            cmd = rx.recv() => if let Some(e) = take(w, cmd) { return e },
            _ = tokio::time::sleep(GAP), if Screen::dirty(w) => {}
        }
        screen.show(w);
    }
}

/// Marks a reason that trying again won't change.
const REFUSED: &str = "\0";

/// One connection, from opening it to its end: what ended it, if it was you, else why.
async fn session(w: &mut World, screen: &mut Screen, rx: &mut Commands, login: &mut bool) -> (Option<End>, String) {
    let opening = connect(w.saved.host.clone(), w.saved.port, w.saved.tls);
    tokio::pin!(opening);
    let stream = loop {
        tokio::select! {
            s = &mut opening => match s {
                Ok(s) => break s,
                Err(e) => return (None, e),
            },
            cmd = rx.recv() => match take(w, cmd) {
                Some(End::On) | None => {}
                Some(e) => return (Some(e), "cancelled".into()),
            },
            _ = tokio::time::sleep(GAP), if Screen::dirty(w) && !*login => {}
        }
        if !*login {
            screen.show(w);
        }
    };
    let (from, mut to) = tokio::io::split(stream);
    let (tx, mut lines) = mpsc::channel(256);
    let reader = tokio::spawn(read(from, tx));
    let _stop = Stop(reader.abort_handle());
    w.connected();
    let opened = Instant::now();
    let mut heard = Instant::now();
    let mut asked = false;
    let mut may = BURST;
    let mut counted = Instant::now();
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    let mut presence = watch_presence();
    let mut gone: Option<String> = None;
    let mut last_error = String::new();
    let (end, why) = loop {
        // what can go out now
        may = (may + counted.elapsed().as_secs_f32() / EVERY).min(BURST);
        counted = Instant::now();
        let mut text = String::new();
        for l in w.urgent.drain(..) {
            text += &(l + "\r\n");
        }
        while may >= 1.0 && w.ready {
            let Some(o) = w.out.pop_front() else { break };
            may -= 1.0;
            text += &(o.line + "\r\n");
            w.sent(o.message);
        }
        if !text.is_empty() {
            let write = async {
                to.write_all(text.as_bytes()).await?;
                to.flush().await
            };
            match tokio::time::timeout(PATIENCE, write).await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => break (None, format!("the connection dropped: {e}")),
                Err(_) => break (None, "the connection hangs".into()),
            }
        }
        if !*login {
            screen.show(w);
        }
        let more = w.ready && !w.out.is_empty();
        tokio::select! {
            l = lines.recv() => {
                let Some(l) = l else {
                    break (None, if last_error.is_empty() { "the connection closed".into() } else { last_error });
                };
                (heard, asked) = (Instant::now(), false);
                let Some(l) = proto::Line::parse(&l) else { continue };
                if l.command == "ERROR" {
                    last_error = l.last().to_string();
                }
                match w.line(l) {
                    Some(Turn::Ready) => {
                        if std::mem::take(login) {
                            w.save = true;
                            screen.ctx.send(Event::LoggedIn { account: screen.ctx.id.clone() });
                        }
                        screen.status(w, Status::Connected);
                        gone = away(&presence.borrow_and_update().of(&screen.ctx.id));
                        if let Some(t) = &gone {
                            w.urgent.push(proto::line(&["AWAY"], Some(t)));
                        }
                    }
                    Some(Turn::Refused(why)) => break (None, if *login { why } else { format!("{REFUSED}{why}") }),
                    None => {}
                }
            }
            cmd = rx.recv() => match take(w, cmd) {
                Some(End::On) | None => {}
                Some(e) => break (Some(e), "cancelled".into()),
            },
            Ok(()) = presence.changed(), if w.ready => {
                let now = away(&presence.borrow_and_update().of(&screen.ctx.id));
                if now != gone {
                    w.urgent.push(now.as_ref().map_or("AWAY".into(), |t| proto::line(&["AWAY"], Some(t))));
                    gone = now;
                }
            }
            _ = tokio::time::sleep(Duration::from_secs_f32(EVERY)), if more => {}
            _ = tokio::time::sleep(GAP), if Screen::dirty(w) && !*login => {}
            _ = tick.tick() => {
                w.tick();
                if !w.ready && opened.elapsed() > PATIENCE {
                    break (None, "the server doesn't let us in, or says why".into());
                }
                if heard.elapsed() > QUIET * 2 {
                    break (None, "the server stopped answering".into());
                }
                if heard.elapsed() > QUIET && !std::mem::replace(&mut asked, true) {
                    w.urgent.push("PING :zeux".into());
                }
            }
        }
    };
    if end.is_some() {
        // a goodbye, not waited for long
        let _ = tokio::time::timeout(Duration::from_millis(500), async {
            to.write_all(b"QUIT :\r\n").await?;
            to.shutdown().await
        })
        .await;
    }
    (end, why)
}

/// The reader ends with its connection.
struct Stop(tokio::task::AbortHandle);

impl Drop for Stop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        let s = |t: &str| server(t).ok();
        assert_eq!(s("irc.libera.chat"), Some(("irc.libera.chat".into(), 6697, true)));
        assert_eq!(s(" ircs://x.org:+7000/ "), Some(("x.org".into(), 7000, true)));
        assert_eq!(s("irc://localhost"), Some(("localhost".into(), 6667, false)));
        assert_eq!(s("[::1]:6667"), Some(("::1".into(), 6667, true)));
        for bad in ["", "https://x.org", "x.org:port", "a b"] {
            assert_eq!(s(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_password_never_goes_in_the_clear() {
        let req = |server: &str| LoginRequest::Plugin {
            protocol: "irc",
            method: "network".into(),
            fields: [("server", server), ("nick", "nn"), ("password", "pw"), ("channels", "#a, b")].map(|(k, v)| (k.to_string(), Secret(v.into()))).into(),
        };
        assert!(from_login(req("irc://x.org")).is_err());
        let s = from_login(req("x.org")).ok().unwrap();
        assert_eq!(s.channels.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["#a", "#b"]);
        assert!(from_login(req("irc://localhost")).is_ok());
    }

    #[test]
    fn saved_whole_and_private() {
        let dir = std::env::temp_dir().join(format!("zeux-irc-save-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = Saved { host: "x".into(), nick: "nn".into(), password: Secret("p\"w".into()), channels: vec![SavedChannel { name: "#a".into(), key: Secret("k".into()) }], ..Default::default() };
        s.notify.insert("#a".into(), "all".into());
        save(&dir, &s).unwrap();
        save(&dir, &s).unwrap();
        let l = load(&dir).ok().unwrap();
        assert_eq!((l.password.0.as_str(), l.channels[0].key.0.as_str(), l.notify["#a"].as_str()), ("p\"w", "k", "all"));
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(dir.join(FILE)).unwrap().permissions()) & 0o777, 0o600);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_manifest_is_right() {
        let m = manifest::Manifest::parse(include_str!("../plugin.toml"), Path::new("/p")).unwrap();
        assert_eq!((m.protocol.as_str(), m.login.len()), ("irc", 2));
        assert!(m.capabilities.start_chat && !m.capabilities.reactions);
        // every command it lists is one it does
        for c in &m.command {
            assert!(world::HELP.contains(&format!("/{}", c.name)) || c.name == "help", "{}", c.name);
        }
    }
}
