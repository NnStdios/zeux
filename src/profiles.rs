//! Your profiles, in `profiles.toml` next to `prefs.toml`: each is a name, which of the
//! accounts it shows, and which of their servers and rooms it doesn't. The accounts themselves are signed in once, for all of them, and stay
//! connected whichever profile is open.

use crate::places::Place;
use crate::status::Status;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// The first profile's name, until you give it another.
pub const FIRST: &str = "Main";
/// What it was called in files from before version 1.
const FIRST_BEFORE: &str = "Me";
/// The file's layout.
const VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Profiles {
    /// The layout of the file it's from (0: before there was one).
    #[serde(default)]
    pub version: u32,
    /// The open one.
    #[serde(default)]
    pub active: usize,
    #[serde(default, rename = "profile")]
    pub list: Vec<One>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct One {
    pub name: String,
    /// Its colour, by its place among the account colours.
    #[serde(default)]
    pub color: usize,
    /// The accounts' ids; None: every account, the ones added later too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accounts: Option<Vec<String>>,
    /// The accounts, as you put them in order; the ones not in here come after.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub order: Vec<String>,
    /// The servers and rooms it doesn't show, by their id in the UI ("{account}\u{1f}{id}").
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hidden: Vec<String>,
    /// What others are told on its accounts, if that isn't the status the profiles share.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<Status>,
    /// Where you were in it when another one was opened; None: at Home.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<Place>,
}

impl Default for Profiles {
    fn default() -> Self {
        Profiles { version: VERSION, active: 0, list: vec![One { name: FIRST.into(), ..Default::default() }] }
    }
}

fn path() -> Option<PathBuf> {
    Some(crate::prefs::config_dir()?.join("profiles.toml"))
}

pub fn load() -> Profiles {
    let Some(p) = path() else { return Profiles::default() };
    let Ok(text) = std::fs::read_to_string(&p) else { return Profiles::default() };
    match toml::from_str::<Profiles>(&text) {
        Ok(o) => o.checked(),
        Err(e) => {
            eprintln!("zeux: profiles.toml is not valid ({}); kept as profiles.toml.broken", e.message());
            let _ = std::fs::rename(&p, p.with_extension("toml.broken"));
            Profiles::default()
        }
    }
}

pub fn save(o: &Profiles) {
    let Some(p) = path() else { return };
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    match toml::to_string(o) {
        Ok(text) => {
            let tmp = p.with_extension("toml.tmp");
            if std::fs::write(&tmp, text).is_ok() {
                let _ = std::fs::rename(&tmp, &p);
            }
        }
        Err(e) => eprintln!("zeux: can't write profiles.toml: {e}"),
    }
}

/// Once, before anything reads the settings: the first profile was called "Me" and is "Main"
/// now, and so is what's kept by its name (its filters, its rail's order, a status that waits).
pub fn first_is_main() {
    let saved = path().is_some_and(|p| p.is_file());
    let mut o = load();
    // (never saved: it had the old name without a file that says so)
    let renamed = if saved { o.moved_on() } else { Some(true) };
    let Some(renamed) = renamed else { return };
    if renamed {
        let mut prefs = crate::prefs::load();
        if let Some(shown) = prefs.shown.remove(FIRST_BEFORE) {
            prefs.shown.entry(FIRST.into()).or_insert(shown);
            crate::prefs::save(&prefs);
        }
        let mut order = crate::rail::load();
        if order.has_own(FIRST_BEFORE) {
            order.profile_named(FIRST_BEFORE, Some(FIRST));
            crate::rail::save(&order);
        }
        crate::later::renamed(FIRST_BEFORE, FIRST);
    }
    save(&o);
}

impl Profiles {
    /// From an older file to this version: whether "Me" became "Main" (not if there's a "Main"
    /// already). None: it's this version's, where "Me" is a name you gave.
    fn moved_on(&mut self) -> Option<bool> {
        if self.version >= VERSION {
            return None;
        }
        self.version = VERSION;
        let i = self.list.iter().position(|p| p.name == FIRST_BEFORE);
        Some(i.is_some_and(|i| self.rename(i, FIRST).is_ok()))
    }

    /// At least one, and the open one among them.
    fn checked(mut self) -> Self {
        if self.list.is_empty() {
            return Profiles::default();
        }
        self.active = self.active.min(self.list.len() - 1);
        self
    }

    /// Profile `i` shows this account.
    pub fn has(&self, i: usize, account: &str) -> bool {
        self.list.get(i).is_some_and(|p| p.accounts.as_ref().is_none_or(|a| a.iter().any(|x| x == account)))
    }

    /// The open profile shows this account.
    pub fn here(&self, account: &str) -> bool {
        self.has(self.active, account)
    }

    /// The place of an account in the open profile's order; the ones without one come last.
    pub fn place(&self, account: &str) -> usize {
        self.list.get(self.active).and_then(|p| p.order.iter().position(|a| a == account)).unwrap_or(usize::MAX)
    }

    /// The open profile's accounts are `shown`, in this order; the `from`th goes to `to`.
    pub fn move_here(&mut self, mut shown: Vec<String>, from: usize, to: usize) {
        let Some(p) = self.list.get_mut(self.active) else { return };
        if from >= shown.len() || to >= shown.len() {
            return;
        }
        let one = shown.remove(from);
        shown.insert(to, one);
        // one taken out of the profile keeps its place, for when it's back
        shown.extend(std::mem::take(&mut p.order).into_iter().filter(|a| !shown.contains(a)).collect::<Vec<_>>());
        p.order = shown;
    }

    /// Profile `i` doesn't show this server or room.
    pub fn hides(&self, i: usize, server: &str) -> bool {
        self.list.get(i).is_some_and(|p| p.hidden.iter().any(|s| s == server))
    }

    /// The open profile shows a server (or a room) or not.
    pub fn hide_here(&mut self, server: &str, on: bool) {
        let Some(p) = self.list.get_mut(self.active) else { return };
        p.hidden.retain(|s| s != server);
        if on {
            p.hidden.push(server.to_string());
        }
    }

    /// Where a room the open profile hides (it, or its server) is shown.
    pub fn shown_elsewhere(&self, account: &str, server: &str, room: &str) -> Option<usize> {
        (0..self.list.len()).find(|&i| self.has(i, account) && !self.hides(i, server) && !self.hides(i, room))
    }

    /// The name as it can be used for profile `i` (None: a new one), or why it can't.
    fn name(&self, name: &str, i: Option<usize>) -> Result<String, String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("A profile needs a name".into());
        }
        if self.list.iter().enumerate().any(|(k, p)| Some(k) != i && p.name.to_lowercase() == name.to_lowercase()) {
            return Err(format!("There's already a profile called {name}"));
        }
        Ok(name.to_string())
    }

    /// A new profile, with no accounts yet; its place in the list.
    pub fn add(&mut self, name: &str) -> Result<usize, String> {
        let name = self.name(name, None)?;
        // a colour none has yet, as long as there are any
        let color = (0..).find(|c| self.list.iter().all(|p| p.color != *c)).unwrap_or(0);
        self.list.push(One { name, color, accounts: Some(vec![]), ..Default::default() });
        Ok(self.list.len() - 1)
    }

    /// Renames one; its old name.
    pub fn rename(&mut self, i: usize, name: &str) -> Result<String, String> {
        let name = self.name(name, Some(i))?;
        let p = self.list.get_mut(i).ok_or("That profile is gone")?;
        Ok(std::mem::replace(&mut p.name, name))
    }

    /// Takes one out (never the last); the open one stays open, or the first is instead.
    pub fn remove(&mut self, i: usize) -> Option<One> {
        if self.list.len() < 2 || i >= self.list.len() {
            return None;
        }
        self.active = match self.active {
            a if a == i => 0,
            a if a > i => a - 1,
            a => a,
        };
        Some(self.list.remove(i))
    }

    /// The open profile shows an account or not (`all`: the accounts there are, for one that
    /// showed every account until now).
    pub fn set_here(&mut self, account: &str, on: bool, all: &[String]) {
        let active = self.active;
        let Some(p) = self.list.get_mut(active) else { return };
        if p.accounts.is_none() && on {
            return;
        }
        let ids = p.accounts.get_or_insert_with(|| all.to_vec());
        ids.retain(|a| a != account);
        if on {
            ids.push(account.to_string());
        }
    }

    /// An account signed out: no profile has it any more.
    pub fn forget(&mut self, account: &str) {
        for p in &mut self.list {
            if let Some(ids) = &mut p.accounts {
                ids.retain(|a| a != account);
            }
            p.order.retain(|a| a != account);
            p.hidden.retain(|s| s.split(crate::backend::SEP).next() != Some(account));
            p.at.take_if(|at| at.account == account);
        }
    }

    /// Where an account the open profile doesn't show is.
    pub fn elsewhere(&self, account: &str) -> Option<usize> {
        (!self.here(account)).then(|| (0..self.list.len()).find(|&i| self.has(i, account))).flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn me_is_main_once() {
        let old = "active = 1\n[[profile]]\nname = \"Me\"\n[[profile]]\nname = \"Work\"\n";
        let mut p = toml::from_str::<Profiles>(old).unwrap();
        assert_eq!((p.moved_on(), p.list[0].name.as_str(), p.active), (Some(true), "Main", 1));
        // called "Me" by hand after that, it stays
        assert!(p.rename(0, "Me").is_ok());
        let mut p = toml::from_str::<Profiles>(&toml::to_string(&p).unwrap()).unwrap();
        assert_eq!((p.moved_on(), p.list[0].name.as_str()), (None, "Me"));
        // another one has the name already
        let mut p = toml::from_str::<Profiles>(&old.replace("Work", "main")).unwrap();
        assert_eq!((p.moved_on(), p.list[0].name.as_str()), (Some(false), "Me"));
    }

    #[test]
    fn profiles() {
        let mut p = Profiles::default();
        assert!(p.here("a") && p.elsewhere("a").is_none());
        // the first one shows everything until an account is taken out of it
        p.set_here("a", true, &["a".into(), "b".into()]);
        assert_eq!(p.list[0].accounts, None);
        assert_eq!(p.add(" Bots "), Ok(1));
        assert!(p.add("bots").is_err() && p.add("  ").is_err());
        assert!(p.rename(1, "main").is_err() && p.rename(1, "BOTS") == Ok("Bots".into()));
        p.active = 1;
        assert!(!p.here("a") && p.elsewhere("a") == Some(0));
        p.set_here("a", true, &[]);
        assert!(p.here("a") && !p.here("b"));
        p.active = 0;
        p.set_here("a", false, &["a".into(), "b".into()]);
        assert!(!p.here("a") && p.here("b") && p.elsewhere("a") == Some(1));
        // in an order of its own, which one that's out for now keeps its place in
        p.move_here(vec!["b".into(), "c".into(), "d".into()], 2, 0);
        assert_eq!(p.list[0].order, ["d", "b", "c"]);
        p.move_here(vec!["b".into(), "c".into()], 0, 1);
        assert_eq!((p.place("c"), p.place("b"), p.place("d"), p.place("new")), (0, 1, 2, usize::MAX));
        p.move_here(vec!["b".into()], 0, 1);
        assert_eq!(p.list[0].order, ["c", "b", "d"]);
        // a server of it hidden in one of them
        let server = format!("a{}!games", crate::backend::SEP);
        p.hide_here(&server, true);
        assert!(p.hides(0, &server) && !p.hides(1, &server) && p.shown_elsewhere("a", &server, "") == Some(1));
        // a room of it hidden where the server is shown: nowhere else then
        let room = format!("a{}!dice", crate::backend::SEP);
        p.active = 1;
        p.hide_here(&room, true);
        assert!(p.shown_elsewhere("a", &server, &room).is_none());
        p.hide_here(&room, false);
        p.active = 0;
        p.list[0].status = Some(Status::default());
        p.list[0].at = Some(Place { account: "a".into(), server: server.clone(), room: "!dice".into() });
        // written and read back the same
        let text = toml::to_string(&p).unwrap();
        assert_eq!(toml::from_str::<Profiles>(&text).unwrap(), p);
        p.forget("a");
        assert_eq!((&p.list[1].accounts, p.list[0].hidden.len(), &p.list[0].at), (&Some(vec![]), 0, &None));
        // the open one stays open when another goes, and the last can't go
        assert_eq!(p.add("Work"), Ok(2));
        assert_eq!((p.list[1].color, p.list[2].color), (1, 2));
        p.active = 2;
        assert!(p.remove(1).is_some() && p.active == 1);
        assert!(p.remove(1).is_some() && p.active == 0);
        assert!(p.remove(0).is_none());
        // a file someone edited
        assert_eq!(toml::from_str::<Profiles>("active = 7").unwrap().checked(), Profiles::default());
    }
}
