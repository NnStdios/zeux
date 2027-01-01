//! Signing in with what a password manager holds. On a computer that's KeePassXC (src/secrets.rs,
//! src/keepass.rs); on Android whichever one is set to autofill there, in a small dialog of
//! Android's own (it fills Android's text fields, which Zeux's aren't).

use crate::{AppState, AppWindow, LoginFilled, LoginFound};
use slint::{ComponentHandle, Model};
use std::cell::{Cell, RefCell};

/// An entry a password manager has for a server.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Login {
    /// The entry's title.
    pub name: String,
    pub user: String,
    pub password: String,
    /// The one-time code of the moment, if the entry makes them.
    pub code: String,
    /// The entry's extra fields that are for add-ons (KeePassXC's `KPH: …`).
    pub more: Vec<(String, String)>,
    /// Its URL, and where its password is still to be had from: an entry that is only near the
    /// server asked for. Its password is fetched once the user picks it (src/secrets.rs).
    pub site: String,
    pub at: String,
}

/// How an entry's user name ends that holds a Matrix recovery key instead of a password.
const RECOVERY: &str = "recovery key";

thread_local! {
    /// Which question was the last: an answer to an older one is late, and dropped.
    static ASKED: Cell<u64> = const { Cell::new(0) };
    /// The entries to pick from.
    static FOUND: RefCell<Vec<Login>> = const { RefCell::new(Vec::new()) };
}

/// A dialog that can be filled opened, or shows other fields: is there anything to fill it from?
pub fn look(ui: &AppWindow) {
    let s = ui.global::<AppState>();
    #[cfg(target_os = "android")]
    let name = if crate::android::autofills() { "a password manager" } else { "" };
    #[cfg(not(target_os = "android"))]
    let name = if shared() || crate::keepass::there() { "KeePassXC" } else { "" };
    s.set_login_fill(name.into());
    forget(ui);
}

/// Nothing found is shown or kept any longer.
pub fn forget(ui: &AppWindow) {
    let s = ui.global::<AppState>();
    ASKED.set(ASKED.get() + 1);
    FOUND.take();
    s.set_login_fill_busy(false);
    s.set_login_fill_note("".into());
    s.set_login_fill_more(false);
    s.set_login_found(Default::default());
    s.set_login_filled(Default::default());
}

/// The dialog's "Fill from …", for this server. `whole`: in all of KeePassXC's database, not only
/// what it shares with every program.
pub fn ask(ui: &AppWindow, protocol: &str, server: &str, user: &str, whole: bool) {
    let s = ui.global::<AppState>();
    let mut server = server.trim().to_string();
    if protocol != "matrix" && protocol != "mumble" {
        server = field(&s, protocol, "server");
    }
    if server.is_empty() && protocol == "matrix" {
        server = Some(crate::backend::server_of_user(user)).filter(|s| !s.is_empty()).unwrap_or_else(|| "matrix.org".into());
    }
    if server.is_empty() {
        s.set_login_error("Enter the server first: its entry is found by that.".into());
        return;
    }
    s.set_login_error("".into());
    #[cfg(target_os = "android")]
    {
        let _ = whole;
        crate::android::ask_login(&server);
    }
    #[cfg(not(target_os = "android"))]
    {
        let asked = Asked { protocol: protocol.into(), servers: vec![server.clone()], whole, key_of: String::new() };
        find(ui, asked, move |ui, found| match found {
            Ok(Found { all, part }) => {
                ui.global::<AppState>().set_login_fill_more(part);
                if all.iter().any(|l| !l.at.is_empty()) {
                    ui.global::<AppState>().set_login_fill_note(format!("No entry is for {server} itself. One of these, maybe?").into());
                }
                came(ui, all);
            }
            Err(why) => {
                let s = ui.global::<AppState>();
                // (its other way in sees every entry, for a name typed there once)
                s.set_login_fill_more(!whole && shared() && crate::keepass::there() && !crate::keepass::met());
                s.set_login_error(why.into());
            }
        });
    }
}

/// What is looked for in KeePassXC.
#[cfg(not(target_os = "android"))]
struct Asked {
    protocol: String,
    /// The server, and others its entries may be under.
    servers: Vec<String>,
    whole: bool,
    /// Only for this user's recovery key ("": for a password).
    key_of: String,
}

/// What KeePassXC has for a server.
#[cfg(not(target_os = "android"))]
struct Found {
    all: Vec<Login>,
    /// Only what it shares with every program was looked through.
    part: bool,
}

/// KeePassXC is there for every program to ask (src/secrets.rs).
#[cfg(not(target_os = "android"))]
fn shared() -> bool {
    #[cfg(target_os = "linux")]
    return crate::secrets::there();
    #[cfg(not(target_os = "linux"))]
    false
}

