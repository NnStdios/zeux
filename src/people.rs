//! What you set for one person: how loud voice plays them, whether it's muted, a note, and which
//! other accounts are them too (the profile card). Kept in `people.toml` next to the settings, by the name voice and the
//! profile card know them by; only people with something set are written.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Person {
    /// As the slider says it, 0 to 2 (`gain` is what it does to the sound).
    pub volume: f32,
    pub muted: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub note: String,
}

impl Default for Person {
    fn default() -> Self {
        Person { volume: 1.0, muted: false, note: String::new() }
    }
}

impl Person {
    pub fn is_default(&self) -> bool {
        (self.volume - 1.0).abs() < 0.001 && !self.muted && self.note.is_empty()
    }
}

/// One account of someone's: where, its address there (`@name:server`; on Mumble the name), and
/// the name it was shown by.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Account {
    pub kind: String,
    pub id: String,
    pub name: String,
}

impl Account {
    fn same(&self, o: &Account) -> bool {
        self.kind == o.kind && self.id == o.id
    }
}

/// Accounts you said are one person.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Linked {
    pub accounts: Vec<Account>,
}

/// The accounts linked with `a`, itself among them (none: it isn't linked).
pub fn linked_with<'a>(all: &'a [Linked], a: &Account) -> &'a [Account] {
    all.iter().find(|l| l.accounts.iter().any(|x| x.same(a))).map_or(&[], |l| &l.accounts)
}

/// `a` and `b` are one person: whatever each was linked with comes along.
pub fn link(all: &mut Vec<Linked>, a: Account, b: Account) {
    let mut one: Vec<Account> = Vec::new();
    for x in [a, b] {
        let of_x = match linked_with(all, &x) {
            [] => vec![x],
            l => l.to_vec(),
        };
        for y in of_x {
            if !one.iter().any(|o| o.same(&y)) {
                one.push(y);
            }
        }
    }
    all.retain(|l| !l.accounts.iter().any(|x| one.iter().any(|o| o.same(x))));
    if one.len() > 1 {
        all.push(Linked { accounts: one });
    }
}

/// `a` isn't the others any more.
pub fn unlink(all: &mut Vec<Linked>, a: &Account) {
    for l in all.iter_mut() {
        l.accounts.retain(|x| !x.same(a));
    }
    all.retain(|l| l.accounts.len() > 1);
}

/// How much a volume turns the sound up or down. Loudness isn't heard evenly: half the signal
/// is far from half as loud, so the slider goes by its cube below 100 %, and by its square
/// above (four times the signal at 200 %).
pub fn gain(volume: f32) -> f32 {
    if volume <= 1.0 { volume.max(0.0).powi(3) } else { volume * volume }
}

/// The volume that sounds as `gain` does.
fn volume_of(gain: f32) -> f32 {
    if gain <= 1.0 { gain.max(0.0).cbrt() } else { gain.sqrt() }
}

#[derive(Default, Serialize, Deserialize)]
struct File {
    /// What the volumes mean: 1, as `gain` has it; 0 (before Dec 22, 2026), the gain itself.
    #[serde(default)]
    scale: u8,
    #[serde(default)]
    people: BTreeMap<String, Person>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    linked: Vec<Linked>,
}

/// What people.toml holds: people by name, and the accounts linked.
pub type People = (HashMap<String, Person>, Vec<Linked>);

fn path() -> Option<PathBuf> {
    Some(crate::prefs::config_dir()?.join("people.toml"))
}

/// The file's text for these people (only those with something set, by name).
pub fn to_text(people: &HashMap<String, Person>, linked: &[Linked]) -> String {
    let f = File { scale: 1, people: people.iter().filter(|(_, p)| !p.is_default()).map(|(n, p)| (n.clone(), p.clone())).collect(), linked: linked.to_vec() };
    toml::to_string(&f).unwrap_or_default()
}

/// The people in a file's text; volumes kept to 0..2 as the slider has them.
pub fn from_text(text: &str) -> Result<People, toml::de::Error> {
    let f: File = toml::from_str(text)?;
    let people = f
        .people
        .into_iter()
        .map(|(n, mut p)| {
            p.volume = if p.volume.is_finite() { p.volume.clamp(0.0, 2.0) } else { 1.0 };
            if f.scale == 0 {
                // they sound the same as before
                p.volume = volume_of(p.volume);
            }
            (n, p)
        })
        .collect();
    Ok((people, f.linked))
}

