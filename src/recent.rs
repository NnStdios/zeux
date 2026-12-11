//! The reactions you used last, newest first, in `reactions.txt` next to `prefs.toml` (one per
//! line). The hover toolbar on a message offers the first few, the reaction picker all of them.
//! Yours alone: not part of the settings share code.

use std::path::PathBuf;

/// What a fresh install offers.
pub const DEFAULT: [&str; 4] = ["👍", "👎", "💀", "😭"];
/// How many are remembered.
pub const KEEP: usize = 9;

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
}
