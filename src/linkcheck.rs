//! A link that shows one web address and opens another (`[google.com](https://elsewhere)`):
//! asked about before it opens, naming where it really goes, as Discord and Element do. Links
//! whose text is a word, or the same site, open at once.

/// The `[text](target)` links in a block's markdown, their text as typed.
fn links(raw: &str) -> Vec<(&str, &str)> {
    let b = raw.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(p) = raw[i..].find("](") {
        let mid = i + p;
        let t0 = mid + 2;
        // its text: back to the `[` that opens it (escaped brackets left out, pairs counted)
        let mut depth = 0;
        let mut start = None;
        let mut j = mid;
        while j > i {
            j -= 1;
            let escaped = j > 0 && b[j - 1] == b'\\';
            match b[j] {
                b']' if !escaped => depth += 1,
                b'[' if !escaped => {
                    if depth == 0 {
                        start = Some(j);
                        break;
                    }
                    depth -= 1;
                }
                b'\n' => break,
                _ => {}
            }
        }
        // its target: in <…>, or to the `)` that closes it (pairs counted), a title after a space left out
        let found = if raw[t0..].starts_with('<') {
            raw[t0 + 1..].find(['>', '\n']).filter(|&e| raw[t0 + 1 + e..].starts_with('>')).map(|e| (&raw[t0 + 1..t0 + 1 + e], t0 + e + 2))
        } else {
            let mut d = 0;
            let mut end = None;
            for (k, c) in raw[t0..].char_indices() {
                match c {
                    '(' => d += 1,
                    ')' if d == 0 => {
                        end = Some(k);
                        break;
                    }
                    ')' => d -= 1,
                    '\n' => break,
                    _ => {}
                }
            }
            end.map(|e| (raw[t0..t0 + e].split_whitespace().next().unwrap_or(""), t0 + e + 1))
        };
        match (start, found) {
            (Some(s), Some((target, end))) => {
                out.push((&raw[s + 1..mid], target));
                i = end;
            }
            (_, Some((_, end))) => i = end,
            _ => i = t0,
        }
    }
    out
}

