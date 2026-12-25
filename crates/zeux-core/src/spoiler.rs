//! Hidden text, `||like this||` (Discord's way to write it, which Zeux reads everywhere).
//! Matrix marks it in a message's HTML instead: [`from_html`] writes such a message this way.
use std::ops::Range;

/// The hidden stretches of a text, each with its bars. Bars in code are code.
pub fn find(text: &str) -> Vec<Range<usize>> {
    let b = text.as_bytes();
    let run = |i: usize| b[i..].iter().take_while(|&&c| c == b'`').count();
    let (mut out, mut open, mut i) = (Vec::new(), None::<usize>, 0);
    while i < b.len() {
        match b[i] {
            b'\\' => i += 2,
            b'`' => {
                let n = run(i);
                let mut j = i + n;
                while j < b.len() && run(j) != n {
                    j += run(j).max(1);
                }
                match j < b.len() {
                    true => i = j + n,
                    // (a block nothing closes is code to the end)
                    false if n >= 3 => break,
                    false => i += n,
                }
            }
            b'|' if b.get(i + 1) == Some(&b'|') => {
                match open {
                    Some(s) if !text[s + 2..i].trim().is_empty() => {
                        out.push(s..i + 2);
                        open = None;
                    }
                    _ => open = Some(i),
                }
                i += 2;
            }
            _ => i += 1,
        }
    }
    out
}

/// The text with every hidden line put through `f`, the bars gone.
pub fn replace(text: &str, f: impl Fn(&str) -> String) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for r in find(text) {
        out.push_str(&text[at..r.start]);
        for (i, line) in text[r.start + 2..r.end - 2].split('\n').enumerate() {
            if i > 0 {
                out.push('\n');
            }
            if !line.trim().is_empty() {
                out.push_str(&f(line));
            }
        }
        at = r.end;
    }
    out.push_str(&text[at..]);
    out
}

/// What stands for a hidden line: a block for every letter.
pub fn blocks(line: &str) -> String {
    line.trim().chars().map(|c| if c.is_whitespace() { ' ' } else { '█' }).collect()
}

/// The text with what is hidden blacked out, for a preview or a notification.
pub fn masked(text: &str) -> String {
    replace(text, blocks)
}

/// A Matrix message's text with what its HTML hides between bars. What can't be found in the
/// text (it says it another way, or leaves it out) is read from the HTML instead.
pub fn from_html(body: &str, html: Option<&str>) -> String {
    let Some(html) = html.filter(|h| h.contains("data-mx-spoiler")) else { return body.to_string() };
    // written with the bars already, as Zeux sends it (a hidden stretch's every line by itself)
    let lines = |r: Range<usize>| body[r.start + 2..r.end - 2].split('\n').filter(|l| !l.trim().is_empty()).count();
    let barred: usize = find(body).into_iter().map(lines).sum();
    if barred > 0 {
        return if barred == spans(html).len() { body.to_string() } else { text_of(html).trim().to_string() };
    }
    let mut out = String::with_capacity(body.len() + 8);
    let mut rest = body;
    for inner in spans(html) {
        let said = text_of(inner);
        let said = said.trim();
        if said.is_empty() {
            continue;
        }
        let Some(i) = rest.find(said) else { return text_of(html).trim().to_string() };
        out.push_str(&rest[..i]);
        out.push_str(&format!("||{said}||"));
        rest = &rest[i + said.len()..];
    }
    out.push_str(rest);
    out
}

/// What is inside each hidden `<span>`.
fn spans(html: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(i) = html[at..].find("<span").map(|i| at + i) {
        let Some(end) = html[i..].find('>').map(|e| i + e + 1) else { break };
        at = end;
        if html[i..end].contains("data-mx-spoiler") {
            let close = closing(html, end);
            out.push(&html[end..close]);
            at = close;
        }
    }
    out
}

/// Where the `<span>` whose inside starts at `from` closes.
fn closing(html: &str, from: usize) -> usize {
    let (mut depth, mut at) = (1, from);
    while let Some(i) = html[at..].find('<').map(|i| at + i) {
        if html[i..].starts_with("</span") {
            depth -= 1;
            if depth == 0 {
                return i;
            }
        } else if html[i..].starts_with("<span") {
            depth += 1;
        }
        at = i + 1;
    }
    html.len()
}

/// HTML as text, what it hides between bars.
pub fn text_of(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut at = 0;
    while let Some(i) = html[at..].find('<').map(|i| at + i) {
        out.push_str(&unescape(&html[at..i]));
        let Some(end) = html[i..].find('>').map(|e| i + e + 1) else { return out };
        let tag = &html[i..end];
        at = end;
        if tag.starts_with("<span") && tag.contains("data-mx-spoiler") {
            let close = closing(html, end);
            let inner = text_of(&html[end..close]);
            if !inner.trim().is_empty() {
                out.push_str(&format!("||{}||", inner.trim()));
            }
            at = close;
        } else if ["<br", "</p", "</div", "</li", "</h", "</blockquote", "</pre"].iter().any(|t| tag.starts_with(t)) {
            out.push('\n');
        }
    }
    out.push_str(&unescape(&html[at..]));
    out
}

fn unescape(s: &str) -> String {
    // (& last: "&amp;lt;" is "&lt;" as text)
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&#x27;", "'").replace("&nbsp;", " ").replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_text_is_found() {
        assert_eq!(masked("the end: ||he dies||, sorry"), "the end: ██ ████, sorry");
        assert_eq!(masked("||a|| and ||b||"), "█ and █");
        assert_eq!(masked("||one\ntwo||"), "███\n███");
        assert_eq!(masked("š ||ž|| č"), "š █ č");
        // not hidden: one pair of bars, nothing in them, code, bars escaped
        for t in ["a || b", "||||", "|| ||", "`a || b || c`", "```\n||x||\n```", "```\n||x||", r"\||x\||", "||", ""] {
            assert_eq!(masked(t), t, "{t}");
        }
        assert_eq!(masked("`x` ||y||"), "`x` █");
    }

    #[test]
    fn matrix_html() {
        let f = |b: &str, h: &str| from_html(b, Some(h));
        assert_eq!(f("he dies", "<span data-mx-spoiler>he dies</span>"), "||he dies||");
        assert_eq!(f("film: a & b end", r#"film: <span data-mx-spoiler="why">a &amp; b</span> end"#), "film: ||a & b|| end");
        assert_eq!(f("x x", "x <span data-mx-spoiler>x</span>"), "||x|| x");
        // sent by Zeux: the bars are there
        assert_eq!(f("so ||he **dies**|| ok ||x||", "so <span data-mx-spoiler>he <strong>dies</strong></span> ok <span data-mx-spoiler>x</span>"), "so ||he **dies**|| ok ||x||");
        assert_eq!(f("||a\nb||", "<span data-mx-spoiler>a</span><br><span data-mx-spoiler>b</span>"), "||a\nb||");
        assert_eq!(f("||a|| ||b||", "<span data-mx-spoiler>a</span> <span data-mx-spoiler>b</span>"), "||a|| ||b||");
        // the text says it another way
        assert_eq!(f("[Spoiler](mxc://x/y)", "<p>so <span data-mx-spoiler>a <span>b</span> c</span></p>"), "so ||a b c||");
        assert_eq!(from_html("plain", Some("<b>plain</b>")), "plain");
        assert_eq!(from_html("plain", None), "plain");
    }
}
