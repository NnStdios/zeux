//! The profile picture of somebody a text names, in place of the `@` before the name: in a
//! message, in the message box and in the list after an `@`. The text itself keeps its `@`; the
//! vendored Slint core draws the picture over it (vendor/i-slint-core/textlayout/sharedparley/
//! pictures.rs, which asks `Pictures` here).
use crate::{backend, features, rich, st, AppState, AppWindow, Reactor, Theme};
use i_slint_core::textlayout::sharedparley::{set_picture_source, PictureSource};
use slint::{Color, ComponentHandle, Image, Model, Rgba8Pixel, SharedPixelBuffer};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// How long the message box keeps who its text names: the text is drawn many times a second.
const KEPT: Duration = Duration::from_secs(1);
/// Pictures kept as drawn, before they're made anew.
const MOST: usize = 256;

/// The people an `@` can name in the open chat, as each is written after it. `None`: several
/// go by it, so it says nobody's picture.
pub fn nameable(s: &AppState) -> Vec<(String, Option<Reactor>)> {
    let mut out: Vec<(String, Option<Reactor>)> = Vec::new();
    // (lower case name → its place in `out`, whose it is)
    let mut at: HashMap<String, (usize, String)> = HashMap::new();
    for m in s.get_members().iter().filter(|m| !m.name.trim().is_empty()) {
        let who = Reactor { name: m.name.clone(), avatar: m.avatar.clone(), initials: m.initials.clone(), color: m.color };
        if m.protocol == "matrix" && !m.id.is_empty() {
            out.push((m.id.trim_start_matches('@').to_string(), Some(who.clone())));
        }
        match at.get(&m.name.to_lowercase()) {
            Some((i, id)) if *id != m.id.as_str() => out[*i].1 = None,
            Some(_) => {}
            None => {
                at.insert(m.name.to_lowercase(), (out.len(), m.id.to_string()));
                out.push((m.name.to_string(), Some(who)));
            }
        }
    }
    // who wrote here and isn't in the list (it may not be all here yet)
    for m in s.get_messages().iter().filter(|m| !m.system && !m.author.trim().is_empty()) {
        at.entry(m.author.to_lowercase()).or_insert_with(|| {
            out.push((m.author.to_string(), Some(Reactor { name: m.author, avatar: m.avatar, initials: m.initials, color: m.color })));
            (out.len() - 1, String::new())
        });
    }
    out
}

/// Whom the list after an `@` offers under `written`.
pub fn who(names: &[(String, Option<Reactor>)], written: &str) -> Option<Reactor> {
    let written = written.to_lowercase();
    names.iter().find(|n| n.0.to_lowercase() == written)?.1.clone()
}

/// Where `text` names somebody whose picture is known, and who that is.
fn spots(text: &str, names: &[(String, Option<Reactor>)]) -> Vec<(usize, Reactor)> {
    let written: Vec<&str> = names.iter().map(|n| n.0.as_str()).collect();
    zeux_core::mention_spots(text, &written).into_iter().filter_map(|(r, i)| Some((r.start, names[i].1.clone()?))).collect()
}

const SEP: char = '\u{1e}';

/// What `picture` draws somebody by: all of it, as it can't look anything up.
fn name_of(who: &Reactor, family: &str) -> String {
    let c = who.color;
    format!("{}{SEP}{}{SEP}{:02x}{:02x}{:02x}{SEP}{family}", who.avatar, who.initials, c.red(), c.green(), c.blue())
}

struct Pictures {
    ui: slint::Weak<AppWindow>,
    boxed: RefCell<Option<(String, Instant, Vec<(usize, String)>)>>,
    made: RefCell<HashMap<(String, u32), Image>>,
}

impl PictureSource for Pictures {
    fn has_picture(&self, url: &str) -> bool {
        rich::user_of(url).is_some()
    }