/// KeePassXC's entries for a server. It has two ways in: its browser integration, which looks
/// through all of them, as for a browser's add-on, and wants a name for Zeux the first time; and
/// what it shares with every program on Linux, often only a few, which asks for nothing. So the
/// first is the one once Zeux has a name there; before, the second is enough if it has the server.
#[cfg(not(target_os = "android"))]
fn entries(asked: &Asked, naming: &dyn Fn()) -> crate::keepass::Result<Found> {
    use crate::keepass;
    let mut sites = vec![];
    for server in &asked.servers {
        // ("example.org" may be served from "matrix.example.org", and kept under that name)
        let also = if asked.protocol == "matrix" { zeux_cloud::server::of_matrix(server) } else { None };
        sites.extend(keepass::sites(&asked.protocol, server, also.as_deref()));
    }
    // (entries for the server; for somebody's recovery key, only with that one among them)
    let enough = |all: &[Login]| !all.is_empty() && (asked.key_of.is_empty() || recovery_key(all, &asked.key_of).is_some());
    let whole = |all| Ok(Found { all, part: false });
    let met = keepass::met();
    if met || asked.whole || !shared() {
        let all = keepass::logins(&sites, naming)?;
        if enough(&all) {
            return whole(all);
        }
    }
    #[cfg(target_os = "linux")]
    if shared() {
        let server = asked.servers.first().map_or("", String::as_str);
        let look = crate::secrets::logins(&asked.protocol, server, &sites)?;
        let (mut all, count) = look.map_or((vec![], 0), |l| (l.logins, l.shared));
        if !asked.key_of.is_empty() {
            for l in all.iter_mut().filter(|l| !l.at.is_empty() && holds_key(l) && same(key_user(l), &asked.key_of)) {
                l.password = crate::secrets::password(&l.at)?;
            }
        }
        let known = met || asked.whole;
        let part = !known && keepass::there();
        // (those that are only near the server wait until all of them were looked through)
        let exact = all.iter().all(|l| l.at.is_empty()) || !asked.key_of.is_empty();
        if enough(&all) && (exact || !part) {
            return Ok(Found { all, part });
        }
        if !part {
            return Err(if known { keepass::NOTHING.into() } else { nothing(server, count) });
        }
        return match keepass::logins(&sites, naming) {
            Ok(more) if enough(&more) => whole(more),
            // (it wasn't given a name: what was there without one)
            Err(_) if enough(&all) => Ok(Found { all, part }),
            Ok(_) if enough(&all) => whole(all),
            Ok(_) => Err(keepass::NOTHING.into()),
            Err(why) => Err(why),
        };
    }
    Err(keepass::NOTHING.into())
}

/// Why KeePassXC's way for every program gave nothing, and what to do there.
#[cfg(target_os = "linux")]
fn nothing(server: &str, shared: usize) -> String {
    let what = match shared {
        0 => "KeePassXC shares no entries with other programs yet".to_string(),
        1 => format!("KeePassXC shares only one entry with other programs, and it isn't for {server}"),
        n => format!("KeePassXC shares only {n} entries with other programs, none of them for {server}"),
    };
    format!("{what}. Which group it shares is in its Database Settings, Secret Service Integration.")
}

/// A new entry in KeePassXC, by the same way.
#[cfg(not(target_os = "android"))]
fn keep(site: &str, user: &str, password: &str, naming: &dyn Fn()) -> crate::keepass::Result<()> {
    #[cfg(target_os = "linux")]
    if crate::secrets::there() && crate::secrets::save(site, user, password)? {
        return Ok(());
    }
    crate::keepass::save(site, user, password, naming)
}

/// Says what to answer when KeePassXC wants a name for Zeux, which it does once.
#[cfg(not(target_os = "android"))]
fn naming(ui: &AppWindow) -> impl Fn() + Send + 'static {
    let (weak, me) = (ui.as_weak(), ASKED.get());
    move || {
        let _ = weak.upgrade_in_event_loop(move |ui| {
            if ASKED.get() == me {
                ui.global::<AppState>().set_login_fill_note("KeePassXC asks each new program for a name, browsers too, but only once: type zeux there.".into());
            }
        });
    }
}

