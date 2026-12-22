//! What a search in a chat asks for: words, and filters written among them as other chat apps
//! have them (`from:ana has:file before:5.2.2024 release notes`).

use crate::{MediaKind, MessageInfo, MsgKind};
use chrono::{Datelike, Days, Local, NaiveDate, TimeZone};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Has {
    Link,
    Picture,
    Video,
    Audio,
    /// Any attachment.
    File,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Search {
    /// Every one of them has to be there; one in quotes can have spaces in it.
    pub words: Vec<String>,
    /// Names or addresses of who sent it (any one of them).
    pub from: Vec<String>,
    pub has: Vec<Has>,
    /// Names of the chats to look in (any one of them; a search of every chat).
    pub rooms: Vec<String>,
    /// Only what mentions you.
    pub mentions: bool,
    /// Sent from this moment on, and before this one (0: whenever).
    pub since_ms: u64,
    pub until_ms: u64,
}

/// A message as a search sees it.
#[derive(Clone, Copy, Debug, Default)]
pub struct Looked<'a> {
    pub sender: &'a str,
    pub sender_id: &'a str,
    pub text: &'a str,
    pub file_name: &'a str,
    pub media: Option<MediaKind>,
    pub mentions_me: bool,
    pub own: bool,
    pub ts_ms: u64,
}

impl<'a> From<&'a MessageInfo> for Looked<'a> {
    fn from(m: &'a MessageInfo) -> Self {
        Looked {
            sender: &m.sender,
            sender_id: &m.sender_id,
            // (who joined and left is said in a text too, and can be looked for)
            text: if m.kind == MsgKind::Undecryptable { "" } else { &m.text },
            file_name: &m.file_name,
            media: m.media.as_ref().map(|x| x.kind),
            mentions_me: m.mentions_me,
            own: m.own,
            ts_ms: m.ts_ms,
        }
    }
}

impl Search {
    /// Reads a query. A filter that can't be understood says why, for the user.
    pub fn parse(query: &str) -> Result<Search, String> {
        Self::parse_on(query, Local::now().date_naive())
    }

    fn parse_on(query: &str, today: NaiveDate) -> Result<Search, String> {
        let mut s = Search::default();
        for (word, quoted) in split(query) {
            let filter = if quoted { None } else { word.split_once(':') };
            let Some((name, v)) = filter.map(|(n, v)| (n.to_lowercase(), v.trim_matches('"'))) else {
                s.words.push(word);
                continue;
            };
            let day = || date(v, today).ok_or_else(|| format!("{name}: needs a day, like 5.2.2024, 2024-02-05 or yesterday"));
            match name.as_str() {
                "from" | "in" | "has" | "mentions" | "before" | "after" | "since" | "on" | "during" if v.is_empty() => return Err(format!("{name}: needs something after it")),
                "from" => s.from.push(v.trim_start_matches('@').to_string()),
                "in" => s.rooms.push(v.trim_start_matches('#').to_string()),
                "mentions" if v.eq_ignore_ascii_case("me") => s.mentions = true,
                "has" => s.has.push(match v.to_lowercase().as_str() {
                    "link" | "url" => Has::Link,
                    "image" | "picture" | "photo" | "gif" => Has::Picture,
                    "video" => Has::Video,
                    "audio" | "sound" | "voice" => Has::Audio,
                    "file" | "attachment" | "media" => Has::File,
                    _ => return Err("has: takes link, image, video, audio or file".into()),
                }),
                // the day itself is in neither of them, as in Discord
                "before" => s.until_ms = start(day()?.0),
                "after" => s.since_ms = start(day()?.1),
                "since" => s.since_ms = start(day()?.0),
                "on" | "during" => (s.since_ms, s.until_ms) = day().map(|(a, b)| (start(a), start(b)))?,
                // anything else with a colon in it is a word (a link, a time)
                _ => s.words.push(word),
            }
        }
        Ok(s)
    }

    pub fn is_empty(&self) -> bool {
        *self == Search::default()
    }

    /// Asks for more than words.
    pub fn filtered(&self) -> bool {
        *self != Search { words: self.words.clone(), ..Default::default() }
    }

    /// Asks for a chat by this name (or for none by name).
    pub fn wants_room(&self, name: &str) -> bool {
        self.rooms.is_empty() || self.rooms.iter().any(|r| crate::fold::contains(name, r) > 0)
    }