    fn watch(&self) {
        if let Some(ui) = self.ui.upgrade() {
            st(&ui).get_avatar_rev();
        }
    }

    fn of_link(&self, url: &str) -> Option<String> {
        let (id, name) = rich::user_of(url)?;
        let ui = self.ui.upgrade()?;
        // (read, so the text is drawn again when the member list comes)
        st(&ui).get_members();
        Some(name_of(&backend::named(&id, &name), &ui.global::<Theme>().get_font_family()))
    }

    fn of_input(&self, text: &str) -> Vec<(usize, String)> {
        if !text.contains('@') {
            return Vec::new();
        }
        let Some(ui) = self.ui.upgrade() else { return Vec::new() };
        let s = st(&ui);
        // the message box only, not a search field
        if s.get_draft() != text {
            return Vec::new();
        }
        let _ = (s.get_members(), s.get_messages());
        if let Some((_, _, found)) = self.boxed.borrow().as_ref().filter(|b| b.0 == text && b.1.elapsed() < KEPT) {
            return found.clone();
        }
        let family = ui.global::<Theme>().get_font_family();
        let found: Vec<_> = spots(text, &nameable(&s)).into_iter().map(|(at, who)| (at, name_of(&who, &family))).collect();
        *self.boxed.borrow_mut() = Some((text.to_string(), Instant::now(), found.clone()));
        found
    }

    fn picture(&self, name: &str, px: u32) -> Image {
        let mut parts = name.split(SEP);
        let mut part = || parts.next().unwrap_or_default();
        let (avatar, initials, color, family) = (part(), part(), part(), part());
        let loaded = backend::avatar_of(avatar);
        // the picture once it's here, their initials until then
        let key = (if loaded.size().width > 0 { avatar.to_string() } else { name.to_string() }, px);
        if let Some(i) = self.made.borrow().get(&key) {
            return i.clone();
        }
        let made = loaded.to_rgba8().filter(|p| p.width() > 0).map(|p| Image::from_rgba8(round(&p, px))).unwrap_or_else(|| lettered(initials, color, family, px));
        let mut all = self.made.borrow_mut();
        if all.len() >= MOST {
            all.clear();
        }
        all.insert(key, made.clone());
        made
    }
}

/// The middle of `src` as a circle `px` wide, each pixel the mean of those it covers.
fn round(src: &SharedPixelBuffer<Rgba8Pixel>, px: u32) -> SharedPixelBuffer<Rgba8Pixel> {
    let (w, h) = (src.width() as usize, src.height() as usize);
    let side = w.min(h);
    let (ox, oy) = ((w - side) / 2, (h - side) / 2);
    let from = src.as_slice();
    let n = px as usize;
    let span = |i: usize| {
        let a = i * side / n;
        a..((i + 1) * side).div_ceil(n).clamp(a + 1, side)
    };
    let mut out = SharedPixelBuffer::<Rgba8Pixel>::new(px, px);
    for (i, p) in out.make_mut_slice().iter_mut().enumerate() {
        let (x, y) = (i % n, i / n);
        let (mut sum, mut alpha, mut count) = ([0u64; 3], 0u64, 0u64);
        for sy in span(y) {
            for sx in span(x) {
                let s = from[(sy + oy) * w + sx + ox];
                let a = s.a as u64;
                sum = [sum[0] + s.r as u64 * a, sum[1] + s.g as u64 * a, sum[2] + s.b as u64 * a];
                alpha += a;
                count += 1;
            }
        }
        if alpha > 0 {
            let inside = backend::corner_coverage(x as f32 + 0.5, y as f32 + 0.5, px as f32, px as f32 / 2.0, 2.0);
            let c = |s: u64| (s / alpha) as u8;
            *p = Rgba8Pixel { r: c(sum[0]), g: c(sum[1]), b: c(sum[2]), a: (alpha as f32 / count as f32 * inside).round() as u8 };
        }
    }
    out
}

