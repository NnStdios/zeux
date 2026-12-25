// Message text with formatting: ``` code blocks, > quotes, and the Markdown that Slint's
// StyledText shows (bold, italics, strikethrough, `code`, links, lists). Plain messages stay
// plain (an empty list): the timeline then uses its ordinary Text.
use crate::TextBlock;
use slint::StyledText;

/// Worth parsing: anything Markdown could change, or a link to make clickable.
fn has_markup(text: &str) -> bool {
    text.contains(HIDDEN) || text.contains(['`', '*', '_', '~', '[']) || text.contains("http://") || text.contains("https://") || text.lines().any(|l| l.starts_with('>') || l.starts_with('#'))
}

/// A message without formatting, as one block all the same: StyledText, so it can be selected.
pub fn plain(text: &str) -> TextBlock {
    TextBlock { kind: "md".into(), styled: StyledText::from_plain_text(text), text: text.into(), raw: text.into(), lines: text.lines().count() as i32, ..Default::default() }
}

/// A code block, as typed (coloured when its language is one Zeux knows).
fn code(text: &str, lang: &str) -> TextBlock {
    let styled = crate::highlight::colored(text, lang).unwrap_or_else(|| StyledText::from_plain_text(text));
    TextBlock { kind: "code".into(), lang: lang.into(), styled, ..plain(text) }
}

/// Where a hidden stretch's blocks link to: a click shows what is under them.
pub const HIDDEN: &str = "zeux:hidden";

/// Where the name of somebody a message names links to: their id and the name after it, each
/// encoded (`user_link`), for a click that shows who it is.
const USER: &str = "zeux:user:";

fn user_link(id: &str, name: &str) -> String {
    let enc = |s: &str| s.bytes().map(|b| if b.is_ascii_alphanumeric() { char::from(b).to_string() } else { format!("%{b:02X}") }).collect::<String>();
    format!("{USER}{}:{}", enc(id), enc(name))
}

/// Who such a link is to: (id, name).
pub fn user_of(link: &str) -> Option<(String, String)> {
    let (id, name) = link.strip_prefix(USER)?.split_once(':')?;
    Some((crate::linkcheck::decoded(id), crate::linkcheck::decoded(name)))
}

/// The text with everybody it names (`people`: id and name) a link.
fn with_people(text: &str, people: &[(String, String)]) -> String {
    let names: Vec<&str> = people.iter().map(|p| p.1.as_str()).collect();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (r, i) in zeux_core::mention_spots(text, &names) {
        if text[r.end..].starts_with("](") {
            continue;
        }
        out.push_str(&text[at..r.start]);
        out.push('[');
        for c in text[r.clone()].chars() {
            // (`<` is seen to with the rest of the line)
            if c.is_ascii_punctuation() && c != '<' {
                out.push('\\');
            }
            out.push(c);
        }
        out.push_str(&format!("]({})", user_link(&people[i].0, &people[i].1)));
        at = r.end;
    }
    out.push_str(&text[at..]);
    out
}

/// A message's blocks, with what is between `||` blacked out until it's `shown`, and whom it
/// names (`people`) as links.
pub fn blocks_of(text: &str, shown: bool, people: &[(String, String)]) -> Vec<TextBlock> {
    use zeux_core::spoiler;
    // the shrug's arms aren't formatting
    let armed;
    let text = if text.contains(crate::commands::SHRUG) {
        armed = text.replace(crate::commands::SHRUG, &crate::commands::escaped_shrug());
        armed.as_str()
    } else {
        text
    };
    if spoiler::find(text).is_empty() {
        return blocks(&with_people(text, people));
    }
    let text = spoiler::replace(text, |l| if shown { l.to_string() } else { format!("[{}]({HIDDEN})", spoiler::blocks(l)) });
    let b = blocks(&with_people(&text, people));
    if b.is_empty() { vec![plain(&text)] } else { b }
}

