//! Colours for a code block whose language is named (```rust): keywords, strings, comments,
//! numbers, and a diff's added and removed lines, in the theme's colours. A small tokenizer of
//! its own for the common languages, not a parser: it only colours, and the text stays exactly
//! as typed (copying it gives what was sent).

use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Keyword,
    Str,
    Comment,
    Number,
    /// a diff's removed line
    Removed,
}

struct Lang {
    keywords: &'static [&'static str],
    /// what starts a comment to the end of its line
    line: &'static [&'static str],
    block: Option<(&'static str, &'static str)>,
    /// characters that open a string
    quotes: &'static str,
    /// Rust: a ' opens a char only when it is closed right after (else it's a lifetime)
    chars_short: bool,
    /// SQL: keywords in any case
    any_case: bool,
}

const RUST: &[&str] = &[
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern", "false", "fn", "for", "if", "impl", "in", "let", "loop", "match",
    "mod", "move", "mut", "pub", "ref", "return", "self", "Self", "static", "struct", "super", "trait", "true", "type", "unsafe", "use", "where", "while",
];
const PY: &[&str] = &[
    "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del", "elif", "else", "except", "False", "finally", "for", "from", "global",
    "if", "import", "in", "is", "lambda", "None", "nonlocal", "not", "or", "pass", "raise", "return", "True", "try", "while", "with", "yield", "self",
];
const JS: &[&str] = &[
    "async", "await", "break", "case", "catch", "class", "const", "continue", "debugger", "default", "delete", "do", "else", "export", "extends", "false",
    "finally", "for", "function", "if", "import", "in", "instanceof", "let", "new", "null", "of", "return", "static", "super", "switch", "this", "throw",
    "true", "try", "typeof", "undefined", "var", "void", "while", "yield", "interface", "type", "enum", "implements", "private", "public", "protected",
    "readonly", "declare", "namespace", "abstract", "as", "from",
];
const C: &[&str] = &[
    "auto", "break", "case", "char", "const", "continue", "default", "do", "double", "else", "enum", "extern", "float", "for", "goto", "if", "inline", "int",
    "long", "register", "return", "short", "signed", "sizeof", "static", "struct", "switch", "typedef", "union", "unsigned", "void", "volatile", "while",
    "bool", "true", "false", "NULL", "nullptr", "class", "namespace", "template", "typename", "public", "private", "protected", "virtual", "override", "new",
    "delete", "this", "using", "include", "define", "constexpr", "noexcept",
];
const GO: &[&str] = &[
    "break", "case", "chan", "const", "continue", "default", "defer", "else", "fallthrough", "for", "func", "go", "goto", "if", "import", "interface", "map",
    "package", "range", "return", "select", "struct", "switch", "type", "var", "true", "false", "nil",
];
const JVM: &[&str] = &[
    "abstract", "boolean", "break", "byte", "case", "catch", "char", "class", "continue", "default", "do", "double", "else", "enum", "extends", "final",
    "finally", "float", "for", "if", "implements", "import", "instanceof", "int", "interface", "long", "new", "null", "package", "private", "protected",
    "public", "return", "short", "static", "super", "switch", "synchronized", "this", "throw", "throws", "try", "void", "while", "true", "false", "var",
    "val", "fun", "when", "is", "in", "object", "override", "open", "data", "sealed", "companion", "using", "namespace", "string", "bool", "async", "await",
];
const SH: &[&str] = &["if", "then", "else", "elif", "fi", "for", "while", "until", "do", "done", "case", "esac", "function", "in", "return", "local", "export", "exit"];
const LUA: &[&str] = &[
    "and", "break", "do", "else", "elseif", "end", "false", "for", "function", "goto", "if", "in", "local", "nil", "not", "or", "repeat", "return", "then",
    "true", "until", "while",
];
const SQL: &[&str] = &[
    "select", "from", "where", "insert", "into", "values", "update", "set", "delete", "create", "table", "drop", "alter", "join", "left", "right", "inner",
    "outer", "on", "and", "or", "not", "null", "as", "order", "by", "group", "having", "limit", "distinct", "primary", "key", "index", "is", "in", "like",
    "union", "case", "when", "then", "else", "end", "default", "references", "foreign",
];
const DATA: &[&str] = &["true", "false", "null", "yes", "no"];
const SLINT: &[&str] = &[
    "component", "inherits", "property", "in", "out", "in-out", "callback", "export", "import", "from", "struct", "enum", "if", "for", "animate", "states",
    "transitions", "function", "pure", "public", "private", "root", "self", "parent", "true", "false", "return", "changed",
];

