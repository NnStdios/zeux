//! Emoji drawn in colour. Text shaping takes a character from the first font that has it, before
//! the emoji font, so the UI font's own black-and-white pictographs (Maple Mono has ☠ ❤ ✌ …)
//! would win even with the emoji selector (U+FE0F) after them. The UI's copy of its font leaves
//! the pictographs out ([`is_pictograph`]), and text from the network gets the selector after
//! those whose default look is text ([`emoji_style`]), which sends them to the emoji font: a
//! bare ❤ in a message is a red heart, as in other chat apps.

use std::borrow::Cow;

/// A pictograph that is an emoji in a chat, whether it came with U+FE0F or not: ☠ ❤ ✌ ☀ ⚠ ✅
/// ⭐ and the emoji blocks from U+1F300 up. Text symbols that happen to have an emoji form stay
/// text: arrows, ©®™, ✔ ✖, ▶ ◀, card suits, ♀ ♂, the media keys.
pub fn is_pictograph(c: char) -> bool {
    text_default(c)
        || matches!(c as u32,
            // emoji by default (Emoji_Presentation)
            0x231A | 0x231B | 0x23E9..=0x23EC | 0x23F0 | 0x23F3 | 0x25FD | 0x25FE | 0x2614 | 0x2615 | 0x2648..=0x2653
            | 0x267F | 0x2693 | 0x26A1 | 0x26AA | 0x26AB | 0x26BD | 0x26BE | 0x26C4 | 0x26C5 | 0x26CE | 0x26D4 | 0x26EA
            | 0x26F2 | 0x26F3 | 0x26F5 | 0x26FA | 0x26FD | 0x2705 | 0x270A | 0x270B | 0x2728 | 0x274C | 0x274E
            | 0x2753..=0x2755 | 0x2757 | 0x2795..=0x2797 | 0x27B0 | 0x27BF | 0x2B1B | 0x2B1C | 0x2B50 | 0x2B55
            // the emoji of the supplementary planes
            | 0x1F004 | 0x1F0CF | 0x1F18E | 0x1F191..=0x1F19A | 0x1F1E6..=0x1F1FF | 0x1F201 | 0x1F21A | 0x1F22F
            | 0x1F232..=0x1F236 | 0x1F238..=0x1F23A | 0x1F250 | 0x1F251 | 0x1F300..=0x1F64F | 0x1F680..=0x1F6FF
            | 0x1F7E0..=0x1F7EB | 0x1F7F0 | 0x1F900..=0x1F9FF | 0x1FA70..=0x1FAFF)
}

/// The pictographs among [`is_pictograph`] whose default look is text (Emoji=Yes,
/// Emoji_Presentation=No): drawn as emoji only with U+FE0F after them.
fn text_default(c: char) -> bool {
    matches!(c as u32,
        0x2600..=0x2604 | 0x260E | 0x2618 | 0x261D | 0x2620 | 0x2622 | 0x2623 | 0x2626 | 0x262A | 0x262E | 0x262F
        | 0x2638..=0x263A | 0x2668 | 0x267B | 0x2692 | 0x2694..=0x2697 | 0x2699 | 0x269B | 0x269C | 0x26A0
        | 0x26B0 | 0x26B1 | 0x26C8 | 0x26CF | 0x26D1 | 0x26D3 | 0x26E9 | 0x26F0 | 0x26F1 | 0x26F4 | 0x26F7..=0x26F9
        | 0x2702 | 0x2708 | 0x2709 | 0x270C | 0x270D | 0x270F | 0x2712 | 0x271D | 0x2721 | 0x2744 | 0x2763 | 0x2764
        | 0x1F170 | 0x1F171 | 0x1F17E | 0x1F17F | 0x1F202 | 0x1F237 | 0x1F321 | 0x1F324..=0x1F32C | 0x1F336 | 0x1F37D
        | 0x1F396 | 0x1F397 | 0x1F399..=0x1F39B | 0x1F39E | 0x1F39F | 0x1F3CB..=0x1F3CE | 0x1F3D4..=0x1F3DF | 0x1F3F3
        | 0x1F3F5 | 0x1F3F7 | 0x1F43F | 0x1F441 | 0x1F4FD | 0x1F549 | 0x1F54A | 0x1F56F | 0x1F570 | 0x1F573..=0x1F579
        | 0x1F587 | 0x1F58A..=0x1F58D | 0x1F590 | 0x1F5A5 | 0x1F5A8 | 0x1F5B1 | 0x1F5B2 | 0x1F5BC | 0x1F5C2..=0x1F5C4
        | 0x1F5D1..=0x1F5D3 | 0x1F5DC..=0x1F5DE | 0x1F5E1 | 0x1F5E3 | 0x1F5E8 | 0x1F5EF | 0x1F5F3 | 0x1F5FA | 0x1F6CB
        | 0x1F6CD..=0x1F6CF | 0x1F6E0..=0x1F6E5 | 0x1F6E9 | 0x1F6F0 | 0x1F6F3)
}

