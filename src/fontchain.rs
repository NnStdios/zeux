//! The font list in Settings: fonts in order of preference, "system" (the desktop's UI font)
//! being one of them. Zeux draws with the first one that is installed here; characters a font
//! lacks still come from the system's own glyph fallback. Saved as `theme.font = "A, B, system"`.

/// The desktop's UI font, as an entry of the list.
pub const SYSTEM: &str = "system";

/// Reads a saved list. Nothing saved: the bundled font, then the system's. A single font from
/// before the list (or from a theme) gets the system font after it, so there is always a
/// fallback; that single font being `legacy` (the old default) means the bundled font. In a
/// list it is a font like any other (Inter can be picked on Linux).
pub fn parse(saved: Option<&str>, bundled: &str, legacy: &str) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    let single = !saved.unwrap_or("").contains(',');
    for f in saved.unwrap_or("").split(',') {
        let f = f.trim();
        if f.is_empty() {
            continue;
        }
        let f = if f.eq_ignore_ascii_case(SYSTEM) {
            SYSTEM
        } else if single && f == legacy {
            bundled
        } else {
            f
        };
        if !v.iter().any(|x| x.eq_ignore_ascii_case(f)) {
            v.push(f.to_string());
        }
    }
    if v.is_empty() {
        v.push(bundled.to_string());
    }
    if !v.iter().any(|x| x == SYSTEM) {
        v.push(SYSTEM.to_string());
    }
    v
}

pub fn join(v: &[String]) -> String {
    v.join(", ")
}

/// The entry Zeux uses: the first that is installed ("system" always is).
pub fn resolve<'a>(v: &'a [String], installed: impl Fn(&str) -> bool) -> Option<&'a str> {
    v.iter().map(String::as_str).find(|f| *f == SYSTEM || installed(f))
}

/// Puts a font first (moving it there if it is already in the list).
pub fn add(v: &mut Vec<String>, f: &str) {
    let f = if f.eq_ignore_ascii_case(SYSTEM) { SYSTEM } else { f };
    v.retain(|x| !x.eq_ignore_ascii_case(f));
    v.insert(0, f.to_string());
}

/// Takes an entry out; the last one stays.
pub fn remove(v: &mut Vec<String>, i: usize) {
    if v.len() > 1 && i < v.len() {
        v.remove(i);
    }
}

/// Moves an entry `d` places up (`d` < 0) or down; the ones in between make room (a drag).
pub fn shift(v: &mut Vec<String>, i: usize, d: i32) {
    let j = i as i64 + d as i64;
    if i < v.len() && j >= 0 && (j as usize) < v.len() {
        let f = v.remove(i);
        v.insert(j as usize, f);
    }
}

/// Popular Google Fonts, for the search until the font service is there.
pub const GOOGLE: &[&str] = &[
    "Inter",
    "Manrope",
    "Outfit",
    "Plus Jakarta Sans",
    "Space Grotesk",
    "DM Sans",
    "IBM Plex Sans",
    "Noto Sans",
    "Roboto",
    "Open Sans",
    "Lato",
    "Nunito",
    "Rubik",
    "Work Sans",
    "JetBrains Mono",
    "Fira Code",
    "Source Code Pro",
    "IBM Plex Mono",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_font_dragged_down_lets_the_others_up() {
        let mut v: Vec<String> = ["a", "b", "c", "d"].map(String::from).to_vec();
        shift(&mut v, 0, 2);
        assert_eq!(v, ["b", "c", "a", "d"]);
        shift(&mut v, 3, -3);
        assert_eq!(v, ["d", "b", "c", "a"]);
        shift(&mut v, 1, 9);
        assert_eq!(v, ["d", "b", "c", "a"]);
    }

    #[test]
    fn a_list_with_the_system_font() {
        let b = "Maple Mono NFP";
        assert_eq!(parse(None, b, "Segoe UI"), vec![b, SYSTEM]);
        // before the list: one font, or "system"
        assert_eq!(parse(Some("Fira Code"), b, "Segoe UI"), vec!["Fira Code", SYSTEM]);
        assert_eq!(parse(Some("system"), b, "Segoe UI"), vec![SYSTEM]);
        assert_eq!(parse(Some("Segoe UI"), b, "Segoe UI"), vec![b, SYSTEM]);
        // picked in a list: kept
        assert_eq!(parse(Some("Segoe UI, system"), b, "Segoe UI"), vec!["Segoe UI", SYSTEM]);
        let mut v = parse(Some(" Inter , System, Inter,Fira Code"), b, "Segoe UI");
        assert_eq!(v, vec!["Inter", SYSTEM, "Fira Code"]);
        assert_eq!(join(&v), "Inter, system, Fira Code");
        // Inter isn't installed: the system font is next
        assert_eq!(resolve(&v, |f| f != "Inter"), Some(SYSTEM));
        add(&mut v, "Fira Code");
        assert_eq!(v, vec!["Fira Code", "Inter", SYSTEM]);
        shift(&mut v, 0, 1);
        shift(&mut v, 2, 1);
        assert_eq!(v, vec!["Inter", "Fira Code", SYSTEM]);
        remove(&mut v, 0);
        remove(&mut v, 0);
        remove(&mut v, 0);
        assert_eq!(v, vec![SYSTEM]);
    }
}
