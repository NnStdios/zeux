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
    s.set_login_found(Default::default());
    s.set_login_filled(Default::default());
}

/// The dialog's "Fill from …", for this server.
pub fn ask(ui: &AppWindow, protocol: &str, server: &str, user: &str) {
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
    crate::android::ask_login(&server);
    #[cfg(not(target_os = "android"))]
    find(ui, crate::keepass::sites(protocol, &server), |ui, found| match found {
        Ok(all) => came(ui, all),
        Err(why) => ui.global::<AppState>().set_login_error(why.into()),
    });
}

/// KeePassXC is there for every program to ask (src/secrets.rs).
#[cfg(not(target_os = "android"))]
fn shared() -> bool {
    #[cfg(target_os = "linux")]
    return crate::secrets::there();
    #[cfg(not(target_os = "linux"))]
    false
}

/// KeePassXC's entries for these sites, by the way in that asks the user the least.
#[cfg(not(target_os = "android"))]
fn entries(sites: &[String], naming: &dyn Fn()) -> crate::keepass::Result<Vec<Login>> {
    #[cfg(target_os = "linux")]
    if crate::secrets::there()
        && let Some(found) = crate::secrets::logins(sites)?
    {
        if !found.is_empty() {
            return Ok(found);
        }
        // (what it shares may be only a part; the other way sees all of it)
        if !crate::keepass::met() {
            return Err("KeePassXC shares no entry for this server with other programs (it goes by an entry's URL).".into());
        }
    }
    crate::keepass::logins(sites, naming)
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
                ui.global::<AppState>().set_login_fill_note("KeePassXC asks for a name, only this once: type zeux there.".into());
            }
        });
    }
}

/// Asks KeePassXC off the UI thread (it may be asking the user), then goes on there.
#[cfg(not(target_os = "android"))]
fn find(ui: &AppWindow, sites: Vec<String>, then: impl FnOnce(&AppWindow, crate::keepass::Result<Vec<Login>>) + Send + 'static) {
    forget(ui);
    ui.global::<AppState>().set_login_fill_busy(true);
    let (weak, me, naming) = (ui.as_weak(), ASKED.get(), naming(ui));
    std::thread::spawn(move || {
        let found = entries(&sites, &naming);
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
    let logins: Vec<LoginFound> = all.iter().enumerate().filter(|(_, l)| !holds_key(l)).map(|(i, l)| LoginFound { at: i as i32, name: l.name.as_str().into(), user: l.user.as_str().into() }).collect();
    FOUND.set(all);
    match &logins[..] {
        [] => ui.global::<AppState>().set_login_error("There is only a recovery key for this server, no password.".into()),
        [one] => pick(ui, one.at),
        _ => ui.global::<AppState>().set_login_found(slint::ModelRc::new(slint::VecModel::from(logins))),
    }
}

/// Fills this one in.
pub fn pick(ui: &AppWindow, at: i32) {
    let s = ui.global::<AppState>();
    let all = FOUND.take();
    let Some(l) = usize::try_from(at).ok().and_then(|i| all.get(i)) else { return };
    s.set_login_found(Default::default());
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

/// The recovery key of this user among a server's entries: a field of their entry named so, or
/// an entry of its own (`keep_key` makes those).
fn recovery_key(all: &[Login], user: &str) -> Option<String> {
    let has = |l: &&Login| same(&l.user, user);
    let in_field = all.iter().filter(has).flat_map(|l| &l.more).find(|(k, _)| k.eq_ignore_ascii_case(RECOVERY));
    let of = |l: &Login| l.user[..l.user.len() - RECOVERY.len()].trim().to_string();
    in_field.map(|(_, v)| v.clone()).or_else(|| all.iter().find(|l| holds_key(l) && same(&of(l), user)).map(|l| l.password.clone())).filter(|k| !k.trim().is_empty())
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

/// The places a Matrix account's entries may be under.
#[cfg(not(target_os = "android"))]
fn places(user: &str, server: &str) -> Vec<String> {
    let mut v = crate::keepass::sites("matrix", &crate::backend::server_of_user(user));
    let more: Vec<String> = crate::keepass::sites("matrix", server).into_iter().filter(|s| !v.contains(s)).collect();
    v.extend(more);
    v
}

/// The account dialog: this account's recovery key from KeePassXC, then `then` with it.
#[cfg(not(target_os = "android"))]
pub fn find_key(ui: &AppWindow, user: String, server: &str, then: impl FnOnce(&AppWindow, String) + Send + 'static) {
    find(ui, places(&user, server), move |ui, found| match found.map(|all| recovery_key(&all, &user)) {
        Ok(Some(key)) => then(ui, key),
        Ok(None) => crate::features::toast(ui, &format!("KeePassXC has no recovery key for {user}: an entry whose user name is \"{user} {RECOVERY}\"")),
        Err(why) => crate::features::toast(ui, &why),
    });
}

/// Puts an account's recovery key into KeePassXC, as an entry of its own.
#[cfg(not(target_os = "android"))]
pub fn keep_key(ui: &AppWindow, user: String, server: &str, key: String) {
    let Some(site) = places(&user, server).into_iter().next() else { return };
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
