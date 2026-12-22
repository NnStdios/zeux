//! A message longer than its platform takes, as several that read as it would have.
//!
//! A code block goes as a message of its own, so it's copied in one go; one that is too long
//! by itself is cut between its lines, each part a block of the same language. Other text is
//! cut where a reader pauses: between paragraphs, else lines, sentences, words.

/// How much a platform takes in one message: characters and bytes, 0 for no limit.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Limit {
    pub chars: usize,
    pub bytes: usize,
}

impl Limit {
    pub fn fits(&self, t: &str) -> bool {
        (self.bytes == 0 || t.len() <= self.bytes) && (self.chars == 0 || t.len() <= self.chars || t.chars().count() <= self.chars)
    }

    /// The longest start of `t` that fits (a character at least).
    fn most(&self, t: &str) -> usize {
        let mut end = t.len();
        if self.chars > 0 {
            end = t.char_indices().nth(self.chars).map_or(end, |(i, _)| i);
        }
        if self.bytes > 0 {
            end = end.min(self.bytes);
        }
        while !t.is_char_boundary(end) {
            end -= 1;
        }
        if end == 0 { t.chars().next().map_or(0, char::len_utf8) } else { end }
    }

    fn less(&self, chars: usize) -> Limit {
        let l = |n: usize| if n == 0 { 0 } else { n.saturating_sub(chars).max(1) };
        Limit { chars: l(self.chars), bytes: l(self.bytes) }
    }
}

/// The messages `text` goes as (itself, when it fits).
pub fn split(text: &str, limit: Limit) -> Vec<String> {
    if limit.fits(text) {
        return vec![text.to_string()];
    }
    let mut out = Vec::new();
    for p in pieces(text) {
        match p {
            Piece::Text(t) => plain(t.trim_matches('\n'), limit, &mut out),
            Piece::Code { open, body } => code(open, body, limit, &mut out),
        }
    }
    out.retain(|m| !m.trim().is_empty());
    out
}

enum Piece<'a> {
    Text(&'a str),
    /// A fenced block: its opening line (```` ```rust ````) and what's in it.
    Code { open: &'a str, body: &'a str },
}

/// The fence a line opens or closes a block with.
fn fence(line: &str) -> Option<&str> {
    let l = line.trim_start();
    let c = l.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let n = l.chars().take_while(|x| *x == c).count();
    // (```like this``` is code within a line)
    (n >= 3 && !(c == '`' && l[n..].contains('`'))).then(|| &l[..n])
}

fn pieces(text: &str) -> Vec<Piece<'_>> {
    let mut out = Vec::new();
    // where the text so far began, and the block that is open: its fence, its first line, and
    // where that and what's in it began
    let mut from = 0;
    let mut open: Option<(&str, &str, usize)> = None;
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let start = at;
        at += line.len();
        match (open, fence(line)) {
            (None, Some(f)) => {
                out.push(Piece::Text(&text[from..start]));
                open = Some((f, line.trim_end(), at));
                from = start;
            }
            (Some((f, first, body)), Some(g)) if g.starts_with(f) && line.trim() == g => {
                out.push(Piece::Code { open: first, body: text[body..start].trim_end_matches('\n') });
                open = None;
                from = at;
            }
            _ => {}
        }
    }
    match open {
        // never closed: it's code to the end, as it's shown
        Some((_, first, body)) => out.push(Piece::Code { open: first, body: text[body..].trim_end_matches('\n') }),
        None => out.push(Piece::Text(&text[from..])),
    }
    out
}

fn code(open: &str, body: &str, limit: Limit, out: &mut Vec<String>) {
    let close = fence(open).unwrap_or("```");
    let wrap = |b: &str| format!("{open}\n{b}\n{close}");
    let whole = wrap(body);
    if limit.fits(&whole) {
        out.push(whole);
        return;
    }
    let room = limit.less(open.len() + close.len() + 2);
    let mut part = String::new();
    for line in body.split('\n') {
        let mut line = line;
        let longer = if part.is_empty() { line.to_string() } else { format!("{part}\n{line}") };
        if room.fits(&longer) {
            part = longer;
            continue;
        }
        if !part.is_empty() {
            out.push(wrap(&part));
        }
        while !room.fits(line) {
            let n = room.most(line);
            out.push(wrap(&line[..n]));
            line = &line[n..];
        }
        part = line.to_string();
    }
    if !part.is_empty() {
        out.push(wrap(&part));
    }
}

