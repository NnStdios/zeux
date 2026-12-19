//! The emoji pickers' data: every emoji by group (from the `emojis` crate, Unicode CLDR), and
//! search by name and :shortcode:.

use crate::{EmojiCategory, model};
use slint::SharedString;

/// Newer emoji than this draw as boxes with the system's emoji font (Segoe UI Emoji on Windows 11).
const NEWEST: (u32, u32) = (15, 0);

fn shown(e: &emojis::Emoji) -> bool {
    let v = e.emoji_version();
    let flags_ok = !cfg!(windows) || e.group() != emojis::Group::Flags;
    (v.major(), v.minor()) <= NEWEST && flags_ok
}

fn group_name(g: emojis::Group) -> (&'static str, &'static str) {
    use emojis::Group::*;
    match g {
        SmileysAndEmotion => ("SMILEYS & EMOTION", "😀"),
        PeopleAndBody => ("PEOPLE & BODY", "👋"),
        AnimalsAndNature => ("ANIMALS & NATURE", "🌿"),
        FoodAndDrink => ("FOOD & DRINK", "🍕"),
        TravelAndPlaces => ("TRAVEL & PLACES", "🚗"),
        Activities => ("ACTIVITIES", "⚽"),
        Objects => ("OBJECTS", "💡"),
        Symbols => ("SYMBOLS", "❤️"),
        Flags => ("FLAGS", "🏁"),
    }
}

/// The groups, each with its place in the picker's one list of them all (`cols` to a row).
pub fn categories(cols: usize) -> Vec<EmojiCategory> {
    let (mut start, mut rows) = (0, 0);
    emojis::Group::iter()
        .filter_map(|g| {
            let list: Vec<SharedString> = g.emojis().filter(|e| shown(e)).map(|e| e.as_str().into()).collect();
            if list.is_empty() {
                return None;
            }
            let (name, icon) = group_name(g);
            let n = list.len();
            let c = EmojiCategory { name: name.into(), icon: icon.into(), emojis: model(list), start: start as i32, rows: rows as i32 };
            start += n;
            rows += n.div_ceil(cols.max(1));
            Some(c)
        })
        .collect()
}

/// `cats` with `recent` before them as a group of its own, named `name`: the picker's first
/// cells, so the keyboard comes to them first.
pub fn with_recent(cats: &[EmojiCategory], recent: Vec<SharedString>, name: &str, cols: usize) -> Vec<EmojiCategory> {
    if recent.is_empty() {
        return cats.to_vec();
    }
    let (n, rows) = (recent.len() as i32, recent.len().div_ceil(cols.max(1)) as i32);
    let first = EmojiCategory { name: name.into(), icon: "🕒".into(), emojis: model(recent), start: 0, rows: 0 };
    std::iter::once(first).chain(cats.iter().map(|c| EmojiCategory { start: c.start + n, rows: c.rows + rows, ..c.clone() })).collect()
}

/// Emoji whose name or shortcode has every word of `q`, best first (a name or shortcode that
/// starts with it before one that only contains it).
pub fn search(q: &str) -> Vec<SharedString> {
    let q = q.trim().trim_matches(':').to_lowercase();
    if q.is_empty() {
        return vec![];
    }
    // an emoji typed or pasted in finds itself
    if let Some(e) = emojis::get(q.trim()) {
        return vec![e.as_str().into()];
    }
    let words: Vec<&str> = q.split([' ', '_']).filter(|w| !w.is_empty()).collect();
    let mut hits: Vec<(u8, &'static emojis::Emoji)> = emojis::iter()
        .filter(|e| shown(e))
        .filter_map(|e| {
            let name = e.name().to_lowercase();
            let codes: Vec<&str> = e.shortcodes().collect();
            let has = |w: &str| name.contains(w) || codes.iter().any(|c| c.contains(w));
            if !words.iter().all(|w| has(w)) {
                return None;
            }
            let score = if codes.iter().any(|c| *c == q.replace(' ', "_")) || name == q {
                0
            } else if codes.iter().any(|c| c.starts_with(words[0])) || name.starts_with(words[0]) {
                1
            } else if name.split(' ').any(|w| w.starts_with(words[0])) {
                2
            } else {
                3
            };
            Some((score, e))
        })
        .collect();
    hits.sort_by_key(|h| h.0);
    hits.truncate(180);
    hits.into_iter().map(|(_, e)| e.as_str().into()).collect()
}

/// The `:name` being typed before the caret (a letter or more after the colon, the colon at
/// the start or after a space or bracket), outside code: where its colon is (a byte offset) and
/// the name. `cursor` is a byte offset into `text`.
pub fn completing(text: &str, cursor: usize) -> Option<(usize, String)> {
    let before = text.get(..cursor)?;
    let colon = before.rfind(':')?;
    let name = &before[colon + 1..];
    if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '+' | '-')) {
        return None;
    }
    if before[..colon].chars().next_back().is_some_and(|c| !(c.is_whitespace() || matches!(c, '(' | '[' | '{' | '"' | '\''))) {
        return None;
    }
    // inside a ``` block, or `code` on this line
    if before.matches("```").count() % 2 == 1 {
        return None;
    }
    let line = &before[before.rfind('\n').map_or(0, |i| i + 1)..];
    if line.replace("```", "").matches('`').count() % 2 == 1 {
        return None;
    }
    Some((colon, name.to_string()))
}

