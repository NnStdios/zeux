//! Vim's search patterns, translated to the `regex` crate: what `/`, `?`, `n`, `*` and `:s` use.
//!
//! Supported: magic mode (the default) and `\v` `\m` `\M` `\V`; `.` `*` `[…]` `^` `$`;
//! `\+ \? \= \{n,m} \{-}` (lazy); `\( \) \%( \|`; `\< \>` (word edges); `\zs \ze`;
//! `\d \w \s \a \l \u \x \o \h` and their capitals; `\n \t \e \r`; `\c \C`;
//! `\%^ \%$` (start / end of the text); `\%V` (inside the last visual area: at the start of a
//! pattern the match must begin there, at the end it must end there).
//! Not supported: `\%23l` style line / column atoms, `\@` look-arounds, `~`, equivalence classes.

use regex::{Captures, Regex};

pub struct Pat {
    re: Regex,
    /// `\%V` before the pattern: the match starts inside the visual area
    pub vis_start: bool,
    /// `\%V` after it: the match ends inside it
    pub vis_end: bool,
}

/// Turns a Vim pattern into a regex. `ic`: ignore case unless the pattern has `\c` / `\C`
/// (smartcase is the caller's: it knows the option).
pub fn compile(pat: &str, ic: bool) -> Result<Pat, String> {
    let chars: Vec<char> = pat.chars().collect();
    let mut out = String::new();
    let mut ic = ic;
    let (mut vis_start, mut vis_end) = (false, false);
    // 'v' very magic, 'm' magic, 'M' nomagic, 'V' very nomagic
    let mut magic = 'm';
    let mut groups = 0;
    let mut zs_open = false;
    let mut depth = 0i32;
    let mut i = 0;
    // a pattern with \ze but no \zs: the match starts at the start
    let has_zs = pat.contains("\\zs");
    if pat.contains("\\ze") && !has_zs {
        out.push_str("(?P<zs>");
        zs_open = true;
    }
    let lit = |out: &mut String, c: char| out.push_str(&regex::escape(&c.to_string()));
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
            if c == '\\' {
            let Some(n) = next else {
                out.push_str("\\\\");
                break;
            };
            i += 2;
            match n {
                'c' => ic = true,
                'C' => ic = false,
                'v' | 'm' | 'M' | 'V' => magic = n,
                'z' => match chars.get(i) {
                    Some('s') => {
                        i += 1;
                        if !zs_open {
                            out.push_str("(?P<zs>");
                            zs_open = true;
                        }
                    }
                    Some('e') => {
                        i += 1;
                        if zs_open {
                            out.push(')');
                            zs_open = false;
                        }
                    }
                    _ => return Err("E68: Invalid character after \\z".into()),
                },
                '%' => match chars.get(i) {
                    Some('V') => {
                        i += 1;
                        if out.is_empty() || out == "(?P<zs>" {
                            vis_start = true;
                        } else if i >= chars.len() || chars[i..] == ['\\', 'z', 'e'] {
                            vis_end = true;
                        } else {
                            vis_start = true;
                        }
                    }
                    Some('^') => {
                        i += 1;
                        out.push_str("\\A");
                    }
                    Some('$') => {
                        i += 1;
                        out.push_str("\\z");
                    }
                    Some('(') => {
                        i += 1;
                        out.push_str("(?:");
                        depth += 1;
                    }
                    Some(x) => return Err(format!("E71: \\%{x} is not supported here")),
                    None => return Err("E71: Invalid character after \\%".into()),
                },
                '<' | '>' if magic != 'v' => out.push_str("\\b"),
                '(' if magic != 'v' => {
                    groups += 1;
                    out.push_str(&format!("(?P<g{groups}>"));
                    depth += 1;
                }
                ')' if magic != 'v' => {
                    out.push(')');
                    depth -= 1;
                }
                '|' if magic != 'v' => out.push('|'),
                '+' if magic != 'v' => out.push('+'),
                '?' | '=' if magic != 'v' => out.push('?'),
                '{' if magic != 'v' => i = brace(&chars, i, &mut out)?,
                '.' | '*' | '[' | '~' if magic == 'V' || magic == 'M' => {
                    // special only with the backslash in these modes
                    i -= 1;
                    i = special(&chars, i, &mut out)?;
                }
                'd' => out.push_str("[0-9]"),
                'D' => out.push_str("[^0-9]"),
                'w' => out.push_str("[0-9A-Za-z_]"),
                'W' => out.push_str("[^0-9A-Za-z_]"),
                's' => out.push_str("[ \\t]"),
                'S' => out.push_str("[^ \\t\\n]"),
                'a' => out.push_str("[A-Za-z]"),
                'A' => out.push_str("[^A-Za-z]"),
                'l' => out.push_str("[a-z]"),
                'L' => out.push_str("[^a-z]"),
                'u' => out.push_str("[A-Z]"),
                'U' => out.push_str("[^A-Z]"),
                'x' => out.push_str("[0-9A-Fa-f]"),
                'X' => out.push_str("[^0-9A-Fa-f]"),
                'o' => out.push_str("[0-7]"),
                'O' => out.push_str("[^0-7]"),
                'h' => out.push_str("[A-Za-z_]"),
                'H' => out.push_str("[^A-Za-z_]"),
                'k' | 'i' | 'f' | 'p' => out.push_str("[^\\s]"),
                'n' => out.push_str("\\n"),
                't' => out.push_str("\\t"),
                'e' => out.push_str("\\x1b"),
                'r' => out.push_str("\\r"),
                '1'..='9' => return Err("E65: Back references are not supported".into()),
                '@' => return Err("E64: Look-arounds (\\@) are not supported".into()),
                other => lit(&mut out, other),
            }
            continue;
        }
        i += 1;
        match (magic, c) {
            ('v', '(') => {
                groups += 1;
                out.push_str(&format!("(?P<g{groups}>"));
                depth += 1;
            }
            ('v', ')') => {
                out.push(')');
                depth -= 1;
            }
            ('v', '|') => out.push('|'),
            ('v', '+') => out.push('+'),
            ('v', '?' | '=') => out.push('?'),
            ('v', '{') => i = brace(&chars, i, &mut out)?,
            ('v', '<' | '>') => out.push_str("\\b"),
            ('v' | 'm', '.' | '*' | '[' | '~') => {
                i -= 1;
                i = special(&chars, i, &mut out)?;
            }
            // ^ at the start, $ at the end (of the pattern or of a branch): anchors
            (_, '^') if out.is_empty() || out.ends_with('(') || out.ends_with('|') || out.ends_with('>') || out.ends_with(':') => out.push('^'),
            (_, '$') if i >= chars.len() || chars[i..].starts_with(&['\\', '|']) || chars[i..].starts_with(&['\\', ')']) => out.push('$'),
            (_, c) => lit(&mut out, c),
        }
    }
    if zs_open {
        out.push(')');
    }
    if depth != 0 {
        return Err("E54: Unmatched \\(".into());
    }
    let src = format!("(?m){}{}", if ic { "(?i)" } else { "" }, out);
    let re = Regex::new(&src).map_err(|e| format!("E486: Bad pattern: {}", e.to_string().lines().last().unwrap_or("")))?;
    Ok(Pat { re, vis_start, vis_end })
}

