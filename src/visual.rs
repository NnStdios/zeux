// Selecting part of a message from the keyboard, vim's way. On a message picked in the
// timeline, `h` / `l` put a cursor in its text (vim's normal mode there: the motions below move
// it), `v` / `V` start a selection of characters / lines from that cursor, Esc goes back to the
// cursor alone and a second Esc leaves the message; Ctrl+V selects a block (the same columns on
// each line). `y` yanks into vim's register (for `p` in the message box), Enter or Ctrl+Shift+C
// copies to the system clipboard. The text is what the message's StyledText shows (its raw
// text: Markdown marks left out), so the offsets are the ones StyledText's own selection uses.
// The mouse selects in the same text by itself.
use crate::{AppState, AppWindow, TextBlock, VisSpan};
use i_slint_common::styled_text::{Style, StyledTextParagraph};
use slint::{ComponentHandle, Model, SharedVector, StyledText, VecModel};
use std::cell::Cell;
use std::rc::Rc;

thread_local! {
    // the two ends of the selection, byte offsets into the block's raw text (the cursor is `focus`)
    static ENDS: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
    // what is selected: nothing (the cursor alone), characters (v) or lines (V)
    static KIND: Cell<Kind> = const { Cell::new(Kind::Cursor) };
    // the message, text and offset the cursor was last at: going back in starts there
    static LAST: Cell<(i32, i32, usize)> = const { Cell::new((-1, -1, 0)) };
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Cursor,
    Chars,
    Lines,
    Block,
}

/// What a character is, for word motions: blank, a word character, or punctuation.
fn class(c: char) -> u8 {
    if c.is_whitespace() {
        0
    } else if c.is_alphanumeric() || c == '_' {
        1
    } else {
        2
    }
}

/// The character starting at `at`, and where the next one starts.
fn next_char(t: &str, at: usize) -> Option<(char, usize)> {
    t.get(at..)?.chars().next().map(|c| (c, at + c.len_utf8()))
}

fn prev_start(t: &str, at: usize) -> Option<usize> {
    t.get(..at)?.char_indices().next_back().map(|(i, _)| i)
}

/// Where the line holding `at` starts and ends (the end is the `\n` or the text's end).
fn line(t: &str, at: usize) -> (usize, usize) {
    let s = t[..at].rfind('\n').map_or(0, |i| i + 1);
    let e = t[at..].find('\n').map_or(t.len(), |i| at + i);
    (s, e)
}

/// The last character's start on the line `s..e` (or `s` for an empty line).
fn last_on_line(t: &str, s: usize, e: usize) -> usize {
    prev_start(t, e).filter(|&p| p >= s).unwrap_or(s)
}

