//! Vim for the message composer.
//!
//! Modes: normal, insert, visual, visual-line and the command line (`:` commands and `/` `?`
//! search). The text can have several lines (Shift+Enter), and motions, operators and text objects
//! work across them like in Vim: counts, registers (`"a`–`"z`, `"0`, `"+`), `d c y g~ gu gU > <` with
//! any motion or `iw aw i" a( ip …`, `x X s S D C Y p P J r ~ u Ctrl+R Ctrl+A/X`, `.` repeat,
//! macros (`q{reg}` … `q`, `@{reg}`, `@@`), search (`/ ? n N * #`) and key mappings (`:map` and
//! friends, or loaded from the user's vimrc / init.lua, see [`Vim::source_config`]).
//!
//! Keys that have no meaning inside the message box drive the app instead and come back as
//! [`Effect`]s: Enter in normal mode sends, Ctrl+D/U/F/B/E/Y scroll the chat, Ctrl+W h/j/k/l moves
//! between panes, and `:` commands the editor doesn't know (`:e #general`, `:theme Frost` …) go to
//! the app.
//!
//! Positions come from Slint as UTF-8 byte offsets; inside, everything is in chars.

use slint::platform::Key;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

// ------------------------------------------------------------------ keys

/// One key press, the way Vim sees it.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Tok {
    Ch(char),
    Ctrl(char),
    Esc,
    Cr,
    /// Shift+Enter: a new line in the message.
    SCr,
    Bs,
    Del,
    Tab,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    /// `<Cmd>` in a mapping: starts a `:` command without changing the mode.
    Cmd,
    Nop,
}

/// Turns a Slint key event into a [`Tok`]. None: not a key Vim cares about (function keys, IME text).
pub fn tok_from_key(key: &str, ctrl: bool, shift: bool, alt: bool) -> Option<Tok> {
    let mut it = key.chars();
    let c = it.next()?;
    if it.next().is_some() {
        return None;
    }
    let k = char::from;
    Some(match c {
        '\u{1b}' => Tok::Esc,
        '\n' | '\r' => {
            if shift {
                Tok::SCr
            } else {
                Tok::Cr
            }
        }
        '\u{8}' => Tok::Bs,
        '\u{7f}' => Tok::Del,
        '\t' => Tok::Tab,
        _ if c == k(Key::LeftArrow) => Tok::Left,
        _ if c == k(Key::RightArrow) => Tok::Right,
        _ if c == k(Key::UpArrow) => Tok::Up,
        _ if c == k(Key::DownArrow) => Tok::Down,
        _ if c == k(Key::Home) => Tok::Home,
        _ if c == k(Key::End) => Tok::End,
        _ if c == k(Key::PageUp) => Tok::PageUp,
        _ if c == k(Key::PageDown) => Tok::PageDown,
        _ if c == k(Key::Return) => {
            if shift {
                Tok::SCr
            } else {
                Tok::Cr
            }
        }
        _ if (0xf700..=0xf8ff).contains(&(c as u32)) => return None,
        // Shift, Control, Alt, AltGr, Caps Lock, the right-hand ones and Meta pressed on their
        // own: Slint's codes for them are 0x10 … 0x18, which the line below took for Ctrl+P …
        // Ctrl+X while Ctrl was held. Pressing Ctrl gave Ctrl+Q (insert the next key as it is),
        // so the Backspace of Ctrl+Backspace and the V of Ctrl+V went in as nothing.
        '\u{10}'..='\u{18}' => return None,
        _ if ctrl && (1..=26).contains(&(c as u32)) => Tok::Ctrl((b'a' + c as u8 - 1) as char),
        _ if c.is_control() => return None,
        _ if ctrl => Tok::Ctrl(c.to_ascii_lowercase()),
        _ if alt => return None,
        _ => Tok::Ch(c),
    })
}

/// Keys in Vim's notation (`ciwhello<Esc>`), the way macros are shown and stored.
pub fn notation(toks: &[Tok]) -> String {
    let mut s = String::new();
    for t in toks {
        match t {
            Tok::Ch('<') => s.push_str("<lt>"),
            Tok::Ch(c) => s.push(*c),
            Tok::Ctrl(c) => {
                s.push_str("<C-");
                s.push(*c);
                s.push('>');
            }
            Tok::Esc => s.push_str("<Esc>"),
            Tok::Cr => s.push_str("<CR>"),
            Tok::SCr => s.push_str("<S-CR>"),
            Tok::Bs => s.push_str("<BS>"),
            Tok::Del => s.push_str("<Del>"),
            Tok::Tab => s.push_str("<Tab>"),
            Tok::Left => s.push_str("<Left>"),
            Tok::Right => s.push_str("<Right>"),
            Tok::Up => s.push_str("<Up>"),
            Tok::Down => s.push_str("<Down>"),
            Tok::Home => s.push_str("<Home>"),
            Tok::End => s.push_str("<End>"),
            Tok::PageUp => s.push_str("<PageUp>"),
            Tok::PageDown => s.push_str("<PageDown>"),
            Tok::Cmd => s.push_str("<Cmd>"),
            Tok::Nop => s.push_str("<Nop>"),
        }
    }
    s
}

fn special(name: &str, leader: &[Tok]) -> Option<Vec<Tok>> {
    let l = name.to_ascii_lowercase();
    let one = |t| Some(vec![t]);
    match l.as_str() {
        "esc" => one(Tok::Esc),
        "cr" | "enter" | "return" => one(Tok::Cr),
        "s-cr" | "s-enter" | "s-return" => one(Tok::SCr),
        "bs" | "backspace" => one(Tok::Bs),
        "del" | "delete" => one(Tok::Del),
        "tab" => one(Tok::Tab),
        "left" => one(Tok::Left),
        "right" => one(Tok::Right),
        "up" => one(Tok::Up),
        "down" => one(Tok::Down),
        "home" => one(Tok::Home),
        "end" => one(Tok::End),
        "pageup" => one(Tok::PageUp),
        "pagedown" => one(Tok::PageDown),
        "space" => one(Tok::Ch(' ')),
        "lt" => one(Tok::Ch('<')),
        "bar" => one(Tok::Ch('|')),
        "bslash" => one(Tok::Ch('\\')),
        "leader" => Some(leader.to_vec()),
        "cmd" => one(Tok::Cmd),
        "nop" => one(Tok::Nop),
        _ => {
            let (pre, key) = l.split_at(l.find('-')? + 1);
            let orig = &name[pre.len()..];
            let mut cs = orig.chars();
            let c = cs.next()?;
            let single = cs.next().is_none();
            match pre {
                "c-" if single => one(if c == '[' { Tok::Esc } else { Tok::Ctrl(c.to_ascii_lowercase()) }),
                "s-" if single => one(Tok::Ch(c.to_ascii_uppercase())),
                "s-" => special(key, leader),
                _ => None,
            }
        }
    }
}

/// Parses Vim key notation. `<Esc>`, `<CR>`, `<C-r>`, `<leader>`… become keys; anything else is
/// typed as it is.
pub fn parse_keys(s: &str, leader: &[Tok]) -> Vec<Tok> {
    let chars: Vec<char> = s.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '<' {
            if let Some(j) = chars[i + 1..].iter().position(|&c| c == '>') {
                let name: String = chars[i + 1..i + 1 + j].iter().collect();
                if let Some(ts) = special(&name, leader) {
                    out.extend(ts);
                    i += j + 2;
                    continue;
                }
            }
        }
        out.push(Tok::Ch(chars[i]));
        i += 1;
    }
    out
}

// ------------------------------------------------------------------ text helpers

/// 0: blank, 1: keyword (letters, digits, _), 2: other. `big`: just blank / non-blank.
fn class(c: char, big: bool) -> u8 {
    if c.is_whitespace() {
        0
    } else if big || c.is_alphanumeric() || c == '_' {
        1
    } else {
        2
    }
}

fn byte_of(chars: &[char], i: usize) -> usize {
    chars[..i.min(chars.len())].iter().map(|c| c.len_utf8()).sum()
}

fn char_of(text: &str, byte: usize) -> usize {
    text.char_indices().take_while(|(b, _)| *b < byte).count()
}

/// Start of the line `p` is on.
fn ls(b: &[char], p: usize) -> usize {
    let p = p.min(b.len());
    b[..p].iter().rposition(|&c| c == '\n').map_or(0, |i| i + 1)
}

/// End of the line `p` is on: its '\n', or the end of the text.
fn le(b: &[char], p: usize) -> usize {
    let p = p.min(b.len());
    b[p..].iter().position(|&c| c == '\n').map_or(b.len(), |i| p + i)
}

fn line_no(b: &[char], p: usize) -> usize {
    b[..p.min(b.len())].iter().filter(|&&c| c == '\n').count()
}

fn last_line(b: &[char]) -> usize {
    b.iter().filter(|&&c| c == '\n').count()
}

fn line_start_n(b: &[char], n: usize) -> usize {
    if n == 0 {
        return 0;
    }
    let mut seen = 0;
    for (i, &c) in b.iter().enumerate() {
        if c == '\n' {
            seen += 1;
            if seen == n {
                return i + 1;
            }
        }
    }
    b.len()
}

/// First non-blank of the line starting at `s` (its end if it's all blank).
fn fnb(b: &[char], s: usize) -> usize {
    let e = le(b, s);
    (s..e).find(|&i| !b[i].is_whitespace()).unwrap_or(e)
}

/// Where a normal-mode cursor may sit: on a char of its line, never on the line break.
fn clamp_normal(b: &[char], p: usize) -> usize {
    let p = p.min(b.len());
    let (s, e) = (ls(b, p), le(b, p));
    if e > s { p.clamp(s, e - 1) } else { s }
}

fn next_word_start(s: &[char], mut p: usize, big: bool) -> usize {
    let n = s.len();
    if p < n {
        let c = class(s[p], big);
        if c != 0 {
            while p < n && class(s[p], big) == c {
                p += 1;
            }
        }
    }
    while p < n && class(s[p], big) == 0 {
        p += 1;
    }
    p
}

fn word_end(s: &[char], p: usize, big: bool) -> usize {
    let n = s.len();
    if n == 0 {
        return 0;
    }
    let mut p = p + 1;
    while p < n && class(s[p], big) == 0 {
        p += 1;
    }
    if p >= n {
        return n - 1;
    }
    let c = class(s[p], big);
    while p + 1 < n && class(s[p + 1], big) == c {
        p += 1;
    }
    p
}

fn prev_word_start(s: &[char], p: usize, big: bool) -> usize {
    if p == 0 {
        return 0;
    }
    let mut p = p - 1;
    while p > 0 && class(s[p], big) == 0 {
        p -= 1;
    }
    let c = class(s[p], big);
    while p > 0 && class(s[p - 1], big) == c {
        p -= 1;
    }
    p
}

fn prev_word_end(s: &[char], p: usize, big: bool) -> usize {
    if p == 0 || s.is_empty() {
        return 0;
    }
    let mut p = p.min(s.len() - 1);
    let c = class(s[p], big);
    // leave the current word
    while p > 0 && class(s[p], big) == c && c != 0 {
        p -= 1;
    }
    while p > 0 && class(s[p], big) == 0 {
        p -= 1;
    }
    p
}

/// `f`/`F`/`t`/`T` on one line (`s` is the line): the count-th `ch` after (or before) `p`.
/// `repeat` (`;` `,`) makes `t`/`T` skip a match right next to the cursor, as Vim does.
fn find(s: &[char], p: usize, ch: char, forward: bool, till: bool, count: usize, repeat: bool) -> Option<usize> {
    let mut at = p;
    for i in 0..count {
        let skip_adjacent = till && (repeat || i > 0);
        let mut q = at;
        loop {
            if forward {
                q += 1;
                if q >= s.len() {
                    return None;
                }
            } else {
                if q == 0 {
                    return None;
                }
                q -= 1;
            }
            let adjacent = if forward { q == at + 1 } else { q + 1 == at };
            if s[q] == ch && !(skip_adjacent && adjacent) {
                break;
            }
        }
        at = q;
    }
    Some(if !till {
        at
    } else if forward {
        at - 1
    } else {
        at + 1
    })
}

/// Charwise text object `i`/`a` + `obj` around `p`: the char range [start, end).
fn text_object(s: &[char], p: usize, around: bool, obj: char) -> Option<(usize, usize)> {
    let n = s.len();
    if n == 0 {
        return None;
    }
    let p = p.min(n - 1);
    match obj {
        'w' | 'W' => {
            let big = obj == 'W';
            let c = class(s[p], big);
            let (mut a, mut b) = (p, p + 1);
            while a > 0 && class(s[a - 1], big) == c && s[a - 1] != '\n' {
                a -= 1;
            }
            while b < n && class(s[b], big) == c && s[b] != '\n' {
                b += 1;
            }
            if around {
                if b < n && class(s[b], big) == 0 && s[b] != '\n' && c != 0 {
                    while b < n && class(s[b], big) == 0 && s[b] != '\n' {
                        b += 1;
                    }
                } else {
                    while a > 0 && class(s[a - 1], big) == 0 && s[a - 1] != '\n' {
                        a -= 1;
                    }
                }
            }
            Some((a, b))
        }
        '"' | '\'' | '`' => {
            // quotes: on the cursor's line only
            let (l0, l1) = (ls(s, p), le(s, p));
            let line = &s[l0..l1];
            let p = p - l0;
            let positions: Vec<usize> = (0..line.len()).filter(|&i| line[i] == obj).collect();
            let pair = positions.chunks(2).filter(|c| c.len() == 2).find(|c| c[1] >= p)?;
            let (a, b) = (pair[0], pair[1]);
            Some(if around { (l0 + a, l0 + b + 1) } else { (l0 + a + 1, l0 + b) })
        }
        '(' | ')' | 'b' | '[' | ']' | '{' | '}' | 'B' | '<' | '>' => {
            let (open, close) = match obj {
                '(' | ')' | 'b' => ('(', ')'),
                '[' | ']' => ('[', ']'),
                '{' | '}' | 'B' => ('{', '}'),
                _ => ('<', '>'),
            };
            let mut depth = 0i32;
            let mut a = None;
            let mut i = p as isize;
            if s[p] == close {
                i -= 1;
            }
            while i >= 0 {
                let c = s[i as usize];
                if c == close && i as usize != p {
                    depth += 1;
                } else if c == open {
                    if depth == 0 {
                        a = Some(i as usize);
                        break;
                    }
                    depth -= 1;
                }
                i -= 1;
            }
            let a = a?;
            let mut depth = 0;
            let mut b = None;
            for (j, &c) in s.iter().enumerate().skip(a + 1) {
                if c == open {
                    depth += 1;
                } else if c == close {
                    if depth == 0 {
                        b = Some(j);
                        break;
                    }
                    depth -= 1;
                }
            }
            let b = b?;
            Some(if around { (a, b + 1) } else { (a + 1, b) })
        }
        _ => None,
    }
}

// ------------------------------------------------------------------ engine types

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Insert,
    Normal,
    Visual,
    VisualLine,
    VisualBlock,
    Replace,
    Cmdline,
}

impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Mode::Insert => "insert",
            Mode::Normal => "normal",
            Mode::Visual => "visual",
            Mode::VisualLine => "visual-line",
            Mode::VisualBlock => "visual-block",
            Mode::Replace => "replace",
            Mode::Cmdline => "command",
        }
    }
}

/// Something for the app to do.
#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    /// Send this message (the box is empty afterwards).
    Send(String),
    /// "half-down" "half-up" "page-down" "page-up" "down" "up" (scroll the chat),
    /// "pane-h" "pane-j" "pane-k" "pane-l" "pane-next" (move the focus), "pane-only" (it fills the window), "blur".
    Ui(&'static str),
    /// A `:` command the editor doesn't know: the app's (`:e general`, `:theme Frost`, `:set novim`).
    Ex(String),
    /// Put this on the system clipboard (`"+y`, or `set clipboard=unnamedplus`).
    Copy(String),
}

/// How the message box was left (`Vim::leave`), to come back to it so (`Vim::come_back`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BoxAt {
    mode: Mode,
    /// the caret and a visual selection's other end, in chars
    cur: usize,
    vstart: usize,
    want_col: Option<usize>,
}

/// What the composer has to do after a key.
#[derive(Debug)]
pub struct Out {
    /// false: let the text field (or the window) handle the key as usual.
    pub handled: bool,
    pub text: String,
    /// Selection to set on the text field, in bytes (equal when nothing is selected).
    pub anchor: usize,
    pub cursor: usize,
    pub mode: Mode,
    /// Keys of an unfinished command ("2d", "\"a", "ci"), like Vim's showcmd.
    pub pending: String,
    /// The command line being typed (":s/a/b", "/foo"), empty otherwise.
    pub cmdline: String,
    /// Its cursor, in chars of `cmdline` (after the `:`).
    pub cmdline_cursor: usize,
    /// A result or an error to show ("3 substitutions on 1 line", "E492: …").
    pub message: String,
    /// The register a macro is being recorded into.
    pub recording: Option<char>,
    pub effects: Vec<Effect>,
    /// Waiting for more keys of a mapping: if none come soon, call `key` with an empty key.
    pub wait: bool,
    /// A named register (a macro) changed: worth saving.
    pub regs_changed: bool,
    /// Highlights the text field can't show, which the app draws: a visual block, or what a
    /// `:s` being typed will replace. Relative to the cursor: (lines down, first column, end column).
    /// The last number: 0 the selection's color (a block), 1 a match's.
    pub marks: Vec<(i32, i32, i32, u8)>,
}

#[derive(Clone, Default, Debug, PartialEq)]
pub struct Reg {
    pub text: String,
    pub linewise: bool,
    /// yanked from a visual block: put back as a block (one line per line)
    pub block: bool,
}

/// Insert mode started on a visual block's first line (I, A, c): leaving it types the same text
/// on the block's other lines.
#[derive(Clone, Copy, Debug)]
struct BlockIns {
    start: usize,
    l0: usize,
    l1: usize,
    col: usize,
    /// A: lines shorter than the column are padded with spaces (I skips them)
    pad: bool,
    /// the block reached to the line ends ($): append at each line's end
    dollar: bool,
}

#[derive(Clone, Debug)]
pub struct Mapping {
    /// Mode letters it applies in: n (normal), x (visual), o (after an operator), i (insert).
    pub modes: String,
    pub lhs: Vec<Tok>,
    pub rhs: Vec<Tok>,
    pub noremap: bool,
    /// Loaded from the user's vimrc (dropped when that is switched off).
    pub from_config: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Opts {
    pub ignorecase: bool,
    pub smartcase: bool,
    pub wrapscan: bool,
    /// Yanks and puts go through the system clipboard (`set clipboard=unnamedplus`).
    pub unnamedplus: bool,
}

impl Default for Opts {
    fn default() -> Self {
        Opts { ignorecase: false, smartcase: false, wrapscan: true, unnamedplus: false }
    }
}

/// What reading a vimrc / init.lua did.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SourceReport {
    pub maps: usize,
    pub options: usize,
    pub skipped: usize,
    /// How many files were read.
    pub files: usize,
}

impl SourceReport {
    fn add(&mut self, r: SourceReport) {
        self.maps += r.maps;
        self.options += r.options;
        self.skipped += r.skipped;
        self.files += r.files;
    }
}

/// The user's config while it's read: where `require` and `:source` look, the files being read
/// (one inside another), and the ones read so far (each is read once).
struct Config {
    root: PathBuf,
    at: Vec<PathBuf>,
    seen: Vec<PathBuf>,
}

enum M {
    Pending,
    Invalid,
    /// Target; an operator stops before it.
    Excl(usize),
    /// Target; an operator includes it.
    Incl(usize),
    /// Target; an operator works on whole lines.
    Lines(usize),
}

#[derive(Clone, Copy)]
enum Range {
    Chars(usize, usize),
    Lines(usize, usize),
}

struct Pre {
    reg: Option<char>,
    count: Option<usize>,
    i: usize,
}

fn read_count(ks: &[Tok], i: usize) -> (Option<usize>, usize) {
    let mut j = i;
    let mut n: usize = 0;
    while let Some(Tok::Ch(c)) = ks.get(j) {
        if c.is_ascii_digit() && !(j == i && *c == '0') {
            n = n.saturating_mul(10).saturating_add(*c as usize - '0' as usize);
            j += 1;
        } else {
            break;
        }
    }
    (if j > i { Some(n.clamp(1, 99_999)) } else { None }, j)
}

/// `"x` and a count in front of a command. None: needs more keys.
fn prefix(ks: &[Tok]) -> Option<Pre> {
    let mut i = 0;
    let mut reg = None;
    if ks.first() == Some(&Tok::Ch('"')) {
        match ks.get(1) {
            None => return None,
            Some(Tok::Ch(r)) => reg = Some(*r),
            Some(_) => reg = Some('\0'),
        }
        i = 2;
    }
    let (count, j) = read_count(ks, i);
    Some(Pre { reg, count, i: j })
}

/// Name, mode letters, noremap; for the `:map` family.
fn map_cmd(name: &str, bang: bool) -> Option<(&'static str, bool, u8)> {
    // 0: map, 1: unmap, 2: mapclear
    Some(match name {
        "map" if bang => ("i", false, 0),
        "map" => ("nxo", false, 0),
        "nm" | "nmap" => ("n", false, 0),
        "vm" | "vmap" | "xm" | "xmap" => ("x", false, 0),
        "om" | "omap" => ("o", false, 0),
        "im" | "imap" => ("i", false, 0),
        "no" | "nor" | "noremap" if bang => ("i", true, 0),
        "no" | "nor" | "noremap" => ("nxo", true, 0),
        "nn" | "nno" | "nnoremap" => ("n", true, 0),
        "vn" | "vno" | "vnoremap" | "xn" | "xno" | "xnoremap" => ("x", true, 0),
        "ono" | "onoremap" => ("o", true, 0),
        "ino" | "inor" | "inoremap" => ("i", true, 0),
        "unm" | "unmap" => ("nxo", false, 1),
        "nun" | "nunmap" => ("n", false, 1),
        "vu" | "vunmap" | "xu" | "xunmap" => ("x", false, 1),
        "iu" | "iunmap" => ("i", false, 1),
        "mapc" | "mapclear" => ("nxo", false, 2),
        "nmapc" | "nmapclear" => ("n", false, 2),
        "imapc" | "imapclear" => ("i", false, 2),
        _ => return None,
    })
}

const EX_COMMANDS: &[&str] = &[
    "delete", "yank", "join", "normal", "nohlsearch", "registers", "let", "set", "undo", "redo", "write", "xit",
    "quit", "send", "sort", "substitute", "move", "copy", "help", "echo", "map", "noremap", "nnoremap", "inoremap",
    "vnoremap", "unmap", "startinsert", "edit", "buffer", "theme", "settings", "home", "join-voice", "leave",
    "mute", "deafen", "members", "reply", "search", "filter", "me",
    "only",
];

const HELP: &str = "Vim in Zeux: modes n/i/v/V, counts, registers, d c y g~ gu gU > < + motions / text objects, \
. q @ / ? n N * #, :s :d :y :m :t :j :norm :sort :let :set :map … App: :e {room}  :theme {name}  :settings  \
:home  :filter {protocol}  :search {text}  :reply  :mute  :deafen  :leave  :q (leave the box)  :w (send)";

// ------------------------------------------------------------------ the engine