    pub fn finds(&self, m: Looked) -> bool {
        let has = |text: &str, q: &str| crate::fold::contains(text, q) > 0;
        !(m.text.is_empty() && m.file_name.is_empty() && m.media.is_none()) && self.words.iter().all(|w| has(m.text, w) || has(m.file_name, w)) && self.allows(m)
    }

    /// Only the filters (a server that looked for the words itself knows better what they match).
    pub fn allows(&self, m: Looked) -> bool {
        let has = |text: &str, q: &str| crate::fold::contains(text, q) > 0;
        (self.from.is_empty() || self.from.iter().any(|f| (f.eq_ignore_ascii_case("me") && m.own) || has(m.sender, f) || has(m.sender_id, f)))
            && self.has.iter().all(|h| match h {
                Has::Link => m.text.contains("https://") || m.text.contains("http://"),
                Has::Picture => matches!(m.media, Some(MediaKind::Image | MediaKind::Sticker)),
                Has::Video => m.media == Some(MediaKind::Video),
                Has::Audio => m.media == Some(MediaKind::Audio),
                Has::File => m.media.is_some() || !m.file_name.is_empty(),
            })
            && (!self.mentions || m.mentions_me)
            && m.ts_ms >= self.since_ms
            && (self.until_ms == 0 || (m.ts_ms > 0 && m.ts_ms < self.until_ms))
    }
}

/// The query's words, each with whether it was all in quotes; quotes after a filter's colon
/// (`from:"Ana Maria"`) keep its value together.
fn split(q: &str) -> Vec<(String, bool)> {
    let (mut out, mut word, mut inside, mut quoted) = (Vec::new(), String::new(), false, false);
    for c in q.chars() {
        match c {
            '"' | '“' | '”' => {
                if inside || word.is_empty() || word.ends_with(':') {
                    quoted |= word.is_empty() && !inside;
                    inside = !inside;
                } else {
                    word.push(c);
                }
            }
            c if c.is_whitespace() && !inside => {
                if !word.is_empty() {
                    out.push((std::mem::take(&mut word), quoted));
                }
                quoted = false;
            }
            c => word.push(c),
        }
    }
    if !word.is_empty() {
        out.push((word, quoted));
    }
    out
}

/// A day, a month or a year, as its first day and the first day after it: "5.2.2024",
/// "5.2." (this year), "2024-02-05", "2024-02", "2024", "today", "yesterday".
fn date(v: &str, today: NaiveDate) -> Option<(NaiveDate, NaiveDate)> {
    let one = |d: NaiveDate| Some((d, d.checked_add_days(Days::new(1))?));
    match v.to_lowercase().as_str() {
        "today" => return one(today),
        "yesterday" => return one(today.checked_sub_days(Days::new(1))?),
        _ => {}
    }
    let nums = |sep: char| v.trim_end_matches(sep).split(sep).map(|p| p.trim().parse::<i32>().ok()).collect::<Option<Vec<i32>>>();
    let ymd = |y: i32, m: i32, d: i32| NaiveDate::from_ymd_opt(y, u32::try_from(m).ok()?, u32::try_from(d).ok()?);
    let month = |y: i32, m: i32| Some((ymd(y, m, 1)?, if m == 12 { ymd(y + 1, 1, 1)? } else { ymd(y, m + 1, 1)? }));
    if v.contains(['.', '/']) {
        let year = |y: i32| if y < 100 { y + 2000 } else { y };
        return match nums(if v.contains('.') { '.' } else { '/' })?[..] {
            [d, m, y] => one(ymd(year(y), m, d)?),
            [d, m] => one(ymd(today.year(), m, d)?),
            _ => None,
        };
    }
    match nums('-')?[..] {
        [y, m, d] => one(ymd(y, m, d)?),
        [y, m] => month(y, m),
        [y] if (1970..3000).contains(&y) => Some((ymd(y, 1, 1)?, ymd(y + 1, 1, 1)?)),
        _ => None,
    }
}

/// When the day, month or year someone typed starts ("5.2.2024", "2024-02", "yesterday").
pub fn day_typed(v: &str) -> Option<u64> {
    date(v.trim(), Local::now().date_naive()).map(|(from, _)| start(from))
}

