//! The emoji pickers' data: every emoji by group (from the `emojis` crate, Unicode CLDR), and
//! search by name and :shortcode:.

use crate::{EmojiCategory, model};
use slint::SharedString;
use std::sync::atomic::{AtomicU8, Ordering};

/// Newer emoji than this draw as boxes with the system's emoji font (Segoe UI Emoji on Windows 11).
const NEWEST: (u32, u32) = (15, 0);

/// The skin tone picked (0: none, 1 light to 5 dark).
static TONE: AtomicU8 = AtomicU8::new(0);

pub fn set_tone(tone: &str) {
    TONE.store(tone.parse().ok().filter(|t| *t <= 5).unwrap_or(0), Ordering::Relaxed);
}

/// `e` as the picker gives it: in the tone picked, when it comes in tones.
fn toned(e: &'static emojis::Emoji) -> SharedString {
    in_tone(e, TONE.load(Ordering::Relaxed)).into()
}

fn in_tone(e: &'static emojis::Emoji, tone: u8) -> &'static str {
    use emojis::SkinTone::*;
    let tone = match tone {
        1 => Light,
        2 => MediumLight,
        3 => Medium,
        4 => MediumDark,
        5 => Dark,
        _ => return e.as_str(),
    };
    e.with_skin_tone(tone).unwrap_or(e).as_str()
}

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
            let list: Vec<SharedString> = g.emojis().filter(|e| shown(e)).map(toned).collect();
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

/// Emoji matching `q`, best first, each with the shortcode it matched by (its first, when its
/// name matched better). Ranked as the quick switcher ranks chats (`fold::rank`): letters side
/// by side before spread out, at the start before inside, and among those the shortest name
/// first, so `:facep` puts facepalm (`facepalm`) before the fist (`facepunch`), and a whole
/// shortcode typed out puts its emoji first. Before the rest of those with a word that starts
/// with `q`, the ones you use, the most used first (`uses`): `:sk` is the skull to who sends it.
fn ranked(q: &str, uses: impl Fn(&str) -> u32) -> Vec<(&'static emojis::Emoji, &'static str)> {
    let q = q.trim().trim_matches(':').to_lowercase().replace('_', " ");
    if q.is_empty() {
        return vec![];
    }
    // an emoji typed or pasted in finds itself
    if let Some(e) = emojis::get(q.trim()) {
        return vec![(e, e.shortcode().unwrap_or(""))];
    }
    // (score, length of what matched, the emoji's place, the emoji, the shortcode shown)
    let mut hits: Vec<(i32, usize, usize, &'static emojis::Emoji, &'static str)> = emojis::iter()
        .filter(|e| shown(e))
        .enumerate()
        .filter_map(|(at, e)| {
            let first = e.shortcode().unwrap_or("");
            let mut best: Option<(i32, usize, &'static str)> = None;
            let mut take = |score: i32, len: usize, code: &'static str| {
                if best.is_none_or(|(s, l, _)| score > s || (score == s && len < l)) {
                    best = Some((score, len, code));
                }
            };
            for c in e.shortcodes() {
                let spaced = c.replace('_', " ");
                if let Some(r) = crate::fold::rank(&spaced, &q) {
                    take(r + if spaced == q { 1000 } else { 0 }, c.len(), c);
                }
            }
            let name = e.name().to_lowercase();
            if let Some(r) = crate::fold::rank(&name, &q) {
                take(r + if name == q { 1000 } else { 0 }, name.len(), first);
            }
            best.map(|(s, l, c)| (s, l, at, e, c))
        })
        .collect();
    // (fold::rank: 112 and up is the letters side by side at a word's start; 1000 more is a
    // whole name)
    let used = |h: &(i32, usize, usize, &'static emojis::Emoji, &'static str)| if (112..1000).contains(&h.0) { uses(h.3.as_str()) } else { 0 };
    hits.sort_by_cached_key(|h| (h.0 < 1000, std::cmp::Reverse(used(h)), std::cmp::Reverse(h.0), h.1, h.2));
    hits.truncate(180);
    hits.into_iter().map(|h| (h.3, h.4)).collect()
}

/// Emoji matching `q`, best first (the picker's search).
pub fn search(q: &str) -> Vec<SharedString> {
    ranked(q, crate::recent::uses).into_iter().map(|(e, _)| toned(e)).collect()
}

/// The `:name` being typed before the caret (a letter or more after the colon, the colon at
/// the start or after a space or bracket), outside code: where its colon is (a byte offset) and
/// the name, with the colon after it when that's typed too. `cursor` is a byte offset into
/// `text`.
pub fn completing(text: &str, cursor: usize) -> Option<(usize, String)> {
    let before = text.get(..cursor)?;
    let open = before.strip_suffix(':').unwrap_or(before);
    let colon = open.rfind(':')?;
    let name = &open[colon + 1..];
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
    Some((colon, before[colon + 1..].to_string()))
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

/// What the `@name` popup lists: the chat's people (`names`, the most likely first; a note is
/// the name of somebody who is written by address) and who else `@` reaches there (`groups`,
/// with what each notifies: `@room`, `@everyone`, roles). Names starting with what was typed,
/// then ones with a word starting with it, people before groups in each; at most eight, each
/// with its note.
pub fn mention_completions(query: &str, names: &[(String, String)], groups: &[(String, String)]) -> Vec<(String, String)> {
    let q = query.to_lowercase();
    let starts = |n: &str| n.to_lowercase().starts_with(&q);
    let word = |n: &str| n.to_lowercase().split([' ', '_', '.', '-']).any(|w| w.starts_with(&q));
    // (typed, note, what else it goes by)
    let people = names.iter().map(|(n, note)| (n, note, note.as_str()));
    let all: Vec<(&String, &String, &str)> = people.chain(groups.iter().map(|(n, note)| (n, note, ""))).collect();
    let first = |x: &(&String, &String, &str)| starts(x.0) || (!x.2.is_empty() && starts(x.2));
    let mut out: Vec<(String, String)> = all.iter().filter(|x| first(x)).map(|x| (x.0.clone(), x.1.clone())).collect();
    out.extend(all.iter().filter(|x| !first(x) && (word(x.0) || word(x.2) && !x.2.is_empty())).map(|x| (x.0.clone(), x.1.clone())));
    let mut seen = std::collections::HashSet::new();
    out.retain(|(n, _)| seen.insert(n.clone()));
    out.truncate(8);
    out
}

/// The one emoji `text` is: typed in ("👍", as it is) or by its shortcode (":thumbsup:", in the
/// tone picked). None for anything else.
pub fn one(text: &str) -> Option<String> {
    if let Some(code) = text.strip_prefix(':').and_then(|t| t.strip_suffix(':')).filter(|c| !c.is_empty()) {
        return emojis::get_by_shortcode(code).map(|e| toned(e).to_string());
    }
    emojis::get(text).map(|_| text.to_string())
}

/// What the `:name` popup lists: the emoji and the shortcode each is typed as. Typed to the
/// end (`name:`), only the one it is.
pub fn completions(name: &str) -> Vec<(SharedString, SharedString)> {
    if let Some(whole) = name.strip_suffix(':') {
        return emojis::get_by_shortcode(whole).map(|e| (toned(e), format!(":{whole}:").into())).into_iter().collect();
    }
    completions_by(name, crate::recent::uses)
}

fn completions_by(name: &str, uses: impl Fn(&str) -> u32) -> Vec<(SharedString, SharedString)> {
    ranked(name, uses)
        .into_iter()
        .take(8)
        .map(|(e, code)| (toned(e), if code.is_empty() { SharedString::new() } else { format!(":{code}:").into() }))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mentions_list_people_then_groups() {
        let by_name = |n: &str| (n.to_string(), String::new());
        let names = vec![by_name("Rob"), by_name("Ana Rose"), by_name("Rob")];
        let groups = vec![("room".to_string(), "Notifies everyone in the room".to_string())];
        let got: Vec<String> = mention_completions("ro", &names, &groups).into_iter().map(|x| x.0).collect();
        assert_eq!(got, ["Rob", "room", "Ana Rose"]);
        assert_eq!(mention_completions("roo", &names, &groups)[0].1, "Notifies everyone in the room");
        // two of one name: by address, found by the name too
        let two = [("a1:x.org".to_string(), "Rob".to_string()), ("a2:x.org".to_string(), "Rob".to_string())];
        assert_eq!(mention_completions("rob", &two, &groups), two);
        assert_eq!(mention_completions("a2", &two, &groups), two[1..]);
    }

    #[test]
    fn one_emoji_typed_or_by_name() {
        assert_eq!(one(":thumbsup:").as_deref(), Some("👍"));
        assert_eq!(one("👍").as_deref(), Some("👍"));
        assert_eq!(one("👍🏽").as_deref(), Some("👍🏽"));
        assert_eq!(one("1"), None);
        assert_eq!(one("👍👍"), None);
        assert_eq!(one("::"), None);
        assert_eq!(one(":no_such_one:"), None);
        assert_eq!(one("thumbsup"), None);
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
        // the colon after it typed too
        assert_eq!(at("hi :skull:"), Some("skull:".into()));
        assert_eq!((at("::"), at("12:30:"), at(":skull: :"), at("`:skull:")), (None, None, None, None));
        assert_eq!(completing("hi :sk tail", 6).map(|x| x.0), Some(3));
    }

    #[test]
    fn hands_come_in_tones() {
        let get = |e: &str, tone| in_tone(emojis::get(e).unwrap(), tone);
        assert_eq!((get("👍", 0), get("👍", 1), get("👍", 5)), ("👍", "👍🏻", "👍🏿"));
        assert_eq!(get("🧑‍🚀", 3), "🧑🏽‍🚀");
        // (no tones: as it is)
        assert_eq!((get("🔥", 4), get("😀", 2)), ("🔥", "😀"));
    }

    #[test]
    fn the_ones_you_use_come_first() {
        let uses = |e: &str| match e {
            "💀" => 40,
            "😭" => 90,
            _ => 0,
        };
        let first = |q: &str| completions_by(q, uses).first().map(|x| x.0.to_string());
        assert_eq!(first("sk").as_deref(), Some("💀"));
        assert_eq!(first("s").as_deref(), Some("😭"));
        // a whole name is still that one
        assert_ne!(first("ski").as_deref(), Some("💀"));
        assert_eq!(first("ski"), completions_by("ski", |_| 0).first().map(|x| x.0.to_string()));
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
        // the closest shortcode first, and the one it matched by shown
        let first = |q: &str| completions(q).first().map(|x| x.1.to_string());
        assert_eq!(first("facep").as_deref(), Some(":facepalm:"));
        assert_eq!(first("facepalm").as_deref(), Some(":facepalm:"));
        assert_eq!(first("joy").as_deref(), Some(":joy:"));
        assert_eq!(completions("sob:"), [("😭".into(), ":sob:".into())]);
        assert!(completions("so:").is_empty());
        assert_eq!(first("thumbsup").as_deref(), Some(":thumbsup:"));
    }
}