pub struct Vim {
    /// a plain text box, not the message box: Enter is a new line (insert mode) or the next
    /// line (normal mode), never "send"
    pub editor: bool,
    /// files wait in the composer: Enter sends even with the box empty (the caller sets it
    /// before each key)
    pub files_waiting: bool,
    mode: Mode,
    b: Vec<char>,
    cur: usize,
    ins_anchor: usize,
    vstart: usize,
    want_col: Option<usize>,
    pending: Vec<Tok>,
    regs: HashMap<char, Reg>,
    undo: Vec<(Vec<char>, usize)>,
    redo: Vec<(Vec<char>, usize)>,
    last_find: Option<(char, bool, bool)>,
    last_search: Option<(String, bool)>,
    pub hlsearch: bool,
    last_visual: Option<(usize, usize)>,
    last_area: Option<Area>,
    last_insert: usize,
    recording: Option<(char, Vec<Tok>)>,
    last_macro: Option<char>,
    last_ex: Option<String>,
    dot_cap: Option<Vec<Tok>>,
    dot_changed: bool,
    last_change: Vec<Tok>,
    dot_replaying: bool,
    cmd: String,
    /// Where the command line's cursor is, in chars of `cmd`.
    cmd_cur: usize,
    cmd_kind: char,
    cmd_prev: Mode,
    cmd_origin: usize,
    hist: Vec<(char, String)>,
    /// The history line shown (an index into `hist`), and what was typed before recalling one
    hist_pos: Option<usize>,
    hist_typed: String,
    inc: Option<(usize, usize)>,
    maps: Vec<Mapping>,
    mapbuf: Vec<Tok>,
    pub leader: Vec<Tok>,
    pub opts: Opts,
    depth: u32,
    budget: u32,
    sourcing: bool,
    config: Option<Config>,
    // per call
    effects: Vec<Effect>,
    message: String,
    passthrough: bool,
    unhandled: bool,
    processed: u32,
    wait: bool,
    regs_changed: bool,
    /// the caret (a byte offset) where the last key left insert mode for normal; any other
    /// key vim takes forgets it (Esc, Esc to leave the box still counts as typing there)
    left_insert: Option<usize>,
    last_set: Option<(usize, usize)>,
    /// Reads the system clipboard, for `"+p` (set by the app).
    pub clipboard: Option<Box<dyn FnMut() -> Option<String>>>,
    /// The `:` and `/` history changed (a line was run): the app keeps it between runs.
    pub on_history: Option<Box<dyn FnMut(&[(char, String)])>>,
    block_ins: Option<BlockIns>,
    /// the `:s` being typed, run on a copy: shown in place of the text until Enter or Esc
    preview: Option<SubPreview>,
    /// the text last handed out when it wasn't `b` (a preview): the field sends it back
    shown: Option<String>,
    /// `:` typed in a visual mode: that selection stays (as in Neovim) while the line is typed
    cmd_vis: Option<Mode>,
    /// the next yank is a visual block
    yank_block: bool,
    /// insert mode, after Ctrl+Q: the next key is typed as it is
    literal: bool,
}

impl Default for Vim {
    fn default() -> Self {
        Vim {
            editor: false,
            files_waiting: false,
            mode: Mode::Insert,
            b: Vec::new(),
            cur: 0,
            ins_anchor: 0,
            vstart: 0,
            want_col: None,
            pending: Vec::new(),
            regs: HashMap::new(),
            undo: Vec::new(),
            redo: Vec::new(),
            last_find: None,
            last_search: None,
            hlsearch: false,
            last_visual: None,
            last_area: None,
            last_insert: 0,
            recording: None,
            last_macro: None,
            last_ex: None,
            dot_cap: None,
            dot_changed: false,
            last_change: Vec::new(),
            dot_replaying: false,
            cmd: String::new(),
            cmd_cur: 0,
            cmd_kind: ':',
            cmd_prev: Mode::Normal,
            cmd_origin: 0,
            hist: Vec::new(),
            hist_pos: None,
            hist_typed: String::new(),
            inc: None,
            maps: Vec::new(),
            mapbuf: Vec::new(),
            leader: vec![Tok::Ch('\\')],
            opts: Opts::default(),
            depth: 0,
            budget: 0,
            sourcing: false,
            config: None,
            effects: Vec::new(),
            message: String::new(),
            passthrough: false,
            unhandled: false,
            processed: 0,
            wait: false,
            regs_changed: false,
            left_insert: None,
            last_set: None,
            clipboard: None,
            on_history: None,
            block_ins: None,
            preview: None,
            shown: None,
            cmd_vis: None,
            yank_block: false,
            literal: false,
        }
    }
}

/// How many `:` and `/` lines the history keeps.
pub const HIST_KEEP: usize = 200;

impl Vim {
    /// The `:` and `/` history, oldest first (kept between runs by the app).
    pub fn set_history(&mut self, h: Vec<(char, String)>) {
        let n = h.len().saturating_sub(HIST_KEEP);
        self.hist = h.into_iter().skip(n).filter(|x| matches!(x.0, ':' | '/' | '?')).collect();
    }

    /// A fresh engine with this one's mappings, leader and options (and none of its text,
    /// history or registers): for a second text field that wants the user's vim.
    pub fn twin(&self) -> Vim {
        Vim { maps: self.maps.clone(), leader: self.leader.clone(), opts: self.opts, editor: true, ..Vim::default() }
    }
}

impl Vim {
    #[allow(dead_code)] // tests, and the backend later
    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// Forgets the unfinished command and goes back to insert mode (vim switched on or off).
    pub fn reset(&mut self) {
        self.mode = Mode::Insert;
        self.pending.clear();
        self.mapbuf.clear();
        self.recording = None;
        self.last_set = None;
        self.inc = None;
    }

    /// How the box is left, `text` in it and the field's caret at byte `cursor`, to come back to
    /// it as it was (`come_back`): its mode, the caret and a visual selection. Insert mode if it
    /// is in it, or left it only on the way out of the box (Esc, Esc), the caret where the typing
    /// was. A `:` line or replace mode being typed comes back as normal mode.
    pub fn leave(&self, text: &str, cursor: usize) -> BoxAt {
        let at = |m, c| BoxAt { mode: m, cur: c, vstart: c, want_col: None };
        let vis = |m| BoxAt { mode: m, cur: self.cur, vstart: self.vstart, want_col: self.want_col };
        match (self.mode, self.left_insert) {
            (Mode::Insert, _) => at(Mode::Insert, char_of(text, cursor)),
            (Mode::Normal, Some(b)) => at(Mode::Insert, char_of(text, b)),
            (m @ (Mode::Visual | Mode::VisualLine | Mode::VisualBlock), _) => vis(m),
            (Mode::Cmdline, _) => match self.cmd_vis {
                Some(m) => vis(m),
                None => at(Mode::Normal, self.cur),
            },
            _ => at(Mode::Normal, char_of(text, cursor)),
        }
    }

    /// The box comes back with `text` in it, as `leave` found it (`None`: insert mode, the caret
    /// after the text), with no command half typed (a macro being recorded goes on). What the
    /// text field is to show: the selection, the mode, a block to draw.
    pub fn come_back(&mut self, text: &str, at: Option<BoxAt>) -> Out {
        self.b = text.chars().collect();
        let n = self.b.len();
        let at = at.unwrap_or(BoxAt { mode: Mode::Insert, cur: n, vstart: n, want_col: None });
        self.mode = at.mode;
        self.pending.clear();
        self.mapbuf.clear();
        self.left_insert = None;
        self.preview = None;
        self.shown = None;
        self.cmd_vis = None;
        self.block_ins = None;
        self.inc = None;
        self.want_col = at.want_col;
        // normal and visual modes' caret is on a letter, not after the last one
        let last = n.saturating_sub(1);
        if at.mode == Mode::Insert {
            self.cur = at.cur.min(n);
            self.ins_anchor = self.cur;
        } else {
            self.cur = at.cur.min(last);
            self.vstart = at.vstart.min(last);
        }
        self.effects.clear();
        self.message.clear();
        self.passthrough = false;
        self.unhandled = false;
        self.wait = false;
        self.regs_changed = false;
        self.finish(text, 0, 0)
    }

    // ---- registers (macros) and mappings, for the app ----

    /// Named registers a–z that hold something, as text (macros are in key notation).
    pub fn registers(&self) -> Vec<(char, String)> {
        let mut v: Vec<(char, String)> =
            self.regs.iter().filter(|(c, r)| c.is_ascii_lowercase() && !r.text.is_empty()).map(|(c, r)| (*c, r.text.clone())).collect();
        v.sort();
        v
    }

    /// Text yanked outside the box (a message's, from the timeline): in the unnamed register and
    /// `"0`, as a `y` would leave it, so `p` puts it. True when yanks go to the system clipboard
    /// too (`clipboard=unnamedplus`): the app copies it there.
    pub fn yank_text(&mut self, text: &str, linewise: bool, block: bool) -> bool {
        let r = Reg { text: text.to_string(), linewise, block };
        self.regs.insert('0', r.clone());
        self.regs.insert('"', r);
        self.opts.unnamedplus
    }

    pub fn set_register(&mut self, c: char, text: &str) {
        let c = c.to_ascii_lowercase();
        if !c.is_ascii_lowercase() {
            return;
        }
        if text.is_empty() {
            self.regs.remove(&c);
        } else {
            self.regs.insert(c, Reg { text: text.to_string(), linewise: false, block: false });
        }
    }

    #[allow(dead_code)]
    pub fn mappings(&self) -> &[Mapping] {
        &self.maps
    }

    /// Drops the mappings that came from the vimrc (and the options it set).
    pub fn clear_config(&mut self) {
        self.maps.retain(|m| !m.from_config);
        self.leader = vec![Tok::Ch('\\')];
        self.opts = Opts::default();
    }

    // ---- one key ----

    /// One key press. `text` is the field's text, `cursor`/`anchor` its selection in bytes.
    /// An empty `key` means "no more keys came": finish a half-typed mapping.
    #[allow(clippy::too_many_arguments)]
    pub fn key(&mut self, text: &str, key: &str, cursor: usize, anchor: usize, ctrl: bool, shift: bool, alt: bool) -> Out {
        self.effects.clear();
        self.message.clear();
        self.passthrough = false;
        self.unhandled = false;
        self.processed = 0;
        self.wait = false;
        self.regs_changed = false;
        self.depth = 0;
        self.budget = 20_000;
        self.sync(text, cursor, anchor);
        let before = self.mode;
        if key.is_empty() {
            self.flush_maps();
        } else {
            match tok_from_key(key, ctrl, shift, alt) {
                // the command line edits like any text field: Ctrl (or Shift) with the arrows
                // goes by words, Ctrl with Backspace / Delete deletes one
                Some(t @ (Tok::Left | Tok::Right)) if self.mode == Mode::Cmdline && (ctrl || shift) => self.cmd_word(t == Tok::Right, false),
                Some(Tok::Bs) if self.mode == Mode::Cmdline && ctrl => self.cmd_word(false, true),
                Some(Tok::Del) if self.mode == Mode::Cmdline && ctrl => self.cmd_word(true, true),
                // Ctrl+Shift+C / V copy and paste, as in a terminal (Ctrl+V is visual block)
                Some(Tok::Ctrl('c')) if shift && !alt => self.copy_selection(),
                Some(Tok::Ctrl('v')) if shift && !alt => self.paste_clipboard(),
                Some(t) => {
                    let t = if self.editor && t == Tok::Cr { Tok::SCr } else { t };
                    if let Some((_, rec)) = &mut self.recording {
                        rec.push(t);
                    }
                    self.input(t, true);
                }
                None => self.unhandled = true,
            }
        }
        if !self.unhandled {
            self.left_insert = (before == Mode::Insert && self.mode == Mode::Normal).then_some(cursor);
        }
        self.finish(text, cursor, anchor)
    }

    /// Takes over what the text field shows: typing in insert mode and mouse clicks happen there.
    fn sync(&mut self, text: &str, cursor: usize, anchor: usize) {
        if self.last_set == Some((anchor, cursor))
            && (self.b.iter().copied().eq(text.chars()) || self.shown.as_deref() == Some(text))
        {
            return;
        }
        self.preview = None;
        self.b = text.chars().collect();
        let (c, a) = (char_of(text, cursor), char_of(text, anchor));
        match self.mode {
            Mode::Insert => {
                self.cur = c;
                self.ins_anchor = a;
            }
            Mode::Cmdline | Mode::Replace => self.cur = c,
            Mode::Normal | Mode::Visual | Mode::VisualLine | Mode::VisualBlock => {
                if a != c {
                    // selected with the mouse: visual mode over it
                    if self.mode == Mode::Normal {
                        self.mode = Mode::Visual;
                    }
                    self.vstart = if c > a { a } else { a.saturating_sub(1) };
                    self.cur = if c > a { c - 1 } else { c };
                } else {
                    self.mode = Mode::Normal;
                    self.cur = c;
                }
            }
        }
    }

    fn finish(&mut self, text: &str, cursor: usize, anchor: usize) -> Out {
        let handled = !(self.passthrough || self.unhandled);
        let mut o = Out {
            handled,
            text: String::new(),
            anchor,
            cursor,
            mode: self.mode,
            pending: self.showcmd(),
            cmdline: if self.mode == Mode::Cmdline { format!("{}{}", self.cmd_kind, self.cmd) } else { String::new() },
            cmdline_cursor: if self.mode == Mode::Cmdline { 1 + self.cmd_cur.min(self.cmd.chars().count()) } else { 0 },
            message: std::mem::take(&mut self.message),
            recording: self.recording.as_ref().map(|r| r.0),
            effects: std::mem::take(&mut self.effects),
            wait: self.wait,
            regs_changed: self.regs_changed,
            marks: Vec::new(),
        };
        if !handled {
            o.text = text.to_string();
            return o;
        }
        let (a, c) = self.selection();
        if self.mode != Mode::Cmdline {
            self.preview = None;
            self.cmd_vis = None;
        }
        // (start, end, kind) in the text handed out
        let mut spans: Vec<(usize, usize, u8)> = Vec::new();
        if self.mode == Mode::VisualBlock || self.cmd_vis == Some(Mode::VisualBlock) {
            spans.extend(self.block_spans(false).into_iter().map(|(a, b)| (a, b, 0)));
        }
        let pv = self.preview.take();
        let (buf, map): (&[char], Box<dyn Fn(usize) -> usize>) = match &pv {
            // the replacement typed: the text as it will be, the new parts marked
            Some(p) if p.rep => {
                let hits = p.hits.clone();
                spans = spans.into_iter().map(|(a, b, k)| (sub_map(&hits, a), sub_map(&hits, b), k)).collect();
                spans.extend(p.hits.iter().map(|h| (h.2, h.3, 1)));
                (&p.text, Box::new(move |x| sub_map(&hits, x)))
            }
            // only the pattern so far: what it matches
            Some(p) => {
                spans.extend(p.hits.iter().map(|h| (h.0, h.1, 1)));
                (&self.b, Box::new(|x| x))
            }
            None => (&self.b, Box::new(|x| x)),
        };
        let (a, c) = (map(a).min(buf.len()), map(c).min(buf.len()));
        let (ab, cb) = (byte_of(buf, a), byte_of(buf, c));
        self.last_set = Some((ab, cb));
        o.text = buf.iter().collect();
        o.anchor = ab;
        o.cursor = cb;
        let (cl, cc) = (line_no(buf, c) as i32, (c - ls(buf, c)) as i32);
        for (a, b, k) in spans {
            if b > a {
                let s = ls(buf, a);
                o.marks.push((line_no(buf, a) as i32 - cl, (a - s) as i32 - cc, (b - s) as i32 - cc, k));
            }
        }
        self.shown = (!std::ptr::eq(buf.as_ptr(), self.b.as_ptr())).then(|| o.text.clone());
        drop(map);
        self.preview = pv;
        o
    }

    fn showcmd(&self) -> String {
        let mut s = notation(&self.pending);
        s.push_str(&notation(&self.mapbuf));
        let n = s.chars().count();
        if n > 12 { s.chars().skip(n - 12).collect() } else { s }
    }

    /// (anchor, cursor) in chars for the text field.
    fn selection(&mut self) -> (usize, usize) {
        let n = self.b.len();
        match self.mode {
            Mode::Normal => {
                let p = clamp_normal(&self.b, self.cur);
                self.cur = p;
                (p, p)
            }
            Mode::Insert => (self.ins_anchor.min(n), self.cur.min(n)),
            Mode::Replace => (self.cur.min(n), self.cur.min(n)),
            // forward, the field's cursor (where the caret is drawn) stays on vim's cursor and the
            // highlight stops before that character: the caret's block covers it, as in Neovide
            Mode::Visual => {
                if self.cur >= self.vstart {
                    (self.vstart.min(n), self.cur.min(n))
                } else {
                    ((self.vstart + 1).min(n), self.cur)
                }
            }
            Mode::VisualLine => {
                let (s, e) = (ls(&self.b, self.vstart.min(self.cur)), le(&self.b, self.vstart.max(self.cur)));
                if self.cur >= self.vstart { (s, e) } else { (e, s) }
            }
            // no selection: the app draws the block (Out::block)
            Mode::VisualBlock => {
                let p = self.cur.min(n);
                (p, p)
            }
            Mode::Cmdline => match self.inc {
                Some((s, e)) => (s, e),
                None if matches!(self.cmd_vis, Some(Mode::Visual | Mode::VisualLine)) => {
                    self.mode = self.cmd_vis.unwrap_or(Mode::Visual);
                    let r = self.selection();
                    self.mode = Mode::Cmdline;
                    // the caret is on the : line now, so the letter it covered is highlighted too
                    if self.cmd_vis == Some(Mode::Visual) && self.cur >= self.vstart {
                        (r.0, (r.1 + 1).min(n))
                    } else {
                        r
                    }
                }
                None if self.cmd_prev == Mode::Insert => (self.cur.min(n), self.cur.min(n)),
                None => {
                    let p = clamp_normal(&self.b, self.cur);
                    (p, p)
                }
            },
        }
    }

    // ---- mappings ----

    fn map_mode(&self) -> char {
        match self.mode {
            Mode::Insert | Mode::Replace => 'i',
            Mode::Visual | Mode::VisualLine | Mode::VisualBlock => 'x',
            Mode::Cmdline => '-',
            Mode::Normal => match self.pending.last() {
                Some(Tok::Ch(c)) if "fFtTrq@\"mZ".contains(*c) => '-',
                Some(Tok::Ch('d' | 'c' | 'y' | '<' | '>' | '~' | 'u' | 'U')) if !self.pending.is_empty() => {
                    // after an operator (but `u` and `~` alone are commands, not operators)
                    let ops = self.pending.iter().filter(|t| matches!(t, Tok::Ch('d' | 'c' | 'y' | '<' | '>'))).count();
                    let g = self.pending.contains(&Tok::Ch('g'));
                    if ops > 0 || g { 'o' } else { 'n' }
                }
                None => 'n',
                _ => {
                    if self.pending.iter().any(|t| matches!(t, Tok::Ch('d' | 'c' | 'y' | '<' | '>'))) {
                        'o'
                    } else {
                        'n'
                    }
                }
            },
        }
    }

    fn input(&mut self, t: Tok, live: bool) {
        let mm = self.map_mode();
        if mm == '-' || !self.maps.iter().any(|m| m.modes.contains(mm)) {
            if self.mapbuf.is_empty() {
                self.process(t, live);
                return;
            }
        }
        self.mapbuf.push(t);
        self.resolve_maps(mm, live);
    }

    fn resolve_maps(&mut self, mm: char, live: bool) {
        let exact = self.maps.iter().position(|m| m.modes.contains(mm) && m.lhs == self.mapbuf);
        let longer =
            self.maps.iter().any(|m| m.modes.contains(mm) && m.lhs.len() > self.mapbuf.len() && m.lhs.starts_with(&self.mapbuf));
        if longer {
            self.wait = true;
            return;
        }
        let buf = std::mem::take(&mut self.mapbuf);
        if let Some(i) = exact {
            let m = self.maps[i].clone();
            self.replay(&m.rhs, !m.noremap);
            return;
        }
        // No mapping: the first key as it is, the rest gets another look (it may start one).
        let single = buf.len() == 1;
        let mut it = buf.into_iter();
        if let Some(first) = it.next() {
            self.process(first, live && single);
        }
        for t in it {
            self.input(t, false);
        }
    }

    /// No more keys came while a mapping was half-typed.
    fn flush_maps(&mut self) {
        if self.mapbuf.is_empty() {
            return;
        }
        let mm = self.map_mode();
        let exact = self.maps.iter().position(|m| m.modes.contains(mm) && m.lhs == self.mapbuf);
        let buf = std::mem::take(&mut self.mapbuf);
        if let Some(i) = exact {
            let m = self.maps[i].clone();
            self.replay(&m.rhs, !m.noremap);
        } else {
            for t in buf {
                self.process(t, false);
            }
        }
    }

    /// Feeds keys (a macro, a mapping, `.`). `remap`: mappings apply to them.
    fn replay(&mut self, toks: &[Tok], remap: bool) -> bool {
        self.depth += 1;
        if self.depth > 40 {
            self.message = "E169: Command too recursive".into();
            self.depth -= 1;
            return false;
        }
        let mut ok = true;
        for &t in toks {
            if self.budget == 0 {
                self.message = "Stopped: too many keys".into();
                ok = false;
                break;
            }
            self.budget -= 1;
            if remap {
                self.input(t, false);
            } else {
                self.process(t, false);
            }
        }
        if self.depth == 1 && remap {
            self.flush_maps();
        }
        self.depth -= 1;
        ok
    }

    // ---- dispatch ----

    fn process(&mut self, t: Tok, live: bool) {
        self.processed += 1;
        let starts = self.mode == Mode::Normal && self.pending.is_empty() && !self.dot_replaying;
        if starts {
            self.dot_cap = Some(Vec::new());
            self.dot_changed = false;
        }
        if let Some(c) = &mut self.dot_cap {
            c.push(t);
        }
        match self.mode {
            Mode::Insert => self.insert_key(t, live),
            Mode::Replace => self.replace_key(t),
            Mode::Cmdline => self.cmdline_key(t),
            _ => self.normal_key(t, live),
        }
        match self.mode {
            Mode::Normal if self.pending.is_empty() => {
                if let Some(c) = self.dot_cap.take() {
                    if self.dot_changed && !self.dot_replaying {
                        self.last_change = c;
                    }
                }
            }
            Mode::Visual | Mode::VisualLine | Mode::VisualBlock | Mode::Cmdline => self.dot_cap = None,
            _ => {}
        }
    }

    fn native_ok(&self, live: bool) -> bool {
        live && self.processed == 1 && self.effects.is_empty()
    }

    /// PgUp / PgDn: a page of the chat while nothing is written, else to the text's first or last
    /// line (the box shows it whole), in the same column.
    fn page(&mut self, down: bool) {
        if self.b.is_empty() {
            return self.ui(if down { "page-down" } else { "page-up" });
        }
        let col = self.cur - ls(&self.b, self.cur);
        let s = line_start_n(&self.b, if down { last_line(&self.b) } else { 0 });
        self.cur = (s + col).min(le(&self.b, s));
    }

    fn ui(&mut self, a: &'static str) {
        self.effects.push(Effect::Ui(a));
    }

