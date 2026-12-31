//! Shares the Rust that Slint makes of the interface out over several crates.
//!
//! What it makes is one module: the types and globals, then a module `sc_<name>` for each component
//! (which uses those under it, never one above), then the windows. The windows go to zeux-ui-window,
//! a component that only one of the window's own is made of goes with that one to a zeux-ui-part,
//! and what's left, used from everywhere, is zeux-ui-base's. What was private to the module is made
//! public, as other crates use it now.
//!
//! It goes by the form of Slint's output, which can change with its version. Then this, or the
//! compiler after it, stops with an error: raise it together with Slint.

use quote::ToTokens;
use std::collections::{BTreeMap, BTreeSet};

pub struct Shares {
    pub base: String,
    pub parts: Vec<String>,
    pub window: String,
}

/// A component's module.
struct Module<'a> {
    code: &'a str,
    /// The components it is made of.
    uses: BTreeSet<&'a str>,
}

pub fn split(code: &str, parts: usize) -> Shares {
    let file = items(code);
    let (generated, after) = file.split_first().expect("Slint made nothing");
    let open = generated.find('{').expect("Slint's output isn't a module");
    let (name, inside) = (&generated[..open], &generated[open + 1..generated.rfind('}').unwrap()]);
    assert!(name.trim_start().starts_with("mod slint_generated"), "Slint's output starts with {name:?}");
    let (allows, inside) = inner_attributes(inside);

    let mut header = format!("{allows}\n");
    let mut modules = BTreeMap::new();
    let mut rest = vec![];
    for item in items(inside) {
        let what = without_attributes(item);
        if let Some(m) = what.strip_prefix("mod sc_") {
            let name = m.split([' ', '{']).next().unwrap();
            modules.insert(name, Module { code: item, uses: BTreeSet::new() });
        } else if what.starts_with("use sc_") {
            // (each share says this for its own)
        } else if what.starts_with("use ") {
            header.push_str(item);
            header.push('\n');
        } else {
            rest.push((item, what));
        }
    }
    assert!(!modules.is_empty(), "no components in Slint's output");

    // The type of a component is `Inner` and its name, those in it have more after that
    let owner: BTreeMap<&str, &str> = modules
        .iter()
        .flat_map(|(name, m)| declared(m.code).into_iter().map(move |ty| (ty, *name)))
        .collect();
    let used = |code| inner_names(code).into_iter().filter_map(|ty| owner.get(ty).copied()).collect::<BTreeSet<_>>();
    let uses: Vec<_> = modules.iter().map(|(name, m)| (*name, used(m.code))).collect();
    for (name, mut uses) in uses {
        uses.remove(name);
        modules.get_mut(name).unwrap().uses = uses;
    }

    // The windows: `pub struct AppWindow (sp :: VRc < … InnerAppWindow >)`, and all that's theirs
    let windows: Vec<String> = rest
        .iter()
        .filter_map(|(_, what)| what.strip_prefix("pub struct r#")?.split_once(" (sp :: VRc <"))
        .map(|(name, _)| name.trim().to_owned())
        .collect();
    assert!(!windows.is_empty(), "no windows in Slint's output");
    let of_window = |item: &str| {
        inner_names(item).iter().any(|ty| {
            let ty = &ty["Inner".len()..];
            windows.iter().any(|w| ty.strip_prefix(w.as_str()).is_some_and(|more| more.is_empty() || more.starts_with('_')))
        }) || windows.iter().any(|w| item.contains(&format!("r#{w} ")))
    };
    let (of_windows, shared): (Vec<_>, Vec<_>) = rest.into_iter().partition(|(item, _)| of_window(item));

    // Which of the components the windows are made of each one is in
    let mut within: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    let mut todo: Vec<(&str, &str)> = of_windows.iter().flat_map(|(item, _)| used(item)).map(|m| (m, m)).collect();
    while let Some((name, top)) = todo.pop() {
        if within.entry(name).or_default().insert(top) {
            todo.extend(modules[name].uses.iter().map(|m| (*m, top)));
        }
    }
    // (one that nothing uses isn't in here: left out)
    let mut groups: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut base = vec![];
    for (name, tops) in &within {
        match tops.len() {
            1 => groups.entry(tops.first().unwrap()).or_default().push(name),
            _ => base.push(*name),
        }
    }
    // The biggest first, each to the crate with the least so far
    let size = |names: &[&str]| names.iter().map(|m| modules[m].code.len()).sum::<usize>();
    let mut groups: Vec<_> = groups.into_values().collect();
    groups.sort_by_key(|g| std::cmp::Reverse(size(g)));
    let mut shares = vec![vec![]; parts];
    for group in groups {
        shares.iter_mut().min_by_key(|s| size(s)).unwrap().extend(group);
    }

    let components = |names: &[&str]| -> String {
        names
            .iter()
            .map(|name| {
                let code = without_super(modules[name].code).replacen("mod sc_", "pub mod sc_", 1);
                format!("{code}\npub use sc_{name}::*;\n")
            })
            .collect()
    };
    let module = |uses: &str, code: &str| format!("pub mod generated {{\n{header}{uses}{code}\n}}\n");
    let shared: String = shared.iter().map(|(item, _)| public(item) + "\n").collect();
    let of_windows: String = of_windows.iter().flat_map(|(item, _)| [item, "\n"]).collect();
    let all: String = (1..=parts).map(|i| format!("pub use zeux_ui_part{i}::generated::*;\n")).collect();
    Shares {
        base: module("", &(shared + &components(&base))),
        parts: shares.iter().map(|names| module("pub use zeux_ui_base::generated::*;\n", &components(names))).collect(),
        window: format!(
            "{name}{{\n{header}pub use zeux_ui_base::generated::*;\n{all}{of_windows}\n}}\n{}",
            after.join("\n")
        ),
    }
}