/// Asks KeePassXC off the UI thread (it may be asking the user), then goes on there.
#[cfg(not(target_os = "android"))]
fn find(ui: &AppWindow, asked: Asked, then: impl FnOnce(&AppWindow, crate::keepass::Result<Found>) + Send + 'static) {
    forget(ui);
    ui.global::<AppState>().set_login_fill_busy(true);
    let (weak, me, naming) = (ui.as_weak(), ASKED.get(), naming(ui));
    std::thread::spawn(move || {
        let found = entries(&asked, &naming);
        let _ = weak.upgrade_in_event_loop(move |ui| {
            if ASKED.get() == me {
                ui.global::<AppState>().set_login_fill_busy(false);
                ui.global::<AppState>().set_login_fill_note("".into());
                then(&ui, found);
            }
        });
    });
}

/// The entries for the server: one is filled in, of several the user picks.
pub fn came(ui: &AppWindow, all: Vec<Login>) {
    // (one that is only near the server says where it is for)
    let near = all.iter().any(|l| !l.at.is_empty());
    let name = |l: &Login| [l.name.as_str(), host(&l.site)].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
    let logins: Vec<LoginFound> = all.iter().enumerate().filter(|(_, l)| !holds_key(l)).map(|(i, l)| LoginFound { at: i as i32, name: name(l).into(), user: l.user.as_str().into() }).collect();
    FOUND.set(all);
    match &logins[..] {
        [] => ui.global::<AppState>().set_login_error("There is only a recovery key for this server, no password.".into()),
        [one] if !near => pick(ui, one.at),
        _ => ui.global::<AppState>().set_login_found(slint::ModelRc::new(slint::VecModel::from(logins))),
    }
}

/// Fills this one in.
pub fn pick(ui: &AppWindow, at: i32) {
    let s = ui.global::<AppState>();
    let all = FOUND.take();
    let Some(l) = usize::try_from(at).ok().and_then(|i| all.get(i)) else { return };
    s.set_login_found(Default::default());
    s.set_login_fill_note("".into());
    #[cfg(target_os = "linux")]
    if !l.at.is_empty() {
        let (weak, me, l) = (ui.as_weak(), ASKED.get(), l.clone());
        s.set_login_fill_busy(true);
        std::thread::spawn(move || {
            let password = crate::secrets::password(&l.at);
            let _ = weak.upgrade_in_event_loop(move |ui| {
                if ASKED.get() != me {
                    return;
                }
                ui.global::<AppState>().set_login_fill_busy(false);
                match password {
                    Ok(password) => came(&ui, vec![Login { password, at: String::new(), ..l }]),
                    Err(why) => ui.global::<AppState>().set_login_error(why.into()),
                }
            });
        });
        return;
    }
    let protocol = s.get_add_account_protocol().to_string();
    if let Some(m) = crate::backend::plugin(&protocol)
        && let Some(way) = m.login.get(s.get_login_method().max(0) as usize)
    {
        let fields = s.get_login_fields();
        for (i, f) in way.fields.iter().enumerate() {
            if let (Some(v), Some(mut row)) = (value_for(&f.id, l), fields.row_data(i)) {
                row.value = v.into();
                fields.set_row_data(i, row);
            }
        }
        return;
    }
    let key = recovery_key(&all, &l.user).unwrap_or_default();
    s.set_login_filled(LoginFilled { on: true, user: l.user.as_str().into(), password: l.password.as_str().into(), key: key.into() });
}

/// The dialog's fields as they are now, by a field's name.
fn field(s: &AppState, protocol: &str, id: &str) -> String {
    let at = crate::backend::plugin(protocol).and_then(|m| m.login.get(s.get_login_method().max(0) as usize)?.fields.iter().position(|f| f.id == id));
    at.and_then(|i| s.get_login_fields().row_data(i)).map(|f| f.value.trim().to_string()).unwrap_or_default()
}

/// This way to sign in has a password to fill.
pub fn fits(way: &zeux_core::manifest::LoginMethod) -> bool {
    way.fields.iter().any(|f| f.id.ends_with("password"))
}

/// What of an entry goes into a platform's field.
fn value_for(field: &str, l: &Login) -> Option<String> {
    let v = match field {
        "user" | "username" | "nick" | "email" => &l.user,
        "code" => &l.code,
        f if f.ends_with("password") => &l.password,
        _ => return None,
    };
    Some(v.clone()).filter(|v| !v.is_empty())
}

fn holds_key(l: &Login) -> bool {
    l.user.to_lowercase().ends_with(RECOVERY)
}

/// An entry's server, without the rest of its address (on Android none comes with one).
fn host(site: &str) -> &str {
    #[cfg(not(target_os = "android"))]
    return crate::keepass::host(site);
    #[cfg(target_os = "android")]
    site
}

/// Whose recovery key such an entry holds.
fn key_user(l: &Login) -> &str {
    l.user.get(..l.user.len().saturating_sub(RECOVERY.len())).unwrap_or_default().trim()
}