    fn snapshot(&mut self) {
        self.dot_changed = true;
        if self.undo.last().is_some_and(|(t, _)| *t == self.b) {
            return;
        }
        self.undo.push((self.b.clone(), self.cur));
        if self.undo.len() > 300 {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    fn undo_once(&mut self) {
        match self.undo.pop() {
            Some((t, c)) => {
                self.redo.push((std::mem::replace(&mut self.b, t), self.cur));
                self.cur = c;
            }
            None => self.message = "Already at oldest change".into(),
        }
    }

    fn redo_once(&mut self) {
        match self.redo.pop() {
            Some((t, c)) => {
                self.undo.push((std::mem::replace(&mut self.b, t), self.cur));
                self.cur = c;
            }
            None => self.message = "Already at newest change".into(),
        }
    }

    fn send(&mut self) {
        let text: String = self.b.iter().collect();
        if text.trim().is_empty() && !self.files_waiting {
            return;
        }
        self.effects.push(Effect::Send(text));
        self.b.clear();
        self.cur = 0;
        self.ins_anchor = 0;
        self.undo.clear();
        self.redo.clear();
        self.mode = Mode::Insert;
    }

    // ---- insert mode ----

    fn start_insert(&mut self, p: usize) {
        self.snapshot();
        self.start_insert_nosnap(p);
    }

    fn start_insert_nosnap(&mut self, p: usize) {
        self.block_ins = None;
        self.dot_changed = true;
        self.mode = Mode::Insert;
        self.cur = p.min(self.b.len());
        self.ins_anchor = self.cur;
        self.want_col = None;
    }

    fn leave_insert(&mut self) {
        self.literal = false;
        if let Some(bi) = self.block_ins.take() {
            self.block_insert_rest(bi);
        }
        self.mode = Mode::Normal;
        if self.undo.last().is_some_and(|(t, _)| *t == self.b) {
            self.undo.pop();
        }
        self.cur = self.cur.min(self.b.len());
        self.last_insert = self.cur;
        if self.cur > ls(&self.b, self.cur) {
            self.cur -= 1;
        }
        self.want_col = None;
    }

    /// Replace mode (R): typing overwrites, Backspace steps back.
    fn replace_key(&mut self, t: Tok) {
        use Tok::*;
        let n = self.b.len();
        let p = self.cur.min(n);
        match t {
            Esc | Ctrl('[') | Ctrl('c') => self.leave_insert(),
            Cmd => self.enter_cmdline(':', String::new()),
            Ch(c) => {
                if p < le(&self.b, p) {
                    self.b[p] = c;
                } else {
                    self.b.insert(p, c);
                }
                self.cur = p + 1;
            }
            Cr | SCr => {
                self.b.insert(p, '\n');
                self.cur = p + 1;
            }
            Bs | Left => self.cur = p.saturating_sub(1).max(ls(&self.b, p)),
            Right => self.cur = (p + 1).min(le(&self.b, p)),
            _ => {}
        }
    }

    fn ins_text(&mut self, cs: &[char]) {
        let (a, c) = (self.ins_anchor.min(self.cur), self.ins_anchor.max(self.cur).min(self.b.len()));
        if c > a {
            self.b.drain(a..c);
        }
        self.cur = a;
        for (i, ch) in cs.iter().enumerate() {
            self.b.insert(a + i, *ch);
        }
        self.cur = a + cs.len();
        self.ins_anchor = self.cur;
    }

    fn ins_delete(&mut self, from: usize, to: usize) {
        let (a, b) = (from.min(to), to.max(from).min(self.b.len()));
        if b > a {
            self.b.drain(a..b);
        }
        self.cur = a;
        self.ins_anchor = a;
    }

    fn insert_key(&mut self, t: Tok, live: bool) {
        use Tok::*;
        if std::mem::take(&mut self.literal) {
            match t {
                Ch(c) => self.ins_text(&[c]),
                Tab => self.ins_text(&['\t']),
                Cr | SCr => self.ins_text(&['\n']),
                _ => {}
            }
            return;
        }
        // Ctrl+V pastes, as everywhere else in the app (a chat box, not a terminal); Vim's
        // literal next key is Ctrl+Q, its other name for it
        if t == Ctrl('v') {
            self.paste_clipboard();
            return;
        }
        if t == Ctrl('q') {
            self.literal = true;
            return;
        }
        match t {
            Esc | Ctrl('[') | Ctrl('c') => return self.leave_insert(),
            Cmd => return self.enter_cmdline(':', String::new()),
            _ => {}
        }
        let native = self.native_ok(live);
        let sel = self.ins_anchor != self.cur;
        match t {
            Ctrl('w') => {
                let s = ls(&self.b, self.cur);
                let mut p = self.cur;
                while p > s && self.b[p - 1].is_whitespace() {
                    p -= 1;
                }
                if p > s {
                    let c = class(self.b[p - 1], false);
                    while p > s && class(self.b[p - 1], false) == c {
                        p -= 1;
                    }
                }
                self.ins_delete(p, self.cur);
            }
            Ctrl('u') => {
                let s = ls(&self.b, self.cur);
                self.ins_delete(s, self.cur);
            }
            Ctrl('h') => {
                if sel {
                    self.ins_delete(self.ins_anchor, self.cur)
                } else if self.cur > 0 {
                    self.ins_delete(self.cur - 1, self.cur)
                }
            }
            Ctrl(_) => {
                if native {
                    self.unhandled = true; // Ctrl+A/C/V/X/Z: the text field's own
                }
            }
            Cr => self.send(),
            // (before the text field's own keys: its PgUp / PgDn never reach the chat)
            PageUp | PageDown => {
                self.page(t == PageDown);
                self.ins_anchor = self.cur;
            }
            _ if native => self.passthrough = true,
            Ch(c) => self.ins_text(&[c]),
            SCr => self.ins_text(&['\n']),
            Tab => self.ins_text(&['\t']),
            Bs => {
                if sel {
                    self.ins_delete(self.ins_anchor, self.cur)
                } else if self.cur > 0 {
                    self.ins_delete(self.cur - 1, self.cur)
                }
            }
            Del => {
                if sel {
                    self.ins_delete(self.ins_anchor, self.cur)
                } else {
                    self.ins_delete(self.cur, self.cur + 1)
                }
            }
            Left => {
                self.cur = self.cur.saturating_sub(1).max(ls(&self.b, self.cur));
                self.ins_anchor = self.cur;
            }
            Right => {
                self.cur = (self.cur + 1).min(le(&self.b, self.cur));
                self.ins_anchor = self.cur;
            }
            Home => {
                self.cur = ls(&self.b, self.cur);
                self.ins_anchor = self.cur;
            }
            End => {
                self.cur = le(&self.b, self.cur);
                self.ins_anchor = self.cur;
            }
            Up | Down => {
                let ln = line_no(&self.b, self.cur);
                let target = if t == Down { ln + 1 } else { ln.wrapping_sub(1) };
                if target <= last_line(&self.b) {
                    let col = self.cur - ls(&self.b, self.cur);
                    let s = line_start_n(&self.b, target);
                    self.cur = (s + col).min(le(&self.b, s));
                    self.ins_anchor = self.cur;
                }
            }
            _ => {}
        }
    }

    // ---- command line ----

    fn enter_cmdline(&mut self, kind: char, pre: String) {
        self.cmd_vis = None;
        self.cmd_prev = match self.mode {
            Mode::Insert => Mode::Insert,
            Mode::Visual | Mode::VisualLine | Mode::VisualBlock if kind != ':' => self.mode,
            Mode::Visual | Mode::VisualLine | Mode::VisualBlock => {
                self.remember_visual();
                self.cmd_vis = Some(self.mode);
                Mode::Normal
            }
            _ => Mode::Normal,
        };
        self.mode = Mode::Cmdline;
        self.cmd_kind = kind;
        self.cmd_cur = pre.chars().count();
        self.cmd = pre;
        self.cmd_origin = self.cur;
        self.hist_pos = None;
        self.inc = None;
        self.preview = None;
    }

    /// The text a `:s` preview stands in for, while one is shown.
    pub fn text_behind_preview(&self) -> Option<String> {
        self.shown.as_ref().map(|_| self.b.iter().collect())
    }

    /// Leaves a `:` / `/` line being typed, as Esc would: the real text, not a preview of a `:s`.
    /// The app calls it before it keeps the text elsewhere (a draft).
    pub fn abandon_cmdline(&mut self) -> Option<String> {
        if self.mode != Mode::Cmdline {
            return None;
        }
        self.cmdline_key(Tok::Esc);
        self.shown = None;
        Some(self.b.iter().collect())
    }

    /// The command line's byte offset of char `i`.
    fn cmd_at(&self, i: usize) -> usize {
        self.cmd.char_indices().nth(i).map(|(b, _)| b).unwrap_or(self.cmd.len())
    }

    /// Puts text in at the command line's cursor.
    fn cmd_insert(&mut self, t: &str) {
        let at = self.cmd_at(self.cmd_cur);
        self.cmd.insert_str(at, t);
        self.cmd_cur += t.chars().count();
        self.incsearch();
    }

    /// Removes chars `from..to` of the command line; the cursor goes to `from`.
    fn cmd_remove(&mut self, from: usize, to: usize) {
        let (a, b) = (self.cmd_at(from), self.cmd_at(to));
        self.cmd.replace_range(a..b, "");
        self.cmd_cur = from;
        self.incsearch();
    }

    /// Where the word before (`fwd` false) or after the command line's cursor starts or ends,
    /// as a text field goes by words: spaces skipped, then a run of word characters or of
    /// other ones.
    fn cmd_word_edge(&self, fwd: bool) -> usize {
        let cs: Vec<char> = self.cmd.chars().collect();
        let kind = |c: char| if c.is_whitespace() { 0 } else if c.is_alphanumeric() || c == '_' { 1 } else { 2 };
        let mut i = self.cmd_cur.min(cs.len());
        if fwd {
            while i < cs.len() && kind(cs[i]) == 0 {
                i += 1;
            }
            let k = cs.get(i).map(|&c| kind(c));
            while i < cs.len() && Some(kind(cs[i])) == k {
                i += 1;
            }
        } else {
            while i > 0 && kind(cs[i - 1]) == 0 {
                i -= 1;
            }
            let k = i.checked_sub(1).map(|j| kind(cs[j]));
            while i > 0 && Some(kind(cs[i - 1])) == k {
                i -= 1;
            }
        }
        i
    }

    /// Ctrl+arrows (`delete` false) and Ctrl+Backspace / Delete on the command line.
    fn cmd_word(&mut self, fwd: bool, delete: bool) {
        let e = self.cmd_word_edge(fwd);
        match (delete, fwd) {
            (false, _) => self.cmd_cur = e,
            (true, false) => self.cmd_remove(e, self.cmd_cur),
            (true, true) => self.cmd_remove(self.cmd_cur, e),
        }
    }

    fn cmdline_key(&mut self, t: Tok) {
        use Tok::*;
        let n = self.cmd.chars().count();
        self.cmd_cur = self.cmd_cur.min(n);
        // anything but recalling makes the line typed: the next recall matches it
        if !matches!(t, Up | Down | Ctrl('p') | Ctrl('n')) {
            self.hist_pos = None;
        }
        match t {
            Esc | Ctrl('[') | Ctrl('c') => {
                self.inc = None;
                self.preview = None;
                self.cmd_vis = None;
                self.cur = self.cmd_origin;
                self.mode = self.cmd_prev;
                self.cmd.clear();
                self.cmd_cur = 0;
            }
            Cr | SCr => self.exec_cmdline(),
            Bs | Ctrl('h') => {
                if self.cmd.is_empty() {
                    self.cmdline_key(Esc);
                    return;
                }
                if self.cmd_cur > 0 {
                    self.cmd_remove(self.cmd_cur - 1, self.cmd_cur);
                }
            }
            Del => {
                if self.cmd_cur < n {
                    self.cmd_remove(self.cmd_cur, self.cmd_cur + 1);
                }
            }
            // as in Vim: what is before the cursor, the word before it
            Ctrl('u') => self.cmd_remove(0, self.cmd_cur),
            Ctrl('w') => {
                let e = self.cmd_word_edge(false);
                self.cmd_remove(e, self.cmd_cur);
            }
            Left => self.cmd_cur = self.cmd_cur.saturating_sub(1),
            Right => self.cmd_cur = (self.cmd_cur + 1).min(n),
            Home | Ctrl('b') => self.cmd_cur = 0,
            End | Ctrl('e') => self.cmd_cur = n,
            Ctrl('v') | Ctrl('r') => {
                if let Some(f) = &mut self.clipboard {
                    if let Some(t) = f() {
                        let line = t.lines().next().unwrap_or("").to_string();
                        self.cmd_insert(&line);
                    }
                }
            }
            // as in Vim: the arrows recall the lines of this kind that start with what was
            // typed, Ctrl+P / Ctrl+N any of them; newer than the newest is what was typed again
            Up | Down | Ctrl('p') | Ctrl('n') => {
                if self.hist_pos.is_none() {
                    self.hist_typed = self.cmd.clone();
                }
                let kind = self.cmd_kind;
                let prefix = if matches!(t, Up | Down) { self.hist_typed.as_str() } else { "" };
                let fits = |i: &usize| self.hist[*i].0 == kind && self.hist[*i].1.starts_with(prefix);
                let at = self.hist_pos.unwrap_or(self.hist.len());
                let older = matches!(t, Up | Ctrl('p'));
                let next = if older { (0..at).rev().find(fits) } else { (at + 1..self.hist.len()).find(fits) };
                match next {
                    Some(i) => {
                        self.hist_pos = Some(i);
                        self.cmd = self.hist[i].1.clone();
                    }
                    None if older || self.hist_pos.is_none() => return,
                    None => {
                        self.hist_pos = None;
                        self.cmd = self.hist_typed.clone();
                    }
                }
                self.cmd_cur = self.cmd.chars().count();
                self.incsearch();
            }
            Tab => {
                if self.cmd_kind == ':' && !self.cmd.contains(' ') {
                    if let Some(c) = EX_COMMANDS.iter().find(|c| c.starts_with(self.cmd.as_str()) && c.len() > self.cmd.len()) {
                        self.cmd = format!("{c} ");
                        self.cmd_cur = self.cmd.chars().count();
                    }
                }
            }
            Ch(c) => self.cmd_insert(&c.to_string()),
            _ => {}
        }
    }

    fn incsearch(&mut self) {
        self.inc = None;
        self.preview = None;
        if self.cmd_kind == ':' {
            self.preview = self.sub_preview();
            return;
        }
        if self.cmd.is_empty() {
            return;
        }
        let pat = self.cmd.clone();
        let fwd = self.cmd_kind == '/';
        if let Some((q, e)) = self.find_pattern(&pat, self.cmd_origin, fwd, false) {
            self.inc = Some((q, e.max(q + 1).min(self.b.len())));
        }
    }

    fn exec_cmdline(&mut self) {
        let cmd = std::mem::take(&mut self.cmd);
        self.inc = None;
        self.preview = None;
        self.cmd_vis = None;
        self.mode = self.cmd_prev;
        let kind = self.cmd_kind;
        if !cmd.is_empty() {
            // as in Vim: a line run again moves to the newest, it isn't kept twice
            self.hist.retain(|h| h.0 != kind || h.1 != cmd);
            self.hist.push((kind, cmd.clone()));
            if self.hist.len() > HIST_KEEP {
                self.hist.remove(0);
            }
            if let Some(f) = &mut self.on_history {
                f(&self.hist);
            }
        }
        if kind == ':' {
            self.last_ex = Some(cmd.clone());
            self.ex(&cmd);
            return;
        }
        let pat = if cmd.is_empty() {
            match &self.last_search {
                Some((p, _)) => p.clone(),
                None => {
                    self.message = "E35: No previous regular expression".into();
                    return;
                }
            }
        } else {
            cmd
        };
        let fwd = kind == '/';
        self.last_search = Some((pat.clone(), fwd));
        self.hlsearch = true;
        self.cur = self.cmd_origin;
        if let Some((q, _)) = self.find_pattern(&pat, self.cur, fwd, true) {
            self.cur = q;
        }
    }

    // ---- search ----

    /// Search (Vim patterns, src/vimre.rs; ignorecase / smartcase). From `from` (not at it),
    /// wrapping around. Returns the match's (start, end) in chars. `report`: say "not found" /
    /// "hit BOTTOM", or what is wrong with the pattern.
    fn find_pattern(&mut self, pat: &str, from: usize, fwd: bool, report: bool) -> Option<(usize, usize)> {
        let re = match self.compile_pat(pat, None) {
            Ok(r) => r,
            Err(e) => {
                if report {
                    self.message = e;
                }
                return None;
            }
        };
        let text: String = self.b.iter().collect();
        // char offset of each byte offset that starts a char
        let mut at = vec![0usize; text.len() + 1];
        for (ci, (bi, _)) in text.char_indices().enumerate() {
            at[bi] = ci;
        }
        at[text.len()] = self.b.len();
        let area = self.last_area;
        let mut all: Vec<(usize, usize)> = Vec::new();
        for c in re.captures(&text) {
            let (s, e) = crate::vimre::Pat::span(&c);
            let (cs, ce) = (at[s], at[e]);
            let inside = |p: usize| area.is_some_and(|a| a.inside(&self.b, p));
            if (re.vis_start && !inside(cs)) || (re.vis_end && !(ce > cs && inside(ce - 1))) {
                continue;
            }
            all.push((cs, ce));
            if all.len() > 100_000 {
                break;
            }
        }
        let pick = if fwd {
            all.iter().find(|m| m.0 > from).or(if self.opts.wrapscan { all.first() } else { None })
        } else {
            all.iter().rev().find(|m| m.0 < from).or(if self.opts.wrapscan { all.last() } else { None })
        };
        match pick.copied() {
            Some(m) => {
                if report && ((fwd && m.0 <= from) || (!fwd && m.0 >= from)) {
                    self.message = if fwd { "search hit BOTTOM, continuing at TOP".into() } else { "search hit TOP, continuing at BOTTOM".into() };
                }
                Some(m)
            }
            None => {
                if report {
                    self.message = format!("E486: Pattern not found: {pat}");
                }
                None
            }
        }
    }

    fn word_under_cursor(&self) -> Option<String> {
        let n = self.b.len();
        let mut p = self.cur.min(n.saturating_sub(1));
        let e = le(&self.b, p);
        while p < e && class(self.b[p], false) != 1 {
            p += 1;
        }
        if p >= e {
            return None;
        }
        let (mut a, mut z) = (p, p);
        while a > 0 && class(self.b[a - 1], false) == 1 {
            a -= 1;
        }
        while z < n && class(self.b[z], false) == 1 {
            z += 1;
        }
        Some(self.b[a..z].iter().collect())
    }

    // ---- normal and visual mode ----

    fn normal_key(&mut self, t: Tok, live: bool) {
        let visual = matches!(self.mode, Mode::Visual | Mode::VisualLine | Mode::VisualBlock);
        if matches!(t, Tok::Esc | Tok::Ctrl('[') | Tok::Ctrl('c')) {
            if !self.pending.is_empty() || visual {
                self.pending.clear();
                if visual {
                    self.leave_visual();
                }
                return;
            }
            if self.native_ok(live) {
                self.unhandled = true; // Esc in normal mode: close popups etc.
            }
            return;
        }
        if t == Tok::Nop {
            return;
        }
        // a mapping's `<Cmd>`: its command line, whatever was half typed (as plain keys, the
        // command's letters did what they do in normal mode, and its <CR> sent the message)
        if t == Tok::Cmd {
            self.pending.clear();
            return self.enter_cmdline(':', String::new());
        }
        self.pending.push(t);
        let ks = self.pending.clone();
        let done = if visual { self.visual_cmd(&ks) } else { self.normal_cmd(&ks, live) };
        if done {
            self.pending.clear();
        }
    }

    fn enter_visual(&mut self, m: Mode) {
        self.mode = m;
        self.vstart = clamp_normal(&self.b, self.cur);
        self.cur = self.vstart;
    }

    fn visual_bounds(&self) -> (usize, usize) {
        let (s, e) = (self.vstart.min(self.cur), self.vstart.max(self.cur));
        if self.mode == Mode::VisualLine {
            (ls(&self.b, s), le(&self.b, e).saturating_sub(1).max(ls(&self.b, e)))
        } else {
            (s, e)
        }
    }

    /// Keeps the visual area for `'<` `'>` and `\%V`.
    fn remember_visual(&mut self) {
        self.last_visual = Some(self.visual_bounds());
        self.last_area = Some(if self.mode == Mode::VisualBlock {
            let (l0, l1, c0, c1, dollar) = self.block_rect();
            Area::Block(l0, l1, c0, c1, dollar)
        } else {
            let (a, z) = self.visual_bounds();
            Area::Chars(a, z)
        });
    }

    fn leave_visual(&mut self) {
        self.remember_visual();
        self.mode = Mode::Normal;
        self.cur = clamp_normal(&self.b, self.cur);
    }

    // ---- visual block ----

    /// The block: first and last line, first column and end column (in chars), and whether it
    /// reaches to the line ends (`$`, which keeps the wanted column at "end").
    fn block_rect(&self) -> (usize, usize, usize, usize, bool) {
        let n = self.b.len();
        let (a, c) = (self.vstart.min(n), self.cur.min(n));
        let (la, lc) = (line_no(&self.b, a), line_no(&self.b, c));
        // on a short line the cursor's column is the one it wants (j / k keep it), as in Vim
        let (ca, cc) = (a - ls(&self.b, a), self.want_col.filter(|&w| w != usize::MAX).unwrap_or(c - ls(&self.b, c)));
        (la.min(lc), la.max(lc), ca.min(cc), ca.max(cc) + 1, self.want_col == Some(usize::MAX))
    }

    /// Each line's part of the block, (start, end) in chars; `to_end` stretches it to the line end.
    fn block_spans(&self, to_end: bool) -> Vec<(usize, usize)> {
        let (l0, l1, c0, c1, dollar) = self.block_rect();
        (l0..=l1)
            .map(|l| {
                let s = line_start_n(&self.b, l);
                let e = le(&self.b, s);
                let a = (s + c0).min(e);
                let b = if dollar || to_end { e } else { (s + c1).min(e) };
                (a, b.max(a))
            })
            .collect()
    }

    fn block_text(&self, to_end: bool) -> String {
        let lines: Vec<String> = self.block_spans(to_end).into_iter().map(|(a, b)| self.b[a..b].iter().collect()).collect();
        lines.join("\n")
    }

    /// Takes the block out of the text (into `reg` unless it's None and `keep_reg`).
    fn block_cut(&mut self, reg: Option<char>, to_end: bool, write: bool) {
        let spans = self.block_spans(to_end);
        self.snapshot();
        if write {
            let text = self.block_text(to_end);
            self.yank_block = true;
            self.write_reg(reg, text, false, false);
            self.yank_block = false;
        }
        for &(a, b) in spans.iter().rev() {
            self.b.drain(a..b);
        }
    }

    /// The block's top left corner, as a position in the text.
    fn block_corner(&self) -> usize {
        let (l0, _, c0, ..) = self.block_rect();
        let s = line_start_n(&self.b, l0);
        (s + c0).min(le(&self.b, s))
    }

    /// Commands that work differently on a block; None: the usual visual command.
    fn block_cmd(&mut self, c: Tok, rest: &[Tok], reg: Option<char>) -> Option<bool> {
        use Tok::*;
        let (l0, l1, c0, c1, dollar) = self.block_rect();
        let corner = self.block_corner();
        match c {
            // the other corner on the same line
            Ch('O') => {
                let (a, p) = (self.vstart.min(self.b.len()), self.cur.min(self.b.len()));
                let (sa, sp) = (ls(&self.b, a), ls(&self.b, p));
                let (ca, cp) = (a - sa, p - sp);
                let lim = |me: &Self, s: usize| le(&me.b, s).saturating_sub(1).max(s);
                self.vstart = (sa + cp).min(lim(self, sa));
                self.cur = (sp + ca).min(lim(self, sp));
                self.want_col = None;
            }
            Ch('d') | Ch('x') | Del | Ch('D') | Ch('X') => {
                let to_end = matches!(c, Ch('D') | Ch('X'));
                self.block_cut(reg, to_end, true);
                self.leave_visual();
                self.cur = clamp_normal(&self.b, corner);
            }
            Ch('y') => {
                let text = self.block_text(false);
                self.yank_block = true;
                self.write_reg(reg, text, false, true);
                self.yank_block = false;
                self.leave_visual();
                self.cur = corner;
            }
            Ch('c') | Ch('s') | Ch('C') => {
                let to_end = c == Ch('C');
                self.block_cut(reg, to_end, true);
                self.mode = Mode::Normal;
                self.start_insert_nosnap(corner);
                self.block_ins = Some(BlockIns { start: corner, l0, l1, col: c0, pad: false, dollar: dollar || to_end });
            }
            Ch('I') => {
                self.mode = Mode::Normal;
                self.start_insert(corner);
                self.block_ins = Some(BlockIns { start: corner, l0, l1, col: c0, pad: false, dollar: false });
            }
            Ch('A') => {
                self.mode = Mode::Normal;
                self.snapshot();
                let s = line_start_n(&self.b, l0);
                let e = le(&self.b, s);
                let at = if dollar {
                    e
                } else {
                    if e - s < c1 {
                        let pad = c1 - (e - s);
                        self.b.splice(e..e, std::iter::repeat_n(' ', pad));
                    }
                    s + c1
                };
                self.start_insert_nosnap(at);
                self.block_ins = Some(BlockIns { start: at, l0, l1, col: c1, pad: true, dollar });
            }
            Ch('r') => {
                let Some(&x) = rest.first() else { return Some(false) };
                if let Ch(ch) = x {
                    let spans = self.block_spans(false);
                    self.snapshot();
                    for (a, b) in spans {
                        for c in &mut self.b[a..b] {
                            *c = ch;
                        }
                    }
                }
                self.leave_visual();
                self.cur = corner;
            }
            Ch('~') | Ch('u') | Ch('U') => {
                let Ch(op) = c else { unreachable!() };
                let spans = self.block_spans(false);
                self.snapshot();
                for (a, b) in spans {
                    for c in &mut self.b[a..b] {
                        *c = case(*c, op);
                    }
                }
                self.leave_visual();
                self.cur = corner;
            }
            Ch('p') | Ch('P') => {
                let r = self.read_reg(reg);
                self.block_cut(None, false, c == Ch('p'));
                self.leave_visual();
                self.cur = corner;
                if let Some(r) = r {
                    if r.block {
                        self.put_block(&r.text, 1, true);
                    } else {
                        let ins: Vec<char> = r.text.chars().collect();
                        let len = ins.len();
                        self.b.splice(corner..corner, ins);
                        self.cur = (corner + len).saturating_sub(1);
                    }
                }
            }
            _ => return None,
        }
        Some(true)
    }

    /// Leaving insert mode after I / A / c on a block: the same text on its other lines.
    fn block_insert_rest(&mut self, bi: BlockIns) {
        let cur = self.cur.min(self.b.len());
        if cur <= bi.start || line_no(&self.b, bi.start) != line_no(&self.b, cur) {
            return;
        }
        let ins: Vec<char> = self.b[bi.start..cur].to_vec();
        for l in (bi.l0 + 1..=bi.l1).rev() {
            if l > last_line(&self.b) {
                continue;
            }
            let s = line_start_n(&self.b, l);
            let e = le(&self.b, s);
            let at = if bi.dollar {
                e
            } else if e - s >= bi.col {
                s + bi.col
            } else if bi.pad {
                self.b.splice(e..e, std::iter::repeat_n(' ', bi.col - (e - s)));
                s + bi.col
            } else {
                continue;
            };
            self.b.splice(at..at, ins.iter().copied());
        }
    }

    /// Puts a block's lines one under another, from the cursor's column (after it, unless
    /// `before`), padding short lines and adding lines at the end as needed.
    fn put_block(&mut self, text: &str, count: usize, before: bool) {
        let p = self.cur.min(self.b.len());
        let l0 = line_no(&self.b, p);
        let col = p - ls(&self.b, p) + usize::from(!before);
        for (i, line) in text.split('\n').enumerate() {
            let l = l0 + i;
            if l > last_line(&self.b) {
                self.b.push('\n');
            }
            let s = line_start_n(&self.b, l);
            let e = le(&self.b, s);
            if e - s < col {
                self.b.splice(e..e, std::iter::repeat_n(' ', col - (e - s)));
            }
            let ins: Vec<char> = line.repeat(count).chars().collect();
            self.b.splice(s + col..s + col, ins);
        }
        self.cur = line_start_n(&self.b, l0) + col;
    }

    // ---- the system clipboard, terminal style ----

    /// Ctrl+Shift+C: what is selected (visual modes, or a mouse selection while typing).
    fn copy_selection(&mut self) {
        let n = self.b.len();
        let text: String = match self.mode {
            Mode::Visual => {
                let (s, e) = self.visual_bounds();
                self.b[s.min(n)..(e + 1).min(n)].iter().collect()
            }
            Mode::VisualLine => {
                let (s, e) = self.visual_bounds();
                let mut t: String = self.b[s.min(n)..le(&self.b, e.min(n))].iter().collect();
                t.push('\n');
                t
            }
            Mode::VisualBlock => self.block_text(false),
            Mode::Insert if self.ins_anchor != self.cur => {
                let (a, c) = (self.ins_anchor.min(self.cur).min(n), self.ins_anchor.max(self.cur).min(n));
                self.b[a..c].iter().collect()
            }
            _ => String::new(),
        };
        if !text.is_empty() {
            self.effects.push(Effect::Copy(text));
        }
    }

    /// Ctrl+Shift+V: the clipboard's text, typed in (insert), put before the cursor (normal),
    /// over the selection (visual) or onto the command line.
    fn paste_clipboard(&mut self) {
        let Some(t) = self.clipboard.as_mut().and_then(|f| f()) else { return };
        let t = t.replace("\r\n", "\n");
        if t.is_empty() {
            return;
        }
        let cs: Vec<char> = t.chars().collect();
        let n = self.b.len();
        match self.mode {
            Mode::Insert => self.ins_text(&cs),
            Mode::Replace => {
                for c in cs {
                    self.replace_key(Tok::Ch(c));
                }
            }
            Mode::Cmdline => {
                let line = t.lines().next().unwrap_or("").to_string();
                self.cmd_insert(&line);
            }
            Mode::Normal => {
                self.snapshot();
                let p = self.cur.min(n);
                let len = cs.len();
                self.b.splice(p..p, cs);
                self.cur = (p + len).saturating_sub(1);
            }
            Mode::Visual | Mode::VisualLine | Mode::VisualBlock => {
                let (a, b) = match self.mode {
                    Mode::VisualBlock => {
                        let corner = self.block_corner();
                        self.block_cut(None, false, false);
                        (corner, corner)
                    }
                    Mode::VisualLine => {
                        let (s, e) = self.visual_bounds();
                        self.snapshot();
                        (s, le(&self.b, e))
                    }
                    _ => {
                        let (s, e) = self.visual_bounds();
                        self.snapshot();
                        (s, (e + 1).min(n))
                    }
                };
                self.leave_visual();
                self.b.drain(a..b);
                let len = cs.len();
                self.b.splice(a..a, cs);
                self.cur = (a + len).saturating_sub(1);
            }
        }
    }

    fn normal_cmd(&mut self, ks: &[Tok], live: bool) -> bool {
        use Tok::*;
        let Some(pre) = prefix(ks) else { return false };
        let Some(&c) = ks.get(pre.i) else { return false };
        let count = pre.count.unwrap_or(1);
        let rest = &ks[pre.i + 1..];
        let n = self.b.len();
        let p = self.cur.min(n);
        match c {
            Ctrl('d') => self.ui("half-down"),
            Ctrl('u') => self.ui("half-up"),
            Ctrl('f') => self.ui("page-down"),
            Ctrl('b') => self.ui("page-up"),
            PageUp | PageDown => self.page(c == PageDown),
            Ctrl('e') => self.ui("down"),
            Ctrl('y') => self.ui("up"),
            Ctrl('r') => {
                for _ in 0..count {
                    self.redo_once();
                }
            }
            Ctrl('a') => self.increment(count as i64),
            Ctrl('x') => self.increment(-(count as i64)),
            Ctrl('w') => {
                let Some(&d) = rest.first() else { return false };
                let a = match d {
                    Ch('h') | Left | Ctrl('h') => "pane-h",
                    Ch('j') | Down | Ctrl('j') => "pane-j",
                    Ch('k') | Up | Ctrl('k') => "pane-k",
                    Ch('l') | Right | Ctrl('l') => "pane-l",
                    Ch('w') | Ch('p') | Ctrl('w') => "pane-next",
                    Ch('o') | Ctrl('o') => "pane-only",
                    _ => "",
                };
                if !a.is_empty() {
                    self.ui(a);
                }
            }
            Ctrl('v') => self.enter_visual(Mode::VisualBlock),
            Ctrl('g') => {
                self.message = format!("{} lines, {} characters", last_line(&self.b) + 1, n);
            }
            Ctrl(_) => {
                if self.native_ok(live) && ks.len() == 1 {
                    self.unhandled = true; // Ctrl+P etc: the window's
                }
            }
            Cr => self.send(),
            Ch(':') => {
                let pre = match pre.count {
                    None => String::new(),
                    Some(1) => ".".into(),
                    Some(k) => format!(".,.+{}", k - 1),
                };
                self.enter_cmdline(':', pre);
            }
            Ch('/') => self.enter_cmdline('/', String::new()),
            Ch('?') => self.enter_cmdline('?', String::new()),
            Ch('q') => {
                if let Some((r, mut keys)) = self.recording.take() {
                    keys.pop(); // the q that stopped it
                    let text = notation(&keys);
                    if r.is_ascii_uppercase() {
                        let e = self.regs.entry(r.to_ascii_lowercase()).or_default();
                        e.text.push_str(&text);
                    } else {
                        self.regs.insert(r, Reg { text, linewise: false, block: false });
                    }
                    self.regs_changed = true;
                } else {
                    let Some(&x) = rest.first() else { return false };
                    if let Ch(r) = x {
                        if r.is_ascii_alphanumeric() || r == '"' {
                            self.recording = Some((r, Vec::new()));
                        }
                    }
                }
            }
            Ch('@') => {
                let Some(&x) = rest.first() else { return false };
                self.pending.clear();
                match x {
                    Ch(':') => {
                        if let Some(cmd) = self.last_ex.clone() {
                            for _ in 0..count {
                                self.ex(&cmd);
                            }
                        }
                    }
                    Ch(r) => {
                        let r = if r == '@' { self.last_macro } else { Some(r) };
                        if let Some(r) = r {
                            self.last_macro = Some(r);
                            self.run_macro(r, count);
                        }
                    }
                    _ => {}
                }
                self.dot_cap = None;
            }
            Ch('.') => {
                if !self.last_change.is_empty() && !self.dot_replaying {
                    let keys = self.last_change.clone();
                    self.pending.clear();
                    self.dot_replaying = true;
                    for _ in 0..count {
                        self.replay(&keys, false);
                        if self.mode == Mode::Insert {
                            self.leave_insert();
                        }
                    }
                    self.dot_replaying = false;
                }
                self.dot_cap = None;
            }
            Ch('u') => {
                for _ in 0..count {
                    self.undo_once();
                }
            }
            Ch('U') => self.undo_once(),
            Ch('i') => self.start_insert(p),
            Ch('a') => {
                let q = if p < n && self.b[p] != '\n' { p + 1 } else { p };
                self.start_insert(q);
            }
            Ch('I') => {
                let s = fnb(&self.b, ls(&self.b, p));
                self.start_insert(s);
            }
            Ch('A') => {
                let e = le(&self.b, p);
                self.start_insert(e);
            }
            Ch('o') => {
                self.snapshot();
                let e = le(&self.b, p);
                self.b.insert(e, '\n');
                self.start_insert_nosnap(e + 1);
            }
            Ch('O') => {
                self.snapshot();
                let s = ls(&self.b, p);
                self.b.insert(s, '\n');
                self.start_insert_nosnap(s);
            }
            Ch('v') => self.enter_visual(Mode::Visual),
            Ch('V') => self.enter_visual(Mode::VisualLine),
            Ch('R') => {
                self.snapshot();
                self.dot_changed = true;
                self.mode = Mode::Replace;
                self.cur = p;
            }
            Ch('x') => {
                let e = le(&self.b, p);
                self.apply_op('d', Range::Chars(p, (p + count).min(e)), pre.reg);
            }
            Ch('X') => {
                let s = ls(&self.b, p);
                self.apply_op('d', Range::Chars(p.saturating_sub(count).max(s), p), pre.reg);
            }
            Ch('s') => {
                let e = le(&self.b, p);
                self.apply_op('c', Range::Chars(p, (p + count).min(e)), pre.reg);
            }
            Ch('S') => {
                let l = line_no(&self.b, p);
                self.apply_op('c', Range::Lines(l, (l + count - 1).min(last_line(&self.b))), pre.reg);
            }
            Ch('D') => {
                let e = le(&self.b, p);
                self.apply_op('d', Range::Chars(p, e), pre.reg);
            }
            Ch('C') => {
                let e = le(&self.b, p);
                self.apply_op('c', Range::Chars(p, e), pre.reg);
            }
            Ch('Y') => {
                let l = line_no(&self.b, p);
                self.apply_op('y', Range::Lines(l, (l + count - 1).min(last_line(&self.b))), pre.reg);
            }
            Ch('p') => self.put(pre.reg, count, false),
            Ch('P') => self.put(pre.reg, count, true),
            Ch('J') => self.join(count.max(2), true),
            Ch('r') => {
                let Some(&x) = rest.first() else { return false };
                let ch = match x {
                    Ch(ch) => ch,
                    Cr | SCr => '\n',
                    _ => return true,
                };
                let e = le(&self.b, p);
                if p + count <= e && e > ls(&self.b, p) {
                    self.snapshot();
                    if ch == '\n' {
                        self.b.splice(p..p + count, ['\n']);
                        self.cur = p + 1;
                    } else {
                        for c in &mut self.b[p..p + count] {
                            *c = ch;
                        }
                        self.cur = p + count - 1;
                    }
                }
            }
            Ch('~') => {
                let e = (p + count).min(le(&self.b, p));
                if e > p {
                    self.apply_op('~', Range::Chars(p, e), None);
                    self.cur = e;
                }
            }
            Ch('Z') => {
                let Some(&x) = rest.first() else { return false };
                match x {
                    Ch('Z') => self.send(),
                    Ch('Q') => {
                        self.snapshot();
                        self.b.clear();
                        self.cur = 0;
                        self.ui("blur");
                    }
                    _ => {}
                }
            }
            Ch('g') => {
                let Some(&x) = rest.first() else { return false };
                match x {
                    Ch('~') | Ch('u') | Ch('U') => {
                        let op = match x {
                            Ch('~') => '~',
                            Ch('u') => 'u',
                            _ => 'U',
                        };
                        return self.operator(op, &pre, &rest[1..], x);
                    }
                    Ch('J') => self.join(count.max(2), false),
                    Ch('i') => self.start_insert(self.last_insert),
                    Ch('v') => {
                        if let Some((s, e)) = self.last_visual {
                            self.mode = Mode::Visual;
                            self.vstart = s.min(n.saturating_sub(1));
                            self.cur = e.min(n.saturating_sub(1));
                        }
                    }
                    _ => return self.move_by(&ks[pre.i..], count, pre.count.is_some()),
                }
            }
            Ch('d') | Ch('c') | Ch('y') | Ch('<') | Ch('>') => {
                let Ch(op) = c else { unreachable!() };
                return self.operator(op, &pre, rest, c);
            }
            Ch('=') => {
                // no formatting in a chat box: just finish the command
                let Some(_) = rest.first() else { return false };
            }
            _ => return self.move_by(&ks[pre.i..], count, pre.count.is_some()),
        }
        true
    }

    /// A motion in normal mode: move the cursor. Returns "done".
    fn move_by(&mut self, m: &[Tok], count: usize, has_count: bool) -> bool {
        match self.motion(m, count, has_count, None) {
            M::Pending => false,
            M::Invalid => true,
            M::Excl(q) | M::Incl(q) | M::Lines(q) => {
                self.cur = q;
                true
            }
        }
    }

    /// `op` + [count] + motion / text object / `op` again (whole lines).
    fn operator(&mut self, op: char, pre: &Pre, after: &[Tok], dbl: Tok) -> bool {
        use Tok::*;
        let (c2, j) = read_count(after, 0);
        let count = pre.count.unwrap_or(1) * c2.unwrap_or(1);
        let has_count = pre.count.is_some() || c2.is_some();
        let m = &after[j..];
        let Some(&first) = m.first() else { return false };
        let is_g = matches!(op, '~' | 'u' | 'U');
        let mut doubled = first == dbl;
        if is_g && first == Ch('g') {
            match m.get(1) {
                None => return false,
                Some(x) if *x == dbl => doubled = true,
                _ => {}
            }
        }
        let p = self.cur.min(self.b.len());
        if doubled {
            let l = line_no(&self.b, p);
            let l1 = (l + count - 1).min(last_line(&self.b));
            self.apply_op(op, Range::Lines(l, l1), pre.reg);
            return true;
        }
        if let Ch('i') | Ch('a') = first {
            let Some(&x) = m.get(1) else { return false };
            if let Ch(obj) = x {
                if let Some(r) = self.textobj(p, first == Ch('a'), obj) {
                    self.apply_op(op, r, pre.reg);
                }
            }
            return true;
        }
        let mut mm: Vec<Tok> = m.to_vec();
        // `cw` is `ce` on a word (Vim's own special case)
        if op == 'c' && matches!(first, Ch('w') | Ch('W')) && p < self.b.len() && !self.b[p].is_whitespace() {
            mm[0] = if first == Ch('w') { Ch('e') } else { Ch('E') };
        }
        match self.motion(&mm, count, has_count, Some(op)) {
            M::Pending => false,
            M::Invalid => true,
            M::Excl(q) => {
                let (a, b) = (p.min(q), p.max(q));
                self.apply_op(op, Range::Chars(a, b), pre.reg);
                true
            }
            M::Incl(q) => {
                let (a, b) = (p.min(q), (p.max(q) + 1).min(self.b.len()));
                self.apply_op(op, Range::Chars(a, b), pre.reg);
                true
            }
            M::Lines(q) => {
                let (l0, l1) = (line_no(&self.b, p.min(q)), line_no(&self.b, p.max(q)));
                self.apply_op(op, Range::Lines(l0, l1), pre.reg);
                true
            }
        }
    }

    fn textobj(&self, p: usize, around: bool, obj: char) -> Option<Range> {
        if obj == 'p' {
            // paragraph: lines between blank lines
            let blank = |l: usize| {
                let s = line_start_n(&self.b, l);
                self.b[s..le(&self.b, s)].iter().all(|c| c.is_whitespace())
            };
            let last = last_line(&self.b);
            let l = line_no(&self.b, p);
            let kind = blank(l);
            let (mut a, mut z) = (l, l);
            while a > 0 && blank(a - 1) == kind {
                a -= 1;
            }
            while z < last && blank(z + 1) == kind {
                z += 1;
            }
            if around {
                while z < last && blank(z + 1) != kind {
                    z += 1;
                }
            }
            return Some(Range::Lines(a, z));
        }
        text_object(&self.b, p, around, obj).map(|(a, b)| Range::Chars(a, b))
    }

    fn motion(&mut self, m: &[Tok], count: usize, has_count: bool, op: Option<char>) -> M {
        use Tok::*;
        let n = self.b.len();
        let p = self.cur.min(n);
        let (s, e) = (ls(&self.b, p), le(&self.b, p));
        let Some(&k) = m.first() else { return M::Pending };
        let vertical = matches!(k, Ch('j') | Ch('k') | Down | Up | Ctrl('j') | Ctrl('n') | Ctrl('p'))
            || (k == Ch('g') && matches!(m.get(1), Some(Ch('j')) | Some(Ch('k'))));
        if !vertical {
            self.want_col = None;
        }
        let lines = |me: &mut Self, down: bool| -> M {
            let ln = line_no(&me.b, p);
            let last = last_line(&me.b);
            let target = if down {
                if ln == last {
                    return M::Invalid;
                }
                (ln + count).min(last)
            } else {
                if ln == 0 {
                    return M::Invalid;
                }
                ln.saturating_sub(count)
            };
            let col = me.want_col.unwrap_or(p - s);
            me.want_col = Some(col);
            let ts = line_start_n(&me.b, target);
            let te = le(&me.b, ts);
            let lim = if te > ts { te - 1 } else { ts };
            M::Lines(if col == usize::MAX { lim } else { (ts + col).min(lim) })
        };
        match k {
            Ch('h') | Left | Bs | Ctrl('h') => M::Excl(p.saturating_sub(count).max(s)),
            Ch('l') | Right | Ch(' ') => {
                let lim = if op.is_some() { e } else { e.saturating_sub(1).max(s) };
                M::Excl((p + count).min(lim))
            }
            Ch('0') | Home => M::Excl(s),
            Ch('^') => M::Excl(fnb(&self.b, s)),
            Ch('$') | End => {
                let mut q = p;
                for _ in 1..count {
                    let e2 = le(&self.b, q);
                    if e2 < n {
                        q = e2 + 1;
                    }
                }
                let (s2, e2) = (ls(&self.b, q), le(&self.b, q));
                self.want_col = Some(usize::MAX);
                if e2 > s2 { M::Incl(e2 - 1) } else { M::Excl(s2) }
            }
            Ch('w') | Ch('W') => {
                let big = k == Ch('W');
                let mut q = p;
                for _ in 0..count {
                    let before = q;
                    q = next_word_start(&self.b, q, big);
                    if op.is_some() {
                        // the last word of a line: stop at its end, not on the next line
                        let end = le(&self.b, before);
                        if q > end && before < end {
                            q = end;
                            break;
                        }
                    }
                }
                M::Excl(q)
            }
            Ch('b') | Ch('B') => {
                let mut q = p;
                for _ in 0..count {
                    q = prev_word_start(&self.b, q, k == Ch('B'));
                }
                M::Excl(q)
            }
            Ch('e') | Ch('E') => {
                let mut q = p;
                for _ in 0..count {
                    q = word_end(&self.b, q, k == Ch('E'));
                }
                M::Incl(q)
            }
            Ch('f') | Ch('F') | Ch('t') | Ch('T') => {
                let Some(&x) = m.get(1) else { return M::Pending };
                let Ch(ch) = x else { return M::Invalid };
                let (fwd, till) = (k == Ch('f') || k == Ch('t'), k == Ch('t') || k == Ch('T'));
                self.last_find = Some((ch, fwd, till));
                match find(&self.b[s..e], p - s, ch, fwd, till, count, false) {
                    Some(q) => {
                        if fwd {
                            M::Incl(s + q)
                        } else {
                            M::Excl(s + q)
                        }
                    }
                    None => M::Invalid,
                }
            }
            Ch(';') | Ch(',') => {
                let Some((ch, fwd, till)) = self.last_find else { return M::Invalid };
                let fwd = if k == Ch(';') { fwd } else { !fwd };
                match find(&self.b[s..e], p - s, ch, fwd, till, count, true) {
                    Some(q) => {
                        if fwd {
                            M::Incl(s + q)
                        } else {
                            M::Excl(s + q)
                        }
                    }
                    None => M::Invalid,
                }
            }
            Ch('j') | Down | Ctrl('j') | Ctrl('n') => lines(self, true),
            Ch('k') | Up | Ctrl('p') => lines(self, false),
            Ch('+') | SCr => {
                let last = last_line(&self.b);
                let ln = line_no(&self.b, p);
                if ln == last {
                    return M::Invalid;
                }
                M::Lines(fnb(&self.b, line_start_n(&self.b, (ln + count).min(last))))
            }
            Ch('-') => {
                let ln = line_no(&self.b, p);
                if ln == 0 {
                    return M::Invalid;
                }
                M::Lines(fnb(&self.b, line_start_n(&self.b, ln.saturating_sub(count))))
            }
            Ch('_') => {
                let ln = (line_no(&self.b, p) + count - 1).min(last_line(&self.b));
                M::Lines(fnb(&self.b, line_start_n(&self.b, ln)))
            }
            Ch('G') => {
                let last = last_line(&self.b);
                let ln = if has_count { (count - 1).min(last) } else { last };
                M::Lines(fnb(&self.b, line_start_n(&self.b, ln)))
            }
            Ch('%') => {
                let pairs = ['(', ')', '[', ']', '{', '}'];
                let Some(q) = (p..e).find(|&i| pairs.contains(&self.b[i])) else { return M::Invalid };
                let c = self.b[q];
                let i = pairs.iter().position(|&x| x == c).unwrap();
                let (open, close) = (pairs[i & !1], pairs[i | 1]);
                let fwd = c == open;
                let mut depth = 0i32;
                let mut j = q as isize;
                loop {
                    let ch = self.b[j as usize];
                    if ch == open {
                        depth += 1;
                    } else if ch == close {
                        depth -= 1;
                    }
                    if depth == 0 {
                        return M::Incl(j as usize);
                    }
                    j += if fwd { 1 } else { -1 };
                    if j < 0 || j as usize >= n {
                        return M::Invalid;
                    }
                }
            }
            Ch('n') | Ch('N') => {
                let Some((pat, fwd)) = self.last_search.clone() else {
                    self.message = "E35: No previous regular expression".into();
                    return M::Invalid;
                };
                let fwd = if k == Ch('n') { fwd } else { !fwd };
                self.hlsearch = true;
                let mut q = p;
                for _ in 0..count {
                    match self.find_pattern(&pat, q, fwd, true) {
                        Some((x, _)) => q = x,
                        None => return M::Invalid,
                    }
                }
                M::Excl(q)
            }
            Ch('*') | Ch('#') => {
                let Some(w) = self.word_under_cursor() else { return M::Invalid };
                let pat = format!("\\<{w}\\>");
                let fwd = k == Ch('*');
                self.last_search = Some((pat.clone(), fwd));
                self.hlsearch = true;
                // start from the word's beginning so `#` skips the word itself
                let mut q = prev_word_start(&self.b, (p + 1).min(n), false).min(p);
                if fwd {
                    q = p;
                }
                for _ in 0..count {
                    match self.find_pattern(&pat, q, fwd, true) {
                        Some((x, _)) => q = x,
                        None => return M::Invalid,
                    }
                }
                M::Excl(q)
            }
            Ch('g') => {
                let Some(&x) = m.get(1) else { return M::Pending };
                match x {
                    Ch('g') => {
                        let last = last_line(&self.b);
                        let ln = if has_count { (count - 1).min(last) } else { 0 };
                        M::Lines(fnb(&self.b, line_start_n(&self.b, ln)))
                    }
                    Ch('e') | Ch('E') => {
                        let mut q = p;
                        for _ in 0..count {
                            q = prev_word_end(&self.b, q, x == Ch('E'));
                        }
                        M::Incl(q)
                    }
                    Ch('_') => {
                        let mut q = e;
                        while q > s && self.b[q - 1].is_whitespace() {
                            q -= 1;
                        }
                        M::Incl(q.saturating_sub(1).max(s))
                    }
                    Ch('j') | Down => lines(self, true),
                    Ch('k') | Up => lines(self, false),
                    Ch('0') => M::Excl(s),
                    Ch('$') => M::Incl(e.saturating_sub(1).max(s)),
                    _ => M::Invalid,
                }
            }
            _ => M::Invalid,
        }
    }

    fn visual_cmd(&mut self, ks: &[Tok]) -> bool {
        use Tok::*;
        let Some(pre) = prefix(ks) else { return false };
        let Some(&c) = ks.get(pre.i) else { return false };
        let rest = &ks[pre.i + 1..];
        let count = pre.count.unwrap_or(1);
        let n = self.b.len();
        let lw = self.mode == Mode::VisualLine;
        let (s, e) = (self.vstart.min(self.cur), self.vstart.max(self.cur));
        let (l0, l1) = (line_no(&self.b, s), line_no(&self.b, e));
        let sel = if lw { Range::Lines(l0, l1) } else { Range::Chars(s, (e + 1).min(n)) };
        let lines = Range::Lines(l0, l1);
        if self.mode == Mode::VisualBlock {
            if let Some(done) = self.block_cmd(c, rest, pre.reg) {
                return done;
            }
        }
        match c {
            Ch('v') => {
                if self.mode == Mode::Visual {
                    self.leave_visual()
                } else {
                    self.mode = Mode::Visual
                }
            }
            Ch('V') => {
                if lw {
                    self.leave_visual()
                } else {
                    self.mode = Mode::VisualLine
                }
            }
            Ctrl('v') => {
                if self.mode == Mode::VisualBlock {
                    self.leave_visual()
                } else {
                    self.mode = Mode::VisualBlock
                }
            }
            Ch('o') | Ch('O') => std::mem::swap(&mut self.vstart, &mut self.cur),
            Ch('d') | Ch('x') | Del => {
                self.leave_visual();
                self.apply_op('d', sel, pre.reg);
            }
            Ch('X') | Ch('D') => {
                self.leave_visual();
                self.apply_op('d', lines, pre.reg);
            }
            Ch('y') => {
                self.leave_visual();
                self.apply_op('y', sel, pre.reg);
                self.cur = if lw { self.cur.min(ls(&self.b, s)).max(ls(&self.b, s)) } else { s };
            }
            Ch('Y') => {
                self.leave_visual();
                self.apply_op('y', lines, pre.reg);
            }
            Ch('c') | Ch('s') => {
                self.leave_visual();
                self.apply_op('c', sel, pre.reg);
            }
            Ch('S') | Ch('C') | Ch('R') => {
                self.leave_visual();
                self.apply_op('c', lines, pre.reg);
            }
            Ch('~') | Ch('u') | Ch('U') => {
                let Ch(op) = c else { unreachable!() };
                self.leave_visual();
                self.apply_op(op, sel, None);
            }
            Ch('>') | Ch('<') => {
                let Ch(op) = c else { unreachable!() };
                self.leave_visual();
                for _ in 0..count {
                    self.apply_op(op, lines, None);
                }
            }
            Ch('J') => {
                self.leave_visual();
                self.cur = s;
                self.join((l1 - l0 + 1).max(2), true);
            }
            Ch('p') | Ch('P') => {
                let Some(reg) = self.read_reg(pre.reg) else {
                    self.leave_visual();
                    return true;
                };
                self.leave_visual();
                self.snapshot();
                let (a, b) = match sel {
                    Range::Chars(a, b) => (a, b),
                    Range::Lines(_, _) => (ls(&self.b, s), le(&self.b, e)),
                };
                let old: String = self.b[a..b].iter().collect();
                self.b.drain(a..b);
                let ins: Vec<char> = reg.text.chars().collect();
                let len = ins.len();
                self.b.splice(a..a, ins);
                self.cur = (a + len).saturating_sub(1);
                if c == Ch('p') {
                    self.write_reg(None, old, lw, false);
                }
            }
            Ch('r') => {
                let Some(&x) = rest.first() else { return false };
                if let Ch(ch) = x {
                    self.leave_visual();
                    self.snapshot();
                    let (a, b) = match sel {
                        Range::Chars(a, b) => (a, b),
                        Range::Lines(_, _) => (ls(&self.b, s), le(&self.b, e)),
                    };
                    for c in &mut self.b[a..b] {
                        if *c != '\n' {
                            *c = ch;
                        }
                    }
                    self.cur = a;
                } else {
                    self.leave_visual();
                }
            }
            Ch(':') => self.enter_cmdline(':', "'<,'>".into()),
            Ch('/') => self.enter_cmdline('/', String::new()),
            Ch('?') => self.enter_cmdline('?', String::new()),
            Ch('I') => {
                self.leave_visual();
                let at = if lw { fnb(&self.b, ls(&self.b, s)) } else { s };
                self.start_insert(at);
            }
            Ch('A') => {
                self.leave_visual();
                let at = if lw { le(&self.b, e) } else { (e + 1).min(n) };
                self.start_insert(at);
            }
            Ch('i') | Ch('a') => {
                let Some(&x) = rest.first() else { return false };
                if let Ch(obj) = x {
                    match self.textobj(self.cur, c == Ch('a'), obj) {
                        Some(Range::Chars(a, b)) if b > a => {
                            self.vstart = a;
                            self.cur = b - 1;
                        }
                        Some(Range::Lines(a, b)) => {
                            self.mode = Mode::VisualLine;
                            self.vstart = line_start_n(&self.b, a);
                            self.cur = line_start_n(&self.b, b);
                        }
                        _ => {}
                    }
                }
            }
            Ch('g') if matches!(rest.first(), Some(Ch('J'))) => {
                self.leave_visual();
                self.cur = s;
                self.join((l1 - l0 + 1).max(2), false);
            }
            Ctrl('c') => self.leave_visual(),
            _ => match self.motion(&ks[pre.i..], count, pre.count.is_some(), None) {
                M::Pending => return false,
                M::Invalid => {}
                M::Excl(q) | M::Incl(q) | M::Lines(q) => self.cur = q.min(n.saturating_sub(1)),
            },
        }
        true
    }

    // ---- editing ----

    fn write_reg(&mut self, reg: Option<char>, text: String, linewise: bool, yank: bool) {
        // deleting blank lines leaves the registers (and the clipboard) as they were: `p` after
        // `dd` on an empty line still puts the last real text
        if !yank && reg.is_none() && linewise && text.chars().all(char::is_whitespace) {
            self.yank_block = false;
            return;
        }
        let r = Reg { text, linewise, block: std::mem::take(&mut self.yank_block) };
        match reg {
            Some('_') => return,
            Some(c) if c.is_ascii_lowercase() => {
                self.regs.insert(c, r.clone());
                self.regs_changed = true;
            }
            Some(c) if c.is_ascii_uppercase() => {
                let e = self.regs.entry(c.to_ascii_lowercase()).or_default();
                if r.linewise && !e.text.is_empty() {
                    e.text.push('\n');
                }
                e.text.push_str(&r.text);
                e.linewise |= r.linewise;
                let merged = e.clone();
                self.regs.insert('"', merged);
                self.regs_changed = true;
                return;
            }
            Some('+') | Some('*') => self.effects.push(Effect::Copy(r.text.clone())),
            _ => {
                if self.opts.unnamedplus {
                    self.effects.push(Effect::Copy(r.text.clone()));
                }
            }
        }
        if yank {
            self.regs.insert('0', r.clone());
        }
        self.regs.insert('"', r);
    }

    fn read_reg(&mut self, reg: Option<char>) -> Option<Reg> {
        let c = reg.unwrap_or(if self.opts.unnamedplus { '+' } else { '"' });
        match c {
            '+' | '*' => {
                let unnamed = self.regs.get(&'"').cloned();
                if let Some(f) = &mut self.clipboard {
                    if let Some(t) = f() {
                        if unnamed.as_ref().is_some_and(|u| u.text == t) {
                            return unnamed;
                        }
                        let linewise = t.ends_with('\n');
                        return Some(Reg { text: t.trim_end_matches('\n').to_string(), linewise, block: false });
                    }
                }
                unnamed
            }
            '/' => self.last_search.as_ref().map(|(p, _)| Reg { text: p.clone(), linewise: false, block: false }),
            ':' => self.last_ex.as_ref().map(|t| Reg { text: t.clone(), linewise: false, block: false }),
            c => self.regs.get(&c.to_ascii_lowercase()).cloned(),
        }
    }

    fn apply_op(&mut self, op: char, r: Range, reg: Option<char>) {
        let n = self.b.len();
        match r {
            Range::Chars(a, b) => {
                let (a, b) = (a.min(n), b.min(n));
                let text: String = self.b[a..b].iter().collect();
                match op {
                    'y' => {
                        self.write_reg(reg, text, false, true);
                        self.cur = a;
                    }
                    'd' => {
                        if b > a {
                            self.snapshot();
                            self.write_reg(reg, text, false, false);
                            self.b.drain(a..b);
                        }
                        self.cur = a;
                    }
                    'c' => {
                        self.snapshot();
                        if b > a {
                            self.write_reg(reg, text, false, false);
                            self.b.drain(a..b);
                        }
                        self.start_insert_nosnap(a);
                    }
                    '~' | 'u' | 'U' => {
                        if b > a {
                            self.snapshot();
                            for c in &mut self.b[a..b] {
                                *c = case(*c, op);
                            }
                        }
                        self.cur = a;
                    }
                    '<' | '>' => {
                        let (l0, l1) = (line_no(&self.b, a), line_no(&self.b, b.saturating_sub(1).max(a)));
                        self.apply_op(op, Range::Lines(l0, l1), reg);
                    }
                    _ => {}
                }
            }
            Range::Lines(l0, l1) => {
                let s = line_start_n(&self.b, l0);
                let e = le(&self.b, line_start_n(&self.b, l1));
                let text: String = self.b[s..e].iter().collect();
                match op {
                    'y' => {
                        self.write_reg(reg, text, true, true);
                        if line_no(&self.b, self.cur) != l0 {
                            self.cur = s;
                        }
                    }
                    'd' => {
                        self.snapshot();
                        self.write_reg(reg, text, true, false);
                        if e < n {
                            self.b.drain(s..=e);
                        } else if s > 0 {
                            self.b.drain(s - 1..e);
                        } else {
                            self.b.drain(s..e);
                        }
                        let q = s.min(self.b.len());
                        self.cur = fnb(&self.b, ls(&self.b, q));
                    }
                    'c' => {
                        self.snapshot();
                        self.write_reg(reg, text, true, false);
                        self.b.drain(s..e);
                        self.start_insert_nosnap(s);
                    }
                    '~' | 'u' | 'U' => {
                        self.snapshot();
                        for c in &mut self.b[s..e] {
                            *c = case(*c, op);
                        }
                        self.cur = s;
                    }
                    '>' | '<' => {
                        self.snapshot();
                        for l in (l0..=l1).rev() {
                            let ls_ = line_start_n(&self.b, l);
                            let le_ = le(&self.b, ls_);
                            if op == '>' {
                                if le_ > ls_ {
                                    self.b.splice(ls_..ls_, "    ".chars());
                                }
                            } else {
                                let mut k = 0;
                                while k < 4 && ls_ + k < le_ && self.b[ls_ + k] == ' ' {
                                    k += 1;
                                }
                                if k == 0 && ls_ < le_ && self.b[ls_] == '\t' {
                                    k = 1;
                                }
                                self.b.drain(ls_..ls_ + k);
                            }
                        }
                        self.cur = fnb(&self.b, line_start_n(&self.b, l0));
                    }
                    _ => {}
                }
            }
        }
    }

    fn put(&mut self, reg: Option<char>, count: usize, before: bool) {
        let Some(r) = self.read_reg(reg) else { return };
        if r.text.is_empty() {
            return;
        }
        self.snapshot();
        let p = self.cur.min(self.b.len());
        if r.block {
            self.put_block(&r.text, count, before || self.b.get(p).is_none_or(|&c| c == '\n'));
        } else if r.linewise {
            let block: Vec<char> = vec![r.text.as_str(); count].join("\n").chars().collect();
            if before {
                let s = ls(&self.b, p);
                let mut ins = block;
                ins.push('\n');
                self.b.splice(s..s, ins);
                self.cur = fnb(&self.b, s);
            } else {
                let e = le(&self.b, p);
                let mut ins = vec!['\n'];
                ins.extend(block);
                self.b.splice(e..e, ins);
                self.cur = fnb(&self.b, e + 1);
            }
        } else {
            let block: Vec<char> = r.text.repeat(count).chars().collect();
            let len = block.len();
            let at = if before || self.b.get(p).is_none_or(|&c| c == '\n') { p } else { p + 1 };
            self.b.splice(at..at, block);
            self.cur = (at + len).saturating_sub(1);
        }
    }

    fn join(&mut self, count: usize, spaces: bool) {
        let mut joined = false;
        for _ in 1..count {
            let e = le(&self.b, self.cur);
            if e >= self.b.len() {
                break;
            }
            if !joined {
                self.snapshot();
                joined = true;
            }
            self.b.remove(e);
            if spaces {
                let mut k = e;
                while k < self.b.len() && self.b[k] != '\n' && self.b[k].is_whitespace() {
                    k += 1;
                }
                self.b.drain(e..k);
                let left_blank = e == ls(&self.b, e) || self.b[e - 1].is_whitespace();
                let next = self.b.get(e).copied();
                if !left_blank && next.is_some_and(|c| c != '\n' && c != ')') {
                    self.b.insert(e, ' ');
                }
            }
            self.cur = e;
        }
    }

    fn increment(&mut self, by: i64) {
        let p = self.cur.min(self.b.len());
        let e = le(&self.b, p);
        let Some(mut d) = (p..e).find(|&i| self.b[i].is_ascii_digit()) else { return };
        // the start of that number
        while d > 0 && self.b[d - 1].is_ascii_digit() {
            d -= 1;
        }
        let neg = d > 0 && self.b[d - 1] == '-';
        let start = if neg { d - 1 } else { d };
        let mut z = d;
        while z < e && self.b[z].is_ascii_digit() {
            z += 1;
        }
        let s: String = self.b[start..z].iter().collect();
        let Ok(v) = s.parse::<i64>() else { return };
        self.snapshot();
        let nv: Vec<char> = v.saturating_add(by).to_string().chars().collect();
        let len = nv.len();
        self.b.splice(start..z, nv);
        self.cur = start + len - 1;
    }

    fn run_macro(&mut self, r: char, count: usize) {
        let Some(reg) = self.read_reg(Some(r)) else { return };
        let toks = parse_keys(&reg.text, &self.leader);
        for _ in 0..count {
            if !self.replay(&toks, true) {
                break;
            }
        }
    }

    // ---- : commands ----

    fn parse_addr<'a>(&self, s: &'a str) -> (Option<usize>, &'a str) {
        let last = last_line(&self.b);
        let cur = line_no(&self.b, self.cur);
        let bytes = s.as_bytes();
        let (mut base, mut i): (Option<usize>, usize) = match bytes.first() {
            Some(b'.') => (Some(cur), 1),
            Some(b'$') => (Some(last), 1),
            Some(b'\'') if bytes.get(1) == Some(&b'<') => (self.last_visual.map(|v| line_no(&self.b, v.0)), 2),
            Some(b'\'') if bytes.get(1) == Some(&b'>') => (self.last_visual.map(|v| line_no(&self.b, v.1)), 2),
            Some(c) if c.is_ascii_digit() => {
                let k = bytes.iter().take_while(|c| c.is_ascii_digit()).count();
                (s[..k].parse::<usize>().ok().map(|v| v.saturating_sub(1)), k)
            }
            Some(b'+') | Some(b'-') => (Some(cur), 0),
            _ => (None, 0),
        };
        if base.is_none() {
            return (None, &s[i..]);
        }
        // +N -N offsets
        while let Some(&c) = bytes.get(i) {
            if c != b'+' && c != b'-' {
                break;
            }
            i += 1;
            let k = bytes[i..].iter().take_while(|c| c.is_ascii_digit()).count();
            let v = if k == 0 { 1 } else { s[i..i + k].parse::<usize>().unwrap_or(1) };
            i += k;
            let b = base.unwrap();
            base = Some(if c == b'+' { b + v } else { b.saturating_sub(v) });
        }
        (base.map(|b| b.min(last)), &s[i..])
    }

    fn parse_range<'a>(&self, s: &'a str) -> (Option<(usize, usize)>, &'a str) {
        if let Some(r) = s.strip_prefix('%') {
            return (Some((0, last_line(&self.b))), r);
        }
        let (a, r) = self.parse_addr(s);
        let Some(a) = a else { return (None, s) };
        if let Some(r2) = r.strip_prefix(',').or_else(|| r.strip_prefix(';')) {
            let (b, r3) = self.parse_addr(r2);
            let b = b.unwrap_or(a);
            (Some((a.min(b), a.max(b))), r3)
        } else {
            (Some((a, a)), r)
        }
    }

