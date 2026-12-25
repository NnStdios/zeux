//! What's typed in a chat and not sent yet (and the message it replies to), per chat, kept in
//! `drafts.toml` next to `prefs.toml`. A chat is known by its profile, its server's ID and its own
//! (`key`): by its name, two of the same name shared a draft, and a new name lost it.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Draft {
    #[serde(default)]
    pub text: String,
    /// (author, text) of the message it replies to
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply: Option<(String, String)>,
}

impl Draft {
    pub fn is_empty(&self) -> bool {
        self.text.is_empty() && self.reply.is_none()
    }

    /// What the sidebar shows of it: its first line with words, else the reply it is.
    pub fn line(&self) -> String {
        match self.text.lines().map(str::trim).find(|l| !l.is_empty()) {
            Some(l) => l.to_string(),
            None => self.reply.as_ref().map(|r| format!("a reply to {}", r.0)).unwrap_or_default(),
        }
    }
}

#[cfg(test)]
mod line_tests {
    use super::Draft;

    #[test]
    fn its_first_line_with_words() {
        assert_eq!(Draft { text: "\n  hi there \nmore".into(), reply: None }.line(), "hi there");
        assert_eq!(Draft { text: " ".into(), reply: Some(("Ana".into(), "x".into())) }.line(), "a reply to Ana");
        assert_eq!(Draft::default().line(), "");
    }
}

#[derive(Serialize, Deserialize)]
struct File {
    version: i64,
    #[serde(default)]
    chat: BTreeMap<String, Draft>,
}

fn path() -> Option<PathBuf> {
    Some(crate::prefs::config_dir()?.join("drafts.toml"))
}

pub fn load() -> BTreeMap<String, Draft> {
    let Some(text) = path().and_then(|f| std::fs::read_to_string(f).ok()) else { return BTreeMap::new() };
    match toml::from_str::<File>(&text) {
        Ok(f) => f.chat.into_iter().filter(|(_, d)| !d.is_empty()).collect(),
        Err(e) => {
            eprintln!("zeux: drafts.toml is not valid ({}); kept as drafts.toml.broken", e.message());
            if let Some(f) = path() {
                let _ = std::fs::rename(&f, f.with_extension("toml.broken"));
            }
            BTreeMap::new()
        }
    }
}

/// A chat's key: `group` (the profile and the server, or a DM's account) and its ID.
pub fn key(group: &str, id: &str) -> String {
    format!("{group}/={id}")
}

/// Drafts were kept by the chat's name: this one's come along to its key, its threads' too.
/// (`only`: no other chat has the name. Whose it was can't be told then, so it stays put.)
pub fn adopt(drafts: &mut BTreeMap<String, Draft>, group: &str, name: &str, id: &str, only: bool) {
    let old = format!("{group}/{name}");
    let thread = format!("{old}/thread/");
    let theirs: Vec<String> = drafts.keys().filter(|k| **k == old || k.starts_with(&thread)).cloned().collect();
    for k in theirs.into_iter().filter(|_| only) {
        if let Some(d) = drafts.remove(&k) {
            drafts.entry(key(group, id) + &k[old.len()..]).or_insert(d);
        }
    }
}

/// The file's text for these drafts (the caller compares it with the last one written).
pub fn to_text(drafts: &BTreeMap<String, Draft>) -> String {
    let chat = drafts.iter().filter(|(_, d)| !d.is_empty()).map(|(k, d)| (k.clone(), d.clone())).collect();
    toml::to_string(&File { version: 1, chat }).unwrap_or_default()
}

pub fn save_text(text: &str) {
    if let Some(f) = path() {
        crate::prefs::write_file(&f, text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kept_by_id() {
        let d = |t: &str| Draft { text: t.into(), reply: None };
        let mut m: BTreeMap<String, Draft> = [("Me/s/general".to_string(), d("a")), ("Me/s/general/thread/$1".into(), d("b")), ("Me/s/general talk".into(), d("c"))].into();
        // two rooms called that: nobody's
        adopt(&mut m, "Me/s", "general", "!1", false);
        assert_eq!(m.len(), 3);
        assert!(!m.contains_key(&key("Me/s", "!1")));
        adopt(&mut m, "Me/s", "general", "!1", true);
        let k = key("Me/s", "!1");
        assert_eq!((&m[&k], &m[&format!("{k}/thread/$1")], &m["Me/s/general talk"]), (&d("a"), &d("b"), &d("c")));
        // what is there already stays
        m.insert("Me/s/general".into(), d("old"));
        adopt(&mut m, "Me/s", "general", "!1", true);
        assert_eq!((m[&k].text.as_str(), m.len()), ("a", 3));
    }

    #[test]
    fn roundtrip() {
        let mut m = BTreeMap::new();
        m.insert("Personal/m1/general".to_string(), Draft { text: "hi \"there\"\nline two".into(), reply: Some(("ana".into(), "lunch?".into())) });
        m.insert("Personal/dm/x/ana".to_string(), Draft { text: "".into(), reply: None });
        let text = to_text(&m);
        let f: File = toml::from_str(&text).unwrap();
        assert_eq!(f.chat.len(), 1);
        assert_eq!(f.chat["Personal/m1/general"], m["Personal/m1/general"]);
    }
}