/// An `@name` being typed before the caret (a byte offset), outside code: where its `@` is,
/// and the name so far.
pub fn mention_completing(text: &str, cursor: usize) -> Option<(usize, String)> {
    let before = text.get(..cursor)?;
    let at = before.rfind('@')?;
    let name = &before[at + 1..];
    if name.is_empty() || name.chars().count() > 32 || !name.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '-')) {
        return None;
    }
    if before[..at].chars().next_back().is_some_and(|c| !(c.is_whitespace() || matches!(c, '(' | '[' | '{' | '"' | '\''))) {
        return None;
    }
    if before.matches("```").count() % 2 == 1 {
        return None;
    }
    let line = &before[before.rfind('\n').map_or(0, |i| i + 1)..];
    if line.replace("```", "").matches('`').count() % 2 == 1 {
        return None;
    }
    Some((at, name.to_string()))
}

/// What the `@name` popup lists: the chat's people (`names`, the most likely first) and who
/// else `@` reaches there (`groups`, with what each notifies: `@room`, `@everyone`, roles).
/// Names starting with what was typed, then ones with a word starting with it, people before
/// groups in each; at most eight, each with its note ("" for a person).
pub fn mention_completions(query: &str, names: &[String], groups: &[(String, String)]) -> Vec<(String, String)> {
    let q = query.to_lowercase();
    let starts = |n: &str| n.to_lowercase().starts_with(&q);
    let word = |n: &str| n.to_lowercase().split([' ', '_', '.', '-']).any(|w| w.starts_with(&q));
    let people = names.iter().map(|n| (n.clone(), String::new()));
    let all: Vec<(String, String)> = people.chain(groups.iter().cloned()).collect();
    let mut out: Vec<(String, String)> = all.iter().filter(|(n, _)| starts(n)).cloned().collect();
    out.extend(all.iter().filter(|(n, _)| !starts(n) && word(n)).cloned());
    let mut seen = std::collections::HashSet::new();
    out.retain(|(n, _)| seen.insert(n.clone()));
    out.truncate(8);
    out
}

/// What the `:name` popup lists: the emoji and the shortcode each is typed as.
pub fn completions(name: &str) -> Vec<(SharedString, SharedString)> {
    search(name)
        .into_iter()
        .take(8)
        .map(|e| {
            let code = emojis::get(&e).and_then(|x| x.shortcode()).map(|c| format!(":{c}:")).unwrap_or_default();
            (e, code.into())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mentions_list_people_then_groups() {
        let names = vec!["Rob".to_string(), "Ana Rose".to_string(), "Rob".to_string()];
        let groups = vec![("room".to_string(), "Notifies everyone in the room".to_string())];
        let got: Vec<String> = mention_completions("ro", &names, &groups).into_iter().map(|x| x.0).collect();
        assert_eq!(got, ["Rob", "room", "Ana Rose"]);
        assert_eq!(mention_completions("roo", &names, &groups)[0].1, "Notifies everyone in the room");
    }

    #[test]
    fn completes_a_name_after_a_colon_outside_code() {
        let at = |t: &str| completing(t, t.len()).map(|x| x.1);
        assert_eq!(at(":sk"), Some("sk".into()));
        assert_eq!(at("hi :skull"), Some("skull".into()));
        assert_eq!(at("(:sob"), Some("sob".into()));
        assert_eq!(at(":s"), Some("s".into()));
        assert_eq!(at(":"), None);
        assert_eq!(at("12:30"), None);
        assert_eq!(at("http://x"), None);
        assert_eq!(at("`a :skull"), None);
        assert_eq!(at("```\n:skull"), None);
        assert_eq!(at("```\ncode\n```\n:skull"), Some("skull".into()));
        assert_eq!(at("`a` :skull"), Some("skull".into()));
        assert_eq!(at(":skull "), None);
        assert_eq!(completing("hi :sk tail", 6).map(|x| x.0), Some(3));
    }

    #[test]
    fn finds_by_name_and_shortcode() {
        let skull = search("skull");
        assert_eq!(skull.first().map(|s| s.as_str()), Some("💀"));
        let sob = search(":sob:");
        assert_eq!(sob.first().map(|s| s.as_str()), Some("😭"));
        assert!(search("thumbs").iter().any(|s| s.as_str() == "👍"));
        assert!(search("").is_empty());
        assert!(search("zzzqqq").is_empty());
    }
}
