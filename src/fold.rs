//! Search across writing styles: a query typed in Latin letters also finds Cyrillic text (and
//! the other way round), and plain letters find accented ones (c finds č and ć), as a weaker
//! match than the text as it's written.

/// `s` lowercased, Cyrillic in Latin letters (as Serbian writes it, plus the letters Russian and
/// Ukrainian have), accents dropped: "Ђорђе Џаковић" and "Đorđe Džaković" both fold to
/// "dorde dzakovic", and so does "Djordje Dzakovic" (dj is how đ is typed without it).
pub fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars().flat_map(char::to_lowercase) {
        let t: &str = match c {
            'а' => "a",
            'б' => "b",
            'в' => "v",
            'г' | 'ґ' => "g",
            'д' | 'ђ' => "d",
            'е' | 'ё' | 'э' | 'є' => "e",
            'ж' | 'з' => "z",
            'и' | 'і' | 'ї' => "i",
            'ј' | 'й' => "j",
            'к' => "k",
            'л' => "l",
            'љ' => "lj",
            'м' => "m",
            'н' => "n",
            'њ' => "nj",
            'о' => "o",
            'п' => "p",
            'р' => "r",
            'с' => "s",
            'т' => "t",
            'ћ' | 'ц' | 'ч' => "c",
            'у' | 'ў' => "u",
            'ф' => "f",
            'х' => "h",
            'џ' => "dz",
            'ш' => "s",
            'щ' => "sc",
            'ы' => "y",
            'ю' => "ju",
            'я' => "ja",
            'ъ' | 'ь' => "",
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => "a",
            'ç' | 'ć' | 'č' | 'ĉ' | 'ċ' => "c",
            'ď' | 'đ' => "d",
            'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ė' | 'ę' | 'ě' => "e",
            'ğ' | 'ģ' => "g",
            'ì' | 'í' | 'î' | 'ï' | 'ī' | 'į' | 'ı' => "i",
            'ķ' => "k",
            'ł' | 'ľ' | 'ĺ' | 'ļ' => "l",
            'ñ' | 'ń' | 'ň' | 'ņ' => "n",
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ő' => "o",
            'ŕ' | 'ř' => "r",
            'ś' | 'š' | 'ş' | 'ș' => "s",
            'ß' => "ss",
            'ť' | 'ţ' | 'ț' => "t",
            'ù' | 'ú' | 'û' | 'ü' | 'ū' | 'ů' | 'ű' | 'ų' => "u",
            'ý' | 'ÿ' => "y",
            'ź' | 'ż' | 'ž' => "z",
            _ => {
                out.push(c);
                continue;
            }
        };
        out.push_str(t);
    }
    // đ typed as dj
    out.replace("dj", "d")
}

/// How `hay` has `q` in it: 2 as written (case aside), 1 only once both are folded (another
/// alphabet, or without accents), 0 not at all. An empty `q` is in everything.
pub fn contains(hay: &str, q: &str) -> u8 {
    let (h, q) = (hay.to_lowercase(), q.to_lowercase());
    if h.contains(&q) {
        2
    } else if fold(&h).contains(&fold(&q)) {
        1
    } else {
        0
    }
}

/// How well `hay` matches `q`, higher first; None when it doesn't (the quick switcher's way).
/// In order of weight: the letters side by side (else only in order, spread out), at the
/// start of a word, at the very start; and within each, the text as written beats it in
/// another alphabet or without its accents. So "srps" ranks "СРПСКА" above a long name that
/// only has s, r, p and s somewhere in it.
pub fn rank(hay: &str, q: &str) -> Option<i32> {
    let (h, q) = (hay.to_lowercase(), q.to_lowercase());
    if q.is_empty() {
        return Some(0);
    }
    // side by side: the best place it's found
    let side = |h: &str, q: &str| {
        h.match_indices(q)
            .map(|(i, _)| {
                let word = h[..i].chars().next_back().is_none_or(|c| !c.is_alphanumeric());
                if i == 0 { 30 } else if word { 20 } else { 0 }
            })
            .max()
    };
    // in order: fewer letters between them is better
    let spread = |h: &str, q: &str| {
        let h: Vec<char> = h.chars().collect();
        let (mut at, mut first, mut gaps) = (0, None, 0);
        for c in q.chars() {
            let i = at + h[at..].iter().position(|&x| x == c)?;
            if first.is_some() {
                gaps += i - at;
            }
            first.get_or_insert(i);
            at = i + 1;
        }
        Some(-(gaps.min(30) as i32))
    };
    let (fh, fq) = (fold(&h), fold(&q));
    side(&h, &q)
        .map(|b| 100 + b)
        .or_else(|| side(&fh, &fq).map(|b| 92 + b))
        .or_else(|| spread(&h, &q).map(|b| 40 + b))
        .or_else(|| spread(&fh, &fq).map(|b| 34 + b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn latin_and_cyrillic_find_each_other() {
        assert_eq!(fold("Ђорђе Џаковић"), "dorde dzakovic");
        assert_eq!(fold("Đorđe Džaković"), "dorde dzakovic");
        assert_eq!(fold("Djordje"), "dorde");
        assert_eq!(contains("Живот", "zivot"), 1);
        assert_eq!(contains("život", "живот"), 1);
        assert_eq!(contains("Život", "živ"), 2);
        assert_eq!(contains("Љубав", "ljub"), 1);
        assert_eq!(contains("Москва", "moskva"), 1);
        assert_eq!(contains("hello", "zdravo"), 0);
        assert_eq!(contains("anything", ""), 2);
        assert!(rank("општи разговор", "opraz").is_some());
        assert!(rank("general", "gnrl").is_some());
        assert_eq!(rank("general", "xyz"), None);
    }

    #[test]
    fn letters_side_by_side_rank_first() {
        let r = |h| rank(h, "srps").unwrap_or(i32::MIN);
        // the folded name with the letters together beats one that has them spread out
        assert!(r("СРПСКА НОВА ГОДИНА") > r("Daler Mehndi, Discord bridge bot, Pizza, Stefan"));
        // as written beats folded, at the same kind of place
        assert!(r("srpska") > r("српска"));
        // the start of a word beats inside one
        assert!(rank("nova srpska", "srps") > rank("asrpska", "srps"));
        // closer letters beat spread ones
        assert!(rank("general", "gen") > rank("gxexn", "gen"));
        assert!(rank("gxexn", "gen") > rank("g-------e-------n", "gen"));
    }
}