    /// Runs a `:` command line.
    pub fn ex(&mut self, line: &str) {
        let line = line.trim_start_matches(|c: char| c == ':' || c.is_whitespace());
        if line.is_empty() {
            return;
        }
        let (range, rest) = self.parse_range(line);
        let rest = rest.trim_start();
        let name_len = rest.bytes().take_while(|c| c.is_ascii_alphabetic()).count();
        let name = &rest[..name_len];
        let mut raw = &rest[name_len..];
        let bang = raw.starts_with('!');
        if bang {
            raw = &raw[1..];
        }
        let args = raw.trim();
        let cur_line = line_no(&self.b, self.cur);
        let (l0, l1) = range.unwrap_or((cur_line, cur_line));
        let is = |full: &str, min: usize| name.len() >= min && full.starts_with(name);
        let last = last_line(&self.b);

        if name.is_empty() {
            if let Some((_, l)) = range {
                self.cur = fnb(&self.b, line_start_n(&self.b, l));
            } else if !rest.is_empty() {
                self.effects.push(Effect::Ex(line.to_string()));
            }
            return;
        }
        if let Some((modes, noremap, kind)) = map_cmd(name, bang) {
            match kind {
                0 => {
                    if let Err(e) = self.map_command(modes, noremap, args, self.sourcing) {
                        self.message = e;
                    }
                }
                1 => {
                    let lhs = parse_keys(args, &self.leader);
                    let before = self.maps.len();
                    self.maps.retain(|m| !(m.lhs == lhs && m.modes.chars().any(|c| modes.contains(c))));
                    if self.maps.len() == before {
                        self.message = "E31: No such mapping".into();
                    }
                }
                _ => self.maps.retain(|m| !m.modes.chars().any(|c| modes.contains(c))),
            }
            return;
        }
        if is("set", 2) && name != "s" {
            self.set_options(args);
        } else if is("sort", 3) {
            let (l0, l1) = range.unwrap_or((0, last));
            self.snapshot();
            let s = line_start_n(&self.b, l0);
            let e = le(&self.b, line_start_n(&self.b, l1));
            let text: String = self.b[s..e].iter().collect();
            let mut v: Vec<&str> = text.split('\n').collect();
            v.sort();
            if bang {
                v.reverse();
            }
            let joined: Vec<char> = v.join("\n").chars().collect();
            self.b.splice(s..e, joined);
            self.cur = s;
        } else if is("startinsert", 4) {
            let p = if bang { le(&self.b, self.cur) } else { self.cur };
            self.start_insert(p);
        } else if is("substitute", 1) {
            self.substitute(l0, l1, raw);
        } else if is("delete", 1) {
            let reg = args.chars().next().filter(|c| c.is_ascii_alphabetic() || *c == '_' || *c == '+');
            self.apply_op('d', Range::Lines(l0, l1), reg);
        } else if is("yank", 1) {
            let reg = args.chars().next().filter(|c| c.is_ascii_alphabetic() || *c == '+');
            self.apply_op('y', Range::Lines(l0, l1), reg);
        } else if is("join", 1) {
            self.cur = line_start_n(&self.b, l0);
            self.join((l1 - l0 + 1).max(2), !bang);
        } else if is("normal", 4) {
            let keys = parse_keys(raw.trim_start(), &self.leader);
            let saved = std::mem::replace(&mut self.mode, Mode::Normal);
            let _ = saved;
            for l in l0..=l1.min(last) {
                self.mode = Mode::Normal;
                self.pending.clear();
                self.cur = line_start_n(&self.b, l);
                self.replay(&keys, !bang);
                if self.mode == Mode::Insert {
                    self.leave_insert();
                }
                if matches!(self.mode, Mode::Visual | Mode::VisualLine | Mode::VisualBlock) {
                    self.leave_visual();
                }
                if self.mode == Mode::Cmdline {
                    self.mode = Mode::Normal;
                }
            }
            self.mode = Mode::Normal;
            self.pending.clear();
        } else if is("nohlsearch", 3) {
            self.hlsearch = false;
        } else if is("registers", 3) || is("display", 2) {
            let mut v: Vec<(char, String)> = self.regs.iter().map(|(c, r)| (*c, r.text.clone())).collect();
            v.sort();
            self.message = v.iter().map(|(c, t)| format!("\"{c} {}", t.replace('\n', "^J"))).collect::<Vec<_>>().join("   ");
            if self.message.is_empty() {
                self.message = "All registers are empty".into();
            }
        } else if is("let", 3) {
            self.let_cmd(args);
        } else if is("undo", 1) {
            self.undo_once();
        } else if is("redo", 3) {
            self.redo_once();
        } else if name == "wq" || is("write", 1) || is("xit", 1) || name == "send" {
            self.send();
        } else if is("only", 2) {
            self.ui("pane-only");
        } else if is("quit", 1) || name == "qa" || name == "qall" {
            if bang {
                self.snapshot();
                self.b.clear();
                self.cur = 0;
            }
            self.ui("blur");
        } else if is("move", 1) {
            let (dest, _) = self.parse_addr(args);
            let dest = if args.trim() == "0" { Some(usize::MAX) } else { dest };
            if let Some(d) = dest {
                self.move_lines(l0, l1, d);
            } else {
                self.message = "E14: Invalid address".into();
            }
        } else if is("copy", 2) || name == "t" {
            let (dest, _) = self.parse_addr(args);
            let dest = if args.trim() == "0" { Some(usize::MAX) } else { dest };
            if let Some(d) = dest {
                self.copy_lines(l0, l1, d);
            } else {
                self.message = "E14: Invalid address".into();
            }
        } else if is("help", 1) {
            self.message = HELP.into();
        } else if is("echo", 2) {
            self.message = args.trim_matches(|c| c == '"' || c == '\'').to_string();
        } else {
            // the app's command (`:e general`, `:theme Frost`, …)
            self.effects.push(Effect::Ex(rest.to_string()));
        }
    }