fn plain(mut t: &str, limit: Limit, out: &mut Vec<String>) {
    while !limit.fits(t) {
        let head = &t[..limit.most(t)];
        // the last pause, if it doesn't leave the message too short: a paragraph's end is worth
        // more than a line's, that more than a sentence's
        let sentence = |h: &str| h.char_indices().rev().find(|(i, c)| c.is_whitespace() && h[..*i].ends_with(['.', '!', '?', '…', ':', ';'])).map(|x| x.0);
        let least = |n: usize| move |i: &usize| *i >= n;
        let cut = head
            .rfind("\n\n")
            .filter(least(head.len() / 3))
            .or_else(|| head.rfind('\n').filter(least(head.len() / 3)))
            .or_else(|| sentence(head).filter(least(head.len() / 2)))
            .or_else(|| head.rfind(char::is_whitespace).filter(least(1)))
            .unwrap_or(head.len());
        out.push(t[..cut].trim_end().to_string());
        t = t[cut..].trim_start_matches([' ', '\n']);
    }
    if !t.is_empty() {
        out.push(t.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chars(n: usize) -> Limit {
        Limit { chars: n, bytes: 0 }
    }

    #[test]
    fn what_fits_goes_as_it_is() {
        let t = "a\n```\nb\n```\nc";
        assert_eq!(split(t, chars(100)), [t]);
        assert_eq!(split(t, Limit::default()), [t]);
        // characters, not bytes
        assert_eq!(split(&"ž".repeat(50), chars(50)).len(), 1);
        assert_eq!(split(&"ž".repeat(50), Limit { chars: 0, bytes: 50 }).len(), 2);
    }

    #[test]
    fn a_code_block_is_a_message() {
        let t = "Look at this:\n\n```rust\nfn main() {}\n```\nand then run it, it does nothing at all";
        assert_eq!(split(t, chars(60)), ["Look at this:", "```rust\nfn main() {}\n```", "and then run it, it does nothing at all"]);
        // one never closed too
        assert_eq!(split(&format!("{}\n```\nx", "a".repeat(20)), chars(22))[1], "```\nx\n```");
    }

    #[test]
    fn a_long_block_is_cut_between_lines() {
        let body: Vec<String> = (0..30).map(|i| format!("    line {i}")).collect();
        let parts = split(&format!("```py\n{}\n```", body.join("\n")), chars(100));
        assert!(parts.len() > 3);
        assert!(parts.iter().all(|p| p.starts_with("```py\n    line") && p.ends_with("\n```") && p.len() <= 100));
        let back: Vec<&str> = parts.iter().flat_map(|p| p.lines().filter(|l| !l.starts_with("```"))).collect();
        assert_eq!(back, body);
        // a line longer than a message
        let long = split(&format!("```\n{}\n```", "x".repeat(250)), chars(100));
        assert_eq!(long.iter().map(|p| p.matches('x').count()).sum::<usize>(), 250);
        assert!(long.iter().all(|p| p.len() <= 100));
    }

    #[test]
    fn text_is_cut_where_it_pauses() {
        assert_eq!(split("First one here.\n\nSecond one, longer.", chars(25)), ["First one here.", "Second one, longer."]);
        assert_eq!(split("It is here. It was there before that.", chars(20))[0], "It is here.");
        assert_eq!(split("aaaa bbbb cccc", chars(10)), ["aaaa bbbb", "cccc"]);
        assert_eq!(split(&"x".repeat(25), chars(10)).len(), 3);
        // nothing is lost
        let t = "žaba skače 🐸 preko bare. ".repeat(80);
        let parts = split(&t, chars(200));
        assert!(parts.iter().all(|p| p.chars().count() <= 200));
        assert_eq!(parts.join(" ").split_whitespace().collect::<Vec<_>>(), t.split_whitespace().collect::<Vec<_>>());
    }

    #[test]
    fn code_within_a_line_is_text() {
        assert!(matches!(pieces("```a``` b\nc")[..], [Piece::Text(_)]));
        assert!(matches!(pieces("````\n```\nx\n````")[..], [Piece::Text(""), Piece::Code { body: "```\nx", .. }, Piece::Text("")]));
    }
}
