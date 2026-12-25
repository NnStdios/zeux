//! Ctrl+B, Ctrl+I, Ctrl+Shift+X and Ctrl+Shift+S in the message box: the Markdown marks put
//! round what is selected (or round nothing, the caret between them), and taken away again
//! when it already has them.

/// `text` with `mark` put round (or taken from) the bytes between `anchor` and `cursor`, and
/// the new anchor and cursor, the selection still on the same text.
pub fn wrap(text: &str, anchor: usize, cursor: usize, mark: &str) -> (String, usize, usize) {
    let floor = |mut i: usize| {
        i = i.min(text.len());
        while !text.is_char_boundary(i) {
            i -= 1;
        }
        i
    };
    let (a, c) = (floor(anchor), floor(cursor));
    let (s, e) = (a.min(c), a.max(c));
    let m = mark.len();
    let keep = |ns: usize, ne: usize| if a <= c { (ns, ne) } else { (ne, ns) };
    let sel = &text[s..e];
    // the selection has the marks itself
    if sel.len() >= 2 * m && sel.starts_with(mark) && sel.ends_with(mark) && !(mark == "*" && sel.starts_with("**") && !sel.starts_with("***")) {
        let inner = &sel[m..sel.len() - m];
        let out = format!("{}{inner}{}", &text[..s], &text[e..]);
        let (ns, ne) = keep(s, s + inner.len());
        return (out, ns, ne);
    }
    // the marks stand round it (a single * beside a bold's ** isn't italic's)
    let before = &text[..s];
    let after = &text[e..];
    let round = before.ends_with(mark) && after.starts_with(mark);
    let bold_only = mark == "*" && before.ends_with("**") && after.starts_with("**") && !(before.ends_with("***") && after.starts_with("***"));
    if round && !bold_only {
        let out = format!("{}{sel}{}", &before[..before.len() - m], &after[m..]);
        let (ns, ne) = keep(s - m, e - m);
        return (out, ns, ne);
    }
    let out = format!("{before}{mark}{sel}{mark}{after}");
    let (ns, ne) = keep(s + m, e + m);
    (out, ns, ne)
}

/// A web address pasted over the bytes between `anchor` and `cursor`: they link to it
/// (`[text](address)`), and the caret goes after it. `None`: no selection, more than a line
/// selected, or the clipboard isn't one address.
pub fn link_over(text: &str, anchor: usize, cursor: usize, clip: &str) -> Option<(String, usize)> {
    let url = clip.trim();
    let web = (url.starts_with("https://") || url.starts_with("http://")) && url.len() > 8 && !url.contains(char::is_whitespace);
    let (s, e) = (anchor.min(cursor), anchor.max(cursor));
    if !web || s == e || e > text.len() || !text.is_char_boundary(s) || !text.is_char_boundary(e) {
        return None;
    }
    let sel = &text[s..e];
    // (spaces at its edges, as a double-click takes after a word, stay outside the link)
    let word = sel.trim();
    // (an address over an address is only a paste)
    if word.is_empty() || sel.contains('\n') || word.starts_with("http://") || word.starts_with("https://") {
        return None;
    }
    let (s, e) = (s + (sel.len() - sel.trim_start().len()), e - (sel.len() - sel.trim_end().len()));
    let label = word.replace('[', "\\[").replace(']', "\\]");
    let target = if url.contains(['(', ')', '<', '>']) { format!("<{}>", url.replace('<', "%3C").replace('>', "%3E")) } else { url.to_string() };
    let link = format!("[{label}]({target})");
    let caret = s + link.len();
    Some((format!("{}{link}{}", &text[..s], &text[e..]), caret))
}

#[cfg(test)]
mod link_tests {
    use super::link_over;

    #[test]
    fn an_address_over_words_links_them() {
        assert_eq!(link_over("see the docs here", 4, 12, " https://x.org/a "), Some(("see [the docs](https://x.org/a) here".into(), 31)));
        // the space a double-click takes after a word stays outside; only spaces: a paste
        assert_eq!(link_over("see the docs here", 4, 13, "https://x.org/a"), Some(("see [the docs](https://x.org/a) here".into(), 31)));
        assert_eq!(link_over("a  b", 1, 3, "https://x.org"), None);
        // selected from the right
        assert_eq!(link_over("ab", 2, 0, "https://x.org").map(|x| x.0), Some("[ab](https://x.org)".into()));
        // brackets in the words, brackets in the address
        assert_eq!(link_over("a [b]", 0, 5, "https://w.org/A_(b)").map(|x| x.0), Some("[a \\[b\\]](<https://w.org/A_(b)>)".into()));
        // nothing selected, two lines, an address on an address, not an address
        assert_eq!(link_over("ab", 1, 1, "https://x.org"), None);
        assert_eq!(link_over("a\nb", 0, 3, "https://x.org"), None);
        assert_eq!(link_over("https://y.org", 0, 13, "https://x.org"), None);
        assert_eq!(link_over("ab", 0, 2, "two words"), None);
        assert_eq!(link_over("ab", 0, 2, "https://"), None);
    }
}

#[cfg(test)]
mod tests {
    use super::wrap;

    #[test]
    fn marks_go_round_and_come_off() {
        // round a selection, which stays on the same words
        assert_eq!(wrap("say hi now", 4, 6, "**"), ("say **hi** now".into(), 6, 8));
        // and off again, the selection on them or with them
        assert_eq!(wrap("say **hi** now", 6, 8, "**"), ("say hi now".into(), 4, 6));
        assert_eq!(wrap("say **hi** now", 4, 10, "**"), ("say hi now".into(), 4, 6));
        // nothing selected: the caret between the two
        assert_eq!(wrap("ab", 1, 1, "~~"), ("a~~~~b".into(), 3, 3));
        // selected from the right: the caret stays on the left
        assert_eq!(wrap("say hi now", 6, 4, "*"), ("say *hi* now".into(), 7, 5));
        // italic round bold is both, not bold taken apart
        assert_eq!(wrap("**hi**", 2, 4, "*"), ("***hi***".into(), 3, 5));
        assert_eq!(wrap("***hi***", 3, 5, "*"), ("**hi**".into(), 2, 4));
        // offsets inside a letter, or past the end, are kept to the text
        assert_eq!(wrap("čaj", 1, 9, "||"), ("||čaj||".into(), 2, 6));
    }
}
