//! Logins from KeePassXC the way other programs on Linux get theirs: over the desktop's Secret
//! Service (D-Bus), which KeePassXC offers with its Settings → Secret Service Integration on. It
//! asks for no name for Zeux there, and for a yes only if it's set to. Without it, its way in for
//! browser add-ons is used (src/keepass.rs).
//! <https://specifications.freedesktop.org/secret-service/latest/>
//!
//! KeePassXC hands out what is in the group a database shares (Database Settings → Secret Service
//! Integration), an entry's fields as its attributes. Zeux keeps none of it.

use crate::keepass::{Result, fits, near};
use crate::logins::Login;
use std::collections::HashMap;
use std::sync::mpsc;
use std::time::Duration;
use zbus::MatchRule;
use zbus::blocking::{Connection, MessageIterator};
use zbus::zvariant::{DynamicType, OwnedObjectPath, OwnedValue, Value};

const AT: &str = "org.freedesktop.secrets";
const ROOT: &str = "/org/freedesktop/secrets";
const SERVICE: &str = "org.freedesktop.Secret.Service";
const COLLECTION: &str = "org.freedesktop.Secret.Collection";
const ITEM: &str = "org.freedesktop.Secret.Item";
const PROMPT: &str = "org.freedesktop.Secret.Prompt";

const NO: &str = "Cancelled in KeePassXC.";

/// A secret as it goes over the bus: its session, nothing for a plain one, the secret, its type.
type Sealed = (OwnedObjectPath, Vec<u8>, Vec<u8>, String);

fn bus() -> Option<Connection> {
    Connection::session().ok()
}

/// KeePassXC is what answers for secrets here. Asks only the bus itself, so it takes no time and
/// starts nothing.
pub fn there() -> bool {
    let Some(c) = bus() else { return false };
    let owner = |name: &str| {
        let m = c.call_method(Some("org.freedesktop.DBus"), "/org/freedesktop/DBus", Some("org.freedesktop.DBus"), "GetNameOwner", &name).ok()?;
        m.body().deserialize::<String>().ok()
    };
    owner(AT).is_some_and(|o| owner("org.keepassxc.KeePassXC.MainWindow") == Some(o))
}

fn said(e: impl std::fmt::Display) -> String {
    format!("KeePassXC: {e}")
}

struct Open {
    bus: Connection,
    session: OwnedObjectPath,
    /// The databases that are open, or were just unlocked.
    databases: Vec<OwnedObjectPath>,
}

impl Drop for Open {
    fn drop(&mut self) {
        // (ends a wait for a prompt nobody answered, too)
        let _ = self.bus.clone().close();
    }
}

impl Open {
    /// `None`: no database there shares anything.
    fn new() -> Result<Option<Open>> {
        let bus = bus().ok_or("There is no session bus to reach KeePassXC over.")?;
        let m = bus.call_method(Some(AT), ROOT, Some(SERVICE), "OpenSession", &("plain", Value::from(""))).map_err(said)?;
        let (_, session) = m.body().deserialize::<(OwnedValue, OwnedObjectPath)>().map_err(said)?;
        let mut o = Open { bus, session, databases: vec![] };
        let all: Vec<OwnedObjectPath> = o.get(ROOT, SERVICE, "Collections")?;
        if all.is_empty() {
            return Ok(None);
        }
        let locked = |p: &OwnedObjectPath| o.get::<bool>(p.as_str(), COLLECTION, "Locked").unwrap_or(true);
        let open: Vec<OwnedObjectPath> = all.iter().filter(|p| !locked(p)).cloned().collect();
        // (with one open, the others stay as the user left them)
        o.databases = if open.is_empty() { o.unlock(&all[..1])? } else { open };
        Ok(Some(o))
    }

    fn call<A: serde::Serialize + DynamicType>(&self, path: &str, interface: &str, method: &str, args: &A) -> Result<zbus::Message> {
        self.bus.call_method(Some(AT), path, Some(interface), method, args).map_err(said)
    }

    fn get<T: TryFrom<OwnedValue>>(&self, path: &str, interface: &str, name: &str) -> Result<T> {
        let m = self.call(path, "org.freedesktop.DBus.Properties", "Get", &(interface, name))?;
        let v = m.body().deserialize::<OwnedValue>().map_err(said)?;
        T::try_from(v).map_err(|_| format!("KeePassXC's {name} couldn't be read."))
    }

