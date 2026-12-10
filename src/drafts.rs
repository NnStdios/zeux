//! What's typed in a chat and not sent yet (and the message it replies to), per chat, kept in
//! `drafts.toml` next to `prefs.toml`. A chat is named by profile, server id and channel (or
//! account and person for a DM), so the names survive restarts.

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