/// When a day starts here.
fn start(d: NaiveDate) -> u64 {
    // (a day whose midnight a clock change skips starts an hour later)
    (0..3).find_map(|h| Local.from_local_datetime(&d.and_hms_opt(h, 0, 0)?).earliest()).map_or(0, |t| t.timestamp_millis().max(0) as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    fn of(q: &str) -> Search {
        Search::parse_on(q, day(2026, 12, 21)).unwrap()
    }

    #[test]
    fn who_joined_and_left() {
        let m = MessageInfo { kind: MsgKind::System, sender: "Stoat".into(), text: "Ana joined.".into(), ts_ms: 5_000, ..Default::default() };
        let of = |s: Search| s.finds((&m).into());
        assert!(of(Search { words: vec!["ana".into()], ..Default::default() }) && of(Search { until_ms: 6_000, ..Default::default() }));
        assert!(!of(Search { until_ms: 5_000, ..Default::default() }) && !of(Search { has: vec![Has::File], ..Default::default() }));
        let locked = MessageInfo { kind: MsgKind::Undecryptable, ..m.clone() };
        assert!(!Search { until_ms: 6_000, ..Default::default() }.finds((&locked).into()));
    }

    #[test]
    fn words_and_filters() {
        let s = of(r#"release  from:"Ana Maria" from:@mira:x.org has:file "two words" https://x.org/a"#);
        assert_eq!(s.words, ["release", "two words", "https://x.org/a"]);
        assert_eq!((s.from, s.has), (vec!["Ana Maria".to_string(), "mira:x.org".into()], vec![Has::File]));
        assert!(of("").is_empty() && of("  ").is_empty() && !of("a").filtered() && of("mentions:me").filtered());
        let s = of(r#"plan in:#kafana in:"Tajna soba""#);
        assert_eq!((&s.words[..], &s.rooms[..]), (&["plan".to_string()][..], &["kafana".to_string(), "Tajna soba".into()][..]));
        assert!(s.wants_room("Stara Kafana") && s.wants_room("tajna soba") && !s.wants_room("Projekat") && of("plan").wants_room("Projekat"));
        // in quotes a filter is just text; a time or an unknown name isn't a filter
        assert_eq!(of(r#""from:ana" 12:30 re:plan"#).words, ["from:ana", "12:30", "re:plan"]);
        assert_eq!(of(r#"5"2 inch"#).words, [r#"5"2"#, "inch"]);
        for bad in ["before:soon", "has:cheese", "from:", "in:", "on:31.2.2024", "before:2024-13"] {
            assert!(Search::parse_on(bad, day(2026, 12, 21)).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_day_typed() {
        assert_eq!(day_typed(" 5.2.2024 "), Some(start(day(2024, 2, 5))));
        assert_eq!(day_typed("2024-02"), Some(start(day(2024, 2, 1))));
        assert_eq!(day_typed("soon"), None);
        assert_eq!(day_typed(""), None);
    }

    #[test]
    fn days() {
        let t = |d| start(d);
        let s = of("after:5.2.2024 before:2024-03-01");
        assert_eq!((s.since_ms, s.until_ms), (t(day(2024, 2, 6)), t(day(2024, 3, 1))));
        let s = of("on:yesterday");
        assert_eq!((s.since_ms, s.until_ms), (t(day(2026, 12, 20)), t(day(2026, 12, 21))));
        assert_eq!(of("since:3.4.").since_ms, t(day(2026, 4, 3)));
        assert_eq!(of("since:3/4/24").since_ms, t(day(2024, 4, 3)));
        let s = of("during:2024-12");
        assert_eq!((s.since_ms, s.until_ms), (t(day(2024, 12, 1)), t(day(2025, 1, 1))));
        assert_eq!(of("before:2024").until_ms, t(day(2024, 1, 1)));
    }

    #[test]
    fn what_it_finds() {
        let m = Looked { sender: "Đorđe", sender_id: "@dj:x.org", text: "Beleške o izdanju: https://x.org", ts_ms: start(day(2024, 2, 5)) + 1000, ..Default::default() };
        for yes in ["beleske", "izdanju beleške", "from:dorde", "from:dj has:link", "on:5.2.2024", "since:5.2.2024 o", "before:6.2.2024"] {
            assert!(of(yes).finds(m), "{yes}");
        }
        for no in ["izdanje", "from:ana", "from:me", "has:file", "before:5.2.2024", "after:5.2.2024", "mentions:me", "beleške nema"] {
            assert!(!of(no).finds(m), "{no}");
        }
        let pic = Looked { file_name: "Plan.PNG", media: Some(MediaKind::Image), own: true, mentions_me: true, ..Default::default() };
        assert!(of("plan has:image has:file from:me mentions:me").finds(pic) && !of("has:video").finds(pic));
        // when it was sent isn't known: no day fits it
        assert!(!of("before:2030").finds(pic));
        assert!(!of("from:me").finds(Looked { own: true, ..Default::default() }));
    }
}