    /// Reads a `:s` pattern and its flags.
    fn sub_spec(&self, pat: &str, rep: Option<String>, flags: &str) -> Result<SubSpec, String> {
        let force = if flags.contains('I') { Some(false) } else if flags.contains('i') { Some(true) } else { None };
        Ok(SubSpec { pat: self.compile_pat(pat, force)?, rep, global: flags.contains('g') })
    }

    /// A Vim pattern compiled for this buffer's options (ignorecase, smartcase).
    fn compile_pat(&self, pat: &str, force_ic: Option<bool>) -> Result<crate::vimre::Pat, String> {
        if pat.is_empty() {
            return Err("E35: No previous regular expression".into());
        }
        let ic = force_ic.unwrap_or(self.opts.ignorecase && !(self.opts.smartcase && crate::vimre::has_upper(pat)));
        crate::vimre::compile(pat, ic)
    }

    /// The `:s` being typed, run on a copy of the text (Neovim's `inccommand`): before the
    /// second `/` it shows what the pattern matches, after it the text as it will be.
    fn sub_preview(&self) -> Option<SubPreview> {
        let line = self.cmd.trim_start_matches(|c: char| c == ':' || c.is_whitespace());
        let (range, rest) = self.parse_range(line);
        let rest = rest.trim_start();
        let name_len = rest.bytes().take_while(|c| c.is_ascii_alphabetic()).count();
        let name = &rest[..name_len];
        if name.is_empty() || !"substitute".starts_with(name) {
            return None;
        }
        let mut it = rest[name_len..].chars();
        let delim = it.next().filter(|c| !c.is_alphanumeric() && !c.is_whitespace())?;
        let parts = split_sub(it.as_str(), delim);
        let pat = if parts[0].is_empty() { self.last_search.as_ref().map(|s| s.0.clone()).unwrap_or_default() } else { parts[0].clone() };
        let flags = parts.get(2).map(|s| s.as_str()).unwrap_or("");
        let sp = self.sub_spec(&pat, parts.get(1).cloned(), flags).ok()?;
        let cur_line = line_no(&self.b, self.cur.min(self.b.len()));
        let (l0, l1) = range.unwrap_or((cur_line, cur_line));
        let (text, hits) = sub_run(&self.b, l0, l1, &sp, self.last_area.as_ref());
        Some(SubPreview { rep: sp.rep.is_some(), text, hits })
    }