fn lang(name: &str) -> Option<Lang> {
    let l = |keywords, line: &'static [&'static str], block, quotes| Lang { keywords, line, block, quotes, chars_short: false, any_case: false };
    let cish = Some(("/*", "*/"));
    Some(match name.trim().to_ascii_lowercase().as_str() {
        "rust" | "rs" => Lang { chars_short: true, ..l(RUST, &["//"], cish, "\"'") },
        "python" | "py" => l(PY, &["#"], None, "\"'"),
        "js" | "javascript" | "jsx" | "ts" | "typescript" | "tsx" | "mjs" => l(JS, &["//"], cish, "\"'`"),
        "c" | "h" | "cpp" | "c++" | "cc" | "hpp" | "cxx" => l(C, &["//"], cish, "\"'"),
        "go" | "golang" => l(GO, &["//"], cish, "\"'`"),
        "java" | "kotlin" | "kt" | "cs" | "csharp" | "c#" | "scala" => l(JVM, &["//"], cish, "\"'"),
        "sh" | "bash" | "zsh" | "shell" | "fish" | "console" => l(SH, &["#"], None, "\"'"),
        "lua" => l(LUA, &["--"], Some(("--[[", "]]")), "\"'"),
        "sql" => Lang { any_case: true, ..l(SQL, &["--"], cish, "'\"") },
        "toml" | "ini" | "yaml" | "yml" => l(DATA, &["#"], None, "\"'"),
        "json" | "jsonc" => l(DATA, &["//"], cish, "\""),
        "slint" => l(SLINT, &["//"], cish, "\""),
        _ => return None,
    })
}

fn ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The coloured stretches of `code` (byte ranges), for a language Zeux knows; none for another.
pub fn tokens(code: &str, lang_name: &str) -> Vec<(Range<usize>, Kind)> {
    let name = lang_name.trim().to_ascii_lowercase();
    if name == "diff" || name == "patch" {
        return diff(code);
    }
    let Some(lang) = lang(&name) else { return Vec::new() };
    let mut out = Vec::new();
    let b = code.as_bytes();
    let n = code.len();
    let mut i = 0;
    // (Slint's names have dashes in them: in-out)
    let dash = name == "slint";
    while i < n {
        let rest = &code[i..];
        if let Some((open, close)) = lang.block.filter(|(o, _)| rest.starts_with(o)) {
            let end = rest[open.len()..].find(close).map_or(n, |e| i + open.len() + e + close.len());
            out.push((i..end, Kind::Comment));
            i = end;
            continue;
        }
        if lang.line.iter().any(|l| rest.starts_with(l)) {
            let end = rest.find('\n').map_or(n, |e| i + e);
            out.push((i..end, Kind::Comment));
            i = end;
            continue;
        }
        let c = rest.chars().next().unwrap_or(' ');
        if lang.quotes.contains(c) {
            // a Rust lifetime ('a) isn't a char: one is closed within a few letters
            if lang.chars_short && c == '\'' {
                let closed = rest[1..].char_indices().take(10).find(|&(_, x)| x == '\'' || x == '\n').filter(|&(_, x)| x == '\'').map(|(k, _)| k);
                let short = match closed {
                    Some(k) => rest[1..].starts_with('\\') || rest[1..1 + k].chars().count() == 1,
                    None => false,
                };
                if !short {
                    i += 1;
                    continue;
                }
            }
            let triple = c != '`' && rest.starts_with(&format!("{c}{c}{c}")) && name.starts_with("py");
            let mut j = i + if triple { 3 } else { 1 };
            let mut end = n;
            while j < n {
                let x = b[j];
                if x == b'\\' {
                    j += 2;
                    continue;
                }
                if triple {
                    // (bytes: after a backslash j may be inside a letter)
                    if b[j..].starts_with(format!("{c}{c}{c}").as_bytes()) {
                        end = j + 3;
                        break;
                    }
                } else if x == c as u8 {
                    end = j + 1;
                    break;
                } else if x == b'\n' && c != '`' {
                    end = j;
                    break;
                }
                j += 1;
            }
            let end = end.min(n);
            out.push((i..end, Kind::Str));
            i = end;
            continue;
        }
        let before = code[..i].chars().next_back();
        if c.is_ascii_digit() && !before.is_some_and(ident_char) {
            let len = rest.find(|x: char| !(x.is_ascii_alphanumeric() || x == '_' || x == '.')).unwrap_or(rest.len());
            // (1..3 is two numbers and a range)
            let len = rest[..len].find("..").unwrap_or(len);
            out.push((i..i + len, Kind::Number));
            i += len;
            continue;
        }
        if c.is_alphabetic() || c == '_' {
            let len = rest.find(|x: char| !(ident_char(x) || (dash && x == '-'))).unwrap_or(rest.len());
            let word = &rest[..len];
            let hit = if lang.any_case { lang.keywords.iter().any(|k| k.eq_ignore_ascii_case(word)) } else { lang.keywords.contains(&word) };
            if hit {
                out.push((i..i + len, Kind::Keyword));
            }
            i += len;
            continue;
        }
        i += c.len_utf8();
    }
    out
}