pub fn blocks(text: &str) -> Vec<TextBlock> {
    if !has_markup(text) {
        return vec![];
    }
    let mut out = Vec::new();
    let mut md: Vec<&str> = Vec::new();
    let mut quote: Vec<&str> = Vec::new();
    let mut lines = text.lines().peekable();
    let flush = |out: &mut Vec<TextBlock>, md: &mut Vec<&str>, kind: &str| {
        // blank lines around a block are only spacing
        while md.last().is_some_and(|l| l.trim().is_empty()) {
            md.pop();
        }
        while md.first().is_some_and(|l| l.trim().is_empty()) {
            md.remove(0);
        }
        if !md.is_empty() {
            let t = md.join("\n");
            let st = styled(&t);
            let raw = i_slint_core::styled_text::get_raw_text(&st).as_ref().into();
            out.push(TextBlock { kind: kind.into(), styled: st, text: t.clone().into(), raw, lines: t.lines().count() as i32, ..Default::default() });
            md.clear();
        }
    };
    // several links: a block ends after each line with one, its card goes there
    let several = zeux_core::preview_links(text).len() > 1;
    while let Some(line) = lines.next() {
        let t = line.trim_start();
        if let Some(lang) = t.strip_prefix("```") {
            // ```code``` on one line
            if let Some(line) = lang.strip_suffix("```").filter(|c| !c.is_empty()) {
                flush(&mut out, &mut md, "md");
                flush(&mut out, &mut quote, "quote");
                out.push(code(line, ""));
                continue;
            }
            flush(&mut out, &mut md, "md");
            flush(&mut out, &mut quote, "quote");
            let mut inside = Vec::new();
            for l in lines.by_ref() {
                if l.trim_start().starts_with("```") {
                    break;
                }
                inside.push(l);
            }
            out.push(code(&inside.join("\n"), lang.trim()));
        } else if let Some(q) = line.strip_prefix('>') {
            flush(&mut out, &mut md, "md");
            quote.push(q.strip_prefix(' ').unwrap_or(q));
        } else {
            flush(&mut out, &mut quote, "quote");
            md.push(line);
            if several && zeux_core::preview_link(line).is_some() {
                flush(&mut out, &mut md, "md");
            }
        }
    }
    flush(&mut out, &mut md, "md");
    flush(&mut out, &mut quote, "quote");
    out
}

/// Markdown → StyledText, made safe for what StyledText can't show (it refuses the whole text
/// over one heading or HTML tag): headings become bold lines, `<` and rules stay as typed,
/// bare links become links. Anything it still refuses is shown as typed.
pub fn styled(text: &str) -> StyledText {
    let mut s = String::with_capacity(text.len() + 16);
    for (i, line) in text.lines().enumerate() {
        if i > 0 {
            s.push('\n');
        }
        let lead = line.len() - line.trim_start().len();
        let body = line.trim_start();
        // indented code (4 spaces) isn't supported: keep the indent as non-breaking spaces
        s.extend(std::iter::repeat_n('\u{a0}', lead.min(12)));
        if let Some(h) = heading(body) {
            s.push_str("**");
            s.push_str(&escape_line(h));
            s.push_str("**");
        } else if is_rule(body) {
            s.push_str(&body.replace(['-', '*', '_'], "\u{2014}"));
        } else {
            s.push_str(&escape_line(body));
        }
    }
    // hidden text in a grey that reads on dark and light, not in the links' colour
    if s.contains(HIDDEN) {
        s = s.replace("[█", "<font color='#82828c'>[█").replace(&format!("]({HIDDEN})"), &format!("]({HIDDEN})</font>"));
    }
    StyledText::from_markdown(&s).unwrap_or_else(|_| StyledText::from_plain_text(text))
}

fn heading(line: &str) -> Option<&str> {
    let n = line.chars().take_while(|&c| c == '#').count();
    (1..=6).contains(&n).then(|| &line[n..]).filter(|r| r.starts_with(' ')).map(str::trim)
}

fn is_rule(line: &str) -> bool {
    let t: String = line.chars().filter(|c| !c.is_whitespace()).collect();
    t.len() >= 3 && (t.chars().all(|c| c == '-') || t.chars().all(|c| c == '*') || t.chars().all(|c| c == '_'))
}