/// `.` `*` `[…]` `~` where they are special (the char at `i`). Returns the next index.
fn special(chars: &[char], mut i: usize, out: &mut String) -> Result<usize, String> {
    match chars[i] {
        '.' => out.push('.'),
        '*' => out.push('*'),
        '~' => out.push('~'),
        '[' => {
            // a class up to its ]; a lone [ is a literal
            let mut j = i + 1;
            if chars.get(j) == Some(&'^') {
                j += 1;
            }
            if chars.get(j) == Some(&']') {
                j += 1;
            }
            while j < chars.len() && chars[j] != ']' {
                if chars[j] == '[' && chars.get(j + 1) == Some(&':') {
                    if let Some(k) = (j + 2..chars.len().saturating_sub(1)).find(|&k| chars[k] == ':' && chars[k + 1] == ']') {
                        j = k + 2;
                        continue;
                    }
                }
                j += if chars[j] == '\\' { 2 } else { 1 };
            }
            if j >= chars.len() {
                out.push_str("\\[");
                return Ok(i + 1);
            }
            out.push('[');
            let mut k = i + 1;
            while k < j {
                let c = chars[k];
                match c {
                    '\\' => {
                        let n = chars.get(k + 1).copied().unwrap_or('\\');
                        match n {
                            'n' => out.push_str("\\n"),
                            't' => out.push_str("\\t"),
                            'e' => out.push_str("\\x1b"),
                            'd' => out.push_str("0-9"),
                            ']' | '\\' | '^' | '-' => {
                                out.push('\\');
                                out.push(n);
                            }
                            o => out.push(o),
                        }
                        k += 2;
                        continue;
                    }
                    '[' if chars.get(k + 1) != Some(&':') => out.push_str("\\["),
                    '&' | '~' => {
                        out.push('\\');
                        out.push(c);
                    }
                    c => out.push(c),
                }
                k += 1;
            }
            out.push(']');
            i = j;
        }
        _ => {}
    }
    Ok(i + 1)
}

