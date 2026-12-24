//! The search in Settings: every row's title and what it says about itself, read from the
//! settings pages themselves (ui/settings.slint), so a new row is found without a list to keep.

/// A row of a settings page.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub page: i32,
    /// The titled group it's in on its page ("": none).
    pub section: String,
    pub title: String,
    /// All it can say under its title.
    about: String,
}

/// The pages (AppState.settings-page) by their component, with the name Settings lists them by.
const PAGES: &[(&str, i32, &str)] = &[
    ("AccountsPage", 0, "Accounts & profiles"),
    ("AppearancePage", 1, "Appearance"),
    ("VoicePage", 2, "Voice & video"),
    ("NotificationsPage", 3, "Notifications"),
    ("KeybindsPage", 4, "Keybinds & vim"),
    ("PluginsPage", 5, "Plugins"),
    ("AboutPage", 6, "About"),
    ("CursorPage", 7, "Cursor"),
    ("SharePage", 8, "Share settings"),
    ("MediaPage", 9, "Media"),
];

pub fn page_name(page: i32) -> &'static str {
    PAGES.iter().find(|p| p.1 == page).map_or("", |p| p.2)
}

/// The texts between quotes in a piece of Slint.
fn quoted(code: &str) -> Vec<String> {
    let (mut out, mut now, mut inside, mut escaped) = (Vec::new(), String::new(), false, false);
    for c in code.chars() {
        match (inside, c) {
            (true, _) if escaped => {
                now.push(c);
                escaped = false;
            }
            (true, '\\') => escaped = true,
            (true, '"') => {
                out.push(std::mem::take(&mut now));
                inside = false;
            }
            (true, _) => now.push(c),
            (false, '"') => inside = true,
            _ => {}
        }
    }
    out
}

/// The value of `name` in a row's own properties (its children aren't looked into: they come
/// after them).
fn value<'a>(row: &'a str, name: &str) -> Option<&'a str> {
    let at = row.find(name)?;
    // not inside another row
    if row[1..].find("SettingRow {").is_some_and(|next| next + 1 < at) {
        return None;
    }
    let rest = &row[at + name.len()..];
    let mut inside = false;
    let end = rest.char_indices().find(|(_, c)| {
        inside ^= *c == '"';
        !inside && *c == ';'
    })?;
    Some(&rest[..end.0])
}

/// The rows in the settings' source.
fn rows_of(source: &str) -> Vec<Row> {
    let mut out: Vec<Row> = Vec::new();
    let mut page = None;
    let mut section = String::new();
    let mut at = 0;
    for line in source.split_inclusive('\n') {
        let code = line.trim_start();
        if let Some(name) = code.strip_prefix("component ").or(code.strip_prefix("export component ")) {
            page = PAGES.iter().find(|p| name.starts_with(p.0)).map(|p| p.1);
            section.clear();
        }
        if code.starts_with("Section {") {
            section = value(&source[at..], "title:").map(quoted).and_then(|q| q.into_iter().next()).unwrap_or_default();
        }
        if let (Some(page), Some(i)) = (page, line.find("SettingRow {")) {
            let row = &source[at + i..];
            let title = value(row, "title:").map(quoted).unwrap_or_default();
            let about = value(row, "desc:").map(quoted).unwrap_or_default().join(" ");
            // (one with a title that changes is found by each)
            for title in title.into_iter().filter(|t| !t.is_empty()) {
                out.push(Row { page, section: section.clone(), title, about: about.clone() });
            }
        }
        at += line.len();
    }
    out
}

fn all() -> &'static [Row] {
    static ROWS: std::sync::OnceLock<Vec<Row>> = std::sync::OnceLock::new();
    ROWS.get_or_init(|| rows_of(include_str!("../ui/settings.slint")))
}

/// The rows with every word of `query` in them, those with it in their title first.
pub fn find(query: &str, most: usize) -> Vec<Row> {
    let query = query.trim().to_lowercase();
    let words: Vec<&str> = query.split_whitespace().collect();
    if words.is_empty() {
        return vec![];
    }
    let mut hits: Vec<(u8, &Row)> = all()
        .iter()
        .filter_map(|r| {
            let (title, page) = (r.title.to_lowercase(), page_name(r.page).to_lowercase());
            let everything = format!("{title} {page} {} {}", r.section.to_lowercase(), r.about.to_lowercase());
            let score = match () {
                _ if title.starts_with(&query) => 0,
                _ if title.split(|c: char| !c.is_alphanumeric()).any(|w| w.starts_with(words[0])) && words.iter().all(|w| title.contains(w)) => 1,
                _ if words.iter().all(|w| title.contains(w)) => 2,
                _ if words.iter().all(|w| everything.contains(w)) => 3,
                _ => return None,
            };
            Some((score, r))
        })
        .collect();
    hits.sort_by_key(|h| h.0);
    hits.into_iter().take(most).map(|h| h.1.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_rows() {
        let source = r#"
component NotificationsPage inherits VerticalLayout {
    SettingRow { title: "Sound"; desc: on ? "A \"short\" one; loud" : "None"; Toggle { } }
    Section {
        title: "MORE";
        SettingRow {
            title: "Bare";
            Toggle { }
        }
        SettingRow { title: "Next"; desc: "Two"; }
    }
}
component Card inherits Rectangle {
    SettingRow { title: "Not on a page"; }
}
"#;
        let rows = rows_of(source);
        let short: Vec<_> = rows.iter().map(|r| (r.page, r.section.as_str(), r.title.as_str(), r.about.as_str())).collect();
        assert_eq!(short, [(3, "", "Sound", "A \"short\" one; loud None"), (3, "MORE", "Bare", ""), (3, "MORE", "Next", "Two")]);
    }

    #[test]
    fn finds_the_real_ones() {
        let titles = |q: &str| find(q, 8).into_iter().map(|r| (r.page, r.title)).collect::<Vec<_>>();
        assert_eq!(titles("quiet").first(), Some(&(3, "Quiet hours".to_string())));
        // by what it says, and by words apart
        assert!(titles("do not disturb").iter().any(|t| t.1 == "Quiet hours"));
        assert!(titles("remember rooms").iter().any(|t| t.1 == "Remember open rooms"));
        assert!(find("", 8).is_empty() && find("zzzz", 8).is_empty());
        for p in [0, 1, 2, 3, 7, 9] {
            assert!(all().iter().any(|r| r.page == p), "no rows on page {p}");
        }
    }
}
