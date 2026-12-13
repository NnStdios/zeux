//! The reactions you used last, newest first, in `reactions.txt` next to `prefs.toml` (one per
//! line). The hover toolbar on a message offers the first few, the reaction picker all of them.
//! Yours alone: not part of the settings share code.

use std::path::PathBuf;

/// What a fresh install offers (nn's usual first five, then three more).
pub const DEFAULT: [&str; 8] = ["💀", "👍", "☝️", "👀", "😭", "😂", "🔥", "👎"];
/// How many are remembered (the hover toolbar shows Settings → Quick reactions of them, the
/// picker all).
pub const KEEP: usize = 32;

fn path() -> Option<PathBuf> {
    Some(crate::prefs::config_dir()?.join("reactions.txt"))
}

pub fn load() -> Vec<String> {
    let text = path().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
    let v = parse(&text);
    if v.is_empty() { DEFAULT.iter().map(|s| s.to_string()).collect() } else { v }
}

fn parse(text: &str) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    for l in text.lines().map(str::trim).filter(|l| !l.is_empty() && l.chars().count() <= 16) {
        if !v.iter().any(|x| x == l) {
            v.push(l.to_string());
        }
    }
    v.truncate(KEEP);
    v
}

/// The list with the defaults it lacks after it, so a short history still fills the toolbar.
pub fn with_defaults(list: &[String]) -> Vec<String> {
    let mut v = list.to_vec();
    for d in DEFAULT {
        if !v.iter().any(|x| x == d) {
            v.push(d.to_string());
        }
    }
    v
}

/// `key` was just used: it goes first. Returns the new list.
pub fn used(list: &mut Vec<String>, key: &str) {
    let key = key.trim();
    if key.is_empty() {
        return;
    }
    list.retain(|x| x != key);
    list.insert(0, key.to_string());
    list.truncate(KEEP);
    if let Some(p) = path() {
        let _ = std::fs::create_dir_all(p.parent().unwrap_or(&p));
        let _ = std::fs::write(p, list.join("\n") + "\n");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parsing() {
        assert_eq!(parse("👍\n\n💀\n👍\n"), vec!["👍", "💀"]);
        assert!(parse("").is_empty());
    }

    #[test]
    fn short_history_is_filled_with_the_defaults() {
        let v = with_defaults(&["😭".to_string(), "🦀".to_string()]);
        assert_eq!(v[..2], ["😭", "🦀"]);
        assert_eq!(v.len(), 2 + DEFAULT.len() - 1);
        assert_eq!(v.iter().filter(|x| *x == "😭").count(), 1);
    }
}