/// `\{n,m}` / `{n,m}` (very magic), `\{-…}` lazy. `i` is just past the `{`.
fn brace(chars: &[char], i: usize, out: &mut String) -> Result<usize, String> {
    let close = (i..chars.len()).find(|&k| chars[k] == '}').ok_or("E554: Syntax error in \\{...}")?;
    let mut body: String = chars[i..close].iter().collect();
    if body.ends_with('\\') {
        body.pop();
    }
    let lazy = body.starts_with('-');
    let body = body.trim_start_matches('-');
    let q = match body {
        "" => "*".to_string(),
        b if b.starts_with(',') => format!("{{0{b}}}"),
        b if b.ends_with(',') => format!("{{{b}}}"),
        b => format!("{{{b}}}"),
    };
    if !body.chars().all(|c| c.is_ascii_digit() || c == ',') {
        return Err("E554: Syntax error in \\{...}".into());
    }
    out.push_str(&q);
    if lazy {
        out.push('?');
    }
    Ok(close + 1)
}

impl Pat {
    /// Every match in `s`, left to right (as `captures_iter`).
    pub fn captures<'a>(&'a self, s: &'a str) -> regex::CaptureMatches<'a, 'a> {
        self.re.captures_iter(s)
    }

    /// The match a capture stands for, in bytes: the `\zs`…`\ze` part when there is one.
    pub fn span(c: &Captures) -> (usize, usize) {
        let m = c.name("zs").unwrap_or_else(|| c.get(0).expect("whole match"));
        (m.start(), m.end())
    }
}