/// Their initials on their colour, as `Avatar` (ui/components.slint) has them without a picture.
fn lettered(initials: &str, color: &str, family: &str, px: u32) -> Image {
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('"', "&quot;");
    let v = u32::from_str_radix(color, 16).unwrap_or(0x808080);
    let c = Color::from_rgb_u8((v >> 16) as u8, (v >> 8) as u8, v as u8);
    let hex = |c: Color| format!("#{:02x}{:02x}{:02x}", c.red(), c.green(), c.blue());
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{px}" height="{px}" viewBox="0 0 100 100"><defs><linearGradient id="g" x1="0.2" y1="0" x2="0.8" y2="1"><stop offset="0" stop-color="{}"/><stop offset="1" stop-color="{}"/></linearGradient></defs><circle cx="50" cy="50" r="50" fill="url(#g)"/><text x="50" y="66" text-anchor="middle" font-family="{}" font-size="{}" font-weight="700" fill="#ffffff">{}</text></svg>"##,
        hex(c.brighter(0.25)),
        hex(c.darker(0.35)),
        esc(family),
        if initials.chars().count() > 1 { 44 } else { 54 },
        esc(initials),
    );
    Image::load_from_svg_data(svg.as_bytes()).unwrap_or_default()
}

pub fn wire(ui: &AppWindow) {
    set_picture_source(Rc::new(Pictures { ui: ui.as_weak(), boxed: RefCell::default(), made: RefCell::default() }));
}

/// How the list after an `@` writes everybody it offers (`features::mention_names`).
pub fn offered(s: &AppState) -> Vec<(String, String)> {
    let msgs = s.get_messages();
    let mut names: Vec<String> = (0..msgs.row_count()).rev().filter_map(|i| msgs.row_data(i)).filter(|m| !m.system).map(|m| m.author.to_string()).collect();
    let members: Vec<crate::Member> = s.get_members().iter().collect();
    names.extend(members.iter().map(|m| m.name.to_string()));
    names.retain(|n| !n.trim().is_empty());
    names.iter().flat_map(|n| features::mention_names(n, &members)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_two_have_says_nobodys_picture() {
        let who = |n: &str| Some(Reactor { name: n.into(), ..Default::default() });
        let names = vec![("ana:x.org".to_string(), who("ana")), ("Rob".to_string(), None), ("Rob Smith".to_string(), who("Rob Smith"))];
        let at = |t: &str| spots(t, &names).into_iter().map(|(i, w)| (i, w.name.to_string())).collect::<Vec<_>>();
        assert_eq!(at("hi @ana:x.org and @rob smith, @Rob"), [(3, "ana".to_string()), (18, "Rob Smith".to_string())]);
        assert_eq!(super::who(&names, "ANA:x.org").unwrap().name, "ana");
        assert!(super::who(&names, "Rob").is_none());
    }

    #[test]
    fn a_picture_is_a_circle_of_its_middle() {
        // twice as wide as high: red, its left and right quarter blue
        let mut src = SharedPixelBuffer::<Rgba8Pixel>::new(80, 40);
        for (i, p) in src.make_mut_slice().iter_mut().enumerate() {
            let middle = (20..60).contains(&(i % 80));
            *p = Rgba8Pixel { r: if middle { 200 } else { 0 }, g: 0, b: if middle { 0 } else { 200 }, a: 255 };
        }
        let out = round(&src, 18);
        let at = |x: usize, y: usize| out.as_slice()[y * 18 + x];
        assert_eq!((out.width(), out.height()), (18, 18));
        assert_eq!(at(9, 9), Rgba8Pixel { r: 200, g: 0, b: 0, a: 255 });
        assert_eq!(at(0, 9).b, 0);
        assert_eq!(at(0, 0).a, 0);
        // one smaller than it's drawn
        assert_eq!(round(&SharedPixelBuffer::new(4, 4), 18).width(), 18);
    }
}
