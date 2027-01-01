//! Logins from KeePassXC, over the protocol it has for browser add-ons (its Settings → Browser
//! Integration has to be on), where there's no better way (src/secrets.rs, on Linux): JSON in NaCl boxes, over a local socket (Linux) or pipe (Windows).
//! <https://github.com/keepassxreboot/keepassxc-browser/blob/develop/keepassxc-protocol.md>
//!
//! The first time, KeePassXC asks the user to let Zeux in and gives that a name; the pair of it is
//! kept in Zeux's folder (`keepassxc.json`). KeePassXC asks again before it hands out an entry,
//! unless told to remember. Zeux keeps no password.

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use crate::logins::Login;
use crypto_box::aead::{Aead, AeadCore, OsRng};
use crypto_box::{PublicKey, SalsaBox, SecretKey};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::time::Duration;

/// What went wrong, for the user.
pub type Result<T> = std::result::Result<T, String>;

trait Wire: Read + Write + Send {}
impl<T: Read + Write + Send> Wire for T {}

const NAME: &str = "org.keepassxc.KeePassXC.BrowserServer";

/// Where KeePassXC listens, if it does.
#[cfg(unix)]
fn place() -> Option<PathBuf> {
    // (tests have their own)
    if let Some(p) = std::env::var_os("ZEUX_KEEPASSXC") {
        return Some(PathBuf::from(p)).filter(|p| p.exists());
    }
    let dir = std::env::var_os(if cfg!(target_os = "macos") { "TMPDIR" } else { "XDG_RUNTIME_DIR" }).map(PathBuf::from)?;
    [dir.join("app/org.keepassxc.KeePassXC").join(NAME), dir.join(NAME)].into_iter().find(|p| p.exists())
}

#[cfg(windows)]
fn place() -> Option<PathBuf> {
    let user = std::env::var("USERNAME").ok()?;
    let name = format!("{NAME}_{user}");
    // (looking a pipe up by its name would connect to it)
    let there = std::fs::read_dir(r"\\.\pipe\").ok()?.flatten().any(|e| e.file_name().to_string_lossy() == name);
    there.then(|| PathBuf::from(format!(r"\\.\pipe\{name}")))
}

/// The user let Zeux in this way before, so it asks for no name any longer.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn met() -> bool {
    there() && !known().is_empty()
}

/// KeePassXC is running with its browser integration on.
pub fn there() -> bool {
    place().is_some()
}

fn connect() -> Result<Box<dyn Wire>> {
    let gone = "KeePassXC isn't running, or its browser integration is off (Settings → Browser Integration there).";
    let place = place().ok_or(gone)?;
    #[cfg(unix)]
    let wire = {
        let s = std::os::unix::net::UnixStream::connect(place).map_err(|_| gone)?;
        // (the user may have to unlock the database, or read what it asks)
        s.set_read_timeout(Some(Duration::from_secs(120))).map_err(|e| e.to_string())?;
        s
    };
    #[cfg(windows)]
    let wire = std::fs::OpenOptions::new().read(true).write(true).open(place).map_err(|_| gone)?;
    Ok(Box::new(wire))
}

/// How KeePassXC knows Zeux again: the name the user gave, and a key.
#[derive(Clone, Debug, PartialEq)]
struct Known {
    /// Of which database.
    hash: String,
    id: String,
    key: String,
}

fn known_file() -> Option<PathBuf> {
    Some(crate::prefs::config_dir()?.join("keepassxc.json"))
}

fn read_known(text: &str) -> Vec<Known> {
    let v: Value = serde_json::from_str(text).unwrap_or_default();
    let of = |v: &Value| Some(Known { hash: v["hash"].as_str()?.into(), id: v["id"].as_str()?.into(), key: v["key"].as_str()?.into() });
    v.as_array().into_iter().flatten().filter_map(of).collect()
}

fn known() -> Vec<Known> {
    known_file().and_then(|f| std::fs::read_to_string(f).ok()).map(|t| read_known(&t)).unwrap_or_default()
}

fn write_known(all: &[Known]) -> std::io::Result<()> {
    let Some(f) = known_file() else { return Ok(()) };
    let v: Vec<Value> = all.iter().map(|k| json!({"hash": k.hash, "id": k.id, "key": k.key})).collect();
    let new = f.with_extension("json.new");
    let _ = std::fs::remove_file(&new);
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o.open(&new)?.write_all(Value::from(v).to_string().as_bytes())?;
    std::fs::rename(new, f)
}

