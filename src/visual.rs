// Selecting part of a message from the keyboard: `v` on a message in the timeline starts a
// selection in its text, vim's way (the motions below move one end, `y` copies). The text is
// what the message's StyledText shows (its raw text: Markdown marks left out), so the offsets
// are the ones StyledText's own selection uses. The mouse selects in the same text by itself.
use crate::{AppState, AppWindow, TextBlock};
use slint::{ComponentHandle, Model};
use std::cell::Cell;

thread_local! {
    // the two ends of the selection, byte offsets into the block's raw text (the cursor is `focus`)
    static ENDS: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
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
    let (s, e) = range(t, a, f);
    let st = ui.global::<AppState>();
    st.set_vis_start(s as i32);
    st.set_vis_end(e as i32);
}

/// `v` on message `mi`: a selection of its first character, in its first text. False when the
/// message has no text to select (a picture, a code block alone).
pub fn start(ui: &AppWindow, mi: i32) -> bool {
    let s = ui.global::<AppState>();
    let Some(m) = s.get_messages().row_data(mi.max(0) as usize) else { return false };
    let Some(bi) = m.blocks.iter().position(|b| selectable(&b)) else { return false };
    s.set_vis_msg(mi);
    s.set_vis_block(bi as i32);
    ENDS.set((0, 0));
    if let Some(b) = block(ui) {
        show(ui, &b.raw);
    }
    true
}

pub fn stop(ui: &AppWindow) {
    ui.global::<AppState>().set_vis_msg(-1);
}

/// A key while selecting: true when it was taken.
pub fn key(ui: &AppWindow, k: &str) -> bool {
    let s = ui.global::<AppState>();
    let Some(b) = block(ui) else {
        stop(ui);
        return false;
    };
    let t = b.raw.as_str();
    let (a, f) = ENDS.get();
    match k {
        "y" | "copy" => {
            let (x, y) = range(t, a, f);
            crate::features::copy_text(ui, &t[x..y]);
            stop(ui);
        }
        "esc" | "v" => stop(ui),
        // the other end becomes the cursor
        "o" => ENDS.set((f, a)),
        // the whole line
        "V" => {
            let (ls, le) = line(t, f);
            ENDS.set((ls, last_on_line(t, ls, le)));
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
        _ => match motion(t, f, k) {
            Some(n) => ENDS.set((a, n)),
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
    fn ranges() {
        let t = "héllo";
        assert_eq!(range(t, 0, 1), (0, 3));
        assert_eq!(range(t, 3, 0), (0, 4));
        assert_eq!(range(t, 5, 5), (5, 6));
    }
}
