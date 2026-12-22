//! Typing effects in the message box: a typed letter pops or slides into place, and deleted
//! text (a letter, a word, lines, everything) fades, falls or scatters.
//!
//! Slint's `TextInput` can't draw its letters one by one, so this is a layer over it
//! (`TypeGhosts` in ui/components.slint): after a change the old and the new text are
//! compared, and copies of what came or went are drawn where it is or was, by themselves.

use crate::{AppState, AppWindow, TypeGhost};
use slint::{ComponentHandle, Model, VecModel};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

/// More letters than this scatter as whole lines.
const LETTERS: usize = 48;
/// Lines of deleted text drawn at most.
const LINES: usize = 12;

thread_local! {
    /// the text as last seen, and the box it was in (`AppState.draft-epoch`; -1 the "Try it"
    /// field of the cursor's settings)
    static LAST: RefCell<(String, i32)> = const { RefCell::new((String::new(), -2)) };
    static GHOSTS: Rc<VecModel<TypeGhost>> = Default::default();
}

/// The text goes away without having been deleted (it was sent).
pub fn quiet() {
    LAST.with(|l| l.borrow_mut().0.clear());
}

/// The message box's text is `text` now (`tried`: the "Try it" field's), its caret at byte
/// `caret`.
pub fn changed(ui: &AppWindow, text: &str, caret: i32, tried: bool) {
    let s = ui.global::<AppState>();
    let epoch = if tried { -1 } else { s.get_draft_epoch() };
    let (old, was) = LAST.with(|l| l.replace((text.to_string(), epoch)));
    let (come, go) = (s.get_type_in(), s.get_type_out());
    // another chat's draft, or a recalled message: nobody typed it
    if was != epoch || old == text || (come == 0 && go == 0) || !ui.global::<crate::Theme>().get_animations() {
        return;
    }
    let caret = floor(text, usize::try_from(caret).unwrap_or(0));
    let Some(c) = compare(&old, text, caret) else { return };
    let mut new = Vec::new();
    // a letter (an emoji can be several characters), not a paste
    let (t, kind) = (c.added.trim(), come);
    if come > 0 && !t.is_empty() && t.chars().count() <= if t.is_ascii() { 1 } else { 8 } && c.start + c.added.len() == caret {
        new.push(TypeGhost { text: t.into(), row: 0, kind, ..Default::default() });
    }
    if go > 0 && !c.removed.trim().is_empty() {
        new.extend(leaving(&c, text, caret, go));
    }
    if new.is_empty() {
        return;
    }
    let ms = u64::try_from(s.get_type_ms().clamp(50, 2000)).unwrap_or(250);
    GHOSTS.with(|g| {
        // (typed faster than they go: the oldest leave early)
        while g.row_count() > 160 {
            g.remove(0);
        }
        let n = new.len();
        g.extend(new);
        s.set_type_ghosts(g.clone().into());
        s.set_type_tried(tried);
        let g = Rc::downgrade(g);
        // (one that left early isn't there any more: at worst a newer one goes a bit sooner)
        slint::Timer::single_shot(Duration::from_millis(ms + 80), move || {
            if let Some(g) = g.upgrade() {
                (0..n.min(g.row_count())).for_each(|_| {
                    g.remove(0);
                });
            }
        });
    });
}

/// What changed between two texts: `removed` at byte `start` made place for `added`.
#[derive(Debug, PartialEq)]
struct Change {
    start: usize,
    removed: String,
    added: String,
}