pub const NOTHING: &str = "KeePassXC has no entry for this server (it looks at an entry's URL).";

/// What KeePassXC says when it won't, by its number (its `BrowserMessageBuilder`).
fn refusal(code: &str, text: &str) -> String {
    match code {
        "1" => "The database in KeePassXC is locked: unlock it there, then try again.".into(),
        // (the user closed its window, or said no there)
        "6" => "Cancelled in KeePassXC.".into(),
        "15" => NOTHING.into(),
        _ if !text.is_empty() => format!("KeePassXC: {text}"),
        _ => "KeePassXC refused.".into(),
    }
}

/// Numbers (and yes or no) come as text or not, by version.
fn text_of(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        v => v.to_string(),
    }
}

/// `nonce` + 1, which an answer has (little-endian, as libsodium counts).
fn next(nonce: &[u8]) -> Vec<u8> {
    let mut carry = 1u16;
    nonce
        .iter()
        .map(|b| {
            carry += u16::from(*b);
            let b = carry as u8;
            carry >>= 8;
            b
        })
        .collect()
}

struct Talk {
    wire: Box<dyn Wire>,
    /// What came and isn't a whole message yet.
    buf: Vec<u8>,
    client: String,
    keys: SalsaBox,
    own: PublicKey,
}

/// The first whole JSON value of `buf`, taken out of it. (They follow each other with nothing
/// between them.)
fn take(buf: &mut Vec<u8>) -> Option<Value> {
    let mut s = serde_json::Deserializer::from_slice(buf).into_iter::<Value>();
    let v = s.next()?.ok()?;
    let used = s.byte_offset();
    buf.drain(..used);
    Some(v)
}

fn read(wire: &mut dyn Wire, buf: &mut Vec<u8>) -> Result<Value> {
    loop {
        if let Some(v) = take(buf) {
            return Ok(v);
        }
        let mut b = [0; 16 * 1024];
        match wire.read(&mut b) {
            Ok(0) => return Err("KeePassXC hung up.".into()),
            Ok(n) if buf.len() + n > 4 << 20 => return Err("KeePassXC said too much.".into()),
            Ok(n) => buf.extend_from_slice(&b[..n]),
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => return Err("KeePassXC didn't answer.".into()),
            Err(e) => return Err(format!("KeePassXC: {e}")),
        }
    }
}

impl Talk {
    /// Says hello: both sides make keys for this conversation.
    fn start(mut wire: Box<dyn Wire>) -> Result<Talk> {
        let secret = SecretKey::generate(&mut OsRng);
        let own = secret.public_key();
        let client = B64.encode(SalsaBox::generate_nonce(&mut OsRng));
        let nonce = B64.encode(SalsaBox::generate_nonce(&mut OsRng));
        let hello = json!({"action": "change-public-keys", "publicKey": B64.encode(own.as_bytes()), "nonce": nonce, "clientID": client});
        wire.write_all(hello.to_string().as_bytes()).map_err(|e| format!("KeePassXC: {e}"))?;
        let mut buf = Vec::new();
        let theirs = loop {
            let v = read(&mut *wire, &mut buf)?;
            if v["action"] == "change-public-keys" {
                break v;
            }
        };
        let key: [u8; 32] = theirs["publicKey"].as_str().and_then(|k| B64.decode(k).ok()).and_then(|k| k.try_into().ok()).ok_or_else(|| refusal(&text_of(&theirs["errorCode"]), &text_of(&theirs["error"])))?;
        Ok(Talk { wire, buf, client, keys: SalsaBox::new(&PublicKey::from(key), &secret), own })
    }

    fn ask(&mut self, action: &str, mut message: Value) -> std::result::Result<Value, (String, String)> {
        let own = |e: String| (String::new(), e);
        message["action"] = action.into();
        let nonce = SalsaBox::generate_nonce(&mut OsRng);
        let boxed = self.keys.encrypt(&nonce, message.to_string().as_bytes()).map_err(|_| own("It couldn't be encrypted.".into()))?;
        // (a locked database comes up to be unlocked)
        let out = json!({"action": action, "message": B64.encode(boxed), "nonce": B64.encode(nonce), "clientID": self.client, "triggerUnlock": "true"});
        self.wire.write_all(out.to_string().as_bytes()).map_err(|e| own(format!("KeePassXC: {e}")))?;
        loop {
            let v = read(&mut *self.wire, &mut self.buf).map_err(own)?;
            // (it also says when a database is locked or unlocked)
            if v["action"] != action {
                continue;
            }
            let code = text_of(&v["errorCode"]);
            if !code.is_empty() || !v["error"].is_null() {
                return Err((code.clone(), refusal(&code, &text_of(&v["error"]))));
            }
            let part = |k: &str| v[k].as_str().and_then(|s| B64.decode(s).ok()).unwrap_or_default();
            let (message, answer) = (part("message"), part("nonce"));
            if answer != next(&nonce) {
                return Err(own("KeePassXC's answer belongs to another question.".into()));
            }
            let open = self.keys.decrypt(answer.as_slice().into(), message.as_slice()).ok().and_then(|m| serde_json::from_slice::<Value>(&m).ok());
            return open.ok_or_else(|| own("KeePassXC's answer couldn't be read.".into()));
        }
    }

