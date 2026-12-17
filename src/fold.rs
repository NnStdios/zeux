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

/// As `contains`, with `q`'s letters in order but not side by side (the quick switcher's way).
pub fn fuzzy(hay: &str, q: &str) -> u8 {
    let in_order = |h: &str, q: &str| {
        let mut it = h.chars();
        q.chars().all(|c| it.any(|x| x == c))
    };
    let (h, q) = (hay.to_lowercase(), q.to_lowercase());
    if in_order(&h, &q) {
        2
    } else if in_order(&fold(&h), &fold(&q)) {
        1
    } else {
        0
    }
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
        assert_eq!(fuzzy("општи разговор", "opraz"), 1);
        assert_eq!(fuzzy("general", "gnrl"), 2);
        assert_eq!(fuzzy("general", "xyz"), 0);
    }
}
