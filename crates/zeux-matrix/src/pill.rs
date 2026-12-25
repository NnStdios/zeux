//! People named in a message. Matrix has them as links to the person in its HTML ("pills"), and
//! their ids in `m.mentions`, which is what notifies them; the plain text has only a name.
use std::ops::Range;

use zeux_core::{Mention, mention_spots, spoiler};

/// The address another client opens somebody's profile at.
fn link_to(id: &str) -> String {
    let mut out = String::from("https://matrix.to/#/");
    for b in id.bytes() {
        match b {
            b if b.is_ascii_alphanumeric() || b"@:._-=+".contains(&b) => out.push(b as char),
            b => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Who such a link is to; `None` for any other link (a room's, a message's).
fn user_of(href: &str) -> Option<String> {
    let href = href.replace("&amp;", "&");
    let id = match href.strip_prefix("matrix:u/") {
        Some(id) => format!("@{}", decoded(id.split(['?', '/']).next()?)),
        None => decoded(href.strip_prefix("https://matrix.to/#/").or_else(|| href.strip_prefix("http://matrix.to/#/"))?.split(['?', '/']).next()?),
    };
    (id.starts_with('@') && id.contains(':')).then_some(id)
}

fn decoded(s: &str) -> String {
    let b = s.as_bytes();
    let (mut out, mut i) = (Vec::with_capacity(b.len()), 0);
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| s.get(i + 1..i + 3)).flatten().and_then(|h| u8::from_str_radix(h, 16).ok());
        out.push(hex.unwrap_or(b[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The people an HTML text links to, in its order, each with the link's text.
fn links(html: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut rest = html;
    while let Some(i) = rest.find("<a ") {
        rest = &rest[i + 3..];
        let Some((tag, after)) = rest.split_once('>') else { break };
        let Some((inside, _)) = after.split_once("</a>") else { break };
        let href = ['"', '\''].into_iter().find_map(|q| tag.split_once(&format!("href={q}"))?.1.split_once(q)).map(|x| x.0);
        if let Some(id) = href.and_then(user_of) {
            let name = spoiler::text_of(inside);
            let name = name.trim().trim_start_matches('@').trim();
            if !name.is_empty() && !name.contains('\n') {
                out.push((id, name.to_string()));
            }
        }
        rest = after;
    }
    out
}

/// `word` in `text` from `from` on, as a word of its own.
fn word_at(text: &str, from: usize, word: &str) -> Option<Range<usize>> {
    let part = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    text[from..].match_indices(word).map(|(i, _)| from + i..from + i + word.len()).find(|r| !part(text[..r.start].chars().next_back()) && !part(text[r.end..].chars().next()))
}

/// A message's text with everybody its HTML links to written as `@name` (other clients leave the
/// `@` out of the plain text, or put the address there), and who they are. `named`: those of its
/// `m.mentions`, for a client that sends no links.
pub fn read(text: String, html: Option<&str>, named: &[String]) -> (String, Vec<Mention>) {
    let (mut text, mut out, mut at) = (text, Vec::<Mention>::new(), 0);
    for (id, name) in html.map(links).unwrap_or_default() {
        let by_id = word_at(&text, at, &id);
        let by_name = word_at(&text, at, &name);
        // (the name is in the address too: "ana" in "@ana:example.org")
        let mut r = match (by_id, by_name) {
            (Some(i), Some(n)) if i.start <= n.start => i,
            (_, Some(n)) => n,
            (Some(i), None) => i,
            (None, None) => continue,
        };
        if text[..r.start].ends_with('@') {
            r.start -= 1;
        }
        // the link written out as Markdown: "[Ana](https://matrix.to/#/@ana:example.org)"
        if text[..r.start].ends_with('[') && text[r.end..].starts_with("](") {
            if let Some(e) = text[r.end..].find(')') {
                r = r.start - 1..r.end + e + 1;
            }
        }
        at = r.start + 1 + name.len();
        text.replace_range(r, &format!("@{name}"));
        if !out.iter().any(|m| m.id == id && m.name == name) {
            out.push(Mention { id, name });
        }
    }
    // named without a link: by address, or by its first part
    for id in named.iter().filter(|id| !out.iter().any(|m| m.id == **id)).cloned().collect::<Vec<_>>() {
        let full = id.trim_start_matches('@').to_string();
        let first = full.split(':').next().unwrap_or("").to_string();
        if let Some((r, _)) = mention_spots(&text, &[&full, &first]).into_iter().next() {
            let name = text[r.start + 1..r.end].to_string();
            out.push(Mention { id, name });
        }
    }
    (text, out)
}

/// A text to send, its Markdown with a link to everybody it names (`people`: the name or address
/// as it can be typed, whose it is, and the name to show).
pub fn write(text: &str, people: &[(String, String, String)]) -> String {
    let names: Vec<&str> = people.iter().map(|p| p.0.as_str()).collect();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (r, i) in mention_spots(text, &names) {
        let (_, id, name) = &people[i];
        // (a link's own text)
        if text[r.end..].starts_with("](") {
            continue;
        }
        out.push_str(&text[at..r.start]);
        out.push_str("[@");
        for c in name.chars() {
            if c.is_ascii_punctuation() {
                out.push('\\');
            }
            out.push(c);
        }
        out.push_str(&format!("]({})", link_to(id)));
        at = r.end;
    }
    out.push_str(&text[at..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn people_in_a_message() {
        let ana = |text: &str, html: &str| {
            let (t, m) = read(text.into(), Some(html), &[]);
            (t, m.into_iter().map(|m| format!("{} {}", m.id, m.name)).collect::<Vec<_>>())
        };
        let one = |t: &str| (t.to_string(), vec!["@ana:x.org Ana".to_string()]);
        let pill = |q: &str| format!("<p>hi <a href={q}https://matrix.to/#/@ana:x.org{q}>Ana</a>: look</p>");
        // Element's text has the name alone, others the address, or the link as Markdown
        assert_eq!(ana("hi Ana: look", &pill("\"")), one("hi @Ana: look"));
        assert_eq!(ana("hi @Ana: look", &pill("'")), one("hi @Ana: look"));
        assert_eq!(ana("hi @ana:x.org: look", &pill("\"")), one("hi @Ana: look"));
        assert_eq!(ana("hi [Ana](https://matrix.to/#/@ana:x.org): look", &pill("\"")), one("hi @Ana: look"));
        assert_eq!(ana("Banana Ana", "<a class='x' href='https://matrix.to/#/%40ana%3Ax.org'>@Ana</a>"), one("Banana @Ana"));
        assert_eq!(ana("Ana", "<a href=\"matrix:u/ana:x.org?action=chat\">Ana</a>"), one("@Ana"));
        // a room, a message or a web page isn't somebody
        for l in ["https://matrix.to/#/!r:x.org/$e", "https://matrix.to/#/#den:x.org", "https://ana.org"] {
            assert_eq!(ana("Ana", &format!("<a href=\"{l}\">Ana</a>")), ("Ana".to_string(), vec![]));
        }
        // two of one name are told apart
        let two = "<a href=\"https://matrix.to/#/@a:x.org\">Bo</a> <a href=\"https://matrix.to/#/@b:x.org\">Bo</a>";
        assert_eq!(ana("Bo Bo", two).1, ["@a:x.org Bo", "@b:x.org Bo"]);
        // no link: by who the message says it names
        let named = |t: &str| read(t.into(), None, &["@ana:x.org".into()]).1.into_iter().map(|m| m.name).collect::<Vec<_>>();
        assert_eq!(named("hi @ana:x.org"), ["ana:x.org"]);
        assert_eq!(named("hi @Ana"), ["Ana"]);
        assert!(named("hi all").is_empty());
    }

    #[test]
    fn people_sent_as_links() {
        let p = |n: &str, id: &str, show: &str| (n.to_string(), id.to_string(), show.to_string());
        let people = [p("Ana_M", "@ana:x.org", "Ana_M"), p("ana:x.org", "@ana:x.org", "Ana_M")];
        let link = r"[@Ana\_M](https://matrix.to/#/@ana:x.org)";
        assert_eq!(write("hi @ana_m, `@ana_m`", &people), format!("hi {link}, `@ana_m`"));
        assert_eq!(write("@ana:x.org hi", &people), format!("{link} hi"));
        assert_eq!(write("[@ana_m](https://x.org) a@ana_m", &people), "[@ana_m](https://x.org) a@ana_m");
        assert_eq!(link_to("@a/b:x.org"), "https://matrix.to/#/@a%2Fb:x.org");
        assert_eq!(user_of(&link_to("@a/b:x.org")).as_deref(), Some("@a/b:x.org"));
    }
}