/// A diff: added lines as strings are coloured, removed ones in red, the @@ lines as keywords.
fn diff(code: &str) -> Vec<(Range<usize>, Kind)> {
    let mut out = Vec::new();
    let mut at = 0;
    for line in code.split_inclusive('\n') {
        let body = line.trim_end_matches('\n').len();
        let kind = if line.starts_with("+++") || line.starts_with("---") || line.starts_with("@@") {
            Some(Kind::Keyword)
        } else if line.starts_with('+') {
            Some(Kind::Str)
        } else if line.starts_with('-') {
            Some(Kind::Removed)
        } else {
            None
        };
        if let Some(k) = kind.filter(|_| body > 0) {
            out.push((at..at + body, k));
        }
        at += line.len();
    }
    out
}

/// The block's text with its colours, from the theme while the window is there (`None`: a
/// language Zeux doesn't know, or nothing to colour).
pub fn colored(code: &str, lang_name: &str) -> Option<slint::StyledText> {
    let t = tokens(code, lang_name);
    if t.is_empty() {
        return None;
    }
    let colors = crate::UI.with(|u| u.borrow().as_ref().and_then(|w| w.upgrade())).map(|ui| {
        use slint::ComponentHandle;
        let th = ui.global::<crate::Theme>();
        (th.get_accent_2(), th.get_success(), th.get_text_faint(), th.get_warning(), th.get_danger())
    })?;
    let spans: Vec<(Range<usize>, slint::Color)> = t
        .into_iter()
        .map(|(r, k)| {
            let c = match k {
                Kind::Keyword => colors.0,
                Kind::Str => colors.1,
                Kind::Comment => colors.2,
                Kind::Number => colors.3,
                Kind::Removed => colors.4,
            };
            (r, c)
        })
        .collect();
    Some(slint::StyledText::from_plain_text_colored(code, &spans))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(code: &str, lang: &str) -> Vec<(String, Kind)> {
        tokens(code, lang).into_iter().map(|(r, k)| (code[r].to_string(), k)).collect()
    }

    #[test]
    fn rust_words_strings_comments_and_numbers() {
        let w = words("fn main() { let s = \"a \\\" b\"; // hi\n let c = 'x'; let n = 0x1F; }", "rust");
        assert_eq!(
            w,
            vec![
                ("fn".into(), Kind::Keyword),
                ("let".into(), Kind::Keyword),
                ("\"a \\\" b\"".into(), Kind::Str),
                ("// hi".into(), Kind::Comment),
                ("let".into(), Kind::Keyword),
                ("'x'".into(), Kind::Str),
                ("let".into(), Kind::Keyword),
                ("0x1F".into(), Kind::Number),
            ]
        );
        // a lifetime isn't a string, and a name with digits isn't a number
        assert_eq!(words("fn f<'a>(x: &'a str, v2: u8) {}", "rs"), vec![("fn".into(), Kind::Keyword)]);
        // a range: two numbers
        assert_eq!(words("for i in 1..3 {}", "rust").iter().filter(|w| w.1 == Kind::Number).count(), 2);
    }

    #[test]
    fn other_languages() {
        assert_eq!(words("def f(): # note\n  return None", "py"), vec![("def".into(), Kind::Keyword), ("# note".into(), Kind::Comment), ("return".into(), Kind::Keyword), ("None".into(), Kind::Keyword)]);
        assert_eq!(words("x = \"\"\"two\nlines\"\"\"", "python"), vec![("\"\"\"two\nlines\"\"\"".into(), Kind::Str)]);
        assert_eq!(words("SELECT a FROM t -- all", "sql"), vec![("SELECT".into(), Kind::Keyword), ("FROM".into(), Kind::Keyword), ("-- all".into(), Kind::Comment)]);
        assert_eq!(words("/* a\nb */ const x = `t`", "ts"), vec![("/* a\nb */".into(), Kind::Comment), ("const".into(), Kind::Keyword), ("`t`".into(), Kind::Str)]);
        assert_eq!(words("in-out property <int> n: 3;", "slint")[0], ("in-out".into(), Kind::Keyword));
        // a string left open stops at its line's end
        assert_eq!(words("x \"open\nnext", "sh"), vec![("\"open".into(), Kind::Str)]);
        // a backslash before a letter of more than one byte, in a long string
        assert_eq!(words("\"\"\"a\\ć\"\"\"", "py").len(), 1);
        // a language Zeux doesn't know: nothing
        assert!(tokens("anything 1 \"x\"", "brainfuck").is_empty());
        assert!(tokens("anything", "").is_empty());
    }

    #[test]
    fn a_diff_by_its_lines() {
        let w = words("@@ -1 +1 @@\n-old\n+new\n same\n", "diff");
        assert_eq!(w, vec![("@@ -1 +1 @@".into(), Kind::Keyword), ("-old".into(), Kind::Removed), ("+new".into(), Kind::Str)]);
    }

    #[test]
    fn ranges_are_on_letters() {
        // multi-byte letters before and in a string: every range starts and ends on one
        let code = "let č = \"ćao 🙂\"; // ž\n";
        for (r, _) in tokens(code, "rust") {
            assert!(code.is_char_boundary(r.start) && code.is_char_boundary(r.end));
        }
    }
}
