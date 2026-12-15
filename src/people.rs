//! What you set for one person: how loud voice plays them, whether it's muted, and a note
//! (the profile card). Kept in `people.toml` next to the settings, by the name voice and the
//! profile card know them by; only people with something set are written.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Person {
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
    fn is_default(&self) -> bool {
        (self.volume - 1.0).abs() < 0.001 && !self.muted && self.note.is_empty()
    }
}

#[derive(Default, Serialize, Deserialize)]
struct File {
    #[serde(default)]
    people: BTreeMap<String, Person>,
}

fn path() -> Option<PathBuf> {
    Some(crate::prefs::config_dir()?.join("people.toml"))
}

/// The file's text for these people (only those with something set, by name).
pub fn to_text(people: &HashMap<String, Person>) -> String {
    let f = File { people: people.iter().filter(|(_, p)| !p.is_default()).map(|(n, p)| (n.clone(), p.clone())).collect() };
    toml::to_string(&f).unwrap_or_default()
}

/// The people in a file's text; volumes kept to 0..2 as the slider has them.
pub fn from_text(text: &str) -> Result<HashMap<String, Person>, toml::de::Error> {
    let f: File = toml::from_str(text)?;
    Ok(f.people
        .into_iter()
        .map(|(n, mut p)| {
            p.volume = if p.volume.is_finite() { p.volume.clamp(0.0, 2.0) } else { 1.0 };
            (n, p)
        })
        .collect())
}

pub fn load() -> HashMap<String, Person> {
    let Some(p) = path() else { return HashMap::new() };
    let Ok(text) = std::fs::read_to_string(&p) else { return HashMap::new() };
    match from_text(&text) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("zeux: people.toml is not valid ({}); kept as people.toml.broken", e.message());
            let _ = std::fs::rename(&p, p.with_extension("toml.broken"));
            HashMap::new()
        }
    }
}

pub fn save(people: &HashMap<String, Person>) {
    let Some(p) = path() else { return };
    let text = to_text(people);
    if text.trim().is_empty() && !p.exists() {
        return;
    }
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
        let text = to_text(&m);
        assert!(!text.contains("nobody"));
        let back = from_text(&text).unwrap();
        assert_eq!(back.len(), 2);
        assert_eq!(back["ana"], m["ana"]);
        assert_eq!(back["luka \"the\" one"], m["luka \"the\" one"]);
        // out of range, and missing fields
        let back = from_text("[people.x]\nvolume = 9\n[people.y]\nnote = \"hi\"\n").unwrap();
        assert_eq!(back["x"].volume, 2.0);
        assert_eq!(back["y"], Person { volume: 1.0, muted: false, note: "hi".into() });
        assert!(from_text("").unwrap().is_empty());
    }
}