    /// Known to the open database: from before, or now, with the user's yes. KeePassXC then wants
    /// a name for Zeux, and takes none from us: `naming` is called before it asks.
    fn introduce(&mut self, naming: &dyn Fn()) -> Result<Known> {
        let hash = match self.ask("get-databasehash", json!({})) {
            Ok(v) => text_of(&v["hash"]),
            Err((_, e)) => return Err(e),
        };
        let mut all = known();
        if let Some(k) = all.iter().find(|k| k.hash == hash)
            && self.ask("test-associate", json!({"id": k.id, "key": k.key})).is_ok()
        {
            return Ok(k.clone());
        }
        // (the key it knows Zeux by from now on; the secret half is never asked for)
        let key = B64.encode(SecretKey::generate(&mut OsRng).public_key().as_bytes());
        naming();
        let v = self.ask("associate", json!({"key": B64.encode(self.own.as_bytes()), "idKey": key})).map_err(|e| e.1)?;
        let new = Known { hash: hash.clone(), id: text_of(&v["id"]), key };
        if new.id.is_empty() {
            return Err("KeePassXC didn't let Zeux in.".into());
        }
        all.retain(|k| k.hash != hash);
        all.push(new.clone());
        write_known(&all).map_err(|e| format!("Couldn't keep KeePassXC's permission: {e}"))?;
        Ok(new)
    }
}

fn login(v: &Value) -> Login {
    let more = v["stringFields"].as_array().into_iter().flatten().filter_map(Value::as_object).flatten();
    Login {
        name: text_of(&v["name"]),
        user: text_of(&v["login"]),
        password: text_of(&v["password"]),
        code: text_of(&v["totp"]),
        more: more.map(|(k, v)| (k.trim_start_matches("KPH:").trim().to_string(), text_of(v))).collect(),
        ..Default::default()
    }
}

/// The entries for the first of these sites that has any (none: no site has). Waits for the user,
/// so not on the UI thread. `naming`: KeePassXC is about to ask for a name for Zeux.
pub fn logins(sites: &[String], naming: &dyn Fn()) -> Result<Vec<Login>> {
    let mut talk = Talk::start(connect()?)?;
    let me = talk.introduce(naming)?;
    let mut why = None;
    for site in sites {
        let asked = std::time::Instant::now();
        let said = talk.ask("get-logins", json!({"url": site, "submitUrl": site, "keys": [{"id": me.id, "key": me.key}]}));
        match said {
            Ok(v) => {
                let all: Vec<Login> = v["entries"].as_array().into_iter().flatten().map(login).collect();
                if !all.is_empty() {
                    return Ok(all);
                }
            }
            Err((code, _)) if code == "15" => {}
            Err((_, e)) => {
                why = Some(e);
                continue;
            }
        }
        // (nothing: at once when it has none, later when the user denied what it has; a "no" for
        // one of these sites is for all of them)
        if asked.elapsed() > Duration::from_secs(1) {
            return Err(refusal("6", ""));
        }
    }
    why.map_or(Ok(vec![]), Err)
}

/// Puts a new entry for `site` into the open database. Not on the UI thread either.
pub fn save(site: &str, user: &str, password: &str, naming: &dyn Fn()) -> Result<()> {
    let mut talk = Talk::start(connect()?)?;
    let me = talk.introduce(naming)?;
    talk.ask("set-login", json!({"url": site, "submitUrl": site, "id": me.id, "login": user, "password": password, "group": "", "groupUuid": "", "uuid": ""})).map(drop).map_err(|e| e.1)
}

/// An address without its scheme, port and page.
pub fn host(address: &str) -> &str {
    let a = address.trim();
    let a = a.split_once("://").map_or(a, |x| x.1).split(['/', '?', '#']).next().unwrap_or("");
    a.rsplit_once(':').filter(|x| x.1.bytes().all(|b| b.is_ascii_digit())).map_or(a, |x| x.0)
}

