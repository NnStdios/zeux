//! IRC lines: reading and writing them (RFC 1459, RFC 2812, IRCv3 message tags).

/// A line as it came: `@tags :prefix COMMAND params :last one`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Line {
    pub tags: Vec<(String, String)>,
    /// Who it's from: `nick!user@host`, or a server's name.
    pub prefix: String,
    pub command: String,
    pub params: Vec<String>,
}

impl Line {
    pub fn parse(s: &str) -> Option<Line> {
        let mut l = Line::default();
        let mut s = s.trim_end_matches(['\r', '\n']);
        if let Some(rest) = s.strip_prefix('@') {
            let (tags, rest) = rest.split_once(' ')?;
            l.tags = tags
                .split(';')
                .filter(|t| !t.is_empty())
                .map(|t| {
                    let (k, v) = t.split_once('=').unwrap_or((t, ""));
                    (k.to_string(), unescape(v))
                })
                .collect();
            s = rest.trim_start_matches(' ');
        }
        if let Some(rest) = s.strip_prefix(':') {
            let (p, rest) = rest.split_once(' ')?;
            l.prefix = p.into();
            s = rest.trim_start_matches(' ');
        }
        while !s.is_empty() {
            if let Some(last) = s.strip_prefix(':').filter(|_| !l.command.is_empty()) {
                l.params.push(last.into());
                break;
            }
            let (w, rest) = s.split_once(' ').unwrap_or((s, ""));
            if l.command.is_empty() {
                l.command = w.to_ascii_uppercase();
            } else {
                l.params.push(w.into());
            }
            s = rest.trim_start_matches(' ');
        }
        (!l.command.is_empty()).then_some(l)
    }

    pub fn tag(&self, k: &str) -> Option<&str> {
        self.tags.iter().find(|t| t.0 == k).map(|t| t.1.as_str())
    }

    /// The `i`th parameter, "" when there is none.
    pub fn at(&self, i: usize) -> &str {
        self.params.get(i).map_or("", |p| p.as_str())
    }

    pub fn last(&self) -> &str {
        self.params.last().map_or("", |p| p.as_str())
    }

    /// The nickname it's from (or the server).
    pub fn nick(&self) -> &str {
        self.prefix.split(['!', '@']).next().unwrap_or("")
    }
}

fn unescape(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    let mut it = v.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some(':') => out.push(';'),
            Some('s') => out.push(' '),
            Some('r') => out.push('\r'),
            Some('n') => out.push('\n'),
            Some(c) => out.push(c),
            None => {}
        }
    }
    out
}

pub fn escape(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    for c in v.chars() {
        match c {
            ';' => out.push_str("\\:"),
            ' ' => out.push_str("\\s"),
            '\r' => out.push_str("\\r"),
            '\n' => out.push_str("\\n"),
            '\\' => out.push_str("\\\\"),
            c => out.push(c),
        }
    }
    out
}

/// A line of ours: `words`, then `last` (which may have spaces in it). Nothing given to it can
/// end the line early and start another.
pub fn line(words: &[&str], last: Option<&str>) -> String {
    let mut s = words.iter().map(|w| w.chars().filter(|c| !matches!(c, '\r' | '\n' | '\0' | ' ')).collect::<String>()).collect::<Vec<_>>().join(" ");
    if let Some(l) = last {
        s.push_str(" :");
        s.extend(l.chars().map(|c| if matches!(c, '\r' | '\n' | '\0') { ' ' } else { c }));
    }
    s
}

/// Which letters a server takes as the same.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Casemap {
    /// `{}|^` are the small `[]\~`.
    #[default]
    Rfc1459,
    Strict,
    Ascii,
}

impl Casemap {
    pub fn named(s: &str) -> Casemap {
        match s {
            "rfc1459" => Casemap::Rfc1459,
            "strict-rfc1459" | "rfc1459-strict" => Casemap::Strict,
            _ => Casemap::Ascii,
        }
    }

    pub fn fold(self, s: &str) -> String {
        s.chars()
            .map(|c| match c {
                '[' if self != Casemap::Ascii => '{',
                ']' if self != Casemap::Ascii => '}',
                '\\' if self != Casemap::Ascii => '|',
                '~' if self == Casemap::Rfc1459 => '^',
                c => c.to_ascii_lowercase(),
            })
            .collect()
    }
}

/// `text` in pieces of at most `max` bytes, at spaces where there are any.
pub fn split(text: &str, max: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while rest.len() > max {
        let mut cut = max.max(4);
        while !rest.is_char_boundary(cut) {
            cut -= 1;
        }
        // (a space near the front would leave a stub)
        let at = rest[..cut].rfind(' ').filter(|&i| i > cut / 2);
        out.push(rest[..at.unwrap_or(cut)].to_string());
        rest = &rest[at.map_or(cut, |i| i + 1)..];
    }
    if !rest.is_empty() {
        out.push(rest.to_string());
    }
    out
}

/// What came in, as text: UTF-8, or Latin-1 from those who still send it.
pub fn decode(b: &[u8]) -> String {
    match std::str::from_utf8(b) {
        Ok(s) => s.to_string(),
        Err(_) => b.iter().map(|&c| c as char).collect(),
    }
}