/// The recovery key of this user among a server's entries: a field of their entry named so, or
/// an entry of its own (`keep_key` makes those).
fn recovery_key(all: &[Login], user: &str) -> Option<String> {
    let has = |l: &&Login| same(&l.user, user);
    let in_field = all.iter().filter(has).flat_map(|l| &l.more).find(|(k, _)| k.eq_ignore_ascii_case(RECOVERY));
    in_field.map(|(_, v)| v.clone()).or_else(|| all.iter().find(|l| holds_key(l) && same(key_user(l), user)).map(|l| l.password.clone())).filter(|k| !k.trim().is_empty())
}

/// Two ways to write the same Matrix user: `@ana:example.org`, `ana:example.org`, `ana`.
fn same(a: &str, b: &str) -> bool {
    let parts = |s: &str| {
        let s = s.trim().trim_start_matches('@').to_lowercase();
        s.split_once(':').map_or((s.clone(), String::new()), |(n, h)| (n.to_string(), h.to_string()))
    };
    let ((a, on_a), (b, on_b)) = (parts(a), parts(b));
    a == b && !a.is_empty() && (on_a == on_b || on_a.is_empty() || on_b.is_empty())
}

/// The servers a Matrix account's entries may be under.
#[cfg(not(target_os = "android"))]
fn servers(user: &str, server: &str) -> Vec<String> {
    let mut v = vec![crate::backend::server_of_user(user), server.to_string()];
    v.retain(|s| !s.trim().is_empty());
    v.dedup();
    v
}

/// The account dialog: this account's recovery key from KeePassXC, then `then` with it.
#[cfg(not(target_os = "android"))]
pub fn find_key(ui: &AppWindow, user: String, server: &str, then: impl FnOnce(&AppWindow, String) + Send + 'static) {
    let asked = Asked { protocol: "matrix".into(), servers: servers(&user, server), whole: false, key_of: user.clone() };
    find(ui, asked, move |ui, found| match found.map(|f| recovery_key(&f.all, &user)) {
        Ok(Some(key)) => then(ui, key),
        Ok(None) => crate::features::toast(ui, &format!("KeePassXC has no recovery key for {user}: an entry whose user name is \"{user} {RECOVERY}\"")),
        Err(why) => crate::features::toast(ui, &why),
    });
}

/// Puts an account's recovery key into KeePassXC, as an entry of its own.
#[cfg(not(target_os = "android"))]
pub fn keep_key(ui: &AppWindow, user: String, server: &str, key: String) {
    let Some(site) = servers(&user, server).first().and_then(|s| crate::keepass::sites("matrix", s, None).into_iter().next()) else { return };
    let (weak, naming) = (ui.as_weak(), naming(ui));
    ui.global::<AppState>().set_login_fill_busy(true);
    std::thread::spawn(move || {
        let done = keep(&site, &format!("{user} {RECOVERY}"), key.trim(), &naming);
        let _ = weak.upgrade_in_event_loop(move |ui| {
            ui.global::<AppState>().set_login_fill_busy(false);
            ui.global::<AppState>().set_login_fill_note("".into());
            crate::features::toast(&ui, &done.map_or_else(|why| why, |()| "The recovery key is in KeePassXC".into()));
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(user: &str, password: &str) -> Login {
        Login { user: user.into(), password: password.into(), ..Default::default() }
    }

    #[test]
    fn the_same_user() {
        assert!(same("@ana:example.org", "ana"));
        assert!(same("Ana:example.org", "@ana:example.org"));
        assert!(!same("@ana:example.org", "@ana:matrix.org"));
        assert!(!same("", ""));
    }

    #[test]
    fn recovery_keys() {
        let mut all = vec![entry("ana", "pw"), entry("@bo:example.org recovery key", "EsB"), entry("@ana:example.org Recovery key", "EsA")];
        assert_eq!(recovery_key(&all, "ana").as_deref(), Some("EsA"));
        assert_eq!(recovery_key(&all, "@bo:example.org").as_deref(), Some("EsB"));
        assert_eq!(recovery_key(&all, "cy"), None);
        all[0].more = vec![("Recovery Key".into(), "EsF".into())];
        assert_eq!(recovery_key(&all, "@ana:example.org").as_deref(), Some("EsF"));
    }

    #[test]
    fn into_fields() {
        let l = Login { code: "123456".into(), ..entry("ana", "pw") };
        assert_eq!(value_for("nick", &l).as_deref(), Some("ana"));
        assert_eq!(value_for("server_password", &l).as_deref(), Some("pw"));
        assert_eq!(value_for("code", &l).as_deref(), Some("123456"));
        assert_eq!(value_for("server", &l), None);
        assert_eq!(value_for("token", &l), None);
    }
}