/// An entry with this URL is for the site: it's that host's, or its domain's (as KeePassXC has it
/// for browsers).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn fits(url: &str, site: &str) -> bool {
    let (url, site) = (host(url).to_ascii_lowercase(), host(site).to_ascii_lowercase());
    !url.is_empty() && (url == site || (url.contains('.') && site.ends_with(&format!(".{url}"))))
}

/// The domain a server belongs to ("example.org" for "voice.example.org"); a number has none.
/// (By the shape of the name, without a list of every registry: "co.uk" and its like are seen by
/// how short they are.)
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn domain(host: &str) -> Option<String> {
    let parts: Vec<&str> = host.split('.').filter(|p| !p.is_empty()).collect();
    if parts.iter().all(|p| p.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    let n = parts.len();
    let take = if n >= 2 && parts[n - 1].len() == 2 && parts[n - 2].len() <= 3 { 3 } else { 2 };
    (n >= take).then(|| parts[n - take..].join("."))
}

/// An entry with this URL and title may be meant for the server, without being under its name:
/// another name of the same domain ("matrix.example.org" for "example.org"), or one the title
/// speaks of. Good enough to offer, never to fill in unasked.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn near(url: &str, title: &str, server: &str) -> bool {
    let (url, server, title) = (host(url).to_ascii_lowercase(), host(server).to_ascii_lowercase(), title.to_lowercase());
    let Some(d) = domain(&server) else { return !server.is_empty() && title.contains(&server) };
    let name = d.split('.').next().unwrap_or_default();
    url == d || url.ends_with(&format!(".{d}")) || title.contains(&d) || title.split(|c: char| !c.is_alphanumeric() && c != '-').any(|w| w == name && w.len() > 3)
}