/// The domain a server belongs to ("example.org" for "voice.example.org"); a number has none.
/// (By the shape of the name, without a list of every registry: "co.uk" and its like are seen by
/// how short they are.)
pub fn domain(host: &str) -> Option<String> {
    let parts: Vec<&str> = host.split('.').filter(|p| !p.is_empty()).collect();
    if parts.iter().all(|p| p.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    let n = parts.len();
    let take = if n >= 2 && parts[n - 1].len() == 2 && parts[n - 2].len() <= 3 { 3 } else { 2 };
    (n >= take).then(|| parts[n - take..].join("."))
}

/// Top-level names a web address in a link's text usually ends in (a file's name, `notes.md`,
/// isn't taken for one).
const TLDS: &[&str] = &[
    "com", "org", "net", "io", "dev", "app", "me", "co", "gg", "tv", "xyz", "info", "biz", "eu", "de", "uk", "fr", "it", "es", "nl", "ru", "rs", "hr", "ba",
    "si", "us", "ca", "au", "jp", "cn", "in", "br", "pl", "cz", "at", "ch", "se", "no", "fi", "dk", "be", "pt", "gr", "tr", "ua", "ro", "hu", "bg", "sk",
    "lt", "lv", "ee", "ie", "nz", "za", "mx", "ar", "cl", "ai", "site", "online", "store", "shop", "blog", "tech", "page", "link", "live", "news", "cloud",
    "gov", "edu", "mil", "int", "ly", "to", "cc", "ws", "zip", "mov",
];

/// The site a web address names (`https://user@www.Example.com:8080/x` → `example.com`), and
/// whether it was written as one for sure (with `http(s)://` or `www.`).
fn site(s: &str) -> Option<(String, bool)> {
    let s = s.trim().trim_matches(['<', '>']);
    let (rest, scheme) = match s.split_once("://") {
        Some((sc, r)) if sc.eq_ignore_ascii_case("http") || sc.eq_ignore_ascii_case("https") => (r, true),
        Some(_) => return None,
        None => (s, false),
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    // (what comes before an @ is a name to sign in with, not the site: google.com@elsewhere)
    let host = host.rsplit('@').next().unwrap_or("");
    let host = host.split(':').next().unwrap_or("").trim_end_matches('.').to_lowercase();
    let www = host.starts_with("www.");
    let host = host.strip_prefix("www.").unwrap_or(&host).to_string();
    let tld = host.rsplit('.').next().unwrap_or("");
    let ok = host.contains('.') && host.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '.') && !host.starts_with('.') && !host.contains("..");
    if !ok || !(tld.chars().all(|c| c.is_alphabetic()) && tld.chars().count() >= 2 || tld.starts_with("xn--")) {
        return None;
    }
    Some((host, scheme || www))
}

/// One site is the other or under it (`gist.github.com` and `github.com`).
fn same_site(a: &str, b: &str) -> bool {
    a == b || a.ends_with(&format!(".{b}")) || b.ends_with(&format!(".{a}"))
}

/// A link to `url` in the block's markdown whose text names another site: (the site it shows,
/// the site it opens).
pub fn mismatch(raw: &str, url: &str) -> Option<(String, String)> {
    let (goes, _) = site(url)?;
    links(raw).into_iter().filter(|(_, t)| t.trim_matches(['<', '>']) == url).find_map(|(text, _)| {
        let text: String = text.chars().filter(|c| !matches!(c, '\\' | '*' | '_' | '`' | '~')).collect();
        let text = text.trim();
        if text.contains(char::is_whitespace) {
            return None;
        }
        let (shows, sure) = site(text)?;
        let tld = shows.rsplit('.').next().unwrap_or("");
        if !sure && !TLDS.contains(&tld) {
            return None;
        }
        (!same_site(&shows, &goes)).then(|| (shows, goes.clone()))
    })
}

/// A matrix.to link to a room by its id (`!…:server`), or to a message in it: the room and the
/// message. Percent-encoded ids are read too, as Element writes them. (Links by `#alias` aren't:
/// Zeux doesn't keep rooms' aliases.)
pub fn matrix_to(url: &str) -> Option<(String, Option<String>)> {
    let rest = url.strip_prefix("https://matrix.to/#/").or_else(|| url.strip_prefix("http://matrix.to/#/"))?;
    let path = rest.split('?').next()?;
    let (room, event) = match path.split_once('/') {
        Some((r, e)) => (decoded(r), Some(decoded(e)).filter(|e| !e.is_empty())),
        None => (decoded(path), None),
    };
    if !room.starts_with('!') || !room.contains(':') || event.as_ref().is_some_and(|e| !e.starts_with('$')) {
        return None;
    }
    Some((room, event))
}

/// `%21` and the like as what they stand for.
pub fn decoded(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        match (b[i], b.get(i + 1).copied().and_then(hex), b.get(i + 2).copied().and_then(hex)) {
            (b'%', Some(h), Some(l)) => {
                out.push((h * 16 + l) as u8);
                i += 3;
            }
            (c, _, _) => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_matrix_to_link() {
        let at = |u: &str| matrix_to(u);
        assert_eq!(at("https://matrix.to/#/!kino:example.org/$ev1?via=example.org"), Some(("!kino:example.org".into(), Some("$ev1".into()))));
        assert_eq!(at("https://matrix.to/#/!kino:example.org?via=a&via=b"), Some(("!kino:example.org".into(), None)));
        assert_eq!(at("https://matrix.to/#/%21kino%3Aexample.org/%24a%2Fb%2Bc"), Some(("!kino:example.org".into(), Some("$a/b+c".into()))));
        // an event id with a slash, as written by hand
        assert_eq!(at("https://matrix.to/#/!k:x/$a/b"), Some(("!k:x".into(), Some("$a/b".into()))));
        assert_eq!(at("https://matrix.to/#/#kino:example.org"), None);
        assert_eq!(at("https://matrix.to/#/@ana:example.org"), None);
        assert_eq!(at("https://matrix.to/#/!k:x/notanevent"), None);
        assert_eq!(at("https://example.org/#/!k:x"), None);
    }

    #[test]
    fn a_link_that_names_another_site() {
        let raw = "log in at [google.com](https://evil.example/login) now";
        assert_eq!(mismatch(raw, "https://evil.example/login"), Some(("google.com".into(), "evil.example".into())));
        // with a scheme, www, a path, bold
        assert!(mismatch("[https://www.paypal.com/x](https://paypa1.net/x)", "https://paypa1.net/x").is_some());
        assert!(mismatch("[**github.com**](https://x.io)", "https://x.io").is_some());
        // a name to sign in with before the site is no site
        assert_eq!(mismatch("[google.com](https://google.com@evil.example/)", "https://google.com@evil.example/").map(|m| m.1), Some("evil.example".into()));
        // <target>, a title after it
        assert!(mismatch("[a.com](<https://b.com/x(1)>)", "https://b.com/x(1)").is_some());
        assert!(mismatch("[a.com](https://b.com \"t\")", "https://b.com").is_some());
    }

    #[test]
    fn what_opens_at_once() {
        // words, the same site, a subdomain, a file's name, an address shown as itself
        assert_eq!(mismatch("[the docs](https://evil.example)", "https://evil.example"), None);
        assert_eq!(mismatch("[github.com](https://github.com/x)", "https://github.com/x"), None);
        assert_eq!(mismatch("[github.com](https://gist.github.com/x)", "https://gist.github.com/x"), None);
        assert_eq!(mismatch("[notes.md](https://cloud.example/notes.md)", "https://cloud.example/notes.md"), None);
        assert_eq!(mismatch("[v1.2](https://x.com)", "https://x.com"), None);
        assert_eq!(mismatch("see https://x.com", "https://x.com"), None);
        assert_eq!(mismatch("[x.com](https://x.com)", "https://x.com"), None);
        // a link to another address in the same block isn't the one clicked
        assert_eq!(mismatch("[google.com](https://evil.example) and [y](https://y.org)", "https://y.org"), None);
        // escaped brackets in the text, letters of more than one byte
        assert_eq!(mismatch("ćao [a \\[b\\] google.com](https://e.example) đ", "https://e.example"), None);
        assert!(mismatch("ćao [google.com](https://e.example) đ", "https://e.example").is_some());
    }
}