/// Bold, italics, strikethrough and monospace as Markdown, which Zeux shows; colours and the
/// rest of IRC's formatting are dropped.
pub fn to_markdown(s: &str) -> String {
    if !s.chars().any(|c| c.is_control()) {
        return s.to_string();
    }
    // (bold, italics, strikethrough, monospace)
    let mut now = [false; 4];
    let mut runs: Vec<([bool; 4], String)> = Vec::new();
    let mut push = |now: [bool; 4], c: char| match runs.last_mut() {
        Some((st, t)) if *st == now => t.push(c),
        _ => runs.push((now, c.to_string())),
    };
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\x02' => now[0] = !now[0],
            '\x1d' => now[1] = !now[1],
            '\x1e' => now[2] = !now[2],
            '\x11' => now[3] = !now[3],
            '\x0f' => now = [false; 4],
            // colours: up to two digits, and a comma with up to two more
            '\x03' => {
                let digits = |it: &mut std::iter::Peekable<std::str::Chars>| (0..2).take_while(|_| it.next_if(|c| c.is_ascii_digit()).is_some()).count();
                if digits(&mut it) > 0 {
                    let mut ahead = it.clone();
                    if ahead.next() == Some(',') && ahead.next().is_some_and(|c| c.is_ascii_digit()) {
                        it.next();
                        digits(&mut it);
                    }
                }
            }
            '\x04' => for _ in 0..6 {
                if it.next_if(|c| c.is_ascii_hexdigit()).is_none() {
                    break;
                }
            },
            '\t' => push(now, ' '),
            c if c.is_control() => {}
            c => push(now, c),
        }
    }
    let mut out = String::new();
    for (st, t) in runs {
        let inner = t.trim();
        // marks around nothing, or with a space inside them, would show as typed
        if inner.is_empty() || st == [false; 4] {
            out.push_str(&t);
            continue;
        }
        let marks: Vec<&str> = if st[3] { vec!["`"] } else { [(st[0], "**"), (st[1], "*"), (st[2], "~~")].iter().filter(|m| m.0).map(|m| m.1).collect() };
        let lead = t.len() - t.trim_start().len();
        out.push_str(&t[..lead]);
        marks.iter().for_each(|m| out.push_str(m));
        out.push_str(inner);
        marks.iter().rev().for_each(|m| out.push_str(m));
        out.push_str(&t[lead + inner.len()..]);
    }
    out
}

/// A letter a nickname can have in it.
pub fn in_nick(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '-' | '[' | ']' | '\\' | '`' | '^' | '{' | '}' | '|')
}

/// `nick` is said in `text`, as a word.
pub fn mentions(text: &str, nick: &str) -> bool {
    let (t, n) = (text.to_ascii_lowercase(), nick.to_ascii_lowercase());
    if n.is_empty() {
        return false;
    }
    t.match_indices(&n).any(|(i, _)| !t[..i].chars().next_back().is_some_and(in_nick) && !t[i + n.len()..].chars().next().is_some_and(in_nick))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_in_and_out() {
        let l = Line::parse("@time=2026-01-01T00:00:00.000Z;+x=a\\sb\\: :ana!~a@host PRIVMSG #c :hi there :)\r\n").unwrap();
        assert_eq!((l.nick(), l.command.as_str(), l.at(0), l.last()), ("ana", "PRIVMSG", "#c", "hi there :)"));
        assert_eq!(l.tag("+x"), Some("a b;"));
        assert_eq!(Line::parse("PING x").unwrap().at(0), "x");
        assert_eq!(Line::parse(":s 332 me  #c :").unwrap().params, ["me", "#c", ""]);
        for bad in ["", ":only", "@a", "@a :b", "\r\n"] {
            assert_eq!(Line::parse(bad), None, "{bad:?}");
        }
        // nothing typed can start a line of its own
        assert_eq!(line(&["TOPIC", "#a\r\nQUIT"], Some("x\r\nQUIT :y")), "TOPIC #aQUIT :x  QUIT :y");
        assert_eq!(unescape(&escape("a; b\\\r\n")), "a; b\\\r\n");
    }

    #[test]
    fn long_text_is_split() {
        assert_eq!(split("one two three", 8), ["one two", "three"]);
        assert_eq!(split("žžžž", 5), ["žž", "žž"]);
        assert_eq!(split(&"a".repeat(10), 4).concat(), "a".repeat(10));
        assert!(split("", 5).is_empty());
    }

    #[test]
    fn formatting() {
        assert_eq!(to_markdown("plain *as is*"), "plain *as is*");
        assert_eq!(to_markdown("\x02bold \x02and \x1dslanted\x0f."), "**bold** and *slanted*.");
        assert_eq!(to_markdown("\x0304,01red\x03 \x03plain\x0312, x"), "red plain, x");
        assert_eq!(to_markdown("\x11code\x11\x02\x02"), "`code`");
        assert_eq!(to_markdown("\x04ff0000hex\x07"), "hex");
    }

    #[test]
    fn names() {
        assert_eq!(Casemap::Rfc1459.fold("Nn[A]~"), "nn{a}^");
        assert_eq!(Casemap::Ascii.fold("Nn[A]"), "nn[a]");
        assert!(mentions("hey NN: look", "nn") && mentions("nn", "nn"));
        assert!(!mentions("nn_ is another", "nn") && !mentions("running", "nn"));
        assert_eq!(decode(b"caf\xe9"), "café");
    }
}