    fn substitute(&mut self, l0: usize, l1: usize, raw: &str) {
        let raw = raw.trim_start();
        let mut it = raw.chars();
        let Some(delim) = it.next().filter(|c| !c.is_alphanumeric() && !c.is_whitespace()) else {
            // `:s` alone repeats nothing here
            self.message = "E35: No previous regular expression".into();
            return;
        };
        let parts = split_sub(it.as_str(), delim);
        let pat = if parts[0].is_empty() { self.last_search.as_ref().map(|s| s.0.clone()).unwrap_or_default() } else { parts[0].clone() };
        if pat.is_empty() {
            self.message = "E35: No previous regular expression".into();
            return;
        }
        let rep = parts.get(1).cloned().unwrap_or_default();
        let flags = parts.get(2).cloned().unwrap_or_default();
        let sp = match self.sub_spec(&pat, Some(rep), &flags) {
            Ok(sp) => sp,
            Err(e) => {
                self.message = e;
                return;
            }
        };
        self.last_search = Some((pat.clone(), true));
        let (text, hits) = sub_run(&self.b, l0, l1, &sp, self.last_area.as_ref());
        if hits.is_empty() {
            self.message = format!("E486: Pattern not found: {pat}");
            return;
        }
        let subs = hits.len();
        let mut lines: Vec<usize> = hits.iter().map(|h| line_no(&self.b, h.0)).collect();
        lines.dedup();
        let lines_hit = lines.len();
        let first = ls(&self.b, hits[0].0);
        self.snapshot();
        self.b = text;
        self.cur = first;
        if subs > 1 || lines_hit > 1 {
            self.message = format!("{subs} substitution{} on {lines_hit} line{}", if subs == 1 { "" } else { "s" }, if lines_hit == 1 { "" } else { "s" });
        }
    }

    fn move_lines(&mut self, l0: usize, l1: usize, dest: usize) {
        // dest: line to put them after (usize::MAX: before the first line)
        if dest != usize::MAX && dest >= l0 && dest <= l1 {
            return;
        }
        self.snapshot();
        let s = line_start_n(&self.b, l0);
        let e = le(&self.b, line_start_n(&self.b, l1));
        let block: Vec<char> = self.b[s..e].to_vec();
        let count = l1 - l0 + 1;
        // remove with a line break
        if e < self.b.len() {
            self.b.drain(s..=e);
        } else if s > 0 {
            self.b.drain(s - 1..e);
        } else {
            self.b.drain(s..e);
        }
        let dest = if dest == usize::MAX {
            usize::MAX
        } else if dest > l1 {
            dest - count
        } else {
            dest
        };
        self.insert_lines_after(dest, block);
    }

    fn copy_lines(&mut self, l0: usize, l1: usize, dest: usize) {
        self.snapshot();
        let s = line_start_n(&self.b, l0);
        let e = le(&self.b, line_start_n(&self.b, l1));
        let block: Vec<char> = self.b[s..e].to_vec();
        self.insert_lines_after(dest, block);
    }

    fn insert_lines_after(&mut self, dest: usize, block: Vec<char>) {
        if dest == usize::MAX {
            let mut ins = block;
            ins.push('\n');
            self.b.splice(0..0, ins);
            self.cur = 0;
        } else {
            let at = le(&self.b, line_start_n(&self.b, dest.min(last_line(&self.b))));
            let mut ins = vec!['\n'];
            ins.extend(block);
            self.b.splice(at..at, ins);
            self.cur = fnb(&self.b, at + 1);
        }
    }

    fn let_cmd(&mut self, args: &str) {
        let Some((lhs, rhs)) = args.split_once('=') else {
            self.message = "E15: Invalid expression".into();
            return;
        };
        let lhs = lhs.trim();
        let rhs = rhs.trim();
        let value = if (rhs.starts_with('"') && rhs.ends_with('"') || rhs.starts_with('\'') && rhs.ends_with('\'')) && rhs.len() >= 2 {
            let inner = &rhs[1..rhs.len() - 1];
            if rhs.starts_with('"') { unescape_vim(inner) } else { inner.replace("''", "'") }
        } else if let Some(r) = rhs.strip_prefix('@') {
            match r.chars().next().and_then(|c| self.regs.get(&c)) {
                Some(reg) => reg.text.clone(),
                None => String::new(),
            }
        } else {
            self.message = "E15: Invalid expression".into();
            return;
        };
        if let Some(r) = lhs.strip_prefix('@') {
            if let Some(c) = r.chars().next() {
                self.write_reg(Some(c), value, false, false);
                self.regs_changed |= c.is_ascii_alphabetic();
            }
        } else if lhs == "mapleader" || lhs == "g:mapleader" {
            self.leader = parse_keys(&value, &[]);
        } else if !self.sourcing {
            self.message = format!("E121: Unsupported here: {lhs}");
        }
    }

    fn map_command(&mut self, modes: &str, noremap: bool, args: &str, from_config: bool) -> Result<(), String> {
        let mut a = args.trim_start();
        loop {
            let low = a.to_ascii_lowercase();
            let mut hit = false;
            for flag in ["<silent>", "<buffer>", "<nowait>", "<unique>", "<special>", "<script>"] {
                if low.starts_with(flag) {
                    a = a[flag.len()..].trim_start();
                    hit = true;
                }
            }
            if low.starts_with("<expr>") {
                return Err("E1271: <expr> mappings aren't supported".into());
            }
            if !hit {
                break;
            }
        }
        let (lhs, rhs) = match a.find(|c: char| c.is_whitespace()) {
            Some(i) => (&a[..i], a[i..].trim()),
            None => (a, ""),
        };
        if lhs.is_empty() || rhs.is_empty() {
            let list: Vec<String> = self
                .maps
                .iter()
                .filter(|m| m.modes.chars().any(|c| modes.contains(c)))
                .filter(|m| lhs.is_empty() || m.lhs == parse_keys(lhs, &self.leader))
                .map(|m| format!("{} {} → {}", m.modes, notation(&m.lhs), notation(&m.rhs)))
                .collect();
            self.message = if list.is_empty() { "No mapping found".into() } else { list.join("   ") };
            return Ok(());
        }
        let lhs = parse_keys(lhs, &self.leader);
        let rhs = parse_keys(rhs, &self.leader);
        self.maps.retain(|m| !(m.lhs == lhs && m.modes.chars().any(|c| modes.contains(c))));
        self.maps.push(Mapping { modes: modes.into(), lhs, rhs, noremap, from_config });
        Ok(())
    }

    /// `:set …`. Returns how many options it understood.
    fn set_options(&mut self, args: &str) -> usize {
        let mut known = 0;
        for word in args.split_whitespace() {
            let (w, val) = match word.split_once(['=', ':']) {
                Some((k, v)) => (k.trim_end_matches(['+', '-', '^']), Some(v)),
                None => (word, None),
            };
            let (name, on) = if let Some(n) = w.strip_prefix("no") {
                (n, Some(false))
            } else if let Some(n) = w.strip_prefix("inv").or_else(|| w.strip_suffix('!')) {
                (n, None)
            } else if let Some(n) = w.strip_suffix('?') {
                let v = match n {
                    "ic" | "ignorecase" => Some(self.opts.ignorecase),
                    "scs" | "smartcase" => Some(self.opts.smartcase),
                    "ws" | "wrapscan" => Some(self.opts.wrapscan),
                    "hls" | "hlsearch" => Some(self.hlsearch),
                    _ => None,
                };
                if let Some(v) = v {
                    self.message = format!("{}{n}", if v { "  " } else { "no" });
                    known += 1;
                }
                continue;
            } else {
                (w, Some(true))
            };
            let flag = |cur: bool| on.unwrap_or(!cur);
            match name {
                "ic" | "ignorecase" => self.opts.ignorecase = flag(self.opts.ignorecase),
                "scs" | "smartcase" => self.opts.smartcase = flag(self.opts.smartcase),
                "ws" | "wrapscan" => self.opts.wrapscan = flag(self.opts.wrapscan),
                "hls" | "hlsearch" => self.hlsearch = flag(self.hlsearch),
                "cb" | "clipboard" => {
                    let v = val.unwrap_or("");
                    self.opts.unnamedplus = v.contains("unnamed");
                }
                // harmless editor options from a vimrc: accepted, nothing to do in a chat box
                "nu" | "number" | "rnu" | "relativenumber" | "incsearch" | "is" | "showcmd" | "sc" | "showmode" | "smd"
                | "expandtab" | "et" | "tabstop" | "ts" | "shiftwidth" | "sw" | "softtabstop" | "sts" | "autoindent" | "ai"
                | "smartindent" | "si" | "timeoutlen" | "tm" | "ttimeoutlen" | "ttm" | "mouse" | "encoding" | "enc" => {}
                _ => {
                    if !self.sourcing {
                        self.effects.push(Effect::Ex(format!("set {word}")));
                    }
                    continue;
                }
            }
            known += 1;
        }
        known
    }

    // ---- the user's vimrc ----

    /// Reads the user's config from its first file on: that file and the ones it reads itself
    /// (`:source`, `:runtime`, `require` of its own modules), then what Neovim reads without
    /// being told (`plugin/`, `after/plugin/`). Plugins' own files aren't among them.
    pub fn source_config(&mut self, first: &Path) -> Option<SourceReport> {
        let dir = first.parent()?.to_path_buf();
        // a ~/.vimrc has its other files in ~/.vim (vimfiles on Windows)
        let at_home = first.ends_with(".vimrc") || first.ends_with("_vimrc");
        let root = [".vim", "vimfiles"].map(|d| dir.join(d)).into_iter().find(|d| at_home && d.is_dir()).unwrap_or(dir);
        self.config = Some(Config { root: root.clone(), at: Vec::new(), seen: Vec::new() });
        let rep = self.include(first).map(|mut rep| {
            for d in ["plugin", "after/plugin"] {
                let mut files: Vec<PathBuf> = std::fs::read_dir(root.join(d)).into_iter().flatten().flatten().map(|f| f.path()).collect();
                files.retain(|f| f.extension().is_some_and(|e| e == "lua" || e == "vim"));
                files.sort();
                for f in files {
                    rep.add(self.include(&f).unwrap_or_default());
                }
            }
            rep
        });
        self.config = None;
        rep
    }

    /// Reads one more file of the config, once. None: there's no such file.
    fn include(&mut self, file: &Path) -> Option<SourceReport> {
        let c = self.config.as_mut()?;
        let file = std::fs::canonicalize(file).ok()?;
        if c.seen.contains(&file) || c.seen.len() >= 200 {
            return Some(SourceReport::default());
        }
        if !std::fs::metadata(&file).is_ok_and(|m| m.is_file() && m.len() < 1 << 20) {
            return None;
        }
        let text = String::from_utf8_lossy(&std::fs::read(&file).ok()?).into_owned();
        let lua = file.extension().is_some_and(|e| e == "lua");
        c.seen.push(file.clone());
        c.at.push(file);
        let mut rep = if lua { self.source_lua(&text) } else { self.source_vimscript(&text) };
        if let Some(c) = self.config.as_mut() {
            c.at.pop();
        }
        rep.files += 1;
        Some(rep)
    }

    /// The file a `:source` names.
    fn sourced(&self, name: &str) -> Option<PathBuf> {
        let c = self.config.as_ref()?;
        let name = name.trim().trim_matches(['"', '\'']);
        let home = || std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from);
        let under = |d: PathBuf, rest: &str| d.join(rest.trim_start_matches(['/', '\\']));
        for here in ["<sfile>:p:h", "<sfile>:h", "%:p:h"] {
            if let Some(rest) = name.strip_prefix(here) {
                return Some(under(c.at.last()?.parent()?.to_path_buf(), rest));
            }
        }
        if let Some(rest) = name.strip_prefix('~') {
            return Some(under(home()?, rest));
        }
        if let Some(rest) = name.strip_prefix('$') {
            let n = rest.find(|c: char| !c.is_ascii_alphanumeric() && c != '_').unwrap_or(rest.len());
            let dir = if &rest[..n] == "HOME" { home()? } else { PathBuf::from(std::env::var_os(&rest[..n])?) };
            return Some(under(dir, &rest[n..]));
        }
        // (an absolute one stays as it is)
        Some(c.root.join(name))
    }

    /// The config's own Lua module of this name (a plugin's: None).
    fn lua_module(&self, name: &str) -> Option<PathBuf> {
        let c = self.config.as_ref()?;
        if name.contains("..") || !name.chars().all(|c| c.is_alphanumeric() || "_-./".contains(c)) {
            return None;
        }
        let m = c.root.join("lua").join(name.replace('.', "/").trim_start_matches('/'));
        [m.with_extension("lua"), m.join("init.lua")].into_iter().find(|p| p.is_file())
    }

    /// Reads mappings, `mapleader` and a few options from a vimrc / init.vim. Everything else
    /// (plugins, autocommands, functions, colors) is skipped; a chat box has no use for it.
    pub fn source_vimscript(&mut self, text: &str) -> SourceReport {
        let mut rep = SourceReport::default();
        let was = std::mem::replace(&mut self.sourcing, true);
        let mut in_function = false;
        // a `lua << EOF` block: what ends it, and the Lua in it so far
        let mut in_lua: Option<(String, String)> = None;
        for raw in text.lines() {
            let l = raw.trim().trim_start_matches(':').trim();
            if let Some((end, lua)) = &mut in_lua {
                if l == end {
                    let lua = std::mem::take(lua);
                    in_lua = None;
                    rep.add(self.source_lua(&lua));
                } else {
                    lua.push_str(raw);
                    lua.push('\n');
                }
                continue;
            }
            if l.is_empty() || l.starts_with('"') {
                continue;
            }
            if in_function {
                if l.starts_with("endf") {
                    in_function = false;
                }
                continue;
            }
            if l.starts_with("fu") && l.split_whitespace().next().is_some_and(|w| "function!".starts_with(w.trim_end_matches('!'))) {
                in_function = true;
                rep.skipped += 1;
                continue;
            }
            if let Some(end) = l.strip_prefix("lua").and_then(|r| r.trim_start().strip_prefix("<<")) {
                let end = end.trim().trim_start_matches("trim").trim();
                in_lua = Some((if end.is_empty() { "." } else { end }.to_string(), String::new()));
                continue;
            }
            let word = l.split(|c: char| c.is_whitespace() || c == '!').next().unwrap_or("");
            let bang = l[word.len()..].starts_with('!');
            if let Some((modes, noremap, 0)) = map_cmd(word, bang) {
                let args = l[word.len() + bang as usize..].trim();
                let before = self.maps.len();
                let ok = self.map_command(modes, noremap, args, true).is_ok();
                if ok && self.maps.len() >= before && !args.split_whitespace().nth(1).unwrap_or("").is_empty() {
                    rep.maps += 1;
                } else {
                    rep.skipped += 1;
                }
            } else if word == "let" && l.contains("mapleader") {
                self.let_cmd(l[3..].trim());
                rep.options += 1;
            } else if word == "set" || word == "se" || word == "setglobal" {
                let n = self.set_options(l[word.len()..].trim());
                if n > 0 {
                    rep.options += n;
                } else {
                    rep.skipped += 1;
                }
            } else if word == "lua" {
                rep.add(self.source_lua(&l[3..]));
            } else if matches!(word, "source" | "so" | "luafile" | "runtime" | "ru") {
                let name = l[word.len() + bang as usize..].trim();
                match self.sourced(name).and_then(|f| self.include(&f)) {
                    Some(r) => rep.add(r),
                    None => rep.skipped += 1,
                }
            } else {
                rep.skipped += 1;
            }
        }
        self.sourcing = was;
        self.message.clear();
        rep
    }

    /// The same for an init.lua: `vim.keymap.set(...)`, `vim.api.nvim_set_keymap(...)`,
    /// `vim.g.mapleader = ...` and `vim.opt.<option> = ...`, with plain string arguments, also
    /// under a name the file gives them (`local map = vim.keymap.set`); `vim.cmd` with
    /// Vimscript in it, and `require` of the config's own modules.
    pub fn source_lua(&mut self, text: &str) -> SourceReport {
        let mut rep = SourceReport::default();
        let was = std::mem::replace(&mut self.sourcing, true);
        // statements in file order
        let mut events: Vec<(usize, u8)> = Vec::new();
        for (pat, kind) in lua_names(text) {
            let mut from = 0;
            while let Some(i) = text[from..].find(&pat) {
                let at = from + i;
                from = at + pat.len();
                // part of a longer name, or the function being defined
                let before = &text[..at];
                if before.ends_with(|c: char| c.is_alphanumeric() || c == '_' || c == '.' || c == ':') || before.trim_end().ends_with("function") {
                    continue;
                }
                // skip comments
                let line_start = before.rfind('\n').map_or(0, |x| x + 1);
                let block = before.rfind("--[[").is_some_and(|b| !before[b..].contains("]]"));
                if !text[line_start..at].contains("--") && !block {
                    events.push((from, kind));
                }
            }
        }
        events.sort();
        for (at, kind) in events {
            let tail = &text[at..];
            match kind {
                0 | 1 => {
                    let args = lua_args(tail);
                    let (modes, lhs, rhs, opts) = (args.first(), args.get(1), args.get(2), args.get(3));
                    let (Some(modes), Some(LuaVal::Str(lhs)), Some(LuaVal::Str(rhs))) = (modes, lhs, rhs) else {
                        rep.skipped += 1;
                        continue;
                    };
                    let modes: Vec<String> = match modes {
                        LuaVal::Str(s) => vec![s.clone()],
                        LuaVal::List(v) => v.clone(),
                        LuaVal::Other(_) => {
                            rep.skipped += 1;
                            continue;
                        }
                    };
                    let opt = |k: &str| match opts {
                        Some(LuaVal::Other(o)) => {
                            let o = o.replace(' ', "");
                            if o.contains(&format!("{k}=true")) {
                                Some(true)
                            } else if o.contains(&format!("{k}=false")) {
                                Some(false)
                            } else {
                                None
                            }
                        }
                        _ => None,
                    };
                    if opt("expr") == Some(true) {
                        rep.skipped += 1;
                        continue;
                    }
                    // keymap.set is noremap unless remap = true; nvim_set_keymap the other way round
                    let noremap = if kind == 0 { opt("remap") != Some(true) } else { opt("noremap") == Some(true) };
                    let mut m = String::new();
                    for md in modes {
                        m.push_str(match md.as_str() {
                            "" => "nxo",
                            "n" => "n",
                            "v" | "x" => "x",
                            "o" => "o",
                            "i" => "i",
                            "!" => "i",
                            _ => "",
                        });
                    }
                    if m.is_empty() {
                        rep.skipped += 1;
                        continue;
                    }
                    let lhs = parse_keys(lhs, &self.leader);
                    let rhs = parse_keys(rhs, &self.leader);
                    self.maps.retain(|x| !(x.lhs == lhs && x.modes.chars().any(|c| m.contains(c))));
                    self.maps.push(Mapping { modes: m, lhs, rhs, noremap, from_config: true });
                    rep.maps += 1;
                }
                2 => {
                    let t = tail.trim_start();
                    if let Some(v) = t.strip_prefix('=').map(str::trim_start) {
                        if let Some(LuaVal::Str(s)) = lua_value(v).map(|x| x.0) {
                            self.leader = parse_keys(&s, &[]);
                            rep.options += 1;
                        }
                    }
                }
                // require("x"), require "x", pcall(require, "x")
                4 => {
                    let t = tail.trim_start().trim_start_matches(['(', ',']).trim_start();
                    if let Some((LuaVal::Str(name), _)) = lua_value(t).filter(|_| t.starts_with(['"', '\'', '['])) {
                        if let Some(r) = self.lua_module(&name).and_then(|f| self.include(&f)) {
                            rep.add(r);
                        }
                    }
                }
                // vim.cmd("…"), vim.cmd [[…]]: Vimscript
                5 => {
                    let t = tail.trim_start().trim_start_matches('(').trim_start();
                    if let Some((LuaVal::Str(cmds), _)) = lua_value(t).filter(|_| t.starts_with(['"', '\'', '['])) {
                        rep.add(self.source_vimscript(&cmds));
                    }
                }
                // dofile("…"), vim.cmd.source("…")
                6 => {
                    if let Some(LuaVal::Str(name)) = lua_args(tail).first() {
                        rep.add(self.sourced(name).and_then(|f| self.include(&f)).unwrap_or_default());
                    }
                }
                _ => {
                    let name: String = tail.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
                    let rest = tail[name.len()..].trim_start();
                    let Some(v) = rest.strip_prefix('=').map(str::trim_start) else {
                        // vim.opt.clipboard:append("unnamedplus")
                        if name == "clipboard" && rest.contains("unnamed") {
                            self.opts.unnamedplus = true;
                            rep.options += 1;
                        }
                        continue;
                    };
                    let val = if v.starts_with("true") {
                        Some(true)
                    } else if v.starts_with("false") {
                        Some(false)
                    } else {
                        None
                    };
                    match (name.as_str(), val) {
                        ("ignorecase", Some(b)) => self.opts.ignorecase = b,
                        ("smartcase", Some(b)) => self.opts.smartcase = b,
                        ("wrapscan", Some(b)) => self.opts.wrapscan = b,
                        ("hlsearch", Some(b)) => self.hlsearch = b,
                        ("clipboard", None) => self.opts.unnamedplus = v.contains("unnamed"),
                        _ => continue,
                    }
                    rep.options += 1;
                }
            }
        }
        self.sourcing = was;
        rep
    }
}

/// `pat/rep/flags` of a `:s` (after its delimiter), `\\delim` unescaped.
/// What a `:s` looks for and puts in.
struct SubSpec {
    pat: crate::vimre::Pat,
    /// None: only the pattern is typed so far
    rep: Option<String>,
    global: bool,
}

/// The last visual area, for `\%V`.
#[derive(Clone, Copy, Debug)]
enum Area {
    /// first and last char (inclusive)
    Chars(usize, usize),
    /// lines, columns (end exclusive), to the line ends (`$`)
    Block(usize, usize, usize, usize, bool),
}