/// Where a motion takes the cursor at `at` in `t`. `None`: not a motion.
pub fn motion(t: &str, at: usize, m: &str) -> Option<usize> {
    let at = at.min(t.len());
    let (ls, le) = line(t, at);
    Some(match m {
        "h" => prev_start(t, at).filter(|&p| p >= ls).unwrap_or(at),
        "l" => match next_char(t, at) {
            Some((_, n)) if n < le => n,
            _ => at,
        },
        "0" => ls,
        "^" => t[ls..le].char_indices().find(|(_, c)| !c.is_whitespace()).map_or(ls, |(i, _)| ls + i),
        "$" => last_on_line(t, ls, le),
        // the start of the next word (a run of one class, blanks and line ends between)
        "w" => {
            let Some((c0, mut i)) = next_char(t, at) else { return Some(at) };
            let k0 = class(c0);
            while let Some((c, n)) = next_char(t, i) {
                if class(c) != k0 || k0 == 0 {
                    break;
                }
                i = n;
            }
            while let Some((c, n)) = next_char(t, i) {
                if class(c) != 0 {
                    break;
                }
                i = n;
            }
            if i >= t.len() {
                prev_start(t, t.len()).unwrap_or(at)
            } else {
                i
            }
        }
        // the end of this word, or of the next one when already at an end
        "e" => {
            let Some((_, mut i)) = next_char(t, at) else { return Some(at) };
            while let Some((c, n)) = next_char(t, i) {
                if class(c) != 0 {
                    break;
                }
                i = n;
            }
            let Some((c0, _)) = next_char(t, i) else { return Some(prev_start(t, t.len()).unwrap_or(at)) };
            let k = class(c0);
            while let Some((_, n)) = next_char(t, i) {
                match next_char(t, n) {
                    Some((d, _)) if class(d) == k => i = n,
                    _ => break,
                }
            }
            i
        }
        // the start of this word, or of the one before
        "b" => {
            let mut i = at;
            while let Some(p) = prev_start(t, i) {
                if t[p..].starts_with(|c: char| !c.is_whitespace()) {
                    break;
                }
                i = p;
            }
            let Some(p) = prev_start(t, i) else { return Some(0) };
            let k = class(t[p..].chars().next().unwrap_or(' '));
            i = p;
            while let Some(p) = prev_start(t, i) {
                if class(t[p..].chars().next().unwrap_or(' ')) != k {
                    break;
                }
                i = p;
            }
            i
        }
        // the same column on the next / previous line
        "j" | "k" => {
            let col = t[ls..at].chars().count();
            let (s, e) = if m == "j" {
                if le >= t.len() {
                    return Some(at);
                }
                line(t, le + 1)
            } else {
                if ls == 0 {
                    return Some(at);
                }
                line(t, ls - 1)
            };
            let i = t[s..e].char_indices().nth(col).map_or(e, |(i, _)| s + i);
            i.min(last_on_line(t, s, e))
        }
        "gg" => 0,
        "G" => prev_start(t, t.len()).unwrap_or(0),
        _ => return None,
    })
}

/// The selected bytes for the two ends: both characters at the ends included, as in vim.
pub fn range(t: &str, a: usize, f: usize) -> (usize, usize) {
    let (s, e) = (a.min(f), a.max(f));
    (s, next_char(t, e).map_or(t.len(), |(_, n)| n))
}

/// What is shown selected for the ends in a kind of selection: the cursor's character alone,
/// the characters between the ends, or the whole lines they are on.
pub fn shown_range(t: &str, a: usize, f: usize, k: Kind) -> (usize, usize) {
    match k {
        Kind::Cursor => range(t, f, f),
        Kind::Chars => range(t, a, f),
        Kind::Lines => (line(t, a.min(f)).0, line(t, a.max(f)).1),
        // a block is drawn and copied by its spans
        Kind::Block => range(t, a.min(f), a.min(f)),
    }
}

/// A block's part of each line, as vim's Ctrl+V: the columns (characters) from the ends' left
/// one to their right one, on the lines from one end's to the other's. A line too short for
/// the columns has none.
pub fn block_spans(t: &str, a: usize, f: usize) -> Vec<(usize, usize)> {
    let col = |at: usize| t[line(t, at).0..at].chars().count();
    let (c0, c1) = (col(a).min(col(f)), col(a).max(col(f)));
    let (first, last) = (line(t, a.min(f)).0, line(t, a.max(f)).0);
    let mut v = Vec::new();
    let mut s = first;
    loop {
        let (ls, le) = line(t, s);
        let at = |c: usize| t[ls..le].char_indices().nth(c).map_or(le, |(i, _)| ls + i);
        let (x, y) = (at(c0), at(c1 + 1));
        if x < y {
            v.push((x, y));
        }
        if ls >= last || le >= t.len() {
            break;
        }
        s = le + 1;
    }
    v
}

/// The selected text: a block's parts a line each.
fn selected_text(t: &str, a: usize, f: usize, k: Kind) -> String {
    if k == Kind::Block {
        return block_spans(t, a, f).iter().map(|&(x, y)| &t[x..y]).collect::<Vec<_>>().join("\n");
    }
    let (x, y) = shown_range(t, a, f, k);
    t[x..y].to_string()
}