/// The sites an entry for this server may have as its URL, the likeliest first. `also`: another
/// name the server has (where its domain says it is).
pub fn sites(protocol: &str, server: &str, also: Option<&str>) -> Vec<String> {
    let whole = server.trim();
    let whole = whole.split_once("://").map_or(whole, |x| x.1).split(['/', '?', '#']).next().unwrap_or("");
    let host = host(server);
    let mut v = vec![];
    if !host.is_empty() && protocol == "mumble" {
        // (KeePassXC wants the same kind of address, and the port where the entry's has one)
        for name in [host.to_string(), format!("mumble.{host}"), format!("voice.{host}")] {
            let port = whole.strip_prefix(host).filter(|p| !p.is_empty()).unwrap_or(":64738");
            v.extend([format!("https://{name}"), format!("mumble://{name}"), format!("https://{name}{port}"), format!("mumble://{name}{port}")]);
        }
    } else if !host.is_empty() {
        v.push(format!("https://{host}"));
        v.extend(also.map(|a| format!("https://{a}")));
        if protocol == "matrix" {
            // (its usual name, where its pages for signing in are, and the app most people know it by)
            v.extend(["matrix", "account", "chat"].map(|n| format!("https://{n}.{host}")));
            v.push("https://app.element.io".into());
        }
    }
    let mut seen = std::collections::HashSet::new();
    v.retain(|s| seen.insert(s.clone()));
    v
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::net::UnixStream;

    #[test]
    fn small_things() {
        assert_eq!(next(&[255, 255, 0]), [0, 0, 1]);
        assert_eq!(next(&[1, 2]), [2, 2]);
        let mut buf = br#"{"a":1}{"b":"}"}{"c"#.to_vec();
        assert_eq!((take(&mut buf), take(&mut buf), take(&mut buf)), (Some(json!({"a": 1})), Some(json!({"b": "}"})), None));
        assert_eq!(buf, br#"{"c"#);
        assert_eq!(sites("matrix", "a.org", None)[..3], ["https://a.org", "https://matrix.a.org", "https://account.a.org"]);
        assert_eq!(sites("matrix", "a.org", Some("matrix.a.org"))[..3], ["https://a.org", "https://matrix.a.org", "https://account.a.org"]);
        assert_eq!(sites("matrix", "a.org", Some("b.net"))[..2], ["https://a.org", "https://b.net"]);
        assert_eq!(sites("irc", "irc.libera.chat:6697", None), ["https://irc.libera.chat"]);
        assert_eq!(sites("stoat", "https://stoat.chat/x", None), ["https://stoat.chat"]);
        assert!(sites("stoat", " ", None).is_empty());
        assert_eq!(sites("mumble", "a.org:7000", None)[..5], ["https://a.org", "mumble://a.org", "https://a.org:7000", "mumble://a.org:7000", "https://mumble.a.org"]);
        assert!(sites("mumble", "a.org", None).contains(&"mumble://a.org:64738".to_string()));
        assert_eq!((domain("voice.a.org").as_deref(), domain("a.org").as_deref(), domain("x.a.co.uk").as_deref()), (Some("a.org"), Some("a.org"), Some("a.co.uk")));
        assert_eq!((domain("192.168.1.2"), domain("localhost")), (None, None));
        assert!(near("https://git.studio.org", "", "voice.studio.org") && near("", "Studio Mumble", "voice.studio.org") && near("", "voice at 10.0.0.2", "10.0.0.2"));
        assert!(!near("https://x.org", "x", "voice.studio.org") && !near("https://a.co.uk", "", "b.co.uk") && !near("", "", "") && !near("", "The chat", "chat.the.org"));
        assert!(fits("https://matrix.org/login", "https://matrix.org") && fits("Matrix.org", "https://account.matrix.org"));
        assert!(!fits("https://account.matrix.org", "https://matrix.org") && !fits("org", "https://matrix.org") && !fits("", "https://matrix.org") && !fits("atrix.org", "https://matrix.org"));
        let known = read_known(r#"[{"hash":"h","id":"Zeux","key":"k"},{"id":"no hash"}]"#);
        assert_eq!(known, [Known { hash: "h".into(), id: "Zeux".into(), key: "k".into() }]);
        assert!(read_known("not json").is_empty());
    }

    /// KeePassXC's side of a conversation: one hello, then an answer to each question.
    fn keepassxc(mut wire: UnixStream, answer: impl Fn(&Value) -> Value) {
        let (secret, mut buf) = (SecretKey::generate(&mut OsRng), Vec::new());
        let hello = read(&mut wire, &mut buf).unwrap();
        let theirs: [u8; 32] = B64.decode(hello["publicKey"].as_str().unwrap()).unwrap().try_into().unwrap();
        let keys = SalsaBox::new(&PublicKey::from(theirs), &secret);
        // (it says other things too)
        wire.write_all(br#"{"action":"database-unlocked"}"#).unwrap();
        let v = json!({"action": "change-public-keys", "publicKey": B64.encode(secret.public_key().as_bytes()), "success": "true"});
        wire.write_all(v.to_string().as_bytes()).unwrap();
        while let Ok(q) = read(&mut wire, &mut buf) {
            let nonce = B64.decode(q["nonce"].as_str().unwrap()).unwrap();
            let m = keys.decrypt(nonce.as_slice().into(), B64.decode(q["message"].as_str().unwrap()).unwrap().as_slice()).unwrap();
            let a = answer(&serde_json::from_slice(&m).unwrap());
            let v = if a["errorCode"].is_null() {
                let nonce = next(&nonce);
                let m = keys.encrypt(nonce.as_slice().into(), a.to_string().as_bytes()).unwrap();
                json!({"action": q["action"], "message": B64.encode(m), "nonce": B64.encode(nonce)})
            } else {
                json!({"action": q["action"], "errorCode": a["errorCode"], "error": a["error"]})
            };
            wire.write_all(v.to_string().as_bytes()).unwrap();
        }
    }

    #[test]
    fn a_conversation() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let t = std::thread::spawn(move || {
            keepassxc(theirs, |q| match q["action"].as_str().unwrap() {
                "get-logins" if q["url"] == "https://matrix.org" => json!({"count": 1, "entries": [{"name": "Matrix", "login": "ana", "password": "pw", "stringFields": [{"KPH: recovery key": "EsT"}]}]}),
                "get-logins" => json!({"errorCode": "15", "error": "No logins found"}),
                _ => json!({"errorCode": 1, "error": "Database not opened"}),
            })
        });
        let mut talk = Talk::start(Box::new(ours)).unwrap();
        let v = talk.ask("get-logins", json!({"url": "https://matrix.org"})).unwrap();
        assert_eq!(login(&v["entries"][0]), Login { name: "Matrix".into(), user: "ana".into(), password: "pw".into(), code: "".into(), more: vec![("recovery key".into(), "EsT".into())], ..Default::default() });
        assert_eq!(talk.ask("get-logins", json!({"url": "https://x.org"})).unwrap_err().0, "15");
        assert!(talk.ask("get-databasehash", json!({})).unwrap_err().1.contains("locked"));
        drop(talk);
        t.join().unwrap();
    }
}