impl Area {
    fn inside(&self, b: &[char], p: usize) -> bool {
        match *self {
            Area::Chars(s, e) => p >= s && p <= e,
            Area::Block(l0, l1, c0, c1, dollar) => {
                let l = line_no(b, p.min(b.len()));
                let c = p - ls(b, p.min(b.len()));
                l >= l0 && l <= l1 && c >= c0 && (dollar || c < c1)
            }
        }
    }
}

/// A `:s` being typed, run on a copy of the text.
struct SubPreview {
    /// the replacement is typed (maybe empty): `text` is what Enter will make
    rep: bool,
    text: Vec<char>,
    /// each match: (start, end) in the old text, (start, end) of what replaces it in `text`
    hits: Vec<(usize, usize, usize, usize)>,
}

/// Runs a `:s` over lines `l0..=l1`: the new text and where each match went.
fn sub_run(b: &[char], l0: usize, l1: usize, sp: &SubSpec, area: Option<&Area>) -> (Vec<char>, Vec<(usize, usize, usize, usize)>) {
    let mut out: Vec<char> = Vec::with_capacity(b.len());
    let mut hits = Vec::new();
    let mut s = line_start_n(b, l0);
    out.extend_from_slice(&b[..s]);
    for _ in l0..=l1.min(last_line(b)) {
        let e = le(b, s);
        let line: String = b[s..e].iter().collect();
        // byte offset -> char offset in this line
        let ch = |byte: usize| line[..byte].chars().count();
        let mut last = 0;
        for c in sp.pat.captures(&line) {
            if hits.len() >= 10_000 {
                break;
            }
            let (ms, me) = crate::vimre::Pat::span(&c);
            if ms < last {
                continue;
            }
            let (cs, ce) = (s + ch(ms), s + ch(me));
            let ok_area = |p: usize| area.is_some_and(|a| a.inside(b, p));
            if (sp.pat.vis_start && !ok_area(cs)) || (sp.pat.vis_end && !(ce > cs && ok_area(ce - 1))) {
                continue;
            }
            out.extend(line[last..ms].chars());
            let ns = out.len();
            out.extend(crate::vimre::expand(sp.rep.as_deref().unwrap_or(""), &c).chars());
            hits.push((cs, ce, ns, out.len()));
            last = me;
            if !sp.global {
                break;
            }
        }
        out.extend(line[last..].chars());
        s = e;
        if s < b.len() {
            out.push(b[s]);
            s += 1;
        } else {
            break;
        }
    }
    out.extend_from_slice(&b[s.min(b.len())..]);
    (out, hits)
}

/// A position in the text before a `:s` preview, in the preview.
fn sub_map(hits: &[(usize, usize, usize, usize)], p: usize) -> usize {
    let mut shift = 0isize;
    for &(os, oe, ns, ne) in hits {
        if p >= oe {
            shift = ne as isize - oe as isize;
        } else if p > os {
            return (ns + (p - os)).min(ne);
        } else {
            break;
        }
    }
    (p as isize + shift).max(0) as usize
}

fn split_sub(s: &str, delim: char) -> Vec<String> {
    let mut v = vec![String::new()];
    let mut esc = false;
    for c in s.chars() {
        if esc {
            if c != delim {
                v.last_mut().unwrap().push('\\');
            }
            v.last_mut().unwrap().push(c);
            esc = false;
        } else if c == '\\' {
            esc = true;
        } else if c == delim && v.len() < 3 {
            v.push(String::new());
        } else {
            v.last_mut().unwrap().push(c);
        }
    }
    v
}

fn case(c: char, op: char) -> char {
    match op {
        'u' => c.to_lowercase().next().unwrap_or(c),
        'U' => c.to_uppercase().next().unwrap_or(c),
        _ if c.is_uppercase() => c.to_lowercase().next().unwrap_or(c),
        _ => c.to_uppercase().next().unwrap_or(c),
    }
}

fn unescape_vim(s: &str) -> String {
    let mut out = String::new();
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('e') => out.push_str("<Esc>"),
                Some('<') => out.push('<'),
                Some(o) => out.push(o),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

// ------------------------------------------------------------------ a little Lua

#[derive(Clone, Debug, PartialEq)]
enum LuaVal {
    Str(String),
    List(Vec<String>),
    Other(String),
}

/// One Lua value at the start of `s`: a string literal, a table of strings, or anything else
/// (up to the next top-level `,` or `)`). Returns it and how many bytes it took.
fn lua_value(s: &str) -> Option<(LuaVal, usize)> {
    let b = s.as_bytes();
    match b.first()? {
        q @ (b'"' | b'\'') => {
            let mut out = String::new();
            let mut i = 1;
            let chars: Vec<(usize, char)> = s.char_indices().collect();
            let mut k = 1;
            while k < chars.len() {
                let (bi, c) = chars[k];
                if c == '\\' {
                    if let Some(&(_, n)) = chars.get(k + 1) {
                        out.push(match n {
                            'n' => '\n',
                            't' => '\t',
                            o => o,
                        });
                    }
                    k += 2;
                    continue;
                }
                if c as u32 == *q as u32 {
                    i = bi + 1;
                    return Some((LuaVal::Str(out), i));
                }
                out.push(c);
                k += 1;
            }
            let _ = i;
            None
        }
        b'[' if s.starts_with("[[") => {
            let end = s[2..].find("]]")?;
            Some((LuaVal::Str(s[2..2 + end].to_string()), end + 4))
        }
        _ => {
            // a table or anything else: up to the matching close at depth 0
            let mut depth = 0i32;
            let mut in_str: Option<char> = None;
            for (i, c) in s.char_indices() {
                if let Some(q) = in_str {
                    if c == q {
                        in_str = None;
                    }
                    continue;
                }
                match c {
                    '"' | '\'' => in_str = Some(c),
                    '{' | '(' | '[' => depth += 1,
                    '}' | ']' => depth -= 1,
                    ')' if depth == 0 => return Some((classify(&s[..i]), i)),
                    ')' => depth -= 1,
                    ',' if depth == 0 => return Some((classify(&s[..i]), i)),
                    _ => {}
                }
            }
            None
        }
    }
}

fn classify(s: &str) -> LuaVal {
    let t = s.trim();
    if t.starts_with('{') && t.ends_with('}') {
        let inner = &t[1..t.len() - 1];
        let mut v = Vec::new();
        let mut rest = inner.trim_start();
        let mut strings_only = true;
        while !rest.is_empty() {
            match lua_value(rest) {
                Some((LuaVal::Str(x), n)) => {
                    v.push(x);
                    rest = rest[n..].trim_start().trim_start_matches(',').trim_start();
                }
                _ => {
                    strings_only = false;
                    break;
                }
            }
        }
        if strings_only {
            return LuaVal::List(v);
        }
    }
    LuaVal::Other(t.to_string())
}

/// What a Lua config calls to set keys and options, each with what it is (`Vim::source_lua`):
/// Neovim's own names, and the names this file gives them.
fn lua_names(text: &str) -> Vec<(String, u8)> {
    let own = [("vim.keymap.set(", 0u8), ("vim.api.nvim_set_keymap(", 1), ("vim.g.mapleader", 2), ("vim.opt.", 3), ("vim.o.", 3), ("require", 4), ("vim.cmd", 5), ("dofile(", 6), ("vim.cmd.source(", 6)];
    let mut v: Vec<(String, u8)> = own.iter().map(|(p, k)| (p.to_string(), *k)).collect();
    let mut add = |name: &str, end: &str, kind: u8| {
        let pat = format!("{name}{end}");
        if !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_') && !v.iter().any(|x| x.0 == pat) {
            v.push((pat, kind));
        }
    };
    let mut rest = text;
    while let Some(i) = rest.find("local ") {
        rest = &rest[i + 6..];
        // local function map(mode, lhs, rhs, opts) … vim.keymap.set(…)
        if let Some((name, after)) = rest.strip_prefix("function ").and_then(|f| f.split_once('(')) {
            let (params, body) = after.split_once(')').unwrap_or((after, ""));
            let body = &body[..body.char_indices().nth(600).map_or(body.len(), |x| x.0)];
            if params.split(',').count() >= 3 && params.trim_start().starts_with('m') && (body.contains("keymap.set(") || body.contains("nvim_set_keymap(")) {
                add(name.trim(), "(", 0);
            }
            continue;
        }
        let line = rest.lines().next().unwrap_or("");
        let Some((name, value)) = line.split_once('=') else { continue };
        let value = value.split("--").next().unwrap_or("").trim().trim_end_matches(';');
        match value {
            "vim.keymap.set" => add(name.trim(), "(", 0),
            "vim.keymap" => add(name.trim(), ".set(", 0),
            "vim.api.nvim_set_keymap" => add(name.trim(), "(", 1),
            "vim.api" => add(name.trim(), ".nvim_set_keymap(", 1),
            "vim.g" => add(name.trim(), ".mapleader", 2),
            "vim.opt" | "vim.o" => add(name.trim(), ".", 3),
            "vim.cmd" => add(name.trim(), "", 5),
            _ => {}
        }
    }
    v
}