// StyledText is a transparent wrapper round its paragraphs (Slint has no way to build one from
// them): the block's highlight is drawn by copies of the text, one selection each
const _: () = assert!(std::mem::size_of::<StyledText>() == std::mem::size_of::<SharedVector<StyledTextParagraph>>());

/// The text as laid out (its bold, italics and code kept: they change its width), with no links
/// to click and no colours: the copies under a block's highlight.
fn ghost(st: &StyledText) -> StyledText {
    // SAFETY: StyledText is #[repr(transparent)] over SharedVector<StyledTextParagraph>
    let ps: &SharedVector<StyledTextParagraph> = unsafe { &*(st as *const StyledText).cast() };
    let out: SharedVector<StyledTextParagraph> = ps
        .iter()
        .map(|p| StyledTextParagraph {
            text: p.text.clone(),
            formatting: p.formatting.iter().filter(|s| matches!(s.style, Style::Emphasis | Style::Strong | Style::Code)).cloned().collect(),
            links: Vec::new(),
        })
        .collect();
    // SAFETY: as above
    unsafe { std::mem::transmute::<SharedVector<StyledTextParagraph>, StyledText>(out) }
}

/// A message's text blocks that can be selected: the ones drawn as StyledText.
fn selectable(b: &TextBlock) -> bool {
    (b.kind == "md" || b.kind == "quote") && !b.raw.is_empty()
}

fn block(ui: &AppWindow) -> Option<TextBlock> {
    let s = ui.global::<AppState>();
    let m = s.get_messages().row_data(s.get_vis_msg().max(0) as usize)?;
    m.blocks.row_data(s.get_vis_block().max(0) as usize)
}

fn show(ui: &AppWindow, t: &str) {
    let (a, f) = ENDS.get();
    let k = KIND.get();
    let (s, e) = shown_range(t, a, f, k);
    let st = ui.global::<AppState>();
    st.set_vis_caret(k == Kind::Cursor);
    if k == Kind::Block {
        // no selection of its own: the spans are drawn by copies of the text
        st.set_vis_start(s as i32);
        st.set_vis_end(s as i32);
        if let Some(b) = block(ui) {
            st.set_vis_ghost(ghost(&b.styled));
        }
        let spans: Vec<VisSpan> = block_spans(t, a, f).into_iter().map(|(x, y)| VisSpan { start: x as i32, end: y as i32 }).collect();
        st.set_vis_spans(Rc::new(VecModel::from(spans)).into());
    } else {
        st.set_vis_start(s as i32);
        st.set_vis_end(e as i32);
        st.set_vis_spans(Rc::new(VecModel::<VisSpan>::default()).into());
    }
}

/// Into message `mi` with `kind` of selection ("cursor", "v" or "V"): its cursor where it was
/// the last time (in the same message), else at the start of its first text. False when the
/// message has no text to select (a picture, a code block alone).
pub fn start(ui: &AppWindow, mi: i32, kind: &str) -> bool {
    let s = ui.global::<AppState>();
    let Some(m) = s.get_messages().row_data(mi.max(0) as usize) else { return false };
    let Some(first) = m.blocks.iter().position(|b| selectable(&b)) else { return false };
    let (lm, lb, lat) = LAST.get();
    let (bi, at) = match m.blocks.row_data(lb.max(0) as usize) {
        Some(b) if lm == mi && selectable(&b) => (lb as usize, lat.min(b.raw.len())),
        _ => (first, 0),
    };
    s.set_vis_msg(mi);
    s.set_vis_block(bi as i32);
    ENDS.set((at, at));
    KIND.set(match kind {
        "v" => Kind::Chars,
        "V" => Kind::Lines,
        "block" => Kind::Block,
        _ => Kind::Cursor,
    });
    if let Some(b) = block(ui) {
        show(ui, &b.raw);
    }
    true
}