    /// Lets KeePassXC ask the user what it has to ("/": nothing), and waits for that.
    fn prompt(&self, path: &OwnedObjectPath) -> Result<()> {
        if path.as_str() == "/" {
            return Ok(());
        }
        let rule = MatchRule::builder().msg_type(zbus::message::Type::Signal).interface(PROMPT).and_then(|r| r.member("Completed")).and_then(|r| r.path(path.as_str())).map_err(said)?.build().to_owned();
        let done = MessageIterator::for_match_rule(rule, &self.bus, None).map_err(said)?;
        let (tell, told) = mpsc::channel();
        std::thread::spawn(move || {
            for m in done.flatten() {
                if let Ok((dismissed, _)) = m.body().deserialize::<(bool, OwnedValue)>() {
                    let _ = tell.send(dismissed);
                    return;
                }
            }
        });
        self.call(path.as_str(), PROMPT, "Prompt", &"")?;
        match told.recv_timeout(Duration::from_secs(120)) {
            Ok(false) => Ok(()),
            Ok(true) => Err(NO.into()),
            Err(_) => Err("KeePassXC didn't answer.".into()),
        }
    }

    /// Unlocks these databases, or entries it wants a yes for: what may be read now.
    fn unlock(&self, what: &[OwnedObjectPath]) -> Result<Vec<OwnedObjectPath>> {
        let m = self.call(ROOT, SERVICE, "Unlock", &what)?;
        let (open, prompt) = m.body().deserialize::<(Vec<OwnedObjectPath>, OwnedObjectPath)>().map_err(said)?;
        if prompt.as_str() == "/" {
            return Ok(open);
        }
        self.prompt(&prompt)?;
        Ok(what.to_vec())
    }

    /// An entry's fields but its password and those KeePassXC protects.
    fn fields(&self, item: &OwnedObjectPath) -> Option<HashMap<String, String>> {
        self.get(item.as_str(), ITEM, "Attributes").ok()
    }

    fn password(&self, item: &OwnedObjectPath) -> Result<String> {
        let m = self.call(item.as_str(), ITEM, "GetSecret", &&self.session)?;
        let (secret,) = m.body().deserialize::<(Sealed,)>().map_err(said)?;
        Ok(String::from_utf8_lossy(&secret.2).into_owned())
    }
}

/// An entry's addresses: its URL, and the further ones KeePassXC keeps beside it.
fn addresses(fields: &HashMap<String, String>) -> impl Iterator<Item = &str> {
    fields.iter().filter(|(k, _)| *k == "URL" || k.starts_with("KP2A_URL")).map(|(_, v)| v.as_str())
}

fn login(mut fields: HashMap<String, String>, password: String) -> Login {
    let mut take = |k: &str| fields.remove(k).unwrap_or_default();
    let (name, user, code) = (take("Title"), take("UserName"), take("TOTP"));
    let own = |k: &String| !matches!(k.as_str(), "URL" | "Notes" | "Uuid" | "Path") && !k.starts_with("KP2A_URL");
    let more = fields.into_iter().filter(|(k, _)| own(k)).map(|(k, v)| (k.trim_start_matches("KPH:").trim().to_string(), v)).collect();
    Login { name, user, password, code, more, ..Default::default() }
}

/// What KeePassXC shares, looked through for a server.
#[derive(Default)]
pub struct Look {
    /// Its entries; those that are only near it still without their password (`Login::at`).
    pub logins: Vec<Login>,
    /// How many entries are shared. (Which group that is, KeePassXC doesn't say.)
    pub shared: usize,
}

/// An entry `logins` offered without its password, with it now. Waits for the user as that does.
pub fn password(at: &str) -> Result<String> {
    let o = Open::new()?.ok_or("KeePassXC shares nothing any longer.")?;
    let item = OwnedObjectPath::try_from(at).map_err(said)?;
    o.unlock(std::slice::from_ref(&item))?;
    o.password(&item)
}