/// The arguments of a call, `s` being what follows its `(`.
fn lua_args(s: &str) -> Vec<LuaVal> {
    let mut out = Vec::new();
    let mut rest = s.trim_start();
    while !rest.is_empty() && !rest.starts_with(')') {
        let Some((v, n)) = lua_value(rest) else { break };
        out.push(v);
        rest = rest[n..].trim_start();
        if let Some(r) = rest.strip_prefix(',') {
            rest = r.trim_start();
        } else {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(v: &mut Vim, t: &mut String, c: &mut usize, a: &mut usize, k: &str) -> Out {
        let (ctrl, k2) = match k.strip_prefix("C-") {
            Some(x) => (true, x),
            None => (false, k),
        };
        let (shift, k3) = match k2 {
            "S-CR" => (true, "\n"),
            "CR" => (false, "\n"),
            "Esc" => (false, "\u{1b}"),
            "BS" => (false, "\u{8}"),
            x => (false, x),
        };
        let o = v.key(t, k3, *c, *a, ctrl, shift, false);
        if o.handled {
            *t = o.text.clone();
            *c = o.cursor;
            *a = o.anchor;
        } else if v.mode() == Mode::Insert && k3.chars().count() == 1 && !ctrl {
            // the text field types it
            let ch = k3.chars().next().unwrap();
            let at = (*c).min(t.len());
            match ch {
                '\u{8}' => {
                    if at > 0 {
                        let prev = t[..at].chars().last().unwrap().len_utf8();
                        t.replace_range(at - prev..at, "");
                        *c = at - prev;
                    }
                }
                '\n' if !shift => {}
                ch if !ch.is_control() || ch == '\n' => {
                    t.insert(at, ch);
                    *c = at + ch.len_utf8();
                }
                _ => {}
            }
            *a = *c;
        }
        o
    }

    /// Runs keys from normal mode at char `at`; returns (text, cursor char, mode).
    fn run(text: &str, at: usize, keys: &[&str]) -> (String, usize, Mode) {
        let mut v = Vim::default();
        v.mode = Mode::Normal;
        let mut t = text.to_string();
        let mut c = byte_of(&t.chars().collect::<Vec<_>>(), at);
        let mut a = c;
        for k in keys {
            key(&mut v, &mut t, &mut c, &mut a, k);
        }
        (t.clone(), char_of(&t, c), v.mode())
    }

    fn typed(s: &str) -> Vec<&str> {
        // one key per char, `<Esc>`-style names kept whole
        let mut v = Vec::new();
        let mut i = 0;
        while i < s.len() {
            if s[i..].starts_with('<') {
                if let Some(j) = s[i..].find('>') {
                    let name = &s[i + 1..i + j];
                    v.push(match name {
                        "Esc" => "Esc",
                        "CR" => "CR",
                        "S-CR" => "S-CR",
                        "BS" => "BS",
                        "C-r" => "C-r",
                        "C-a" => "C-a",
                        "C-w" => "C-w",
                        _ => &s[i..i + j + 1],
                    });
                    i += j + 1;
                    continue;
                }
            }
            let ch = s[i..].chars().next().unwrap();
            v.push(&s[i..i + ch.len_utf8()]);
            i += ch.len_utf8();
        }
        v
    }

    #[test]
    fn resume_where_typing() {
        // Esc, Esc out of the box: back in insert mode where the typing was
        let mut v = Vim::default();
        let (mut t, mut c, mut a) = (String::new(), 0, 0);
        for k in ["h", "e", "y", "Esc", "Esc"] {
            key(&mut v, &mut t, &mut c, &mut a, k);
        }
        assert_eq!(v.mode(), Mode::Normal);
        let at = v.leave(&t, c);
        assert_eq!(at.mode, Mode::Insert);
        assert_eq!(at.cur, 3);
        // a move in normal mode after it: normal mode, where the caret is
        key(&mut v, &mut t, &mut c, &mut a, "0");
        assert_eq!(v.leave(&t, c).mode, Mode::Normal);
        // a visual selection comes back as it was
        for k in ["v", "l"] {
            key(&mut v, &mut t, &mut c, &mut a, k);
        }
        let at = v.leave(&t, c);
        let mut w = Vim::default();
        let o = w.come_back(&t, Some(at));
        assert_eq!((o.mode, o.anchor, o.cursor), (Mode::Visual, 0, 1));
        // a visual block: drawn by the app (marks)
        for k in ["Esc", "C-v", "l"] {
            key(&mut v, &mut t, &mut c, &mut a, k);
        }
        let o = w.come_back(&t, Some(v.leave(&t, c)));
        assert_eq!(o.mode, Mode::VisualBlock);
        assert!(!o.marks.is_empty());
        // nothing kept: insert mode after the text
        let o = w.come_back(&t, None);
        assert_eq!((o.mode, o.cursor), (Mode::Insert, 3));
    }

    #[test]
    fn visual_block() {
        assert_eq!(run("abc\ndef\nghi", 0, &["C-v", "j", "l", "d"]).0, "c\nf\nghi");
        assert_eq!(run("abc\ndef\nghi", 1, &["C-v", "j", "j", "r", "*"]).0, "a*c\nd*f\ng*i");
        assert_eq!(run("abc\ndef\nghi", 0, &["C-v", "j", "I", "X", "Y", "Esc"]).0, "XYabc\nXYdef\nghi");
        assert_eq!(run("ab\nlonger\nx", 0, &["C-v", "j", "j", "$", "A", "!", "Esc"]).0, "ab!\nlonger!\nx!");
        // A pads short lines to the block's right edge
        assert_eq!(run("abcd\nx", 1, &["C-v", "l", "j", "A", "|", "Esc"]).0, "abc|d\nx  |");
        assert_eq!(run("abc\ndef", 0, &["C-v", "j", "y", "$", "p"]).0, "abca\ndefd");
        assert_eq!(run("abc\ndef", 0, &["C-v", "j", "l", "c", "Z", "Esc"]).0, "Zc\nZf");
        assert_eq!(run("abc\ndef", 0, &["C-v", "j", "l", "~"]).0, "ABc\nDEf");
        // O: the other corner on the same line
        let (_, at, m) = run("abc\ndef", 0, &["C-v", "j", "l", "O"]);
        assert_eq!((at, m), (4, Mode::VisualBlock));
        // v / V / Ctrl+V switch between the visual modes
        assert_eq!(run("abc", 0, &["C-v", "v"]).2, Mode::Visual);
        assert_eq!(run("abc", 0, &["v", "C-v"]).2, Mode::VisualBlock);
        assert_eq!(run("abc", 0, &["C-v", "C-v"]).2, Mode::Normal);
        // what the app draws: per line (lines down, first col, end col) from the cursor
        let mut v = Vim::default();
        v.mode = Mode::Normal;
        let (mut t, mut c, mut a) = ("abc\nd\nghi".to_string(), 0, 0);
        key(&mut v, &mut t, &mut c, &mut a, "C-v");
        key(&mut v, &mut t, &mut c, &mut a, "l");
        key(&mut v, &mut t, &mut c, &mut a, "j");
        let o = key(&mut v, &mut t, &mut c, &mut a, "j");
        assert_eq!(o.marks, vec![(-2, -1, 1, 0), (-1, -1, 0, 0), (0, -1, 1, 0)]);
    }

    #[test]
    fn replace_mode() {
        let (t, at, m) = run("abcd", 1, &["R", "X", "Y", "Esc"]);
        assert_eq!((t.as_str(), at, m), ("aXYd", 2, Mode::Normal));
        assert_eq!(run("ab", 1, &["R", "X", "Y", "Z", "Esc"]).0, "aXYZ");
        assert_eq!(run("abcd", 0, &["R", "X", "Y", "Esc", "u"]).0, "abcd");
    }

    #[test]
    fn dd_on_an_empty_line() {
        let mut v = Vim::default();
        v.mode = Mode::Normal;
        let (mut t, mut c, mut a) = ("abc\n\nb".to_string(), 0, 0);
        for k in ["y", "y", "j", "d"] {
            key(&mut v, &mut t, &mut c, &mut a, k);
        }
        let o = key(&mut v, &mut t, &mut c, &mut a, "d");
        // a blank line goes without touching the registers or the clipboard
        assert_eq!(t, "abc\nb");
        assert!(o.effects.is_empty());
        key(&mut v, &mut t, &mut c, &mut a, "p");
        assert_eq!(t, "abc\nb\nabc");
        // a named register still gets it
        for k in ["\"", "a", "d", "d"] {
            key(&mut v, &mut t, &mut c, &mut a, k);
        }
        assert!(v.regs.contains_key(&'a'));
    }

    #[test]
    fn substitute_preview() {
        let mut v = Vim::default();
        v.mode = Mode::Normal;
        let (mut t, mut c, mut a) = ("add\nbad dd".to_string(), 0, 0);
        let mut o = key(&mut v, &mut t, &mut c, &mut a, ":");
        for k in ["%", "s", "/", "d"] {
            o = key(&mut v, &mut t, &mut c, &mut a, k);
        }
        // the pattern alone: what it matches, the first on each line without g
        assert_eq!(o.marks, vec![(0, 1, 2, 1), (1, 2, 3, 1)]);
        assert_eq!(t, "add\nbad dd");
        // the second / : the text as it will be (the matches gone)
        o = key(&mut v, &mut t, &mut c, &mut a, "/");
        assert_eq!(t, "ad\nba dd");
        assert!(o.marks.is_empty());
        o = key(&mut v, &mut t, &mut c, &mut a, "a");
        assert_eq!(t, "aad\nbaa dd");
        assert_eq!(o.marks, vec![(0, 1, 2, 1), (1, 2, 3, 1)]);
        for k in ["/", "g"] {
            o = key(&mut v, &mut t, &mut c, &mut a, k);
        }
        assert_eq!(t, "aaa\nbaa aa");
        assert_eq!(o.marks.len(), 5);
        o = key(&mut v, &mut t, &mut c, &mut a, "CR");
        assert!(o.marks.is_empty());
        assert_eq!(t, "aaa\nbaa aa");
        assert_eq!(o.anchor, o.cursor);
        // Esc puts the text back
        for k in [":", "s", "/", "a", "/", "x"] {
            key(&mut v, &mut t, &mut c, &mut a, k);
        }
        assert_eq!(t, "xaa\nbaa aa");
        key(&mut v, &mut t, &mut c, &mut a, "Esc");
        assert_eq!(t, "aaa\nbaa aa");
        // only the lines in the range
        for k in ["u", "j", ":", "s", "/", "a", "/", "o", "/", "g"] {
            key(&mut v, &mut t, &mut c, &mut a, k);
        }
        assert_eq!(t, "add\nbod dd");
    }

    #[test]
    fn patterns_and_visual_area() {
        let mut v = Vim::default();
        v.mode = Mode::Normal;
        // \%V: only inside the block (columns 1-2 of both lines)
        let (mut t, mut c, mut a) = ("aaaa\naaaa".to_string(), 0, 0);
        for k in ["l", "C-v", "j", "l", ":"] {
            key(&mut v, &mut t, &mut c, &mut a, k);
        }
        for k in "s/\\%Va/d/g".chars() {
            key(&mut v, &mut t, &mut c, &mut a, &k.to_string());
        }
        key(&mut v, &mut t, &mut c, &mut a, "CR");
        assert_eq!(t, "adda\nadda");
        // groups and case in the replacement
        let (mut t, mut c, mut a) = ("hello world".to_string(), 0, 0);
        for k in ":s/\\(\\w\\+\\) \\(\\w\\+\\)/\\u\\2 \\1/".chars() {
            key(&mut v, &mut t, &mut c, &mut a, &k.to_string());
        }
        key(&mut v, &mut t, &mut c, &mut a, "CR");
        assert_eq!(t, "World hello");
        // a regex search
        let (mut t, mut c, mut a) = ("ab 12 cd 345".to_string(), 0, 0);
        for k in ["/", "\\", "d", "\\", "+", "CR", "n"] {
            key(&mut v, &mut t, &mut c, &mut a, k);
        }
        assert_eq!(c, 9);
        // a bad pattern says so and changes nothing
        let (mut t, mut c, mut a) = ("abc".to_string(), 0, 0);
        for k in ":s/\\(a/x/".chars() {
            key(&mut v, &mut t, &mut c, &mut a, &k.to_string());
        }
        assert_eq!(t, "abc");
        let o = key(&mut v, &mut t, &mut c, &mut a, "CR");
        assert!(o.message.starts_with("E54"), "{}", o.message);
    }

    #[test]
    fn command_line_edits_like_a_field() {
        let mut v = Vim::default();
        v.mode = Mode::Normal;
        let (mut t, mut c, mut a) = ("x".to_string(), 0, 0);
        let left = char::from(Key::LeftArrow).to_string();
        let right = char::from(Key::RightArrow).to_string();
        let home = char::from(Key::Home).to_string();
        let k = |v: &mut Vim, t: &mut String, c: &mut usize, a: &mut usize, key: &str, ctrl: bool| v.key(&t.clone(), key, *c, *a, ctrl, false, false);
        for ch in [":", "s", "/", "f", "o", "o", "/", "b", "a", "r"] {
            key(&mut v, &mut t, &mut c, &mut a, ch);
        }
        // Ctrl+Left: back over "bar", then over the "/"
        let o = k(&mut v, &mut t, &mut c, &mut a, &left, true);
        assert_eq!(o.cmdline_cursor, 1 + 6);
        let o = k(&mut v, &mut t, &mut c, &mut a, &left, true);
        assert_eq!(o.cmdline_cursor, 1 + 5);
        // typed at the cursor
        let o = k(&mut v, &mut t, &mut c, &mut a, "x", false);
        assert_eq!((o.cmdline.as_str(), o.cmdline_cursor), (":s/foox/bar", 1 + 6));
        // Ctrl+Backspace: the word before it
        let o = k(&mut v, &mut t, &mut c, &mut a, "\u{8}", true);
        assert_eq!((o.cmdline.as_str(), o.cmdline_cursor), (":s//bar", 1 + 2));
        // Home, Delete, Right, Ctrl+Right over "/" and then "bar"
        k(&mut v, &mut t, &mut c, &mut a, &home, false);
        let o = k(&mut v, &mut t, &mut c, &mut a, "\u{7f}", false);
        assert_eq!((o.cmdline.as_str(), o.cmdline_cursor), ("://bar", 1));
        k(&mut v, &mut t, &mut c, &mut a, &right, false);
        k(&mut v, &mut t, &mut c, &mut a, &right, true);
        let o = k(&mut v, &mut t, &mut c, &mut a, &right, true);
        assert_eq!(o.cmdline_cursor, 1 + 5);
        // Ctrl+U: all before the cursor
        let o = k(&mut v, &mut t, &mut c, &mut a, "u", true);
        assert_eq!((o.cmdline.as_str(), o.cmdline_cursor), (":", 1));
    }

    #[test]
    fn command_history_as_in_vim() {
        let mut v = Vim::default();
        v.mode = Mode::Normal;
        let saved = std::rc::Rc::new(std::cell::RefCell::new(0));
        let s2 = saved.clone();
        v.on_history = Some(Box::new(move |h| *s2.borrow_mut() = h.len()));
        let (mut t, mut c, mut a) = ("foo bar fizz".to_string(), 0, 0);
        let up = char::from(Key::UpArrow).to_string();
        let down = char::from(Key::DownArrow).to_string();
        for line in ["foo", "bar", "fizz", "foo"] {
            key(&mut v, &mut t, &mut c, &mut a, "/");
            for ch in line.chars() {
                key(&mut v, &mut t, &mut c, &mut a, &ch.to_string());
            }
            key(&mut v, &mut t, &mut c, &mut a, "CR");
        }
        // run again, it moves to the newest: bar, fizz, foo
        assert_eq!(*saved.borrow(), 3);
        key(&mut v, &mut t, &mut c, &mut a, "/");
        key(&mut v, &mut t, &mut c, &mut a, "f");
        // the arrows: only the lines starting with "f"
        assert_eq!(key(&mut v, &mut t, &mut c, &mut a, &up).cmdline, "/foo");
        assert_eq!(key(&mut v, &mut t, &mut c, &mut a, &up).cmdline, "/fizz");
        assert_eq!(key(&mut v, &mut t, &mut c, &mut a, &up).cmdline, "/fizz");
        assert_eq!(key(&mut v, &mut t, &mut c, &mut a, &down).cmdline, "/foo");
        // past the newest: what was typed
        assert_eq!(key(&mut v, &mut t, &mut c, &mut a, &down).cmdline, "/f");
        // Ctrl+P: any line
        key(&mut v, &mut t, &mut c, &mut a, "BS");
        assert_eq!(key(&mut v, &mut t, &mut c, &mut a, "C-p").cmdline, "/foo");
        assert_eq!(key(&mut v, &mut t, &mut c, &mut a, "C-p").cmdline, "/fizz");
        assert_eq!(key(&mut v, &mut t, &mut c, &mut a, "C-p").cmdline, "/bar");
    }

    #[test]
    fn colon_keeps_the_selection() {
        let mut v = Vim::default();
        v.mode = Mode::Normal;
        let (mut t, mut c, mut a) = ("hello world\nhi".to_string(), 0, 0);
        for k in ["v", "e"] {
            key(&mut v, &mut t, &mut c, &mut a, k);
        }
        let o = key(&mut v, &mut t, &mut c, &mut a, ":");
        assert_eq!(o.mode, Mode::Cmdline);
        assert_eq!(o.cmdline, ":'<,'>");
        assert_eq!((a, c), (0, 5));
        for k in ["s", "/", "l", "/", "L", "/", "g"] {
            key(&mut v, &mut t, &mut c, &mut a, k);
        }
        // the range is the selection's lines; the selection follows the preview
        assert_eq!(t, "heLLo worLd\nhi");
        assert_eq!((a, c), (0, 5));
        let o = key(&mut v, &mut t, &mut c, &mut a, "Esc");
        assert_eq!(o.mode, Mode::Normal);
        assert_eq!(t, "hello world\nhi");
        assert_eq!(a, c);
        // a block stays drawn
        for k in ["0", "C-v", "j", ":"] {
            key(&mut v, &mut t, &mut c, &mut a, k);
        }
        let o = key(&mut v, &mut t, &mut c, &mut a, "s");
        assert_eq!(o.marks.iter().filter(|m| m.3 == 0).count(), 2);
    }

    #[test]
    fn terminal_style_copy_and_paste() {
        let clip = std::rc::Rc::new(std::cell::RefCell::new(String::from("XY")));
        let mut v = Vim::default();
        let c2 = clip.clone();
        v.clipboard = Some(Box::new(move || Some(c2.borrow().clone())));
        v.mode = Mode::Normal;
        let t = "hello world";
        // normal: before the cursor
        let o = v.key(t, "V", 6, 6, true, true, false);
        assert_eq!(o.text, "hello XYworld");
        // visual: copies the selection (the effect), Ctrl+V alone is visual block
        let mut v = Vim::default();
        v.mode = Mode::Normal;
        let o = v.key(t, "v", 0, 0, false, false, false);
        let o = v.key(&o.text, "e", o.cursor, o.anchor, false, false, false);
        let o = v.key(&o.text, "C", o.cursor, o.anchor, true, true, false);
        assert_eq!(o.effects, vec![Effect::Copy("hello".into())]);
        let o = v.key(&o.text, "\u{1b}", o.cursor, o.anchor, false, false, false);
        let o = v.key(&o.text, "v", o.cursor, o.anchor, true, false, false);
        assert_eq!(o.mode, Mode::VisualBlock);
        // insert: Ctrl+V and Ctrl+Shift+V paste, Ctrl+Q types the next key as it is
        let mut v = Vim::default();
        let c3 = clip.clone();
        v.clipboard = Some(Box::new(move || Some(c3.borrow().clone())));
        let o = v.key("ab", "v", 1, 1, true, true, false);
        assert_eq!((o.text.as_str(), o.cursor), ("aXYb", 3));
        let o = v.key("ab", "v", 1, 1, true, false, false);
        assert_eq!((o.text.as_str(), o.cursor), ("aXYb", 3));
        let o = v.key("ab", "q", 1, 1, true, false, false);
        assert!(o.handled);
        let o = v.key(&o.text, "\t", 1, 1, false, false, false);
        assert_eq!(o.text, "a\tb");
    }

    #[test]
    fn pressing_ctrl_itself_does_nothing() {
        // the text field hears Ctrl (and Shift, Alt…) go down on their own first, with the
        // Ctrl modifier already set: that was Ctrl+Q, and ate the key after it
        let clip = std::rc::Rc::new(std::cell::RefCell::new(String::from("XY")));
        let mut v = Vim::default();
        let c2 = clip.clone();
        v.clipboard = Some(Box::new(move || Some(c2.borrow().clone())));
        for m in ["\u{10}", "\u{11}", "\u{12}", "\u{16}", "\u{17}"] {
            let o = v.key("ab", m, 1, 1, true, false, false);
            assert!(!o.handled, "{m:?}");
        }
        let o = v.key("ab", "\u{11}", 1, 1, true, false, false);
        assert!(!o.handled);
        let o = v.key("ab", "v", 1, 1, true, false, false);
        assert_eq!((o.text.as_str(), o.cursor), ("aXYb", 3));
        // Ctrl+Backspace: the text field's own, a word back, the first time
        let o = v.key("hello world", "\u{11}", 11, 11, true, false, false);
        assert!(!o.handled);
        let o = v.key("hello world", "\u{8}", 11, 11, true, false, false);
        assert!(!o.handled && o.mode == Mode::Insert);
    }

    #[test]
    fn motions_and_operators() {
        assert_eq!(run("hello world foo", 0, &["w"]).1, 6);
        assert_eq!(run("hello world foo", 0, &["e"]).1, 4);
        assert_eq!(run("hello world foo", 0, &["2", "w"]).1, 12);
        assert_eq!(run("hello world foo", 12, &["b"]).1, 6);
        assert_eq!(run("hello world foo", 0, &["$"]).1, 14);
        assert_eq!(run("hello world foo", 0, &["d", "w"]).0, "world foo");
        assert_eq!(run("hello world foo", 0, &["c", "w"]), (" world foo".into(), 0, Mode::Insert));
        assert_eq!(run("hello world foo", 7, &["d", "i", "w"]).0, "hello  foo");
        assert_eq!(run("hello world foo", 7, &["d", "a", "w"]).0, "hello foo");
        assert_eq!(run("say (a, b) now", 6, &["c", "i", "("]).0, "say () now");
        assert_eq!(run("say \"hi there\" ok", 1, &["d", "i", "\""]).0, "say \"\" ok");
        assert_eq!(run("hello world", 0, &["f", "o"]).1, 4);
        assert_eq!(run("hello world", 0, &["f", "o", ";"]).1, 7);
        assert_eq!(run("hello world", 0, &["t", "w"]).1, 5);
        assert_eq!(run("hello world", 0, &["d", "t", "w"]).0, "world");
        assert_eq!(run("hello world", 3, &["D"]).0, "hel");
        assert_eq!(run("hello", 0, &["x", "p"]).0, "ehllo");
        assert_eq!(run("hello", 0, &["d", "d"]).0, "");
        assert_eq!(run("hello", 0, &["y", "y", "P"]).0, "hello\nhello");
        assert_eq!(run("hello", 0, &["~", "~"]).0, "HEllo");
        assert_eq!(run("hello", 0, &["r", "j"]).0, "jello");
        assert_eq!(run("hello world", 0, &["d", "w", "u"]).0, "hello world");
        assert_eq!(run("hello world", 0, &["d", "w", "u", "C-r"]).0, "world");
        assert_eq!(run("hello world", 0, &["v", "e", "d"]).0, " world");
        assert_eq!(run("hello world", 0, &["v", "i", "w", "U"]).0, "HELLO world");
        assert_eq!(run("héllo wörld", 0, &["w", "x"]).0, "héllo örld");
        assert_eq!(run("hello world", 0, &["g", "U", "i", "w"]).0, "HELLO world");
        assert_eq!(run("x 41 y", 0, &["C-a"]).0, "x 42 y");
        assert_eq!(run("x 41 y", 0, &["5", "C-x"]).0, "x 36 y");
    }

    #[test]
    fn enter_in_a_plain_text_box_is_a_new_line() {
        let mut v = Vim { editor: true, ..Vim::default() };
        // not sent: left to the text box, which adds the line itself
        let o = v.key("ab", "\n", 2, 2, false, false, false);
        assert!(!o.handled && o.text == "ab", "{:?}", o.text);
        // normal mode: down a line
        v.key("ab\ncd", "\u{1b}", 1, 1, false, false, false);
        let o = v.key("ab\ncd", "\n", 1, 1, false, false, false);
        assert_eq!((o.text.as_str(), o.cursor), ("ab\ncd", 3));
        let mut m = Vim::default();
        let o = m.key("ab", "\n", 2, 2, false, false, false);
        assert_eq!(o.text, "", "the message box sends");
    }

    #[test]
    fn lines() {
        let t = "one\ntwo\nthree";
        assert_eq!(run(t, 0, &["j"]).1, 4);
        assert_eq!(run(t, 2, &["j", "j"]).1, 10);
        assert_eq!(run(t, 0, &["G"]).1, 8);
        assert_eq!(run(t, 9, &["g", "g"]).1, 0);
        assert_eq!(run(t, 0, &["d", "d"]).0, "two\nthree");
        assert_eq!(run(t, 4, &["d", "j"]).0, "one");
        assert_eq!(run(t, 9, &["d", "d"]).0, "one\ntwo");
        assert_eq!(run(t, 0, &["y", "y", "j", "p"]).0, "one\ntwo\none\nthree");
        assert_eq!(run(t, 0, &["J"]).0, "one two\nthree");
        assert_eq!(run(t, 0, &["3", "J"]).0, "one two three");
        assert_eq!(run(t, 0, &["o", "x", "Esc"]).0, "one\nx\ntwo\nthree");
        assert_eq!(run(t, 4, &["V", "j", "d"]).0, "one");
        assert_eq!(run(t, 0, &["$"]).1, 2);
        assert_eq!(run(t, 0, &["d", "G"]).0, "");
        assert_eq!(run("a\n\nb\nc\n\nd", 3, &["d", "i", "p"]).0, "a\n\n\nd");
    }

    #[test]
    fn enter_sends_waiting_files_with_an_empty_box() {
        let mut v = Vim::default();
        let (mut t, mut c, mut a) = (String::new(), 0, 0);
        // nothing typed and nothing waiting: Enter sends nothing
        let o = key(&mut v, &mut t, &mut c, &mut a, "CR");
        assert!(o.effects.is_empty());
        // a file waits: Enter sends it (in insert and in normal mode)
        v.files_waiting = true;
        let o = key(&mut v, &mut t, &mut c, &mut a, "CR");
        assert_eq!(o.effects, vec![Effect::Send(String::new())]);
        key(&mut v, &mut t, &mut c, &mut a, "Esc");
        let o = key(&mut v, &mut t, &mut c, &mut a, "CR");
        assert_eq!(o.effects, vec![Effect::Send(String::new())]);
    }

    #[test]
    fn insert_send_and_newlines() {
        let mut v = Vim::default();
        let (mut t, mut c, mut a) = (String::new(), 0, 0);
        // typing goes to the text field (not handled), Shift+Enter is a newline there too
        for k in typed("hi<S-CR>there") {
            let o = key(&mut v, &mut t, &mut c, &mut a, k);
            assert!(!o.handled, "{k}");
        }
        assert_eq!(t, "hi\nthere");
        key(&mut v, &mut t, &mut c, &mut a, "Esc");
        assert_eq!(v.mode(), Mode::Normal);
        key(&mut v, &mut t, &mut c, &mut a, "k");
        assert_eq!(char_of(&t, c), 1);
        // Enter in normal mode sends and empties the box
        let o = key(&mut v, &mut t, &mut c, &mut a, "CR");
        assert_eq!(o.effects, vec![Effect::Send("hi\nthere".into())]);
        assert_eq!((t.as_str(), v.mode()), ("", Mode::Insert));
    }

    #[test]
    fn dot_repeat() {
        assert_eq!(run("a b c d", 0, &["d", "w", "."]).0, "c d");
        assert_eq!(run("x", 0, &typed("A!<Esc>..")).0, "x!!!");
        assert_eq!(run("one\ntwo", 0, &typed("cwONE<Esc>j0.")).0, "ONE\nONE");
    }

    #[test]
    fn macros() {
        let mut v = Vim::default();
        v.mode = Mode::Normal;
        let (mut t, mut c, mut a) = ("a1\na2\na3\na4".to_string(), 0, 0);
        for k in typed("qqA!<Esc>jq") {
            key(&mut v, &mut t, &mut c, &mut a, k);
        }
        assert_eq!(v.registers(), vec![('q', "A!<Esc>j".to_string())]);
        for k in typed("2@q@@") {
            key(&mut v, &mut t, &mut c, &mut a, k);
        }
        assert_eq!(t, "a1!\na2!\na3!\na4!");
        // a macro stored as text (persistent macros from the settings)
        v.set_register('w', "0iX<Esc>");
        for k in typed("gg@w") {
            key(&mut v, &mut t, &mut c, &mut a, k);
        }
        assert_eq!(t, "Xa1!\na2!\na3!\na4!");
    }

    #[test]
    fn search_and_ex() {
        let t = "foo bar\nbaz foo\nqux";
        assert_eq!(run(t, 0, &typed("/foo<CR>")).1, 12);
        assert_eq!(run(t, 0, &typed("/foo<CR>n")).1, 0);
        assert_eq!(run(t, 0, &typed("*")).1, 12);
        assert_eq!(run(t, 0, &typed(":%s/foo/X/g<CR>")).0, "X bar\nbaz X\nqux");
        assert_eq!(run(t, 0, &typed(":s/o/0/g<CR>")).0, "f00 bar\nbaz foo\nqux");
        assert_eq!(run(t, 0, &typed(":2d<CR>")).0, "foo bar\nqux");
        assert_eq!(run(t, 0, &typed(":m$<CR>")).0, "baz foo\nqux\nfoo bar");
        assert_eq!(run(t, 0, &typed(":3<CR>")).1, 16);
        assert_eq!(run(t, 0, &typed(":%norm A;<CR>")).0, "foo bar;\nbaz foo;\nqux;");
        assert_eq!(run("c\nb\na", 0, &typed(":sort<CR>")).0, "a\nb\nc");
        assert_eq!(run(t, 0, &typed("Vj:s/a/A/g<CR>")).0, "foo bAr\nbAz foo\nqux");
        // app commands come back as effects
        let mut v = Vim::default();
        v.mode = Mode::Normal;
        let (mut tt, mut c, mut a) = (String::new(), 0, 0);
        let mut last = None;
        for k in typed(":theme Frost<CR>") {
            last = Some(key(&mut v, &mut tt, &mut c, &mut a, k));
        }
        assert_eq!(last.unwrap().effects, vec![Effect::Ex("theme Frost".into())]);
    }

    #[test]
    fn mappings_and_vimrc() {
        let mut v = Vim::default();
        let rep = v.source_vimscript(
            "\" comment\nlet mapleader = \" \"\nset ignorecase smartcase number\ninoremap jk <Esc>\nnnoremap <leader>w :w<CR>\nnnoremap Y y$\nfunction! Foo()\n  nnoremap x y\nendfunction\nautocmd BufRead * echo 1\n",
        );
        assert_eq!(rep, SourceReport { maps: 3, options: 4, skipped: 2, files: 0 });
        assert!(v.opts.ignorecase && v.opts.smartcase);
        // jk leaves insert mode; j alone waits, then is typed
        let (mut t, mut c, mut a) = ("ab".to_string(), 2, 2);
        let o = key(&mut v, &mut t, &mut c, &mut a, "j");
        assert!(o.handled && o.wait);
        let o = key(&mut v, &mut t, &mut c, &mut a, "k");
        assert!(o.handled);
        assert_eq!((t.as_str(), v.mode()), ("ab", Mode::Normal));
        key(&mut v, &mut t, &mut c, &mut a, "A");
        key(&mut v, &mut t, &mut c, &mut a, "j");
        let o = key(&mut v, &mut t, &mut c, &mut a, "x");
        assert!(o.handled);
        assert_eq!(t, "abjx");
        // leader mapping runs an ex command
        key(&mut v, &mut t, &mut c, &mut a, "Esc");
        key(&mut v, &mut t, &mut c, &mut a, " ");
        let o = key(&mut v, &mut t, &mut c, &mut a, "w");
        assert_eq!(o.effects, vec![Effect::Send("abjx".into())]);

        let mut l = Vim::default();
        let rep = l.source_lua(
            "vim.g.mapleader = ' '\nvim.opt.smartcase = true\nvim.keymap.set('i', 'jj', '<Esc>')\nvim.keymap.set({'n','v'}, '<leader>y', '\"+y')\nvim.keymap.set('n', '<leader>f', function() end)\n-- vim.keymap.set('n', 'a', 'b')\nvim.api.nvim_set_keymap('n', 'H', '^', { noremap = true })\n",
        );
        assert_eq!(rep, SourceReport { maps: 3, options: 2, skipped: 1, files: 0 });
        assert_eq!(l.mappings()[1].lhs, vec![Tok::Ch(' '), Tok::Ch('y')]);
        assert_eq!(l.mappings()[1].modes, "nx");
    }

    #[test]
    fn a_command_on_esc() {
        // (from a real config: it typed "hlsearch" into the box and sent it)
        let mut v = Vim::default();
        v.source_lua("local map = vim.keymap.set\nmap('n', '<Esc>', '<cmd>nohlsearch<CR>')\nmap('x', 'Q', '<Cmd>nohlsearch<CR>')\n");
        assert_eq!(v.mappings()[0].rhs[0], Tok::Cmd);
        v.mode = Mode::Normal;
        v.hlsearch = true;
        let (mut t, mut c, mut a) = ("some text".to_string(), 0, 0);
        // by itself, again, and with something half typed
        for keys in [&["Esc"][..], &["Esc", "Esc"], &["3", "Esc"], &["g", "Esc"], &["\"", "Esc"], &["d", "Esc"], &["v", "Q", "Esc"], &["i", "Esc", "Esc"], &["R", "Esc", "Esc"]] {
            for k in keys {
                let o = key(&mut v, &mut t, &mut c, &mut a, k);
                assert!(!o.effects.iter().any(|e| matches!(e, Effect::Send(_))), "{keys:?}");
            }
            assert_eq!((t.as_str(), v.mode(), v.message.as_str()), ("some text", Mode::Normal, ""), "{keys:?}");
        }
        assert!(!v.hlsearch);
    }

    #[test]
    fn a_config_of_several_files() {
        let dir = std::env::temp_dir().join(format!("zeux-vim-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = |name: &str, text: &str| {
            let p = dir.join(name);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        };
        // the usual layout: options and keys in modules, some Vimscript, plugins not here
        file("init.lua", "require('config.options')\nrequire \"config.keys\"\nlocal ok, t = pcall(require, 'telescope')\nvim.cmd [[\n  source old.vim\n  colorscheme x\n]]\n--[[\nvim.keymap.set('n', 'zz', 'x')\n]]\n");
        file("lua/config/options.lua", "local g = vim.g\ng.mapleader = ' '\nlocal opt = vim.opt\nopt.smartcase = true\n");
        file("lua/config/keys/init.lua", "local map = vim.keymap.set\nmap('n', '<leader>q', 'dd', { desc = 'x' })\nlocal function nmap(mode, lhs, rhs, opts)\n  vim.keymap.set(mode, lhs, rhs, opts)\nend\nnmap('i', 'jk', '<Esc>')\nrequire('config.keys')\nremap('n', 'a', 'b')\n");
        file("old.vim", "source <sfile>:h/more/last.vim\nlua << EOF\nvim.keymap.set('n', 'H', '^')\nEOF\nsource gone.vim\n");
        file("more/last.vim", "nnoremap L $\nsource old.vim\n");
        file("plugin/own.vim", "inoremap jj <Esc>\n");
        file("plugin/notes.txt", "inoremap no no\n");
        let mut v = Vim::default();
        let rep = v.source_config(&dir.join("init.lua")).unwrap();
        let mut lhs: Vec<String> = v.mappings().iter().map(|m| notation(&m.lhs)).collect();
        lhs.sort();
        assert_eq!(lhs, [" q", "H", "L", "jj", "jk"].map(String::from), "{rep:?}");
        assert!(v.opts.smartcase);
        assert_eq!((rep.maps, rep.options, rep.files), (5, 2, 6));
        assert!(v.source_config(&dir.join("none.lua")).is_none());
        // without a config folder nothing else is read
        assert_eq!(v.source_vimscript("source old.vim\n").skipped, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn modes_and_effects() {
        let mut v = Vim::default();
        assert!(!v.key("hi", "x", 2, 2, false, false, false).handled);
        let o = v.key("hi", "\u{1b}", 2, 2, false, false, false);
        assert_eq!((o.mode, o.cursor), (Mode::Normal, 1));
        assert_eq!(v.key("hi", "d", 1, 1, true, false, false).effects, vec![Effect::Ui("half-down")]);
        // PgUp / PgDn: the chat's with nothing written, else in the text
        let (up, down) = (String::from(char::from(slint::platform::Key::PageUp)), String::from(char::from(slint::platform::Key::PageDown)));
        for (key, page) in [(&up, "page-up"), (&down, "page-down")] {
            let mut typing = Vim::default();
            let o = typing.key("", key, 0, 0, false, false, false);
            assert_eq!((o.handled, o.mode, o.effects), (true, Mode::Insert, vec![Effect::Ui(page)]));
        }
        let o = Vim::default().key("one\ntwo\nsix", &down, 1, 1, false, false, false);
        assert_eq!((o.mode, o.cursor, o.anchor, o.effects.is_empty()), (Mode::Insert, 9, 9, true));
        assert_eq!(v.key("", &up, 0, 0, false, false, false).effects, vec![Effect::Ui("page-up")]);
        let o = v.key("one\ntwo\nsix", &up, 5, 5, false, false, false);
        assert_eq!((o.cursor, o.effects.is_empty()), (1, true));
        assert_eq!(v.key("one\ntwo\nsix", &down, 1, 1, false, false, false).cursor, 9);
        v.key("hi", "\u{1b}", 1, 1, false, false, false);
        assert!(!v.key("hi", "p", 1, 1, true, false, false).handled); // Ctrl+P: not vim's
        assert!(!v.key("hi", "\u{1b}", 1, 1, false, false, false).handled); // Esc: close popups
        v.key("hi", "w", 1, 1, true, false, false);
        assert_eq!(v.key("hi", "k", 1, 1, false, false, false).effects, vec![Effect::Ui("pane-k")]);
        // the chat alone: Ctrl+W o (Ctrl held on or not), :only
        for ctrl in [false, true] {
            v.key("hi", "w", 1, 1, true, false, false);
            assert_eq!(v.key("hi", "o", 1, 1, ctrl, false, false).effects, vec![Effect::Ui("pane-only")]);
        }
        for line in [":on", ":only"] {
            for k in line.chars() {
                v.key("hi", &k.to_string(), 1, 1, false, false, false);
            }
            assert_eq!(v.key("hi", "\n", 1, 1, false, false, false).effects, vec![Effect::Ui("pane-only")]);
        }
        assert_eq!(notation(&parse_keys("ci\"x<Esc><lt><C-r><leader>", &[Tok::Ch(',')])), "ci\"x<Esc><lt><C-r>,");
    }
}