pub fn stop(ui: &AppWindow) {
    let s = ui.global::<AppState>();
    if s.get_vis_msg() >= 0 {
        LAST.set((s.get_vis_msg(), s.get_vis_block(), ENDS.get().1));
    }
    s.set_vis_msg(-1);
}

/// What a key does to the selection (`kind`, ends `a` and `f` in `t`): the new state, or None
/// when it isn't a key for it. `Some(None)`: leave the message.
#[allow(clippy::type_complexity)]
pub fn step(t: &str, kind: Kind, a: usize, f: usize, k: &str) -> Option<Option<(Kind, usize, usize)>> {
    Some(Some(match (k, kind) {
        // out of a selection: the cursor alone, where it is; out of the cursor: out of the message
        ("esc", Kind::Cursor) => return Some(None),
        ("esc", _) => (Kind::Cursor, f, f),
        // v / V start one from the cursor, change one's kind, or end it (the same key again)
        ("v", Kind::Chars) | ("V", Kind::Lines) | ("block", Kind::Block) => (Kind::Cursor, f, f),
        ("block", _) => (Kind::Block, if kind == Kind::Cursor { f } else { a }, f),
        ("v", Kind::Cursor) => (Kind::Chars, f, f),
        ("V", Kind::Cursor) => (Kind::Lines, f, f),
        ("v", _) => (Kind::Chars, a, f),
        ("V", _) => (Kind::Lines, a, f),
        // the other end becomes the cursor
        ("o", Kind::Cursor) => (kind, a, f),
        ("o", _) => (kind, f, a),
        _ => {
            let n = motion(t, f, k)?;
            if kind == Kind::Cursor { (kind, n, n) } else { (kind, a, n) }
        }
    }))
}