/// A `:s` replacement for one match: `&` / `\0` the match, `\1`…`\9` groups, `\n` / `\r` a line
/// break, `\t` a tab, `\u` `\l` the next letter's case, `\U` `\L` … `\e` `\E` a run's.
pub fn expand(rep: &str, c: &Captures) -> String {
    let whole = c.name("zs").or_else(|| c.get(0)).map(|m| m.as_str()).unwrap_or("");
    let mut out = String::new();
    // one-shot (`\u` `\l`) and running (`\U` `\L`) case
    let (mut once, mut run): (Option<char>, Option<char>) = (None, None);
    let push = |out: &mut String, s: &str, once: &mut Option<char>, run: Option<char>| {
        for ch in s.chars() {
            let ch: String = match once.take().or(run) {
                Some('u') | Some('U') => ch.to_uppercase().collect(),
                Some('l') | Some('L') => ch.to_lowercase().collect(),
                _ => ch.to_string(),
            };
            out.push_str(&ch);
        }
    };
    let mut it = rep.chars();
    while let Some(ch) = it.next() {
        match ch {
            '&' => push(&mut out, whole, &mut once, run),
            '\\' => match it.next() {
                Some('0') => push(&mut out, whole, &mut once, run),
                Some(d @ '1'..='9') => {
                    let g = c.name(&format!("g{d}")).map(|m| m.as_str()).unwrap_or("");
                    push(&mut out, g, &mut once, run);
                }
                Some('n') | Some('r') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('u') => once = Some('u'),
                Some('l') => once = Some('l'),
                Some('U') => run = Some('U'),
                Some('L') => run = Some('L'),
                Some('e') | Some('E') => run = None,
                Some(o) => push(&mut out, &o.to_string(), &mut once, run),
                None => out.push('\\'),
            },
            o => push(&mut out, &o.to_string(), &mut once, run),
        }
    }
    out
}

/// Whether a pattern has a capital that isn't part of an escape (for smartcase).
pub fn has_upper(pat: &str) -> bool {
    let mut esc = false;
    for c in pat.chars() {
        if esc {
            esc = false;
            continue;
        }
        if c == '\\' {
            esc = true;
        } else if c.is_uppercase() {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(p: &str, s: &str) -> Vec<String> {
        let p = compile(p, false).unwrap();
        p.captures(s).map(|c| { let (a, b) = Pat::span(&c); s[a..b].to_string() }).collect()
    }

    #[test]
    fn magic() {
        assert_eq!(all("a.c", "abc a-c ac"), vec!["abc", "a-c"]);
        assert_eq!(all("ab*", "a ab abb"), vec!["a", "ab", "abb"]);
        assert_eq!(all("a\\+", "a aa"), vec!["a", "aa"]);
        assert_eq!(all("x\\{2}", "x xx xxx"), vec!["xx", "xx"]);
        assert_eq!(all("\\<is\\>", "this is it"), vec!["is"]);
        assert_eq!(all("\\d\\+", "a1 b22"), vec!["1", "22"]);
        assert_eq!(all("[a-c]\\+", "xabcx"), vec!["abc"]);
        assert_eq!(all("foo\\zsbar", "foobar bar"), vec!["bar"]);
        assert_eq!(all("foo\\zebar", "foobar foo"), vec!["foo"]);
        assert_eq!(all("a\\|b", "abc"), vec!["a", "b"]);
        assert_eq!(all("(a)", "(a) a"), vec!["(a)"]);
        assert_eq!(all("\\v(a|b)+", "xabbax"), vec!["abba"]);
        assert_eq!(all("^a", "ab\na"), vec!["a", "a"]);
        assert_eq!(all("a.b", "a+b a.b"), vec!["a+b", "a.b"]);
        assert_eq!(all("\\Va.b", "a+b a.b"), vec!["a.b"]);
        assert!(compile("\\(a", false).is_err());
    }

    #[test]
    fn replacement() {
        let p = compile("\\(\\w\\+\\) \\(\\w\\+\\)", false).unwrap();
        let s = "hello world";
        let c = p.captures(s).next().unwrap();
        assert_eq!(expand("\\2 \\1", &c), "world hello");
        assert_eq!(expand("\\u&", &c), "Hello world");
        assert_eq!(expand("\\U\\1\\e!", &c), "HELLO!");
    }

    #[test]
    fn visual_atom() {
        let p = compile("\\%Va", false).unwrap();
        assert!(p.vis_start && !p.vis_end);
        let p = compile("a\\%V", false).unwrap();
        assert!(p.vis_end && !p.vis_start);
        assert!(has_upper("aB") && !has_upper("\\Sa"));
    }
}
