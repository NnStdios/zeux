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

pub fn categories() -> Vec<EmojiCategory> {
    emojis::Group::iter()
        .filter_map(|g| {
            let list: Vec<SharedString> = g.emojis().filter(|e| shown(e)).map(|e| e.as_str().into()).collect();
            if list.is_empty() {
                return None;
            }
            let (name, icon) = group_name(g);
            Some(EmojiCategory { name: name.into(), icon: icon.into(), emojis: model(list) })
        })
        .collect()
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

#[cfg(test)]
mod tests {
    use super::*;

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