/// `s` with U+FE0F after every text-default pictograph that has no selector of its own (one
/// that asks for text, U+FE0E, is left alone).
pub fn emoji_style(s: &str) -> Cow<'_, str> {
    if !s.chars().any(text_default) {
        return Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len() + 6);
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        out.push(c);
        if text_default(c) && !matches!(it.peek(), Some('\u{FE0F}' | '\u{FE0E}')) {
            out.push('\u{FE0F}');
        }
    }
    Cow::Owned(out)
}

/// How many emoji `s` is, when it is nothing but emoji (and spaces): a message of a few is
/// drawn large, as in other chat apps. A sequence joined with U+200D, a flag, a skin tone or a
/// keycap counts as one. `None` for anything else, or for nothing.
pub fn emoji_only(s: &str) -> Option<usize> {
    let mut count = 0;
    let mut joined = false;
    let mut flag_half = false;
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match c as u32 {
            0x200D => {
                joined = true;
                continue;
            }
            // selectors, skin tones, keycaps, tag letters (the subdivision flags)
            0xFE0E | 0xFE0F | 0x1F3FB..=0x1F3FF | 0x20E3 | 0xE0020..=0xE007F => continue,
            0x1F1E6..=0x1F1FF => {
                if !flag_half {
                    count += 1;
                }
                flag_half = !flag_half;
            }
            _ if c.is_whitespace() => {}
            // 1️⃣ #️⃣ *️⃣
            _ if matches!(c, '0'..='9' | '#' | '*') && it.peek() == Some(&'\u{FE0F}') => count += 1,
            _ if is_pictograph(c) => {
                if !joined {
                    count += 1;
                }
            }
            _ => return None,
        }
        joined = false;
    }
    (count > 0).then_some(count)
}

/// [`emoji_style`] in place.
pub fn restyle(s: &mut String) {
    if let Cow::Owned(o) = emoji_style(s) {
        *s = o;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictographs_are_emoji_text_symbols_stay() {
        for c in ['☠', '❤', '✌', '☀', '⚠', '✅', '⭐', '😀', '🏳', '🇷'] {
            assert!(is_pictograph(c), "{c}");
        }
        for c in ['a', '→', '↔', '©', '™', '✔', '✖', '▶', '♥', '♀', '⏸', '\u{e0b0}', '🀀'] {
            assert!(!is_pictograph(c), "{c}");
        }
    }

    #[test]
    fn selector_after_text_default_ones_only() {
        assert_eq!(emoji_style("hi"), "hi");
        assert_eq!(emoji_style("I ❤ it"), "I ❤\u{FE0F} it");
        assert_eq!(emoji_style("☠\u{FE0F}"), "☠\u{FE0F}");
        assert_eq!(emoji_style("☠\u{FE0E}"), "☠\u{FE0E}");
        // a ZWJ sequence gets its fully qualified form
        assert_eq!(emoji_style("❤\u{200D}🔥"), "❤\u{FE0F}\u{200D}🔥");
        assert_eq!(emoji_style("✅ → ©"), "✅ → ©");
        assert!(matches!(emoji_style("plain"), Cow::Borrowed(_)));
    }

    #[test]
    fn counts_emoji_only_messages() {
        assert_eq!(emoji_only("😀"), Some(1));
        assert_eq!(emoji_only(" 😀 🎉 "), Some(2));
        assert_eq!(emoji_only("❤\u{FE0F}\u{200D}🔥"), Some(1));
        assert_eq!(emoji_only("👍🏽"), Some(1));
        assert_eq!(emoji_only("🇷🇸🇬🇧"), Some(2));
        assert_eq!(emoji_only("1\u{FE0F}\u{20E3}"), Some(1));
        assert_eq!(emoji_only("👨\u{200D}👩\u{200D}👧"), Some(1));
        assert_eq!(emoji_only("ok 👍"), None);
        assert_eq!(emoji_only("1"), None);
        assert_eq!(emoji_only("  "), None);
        assert_eq!(emoji_only(""), None);
    }
}