/// The entries for the first of these sites that has any, or else those near `server`; `None`: no
/// database shares anything. Waits for the user (an unlock, a yes), so not on the UI thread.
pub fn logins(protocol: &str, server: &str, sites: &[String]) -> Result<Option<Look>> {
    let Some(o) = Open::new()? else { return Ok(None) };
    let mut all = Vec::new();
    for d in &o.databases {
        // (its own search finds only an address written just so)
        for item in o.get::<Vec<OwnedObjectPath>>(d.as_str(), COLLECTION, "Items")? {
            if let Some(f) = o.fields(&item) {
                all.push((item, f));
            }
        }
    }
    let mut look = Look { shared: all.len(), ..Default::default() };
    for site in sites {
        let (hits, rest): (Vec<_>, Vec<_>) = all.into_iter().partition(|(_, f)| addresses(f).any(|a| fits(a, site)));
        all = rest;
        if hits.is_empty() {
            continue;
        }
        let items: Vec<OwnedObjectPath> = hits.iter().map(|h| h.0.clone()).collect();
        o.unlock(&items)?;
        // (a yes may be for some of them only)
        let found: Vec<Login> = hits.into_iter().filter_map(|(i, f)| Some(login(f, o.password(&i).ok()?))).collect();
        if found.is_empty() {
            return Err(NO.into());
        }
        look.logins = found;
        return Ok(Some(look));
    }
    let of = |f: &HashMap<String, String>, k: &str| f.get(k).cloned().unwrap_or_default();
    all.retain(|(_, f)| addresses(f).chain([""]).any(|a| near(a, &of(f, "Title"), server)) || near(&crate::backend::server_of_user(&of(f, "UserName")), "", server));
    // (those that speak of the platform first)
    all.sort_by_key(|(_, f)| !format!("{} {}", of(f, "Title"), of(f, "URL")).to_lowercase().contains(protocol));
    look.logins = all.into_iter().take(40).map(|(i, f)| Login { at: i.as_str().into(), site: of(&f, "URL"), ..login(f, String::new()) }).collect();
    Ok(Some(look))
}

/// Puts an entry for `site` into the open database, over the one of the same name, if there is
/// one. `false`: no database shares anything. Not on the UI thread either.
pub fn save(site: &str, user: &str, password: &str) -> Result<bool> {
    let Some(o) = Open::new()? else { return Ok(false) };
    let Some(database) = o.databases.first() else { return Ok(false) };
    let fields: HashMap<&str, &str> = [("Title", user), ("UserName", user), ("URL", site)].into();
    let (label, attributes) = (format!("{ITEM}.Label"), format!("{ITEM}.Attributes"));
    let about: HashMap<&str, Value> = [(label.as_str(), Value::from(user)), (attributes.as_str(), Value::from(fields))].into();
    let secret: Sealed = (o.session.clone(), vec![], password.as_bytes().to_vec(), "text/plain".into());
    let m = o.call(database.as_str(), COLLECTION, "CreateItem", &(about, secret, true))?;
    let (_, prompt) = m.body().deserialize::<(OwnedObjectPath, OwnedObjectPath)>().map_err(said)?;
    o.prompt(&prompt)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_entry() {
        let f = |v: &[(&str, &str)]| v.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<HashMap<_, _>>();
        let e = f(&[("Title", "Matrix"), ("UserName", "ana"), ("URL", "https://matrix.org"), ("KP2A_URL_1", "https://x.org"), ("TOTP", "123456"), ("KPH: recovery key", "EsT"), ("Uuid", "u"), ("Path", "p"), ("Notes", "")]);
        let mut a: Vec<&str> = addresses(&e).collect();
        a.sort_unstable();
        assert_eq!(a, ["https://matrix.org", "https://x.org"]);
        assert_eq!(login(e, "pw".into()), Login { name: "Matrix".into(), user: "ana".into(), password: "pw".into(), code: "123456".into(), more: vec![("recovery key".into(), "EsT".into())], ..Default::default() });
    }

    /// With a KeePassXC on a bus of its own (never the user's): `ZEUX_TEST_SECRETS=1`.
    #[test]
    #[ignore = "needs a KeePassXC of the test's own"]
    fn a_real_one() {
        assert!(std::env::var_os("ZEUX_TEST_SECRETS").is_some() && there());
        let of = |s: &str| logins("matrix", s, &crate::keepass::sites("matrix", s, None)).unwrap().unwrap().logins;
        let ana = of("test.example");
        assert_eq!(ana.iter().map(|l| (l.user.as_str(), l.password.as_str())).collect::<Vec<_>>(), [("ana", "pw-ana")]);
        assert!(of("nowhere.example").is_empty());
        for key in ["EsT one", "EsT two"] {
            assert!(save("https://test.example", "@ana:test.example recovery key", key).unwrap());
            let all = of("test.example");
            assert_eq!(all.iter().filter(|l| l.user.ends_with("recovery key")).map(|l| l.password.as_str()).collect::<Vec<_>>(), [key]);
        }
    }
}