fn floor(s: &str, mut i: usize) -> usize {
    i = i.min(s.len());
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn compare(old: &str, new: &str, caret: usize) -> Option<Change> {
    if old == new {
        return None;
    }
    // of the ways to see it, the one at the caret ("ll" → "l": the one just deleted)
    if old.len() > new.len() && old.starts_with(&new[..caret]) && old[caret..].ends_with(&new[caret..]) {
        return Some(Change { start: caret, removed: old[caret..old.len() - (new.len() - caret)].into(), added: String::new() });
    }
    // (typed: what is after the caret stayed)
    let after = &new[caret..];
    let end = if old.ends_with(after) { after.len() } else { old.bytes().rev().zip(new.bytes().rev()).take_while(|(a, b)| a == b).count() };
    let most = (old.len() - end).min(new.len() - end);
    let start = old.bytes().zip(new.bytes()).take(most).take_while(|(a, b)| a == b).count();
    let start = floor(old, start).min(floor(new, start));
    // back onto a character's edge
    let (mut o, mut n) = (old.len() - end, new.len() - end);
    while !old.is_char_boundary(o) || !new.is_char_boundary(n) {
        o += 1;
        n += 1;
    }
    Some(Change { start, removed: old[start..o].into(), added: new[start..n].into() })
}

/// The deleted text's copies: where the caret is says where it was.
fn leaving(c: &Change, new: &str, caret: usize, kind: i32) -> Vec<TypeGhost> {
    let mut removed = c.removed.as_str();
    let mut row = 0;
    let mut start = c.start;
    // the last line, deleted with the line break before it (`dd`): it was a row further down
    if let Some(r) = removed.strip_prefix('\n') {
        (removed, row) = (r, 1);
        start += 1;
    }
    // from the caret to it, on its line (vim leaves the caret a letter before, or on the
    // next line's first word)
    let line = new[..c.start].rfind('\n').map_or(0, |i| i + 1);
    let (lead, back) = if row == 1 || start == line {
        // the line's start: back from the caret by what is before it
        (new[new[..caret].rfind('\n').map_or(0, |i| i + 1)..caret].to_string(), true)
    } else if caret < start {
        (new[caret..start.min(new.len())].to_string(), false)
    } else {
        (new[start..caret].to_string(), true)
    };
    if lead.contains('\n') {
        return vec![];
    }
    let scatter = kind == 3 && removed.chars().count() <= LETTERS;
    let mut out = Vec::new();
    for (i, l) in removed.split('\n').take(LINES).enumerate() {
        // (the first line starts where the deleted part did, the others at the left edge)
        let place = |text: &str, before: &str, n: usize| {
            // the same for the same letter, so nothing jumps between two runs of a test
            let r = |k: u32| f32::from(((n as u32 + 1).wrapping_mul(2_654_435_761).wrapping_mul(k * 2 + 1) >> 16) as u16) / 65_535.0;
            TypeGhost {
                text: text.into(),
                before: before.into(),
                lead: if i == 0 { lead.as_str().into() } else { Default::default() },
                lead_back: back,
                from_left: i > 0,
                row: row + i as i32,
                kind: kind + 10,
                dx: (r(1) - 0.5) * 60.0,
                dy: 14.0 + r(2) * 34.0,
                turn: (r(3) - 0.5) * 120.0,
            }
        };
        if scatter {
            out.extend(l.char_indices().filter(|(_, ch)| !ch.is_whitespace()).map(|(at, ch)| place(ch.encode_utf8(&mut [0; 4]), &l[..at], at + i * 97)));
        } else if !l.trim().is_empty() {
            out.push(place(l, "", i));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(old: &str, new: &str, caret: usize) -> (usize, String, String) {
        let c = compare(old, new, caret).unwrap();
        (c.start, c.removed, c.added)
    }

    #[test]
    fn compares() {
        assert_eq!(compare("a", "a", 1), None);
        assert_eq!(c("hel", "hell", 4), (3, "".into(), "l".into()));
        // which l: the one before the caret
        assert_eq!(c("hello", "helo", 3), (3, "l".into(), "".into()));
        assert_eq!(c("hello", "helo", 2), (2, "l".into(), "".into()));
        assert_eq!(c("one two", "one ", 4), (4, "two".into(), "".into()));
        assert_eq!(c("one two", "", 0), (0, "one two".into(), "".into()));
        assert_eq!(c("hi :sm", "hi 😀", 7), (3, ":sm".into(), "😀".into()));
        // letters that share their first bytes
        assert_eq!(c("š", "č", 2), (0, "š".into(), "č".into()));
        assert_eq!(c("aš", "a", 1), (1, "š".into(), "".into()));
        assert_eq!(c("đ😀", "đ😁", 6), (2, "😀".into(), "😁".into()));
        // a replaced selection
        assert_eq!(c("one two three", "one x three", 5), (4, "two".into(), "x".into()));
    }

    fn gone(old: &str, new: &str, caret: usize, kind: i32) -> Vec<(String, String, String, bool, i32)> {
        leaving(&compare(old, new, caret).unwrap(), new, caret, kind).into_iter().map(|g| (g.text.into(), g.before.into(), g.lead.into(), g.lead_back, g.row)).collect()
    }

    #[test]
    fn deleted_text_is_where_it_was() {
        // a word, after the caret
        assert_eq!(gone("one two", "one ", 4, 2), [("two".into(), "".into(), "".into(), true, 0)]);
        // vim's x on the last letter: the caret went back onto the one before
        assert_eq!(gone("abc", "ab", 1, 2), [("c".into(), "".into(), "b".into(), false, 0)]);
        // dd: the caret on the next line's first word
        assert_eq!(gone("one\n  two", "  two", 2, 2), [("one".into(), "".into(), "  ".into(), true, 0)]);
        // dd on the last line
        assert_eq!(gone("one\ntwo", "one", 0, 2), [("two".into(), "".into(), "".into(), true, 1)]);
        // letters by themselves; spaces have nothing to show
        assert_eq!(gone("a b", "", 0, 3), [("a".into(), "".into(), "".into(), true, 0), ("b".into(), "a ".into(), "".into(), true, 0)]);
        // a lot of text: whole lines
        let long = "word ".repeat(30) + "\nend";
        assert_eq!(gone(&long, "", 0, 3).len(), 2);
    }
}
