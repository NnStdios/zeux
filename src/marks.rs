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