/// A key while in a message's text: true when it was taken.
pub fn key(ui: &AppWindow, k: &str) -> bool {
    let s = ui.global::<AppState>();
    let Some(b) = block(ui) else {
        stop(ui);
        return false;
    };
    let t = b.raw.as_str();
    let (a, f) = ENDS.get();
    let kind = KIND.get();
    match k {
        // y: into vim's register; Enter or Ctrl+Shift+C ("copy"): the system clipboard
        "y" | "copy" | "\n" => {
            // what is selected, then the cursor at its start, as vim leaves it
            if kind != Kind::Cursor {
                let text = selected_text(t, a, f, kind);
                if k == "y" {
                    crate::with_app(|app, ui| crate::features::yank(app, ui, &text, kind == Kind::Lines, kind == Kind::Block));
                } else {
                    crate::features::copy_text(ui, &text);
                }
                let p = match kind {
                    Kind::Lines => shown_range(t, a, f, kind).0,
                    Kind::Block => block_spans(t, a, f).first().map_or(a.min(f), |s| s.0),
                    _ => a.min(f),
                };
                ENDS.set((p, p));
                KIND.set(Kind::Cursor);
            }
        }
        // the next / previous text of the same message (a quote, the text after it)
        "J" | "K" => {
            let Some(m) = s.get_messages().row_data(s.get_vis_msg().max(0) as usize) else { return true };
            let cur = s.get_vis_block() as usize;
            let next = if k == "J" {
                m.blocks.iter().enumerate().skip(cur + 1).find(|(_, b)| selectable(b)).map(|(i, _)| i)
            } else {
                m.blocks.iter().enumerate().take(cur).filter(|(_, b)| selectable(b)).last().map(|(i, _)| i)
            };
            if let Some(i) = next {
                s.set_vis_block(i as i32);
                ENDS.set((0, 0));
                if let Some(b) = block(ui) {
                    show(ui, &b.raw);
                }
            }
            return true;
        }
        _ => match step(t, kind, a, f, k) {
            Some(Some((k2, a2, f2))) => {
                KIND.set(k2);
                ENDS.set((a2, f2));
            }
            Some(None) => {
                stop(ui);
                return true;
            }
            None => return false,
        },
    }
    show(ui, t);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words() {
        let t = "hello, world foo_bar";
        assert_eq!(motion(t, 0, "w"), Some(5));
        assert_eq!(motion(t, 5, "w"), Some(7));
        assert_eq!(motion(t, 7, "w"), Some(13));
        assert_eq!(motion(t, 13, "w"), Some(19));
        assert_eq!(motion(t, 0, "e"), Some(4));
        assert_eq!(motion(t, 4, "e"), Some(5));
        assert_eq!(motion(t, 7, "e"), Some(11));
        assert_eq!(motion(t, 13, "b"), Some(7));
        assert_eq!(motion(t, 7, "b"), Some(5));
        assert_eq!(motion(t, 2, "b"), Some(0));
    }

    #[test]
    fn lines() {
        let t = "abc\n  defg\nh";
        assert_eq!(motion(t, 1, "$"), Some(2));
        assert_eq!(motion(t, 1, "j"), Some(5));
        assert_eq!(motion(t, 8, "j"), Some(11));
        assert_eq!(motion(t, 11, "k"), Some(4));
        assert_eq!(motion(t, 6, "^"), Some(6));
        assert_eq!(motion(t, 8, "0"), Some(4));
        assert_eq!(motion(t, 2, "l"), Some(2));
        assert_eq!(motion(t, 4, "h"), Some(4));
    }

    #[test]
    fn cursor_then_selection() {
        let t = "one two\nthree";
        // the cursor moves alone, then v selects from where it is
        let (k, a, f) = step(t, Kind::Cursor, 0, 0, "w").unwrap().unwrap();
        assert_eq!((k, a, f), (Kind::Cursor, 4, 4));
        let (k, a, f) = step(t, k, a, f, "v").unwrap().unwrap();
        assert_eq!((k, a, f), (Kind::Chars, 4, 4));
        let (k, a, f) = step(t, k, a, f, "l").unwrap().unwrap();
        assert_eq!(shown_range(t, a, f, k), (4, 6));
        // V: the whole lines from the anchor's to the cursor's
        let (k, a, f) = step(t, k, a, f, "V").unwrap().unwrap();
        assert_eq!(shown_range(t, a, f, k), (0, 7));
        // Esc: back to the cursor where it was; again: out of the message
        let (k, a, f) = step(t, k, a, f, "esc").unwrap().unwrap();
        assert_eq!((k, a, f), (Kind::Cursor, 5, 5));
        assert_eq!(step(t, k, a, f, "esc"), Some(None));
        assert_eq!(step(t, k, a, f, "x"), None);
    }

    #[test]
    fn block() {
        let t = "ab\ncdef\ng";
        // from b to e: columns 1–2 of each line, none on the short one past them
        let (k, a, f) = step(t, Kind::Cursor, 1, 1, "block").unwrap().unwrap();
        assert_eq!(k, Kind::Block);
        let (k, a, f) = step(t, k, a, f, "j").unwrap().unwrap();
        let (k, a, f) = step(t, k, a, f, "l").unwrap().unwrap();
        assert_eq!(block_spans(t, a, f), vec![(1, 2), (4, 6)]);
        assert_eq!(selected_text(t, a, f, k), "b\nde");
        // down to the short line: its cursor is at its end, column 0, and the columns follow
        let (k, a, f) = step(t, k, a, f, "j").unwrap().unwrap();
        assert_eq!(block_spans(t, a, f), vec![(0, 2), (3, 5), (8, 9)]);
        // the same key again: the cursor alone
        assert_eq!(step(t, k, a, f, "block").unwrap().unwrap().0, Kind::Cursor);
    }

    #[test]
    fn ranges() {
        let t = "héllo";
        assert_eq!(range(t, 0, 1), (0, 3));
        assert_eq!(range(t, 3, 0), (0, 4));
        assert_eq!(range(t, 5, 5), (5, 6));
    }
}
