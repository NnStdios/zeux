//! The reactions you used last, newest first, in `reactions.txt` next to `prefs.toml` (one per
//! line). The hover toolbar on a message offers the first few, the reaction picker all of them.
//! And how often you used each emoji, in a message or as a reaction, in `emoji.txt` (its count,
//! a space, the emoji): what a search finds is ranked by it.
//! Yours alone: not part of the settings share code.

use std::cell::RefCell;
use std::collections::HashMap;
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

thread_local! {
    static USES: RefCell<Option<HashMap<String, u32>>> = const { RefCell::new(None) };
}

/// An emoji without its variation selector and skin tone (`❤` and `❤️` are the same one, and so
/// are `👍` and `👍🏽`).
fn plain(e: &str) -> String {
    e.trim().replace(|c| matches!(c, '\u{fe0f}' | '\u{1f3fb}'..='\u{1f3ff}'), "")
}

fn uses_path() -> Option<PathBuf> {
    // (tests rank by what they are given)
    if cfg!(test) { None } else { Some(crate::prefs::config_dir()?.join("emoji.txt")) }
}

fn parse_uses(text: &str) -> HashMap<String, u32> {
    text.lines().filter_map(|l| l.split_once(' ')).filter_map(|(n, e)| Some((plain(e), n.parse().ok()?))).filter(|(e, _)| !e.is_empty()).collect()
}

fn with_uses<R>(f: impl FnOnce(&mut HashMap<String, u32>) -> R) -> R {
    USES.with(|u| {
        f(u.borrow_mut().get_or_insert_with(|| match uses_path().map(std::fs::read_to_string) {
            Some(Ok(t)) => parse_uses(&t),
            // none counted yet: the reactions used last stand for it
            Some(Err(_)) => load().iter().map(|e| (plain(e), 1)).collect(),
            None => HashMap::new(),
        }))
    })
}

/// How often you used an emoji.
pub fn uses(e: &str) -> u32 {
    with_uses(|u| u.get(&plain(e)).copied().unwrap_or(0))
}

/// An emoji was used once more.
pub fn count(e: &str) {
    let e = plain(e);
    // (a server's own emoji is a reaction by its address)
    if e.is_empty() || e.len() > 64 || e.contains([' ', '\n', ':']) {
        return;
    }
    let text = with_uses(|u| {
        let n = u.entry(e).or_default();
        *n = n.saturating_add(1);
        let mut all: Vec<_> = u.iter().collect();
        all.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
        all.iter().map(|(e, n)| format!("{n} {e}\n")).collect::<String>()
    });
    if let Some(p) = uses_path() {
        let _ = std::fs::create_dir_all(p.parent().unwrap_or(&p));
        let _ = std::fs::write(p, text);
    }
}

/// `key` was just used: it goes first. Returns the new list.
pub fn used(list: &mut Vec<String>, key: &str) {
    let key = key.trim();
    if key.is_empty() {
        return;
    }
    count(key);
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
    fn uses_are_counted_whatever_the_variation() {
        let u = parse_uses("12 💀\n3 ❤️\nx 👍\n\n");
        assert_eq!((u.get("💀"), u.get("❤"), u.len()), (Some(&12), Some(&3), 2));
        count("❤️");
        count("❤");
        assert_eq!((uses("❤️"), uses("💀")), (2, 0));
    }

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