/// The items one after another in `code`, each with its attributes.
fn items(code: &str) -> Vec<&str> {
    let b = code.as_bytes();
    let (mut found, mut start, mut depth, mut i) = (vec![], 0, 0usize, 0);
    while i < b.len() {
        match b[i] {
            b'{' | b'(' | b'[' => depth += 1,
            b'}' | b')' | b']' => {
                depth -= 1;
                // `use a::{b};` and `const A: B = {…};` go on to the semicolon
                if depth == 0 && b[i] == b'}' && !code[i + 1..].trim_start().starts_with(';') {
                    found.push(code[start..=i].trim());
                    start = i + 1;
                }
            }
            b';' if depth == 0 => {
                found.push(code[start..=i].trim());
                start = i + 1;
            }
            b'"' => {
                // r"…", r#"…"#
                let hashes = b[..i].iter().rev().take_while(|c| **c == b'#').count();
                if i > hashes && b[i - hashes - 1] == b'r' {
                    let end = format!("\"{}", "#".repeat(hashes));
                    i += 1 + code[i + 1..].find(&end).expect("a string without an end") + hashes;
                } else {
                    i += 1;
                    while b[i] != b'"' {
                        i += if b[i] == b'\\' { 2 } else { 1 };
                    }
                }
            }
            // 'a', '\n', and not the lifetime 'a
            b'\'' if b[i + 1] == b'\\' => i += 2 + code[i + 3..].find('\'').unwrap() + 1,
            b'\'' => {
                let c = code[i + 1..].chars().next().unwrap().len_utf8();
                if b[i + 1 + c] == b'\'' {
                    i += 1 + c;
                }
            }
            _ => {}
        }
        i += 1;
    }
    assert!(code[start..].trim().is_empty(), "Slint's output ends in the middle");
    found
}

/// `# ! [allow (…)]` at the start of a module, and what follows them.
fn inner_attributes(code: &str) -> (&str, &str) {
    let mut end = 0;
    while code[end..].trim_start().starts_with("# !") {
        end += attribute(&code[end..]);
    }
    code.split_at(end)
}

fn without_attributes(mut item: &str) -> &str {
    while item.trim_start().starts_with('#') {
        item = &item[attribute(item)..];
    }
    item.trim_start()
}

/// How long the attribute at the start of `code` is.
fn attribute(code: &str) -> usize {
    let mut depth = 0;
    for (i, c) in code.char_indices() {
        match c {
            '[' => depth += 1,
            ']' if depth == 1 => return i + 1,
            ']' => depth -= 1,
            _ => {}
        }
    }
    panic!("an attribute without an end")
}

/// Every `Inner…` in `code`.
fn inner_names(code: &str) -> BTreeSet<&str> {
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let b = code.as_bytes();
    code.match_indices("Inner")
        .filter(|(i, _)| *i == 0 || !word(b[i - 1]))
        .map(|(i, _)| &code[i..i + b[i..].iter().take_while(|c| word(**c)).count()])
        .collect()
}

/// The `Inner…` types that `code` declares.
fn declared(code: &str) -> Vec<&str> {
    code.match_indices("struct Inner")
        .map(|(i, _)| code[i + "struct ".len()..].split(|c: char| !c.is_ascii_alphanumeric() && c != '_').next().unwrap())
        .collect()
}

/// `code` with `pub` for each `pub (super)`, which can have a line's end in it.
fn without_super(code: &str) -> String {
    let mut parts = code.split("(super)").peekable();
    let mut out = String::with_capacity(code.len());
    while let Some(part) = parts.next() {
        out.push_str(part);
        if parts.peek().is_some() && !part.trim_end().ends_with("pub") {
            out.push_str("(super)");
        }
    }
    out
}

/// `item` with everything in it public.
fn public(item: &str) -> String {
    use syn::{Fields, ImplItem, Item, Visibility};
    let all = || Visibility::Public(Default::default());
    let mut parsed: Item = syn::parse_str(item).unwrap_or_else(|e| panic!("Slint's output has {e}: {}", &item[..item.len().min(200)]));
    match &mut parsed {
        Item::Struct(s) => {
            s.vis = all();
            match &mut s.fields {
                Fields::Named(f) => f.named.iter_mut().for_each(|f| f.vis = all()),
                Fields::Unnamed(f) => f.unnamed.iter_mut().for_each(|f| f.vis = all()),
                Fields::Unit => {}
            }
        }
        Item::Impl(i) if i.trait_.is_none() => {
            for item in &mut i.items {
                match item {
                    ImplItem::Fn(f) => f.vis = all(),
                    ImplItem::Const(c) => c.vis = all(),
                    _ => {}
                }
            }
        }
        Item::Enum(e) => e.vis = all(),
        Item::Fn(f) => f.vis = all(),
        Item::Static(s) => s.vis = all(),
        Item::Const(c) if c.ident != "_" => c.vis = all(),
        Item::Type(t) => t.vis = all(),
        _ => {}
    }
    parsed.to_token_stream().to_string()
}