/// `<` as typed, and bare http(s) links as <links>.
fn escape_line(line: &str) -> String {
    let mut out = String::with_capacity(line.len() + 8);
    let mut rest = line;
    while !rest.is_empty() {
        let next_link = [rest.find("https://"), rest.find("http://")].into_iter().flatten().min();
        let next_lt = rest.find('<');
        match (next_link, next_lt) {
            (Some(l), lt) if lt.is_none_or(|lt| l < lt) => {
                out.push_str(&rest[..l]);
                // already a Markdown link: [text](url)
                let in_md_link = rest[..l].ends_with("](");
                let end = rest[l..].find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '`')).map(|e| l + e).unwrap_or(rest.len());
                let mut url = &rest[l..end];
                if in_md_link {
                    // up to the link's closing parenthesis
                    if let Some(p) = url.find(')') {
                        url = &url[..p];
                    }
                    out.push_str(url);
                    rest = &rest[l + url.len()..];
                    continue;
                }
                while url.ends_with(['.', ',', ';', ':', '!', '?', ')', '\'']) {
                    url = &url[..url.len() - 1];
                }
                out.push('<');
                out.push_str(url);
                out.push('>');
                rest = &rest[l + url.len()..];
            }
            (_, Some(lt)) => {
                out.push_str(&rest[..lt]);
                out.push_str("\\<");
                rest = &rest[lt + 1..];
            }
            _ => {
                out.push_str(rest);
                break;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(t: &str) -> Vec<(String, String)> {
        blocks(t).into_iter().map(|b| (b.kind.to_string(), b.text.to_string())).collect()
    }

    #[test]
    fn plain_stays_plain() {
        assert!(blocks("hello there").is_empty());
    }

    #[test]
    fn hidden_until_shown() {
        let raw = |t: &str, shown| blocks_of(t, shown, &[]).into_iter().map(|b| b.raw.to_string()).collect::<Vec<_>>();
        assert_eq!(raw("so ||he dies|| ok", false), ["so ██ ████ ok"]);
        assert_eq!(raw("so ||he dies|| ok", true), ["so he dies ok"]);
        assert!(blocks_of("nothing hidden", false, &[]).is_empty());
    }

    #[test]
    fn people_are_links() {
        let people = [("@ana:x.org".to_string(), "Ana_[1]".to_string())];
        let b = blocks_of("hi @Ana_[1], **ok** `@Ana_[1]`", false, &people);
        assert_eq!(b.iter().map(|b| b.raw.to_string()).collect::<Vec<_>>(), ["hi @Ana_[1], ok @Ana_[1]"]);
        let link = b[0].text.split("](").nth(1).unwrap().split(')').next().unwrap().to_string();
        assert_eq!(user_of(&link), Some(people[0].clone()));
        assert_eq!(user_of("https://x.org"), None);
        // hidden with the rest, until it's shown
        assert_eq!(blocks_of("||@Ana_[1]||", false, &people)[0].raw, "████████");
        assert_eq!(blocks_of("||@Ana_[1]||", true, &people)[0].raw, "@Ana_[1]");
        assert!(blocks_of("hi Ana_[1]", false, &[]).iter().all(|b| b.raw == "hi Ana_[1]"));
    }

    #[test]
    fn code_fences() {
        let k = kinds("look:\n```rust\nfn main() {}\n  let x = 1;\n```\nnice");
        assert_eq!(k, vec![("md".into(), "look:".into()), ("code".into(), "fn main() {}\n  let x = 1;".into()), ("md".into(), "nice".into())]);
        assert_eq!(blocks("```rust\nx\n```")[0].lang, "rust");
        // an unclosed fence runs to the end
        assert_eq!(kinds("```\na\nb"), vec![("code".into(), "a\nb".into())]);
        // one line
        assert_eq!(kinds("```ls -la```"), vec![("code".into(), "ls -la".into())]);
        // empty fences: an empty block, not three backticks
        assert_eq!(kinds("```\n```"), vec![("code".into(), "".into())]);
    }

    #[test]
    fn quotes() {
        let k = kinds("> one\n> two\nthree");
        assert_eq!(k, vec![("quote".into(), "one\ntwo".into()), ("md".into(), "three".into())]);
    }

    #[test]
    fn several_links_split_the_text() {
        let md = |t: &str| kinds(t).into_iter().map(|k| k.1).collect::<Vec<_>>();
        assert_eq!(md("a https://a.org\nb\nhttps://b.org\n\nc"), ["a https://a.org", "b\nhttps://b.org", "c"]);
        assert_eq!(md("a https://a.org\nb"), ["a https://a.org\nb"]);
        assert_eq!(md("https://a.org https://b.org\nb"), ["https://a.org https://b.org", "b"]);
    }

    #[test]
    fn links_and_escapes() {
        assert_eq!(escape_line("see https://a.b/c, ok"), "see <https://a.b/c>, ok");
        assert_eq!(escape_line("[x](https://a.b) y"), "[x](https://a.b) y");
        assert_eq!(escape_line("a < b"), "a \\< b");
        assert_eq!(heading("## Title"), Some("Title"));
        assert_eq!(heading("#hashtag"), None);
        assert!(is_rule("---"));
    }

    #[test]
    fn markdown_parses() {
        for t in ["**bold** and _it_ and `code`", "# Heading", "a <b> c", "1. one\n2. two", "- a\n- b", "---", "x https://e.com/a_b_c y", "    indented"] {
            assert!(StyledText::from_markdown(&{
                let mut s = String::new();
                for l in t.lines() {
                    let body = l.trim_start();
                    s.push_str(&if let Some(h) = heading(body) { format!("**{}**", escape_line(h)) } else if is_rule(body) { "—".into() } else { escape_line(body) });
                    s.push('\n');
                }
                s
            })
            .is_ok(), "{t}");
        }
    }
}