pub fn load() -> People {
    let Some(p) = path() else { return People::default() };
    let Ok(text) = std::fs::read_to_string(&p) else { return People::default() };
    match from_text(&text) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("zeux: people.toml is not valid ({}); kept as people.toml.broken", e.message());
            let _ = std::fs::rename(&p, p.with_extension("toml.broken"));
            People::default()
        }
    }
}

pub fn save(people: &HashMap<String, Person>, linked: &[Linked]) {
    let Some(p) = path() else { return };
    if people.values().all(Person::is_default) && linked.is_empty() && !p.exists() {
        return;
    }
    let text = to_text(people, linked);
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let tmp = p.with_extension("toml.tmp");
    if std::fs::write(&tmp, text).is_ok() {
        let _ = std::fs::rename(&tmp, &p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_keeps_only_what_is_set() {
        let mut m = HashMap::new();
        m.insert("ana".to_string(), Person { volume: 1.5, muted: false, note: "plays bass".into() });
        m.insert("luka \"the\" one".to_string(), Person { volume: 1.0, muted: true, note: String::new() });
        m.insert("nobody".to_string(), Person::default());
        let text = to_text(&m, &[]);
        assert!(!text.contains("nobody"));
        let back = from_text(&text).unwrap().0;
        assert_eq!(back.len(), 2);
        assert_eq!(back["ana"], m["ana"]);
        assert_eq!(back["luka \"the\" one"], m["luka \"the\" one"]);
        // out of range, and missing fields
        let back = from_text("scale = 1\n[people.x]\nvolume = 9\n[people.y]\nnote = \"hi\"\n").unwrap().0;
        assert_eq!(back["x"].volume, 2.0);
        assert_eq!(back["y"], Person { volume: 1.0, muted: false, note: "hi".into() });
        assert_eq!(from_text("").unwrap(), People::default());
    }

    #[test]
    fn accounts_of_one_person() {
        let a = |kind: &str, id: &str| Account { kind: kind.into(), id: id.into(), name: id.trim_start_matches('@').into() };
        let ids = |l: &[Account]| l.iter().map(|x| x.id.clone()).collect::<Vec<_>>();
        let (mx, mu, dc, other) = (a("matrix", "@ana:x.org"), a("mumble", "ana"), a("discord", "ana"), a("matrix", "@luka:x.org"));
        let mut all = vec![];
        link(&mut all, mx.clone(), mx.clone());
        assert!(all.is_empty());
        link(&mut all, mx.clone(), mu.clone());
        link(&mut all, mu.clone(), dc.clone());
        assert_eq!(ids(linked_with(&all, &dc)), ["@ana:x.org", "ana", "ana"]);
        assert!(linked_with(&all, &other).is_empty());
        // kept over a restart, next to what's set
        let m = HashMap::from([("ana".to_string(), Person { volume: 0.5, ..Default::default() })]);
        assert_eq!(from_text(&to_text(&m, &all)).unwrap(), (m, all.clone()));
        unlink(&mut all, &mx);
        assert_eq!((linked_with(&all, &mx).len(), linked_with(&all, &mu).len()), (0, 2));
        unlink(&mut all, &mu);
        assert!(all.is_empty());
    }

    #[test]
    fn volumes_from_before_sound_the_same() {
        let old = from_text("[people.x]\nvolume = 0.2\n[people.y]\nvolume = 1.5\n[people.z]\nvolume = 0.0\n").unwrap().0;
        assert!((old["x"].volume - 0.585).abs() < 0.001);
        for (n, g) in [("x", 0.2), ("y", 1.5), ("z", 0.0)] {
            assert!((gain(old[n].volume) - g).abs() < 0.001);
        }
        // and only once
        let again = from_text(&to_text(&old, &[])).unwrap().0;
        assert_eq!(again["x"], old["x"]);
        assert_eq!((gain(1.0), gain(2.0)), (1.0, 4.0));
    }
}
