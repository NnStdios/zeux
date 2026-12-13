//! Themes from a palette, as kosm makes them: black, white and the hues of a 12-step color
//! wheel (red at 0°, then orange, yellow, lime, green, teal, cyan, sky, blue, purple, magenta,
//! pink, 30° apart). Hues left out are mixed from the nearest set ones on either side. Roles
//! give the colors their meaning (the accent is cyan unless `[roles]` says otherwise), and
//! every theme key a file leaves out is worked out from them, with the same OKLCH steps kosm
//! uses for muted text, raised surfaces and the like. A key the file sets always wins.

use std::collections::HashMap;

use crate::theme::{hex, ThemeSpec};

/// The wheel, in order (kosm's `Palette.Hue`).
pub const HUES: [&str; 12] = ["red", "orange", "yellow", "lime", "green", "teal", "cyan", "sky", "blue", "purple", "magenta", "pink"];

/// A color in OKLCH (lightness 0..1, chroma, hue in degrees) with alpha.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lch {
    pub l: f32,
    pub c: f32,
    pub h: f32,
    pub a: f32,
}

fn to_linear(c: f32) -> f32 {
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

fn from_linear(c: f32) -> f32 {
    if c <= 0.0031308 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }
}

impl Lch {
    pub fn from_color(c: slint::Color) -> Lch {
        let (r, g, b) = (to_linear(c.red() as f32 / 255.0), to_linear(c.green() as f32 / 255.0), to_linear(c.blue() as f32 / 255.0));
        let l = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b).cbrt();
        let m = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b).cbrt();
        let s = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b).cbrt();
        let (ll, aa, bb) = (
            0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s,
            1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s,
            0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s,
        );
        Lch { l: ll, c: (aa * aa + bb * bb).sqrt(), h: bb.atan2(aa).to_degrees().rem_euclid(360.0), a: c.alpha() as f32 / 255.0 }
    }

    /// Back to sRGB; outside its gamut the chroma is lowered until it fits.
    pub fn to_color(self) -> slint::Color {
        let l = self.l.clamp(0.0, 1.0);
        let mut c = self.c.max(0.0);
        for _ in 0..24 {
            let (r, g, b) = self.rgb(l, c);
            let ok = [r, g, b].iter().all(|v| (-0.0005..=1.0005).contains(v));
            if ok || c < 0.0005 {
                let q = |v: f32| (from_linear(v.clamp(0.0, 1.0)) * 255.0).round() as u8;
                return slint::Color::from_argb_u8((self.a.clamp(0.0, 1.0) * 255.0).round() as u8, q(r), q(g), q(b));
            }
            c *= 0.9;
        }
        let v = (from_linear(l * l * l) * 255.0).round() as u8;
        slint::Color::from_argb_u8((self.a * 255.0).round() as u8, v, v, v)
    }

    fn rgb(self, l: f32, c: f32) -> (f32, f32, f32) {
        let (a, b) = (c * self.h.to_radians().cos(), c * self.h.to_radians().sin());
        let l_ = (l + 0.3963377774 * a + 0.2158037573 * b).powi(3);
        let m_ = (l - 0.1055613458 * a - 0.0638541728 * b).powi(3);
        let s_ = (l - 0.0894841775 * a - 1.2914855480 * b).powi(3);
        (
            4.0767416621 * l_ - 3.3077115913 * m_ + 0.2309699292 * s_,
            -1.2684380046 * l_ + 2.6097574011 * m_ - 0.3413193965 * s_,
            -0.0041960863 * l_ - 0.7034186147 * m_ + 1.7076147010 * s_,
        )
    }

    /// kosm's modifier: lightness and chroma added (chroma never below 0).
    fn step(self, dl: f32, dc: f32) -> Lch {
        Lch { l: self.l + dl, c: (self.c + dc).max(0.0), ..self }
    }

    /// `amount` of the way to `o`, in OKLab (straight, so a mix of far hues goes through gray
    /// rather than around the wheel).
    pub fn mix(self, o: Lch, amount: f32) -> Lch {
        let ab = |x: Lch| (x.c * x.h.to_radians().cos(), x.c * x.h.to_radians().sin());
        let ((a1, b1), (a2, b2)) = (ab(self), ab(o));
        let t = amount;
        let (a, b) = (a1 + (a2 - a1) * t, b1 + (b2 - b1) * t);
        Lch { l: self.l + (o.l - self.l) * t, c: (a * a + b * b).sqrt(), h: b.atan2(a).to_degrees().rem_euclid(360.0), a: self.a + (o.a - self.a) * t }
    }

    fn hex(self) -> String {
        let c = self.to_color();
        if c.alpha() == 255 {
            format!("#{:02x}{:02x}{:02x}", c.red(), c.green(), c.blue())
        } else {
            format!("#{:02x}{:02x}{:02x}{:02x}", c.red(), c.green(), c.blue(), c.alpha())
        }
    }

    fn alpha(self, a: f32) -> Lch {
        Lch { a, ..self }
    }
}

/// Every hue of the wheel, black and white: the ones a palette leaves out mixed from the
/// nearest set ones on either side (by wheel position); none set gives gray.
pub fn resolve(p: &HashMap<String, String>) -> Option<HashMap<&'static str, Lch>> {
    let get = |k: &str| p.get(k).and_then(|v| hex(v)).map(Lch::from_color);
    let black = get("black")?;
    let white = get("white")?;
    let wheel: Vec<Option<Lch>> = HUES.iter().map(|h| get(h)).collect();
    let gray = black.mix(white, 0.5);
    let mut out: HashMap<&'static str, Lch> = HashMap::new();
    out.insert("black", black);
    out.insert("white", white);
    out.insert("gray", gray);
    let n = HUES.len();
    for (i, name) in HUES.iter().enumerate() {
        let v = match wheel[i] {
            Some(c) => c,
            None => {
                let before = (1..n).find_map(|d| wheel[(i + n - d) % n].map(|c| (d, c)));
                let after = (1..n).find_map(|d| wheel[(i + d) % n].map(|c| (d, c)));
                match (before, after) {
                    (Some((db, cb)), Some((da, ca))) => cb.mix(ca, db as f32 / (db + da) as f32),
                    _ => gray,
                }
            }
        };
        out.insert(name, v);
    }
    Some(out)
}

/// Fills every key `spec` leaves out from its `[palette]` (and `[roles]`); without a palette
/// it is left as it is.
pub fn fill(spec: &mut ThemeSpec) {
    let Some(pal) = spec.palette.as_ref().and_then(resolve) else { return };
    let roles = spec.roles.clone().unwrap_or_default();
    // a role: a palette name ("blue") or a color of its own
    let role = |k: &str, d: &str| -> Lch {
        let v = roles.get(k).map(String::as_str).unwrap_or(d);
        pal.get(v).copied().or_else(|| hex(v).map(Lch::from_color)).unwrap_or(pal["gray"])
    };
    let dark = spec.dark.unwrap_or_else(|| role("background", "black").l < 0.5);
    spec.dark = Some(dark);
    let (bg, fg) = if dark { (role("background", "black"), role("foreground", "white")) } else { (role("background", "white"), role("foreground", "black")) };
    // kosm's mode-aware steps go away from the background: lighter in dark mode
    let away = if dark { 1.0 } else { -1.0 };
    let accent = role("accent", "cyan");
    let secondary = role("secondary", "blue");
    let tertiary = role("tertiary", "magenta");
    let set = |slot: &mut Option<String>, c: Lch| {
        if slot.is_none() {
            *slot = Some(c.hex());
        }
    };
    set(&mut spec.bg, bg);
    set(&mut spec.text, fg);
    // Zeux shows most of its text muted (names, times, lists): a small step, so it still reads
    // as the foreground; faint is for what really is secondary
    set(&mut spec.text_muted, fg.step(-0.08 * away, -0.01));
    set(&mut spec.text_faint, fg.step(-0.18 * away, -0.02));
    set(&mut spec.accent, accent);
    set(&mut spec.accent_2, secondary);
    set(&mut spec.danger, role("error", "red"));
    set(&mut spec.warning, role("warning", "yellow"));
    set(&mut spec.success, role("success", "green"));
    set(&mut spec.idle, role("idle", "orange"));
    // menus and popovers: kosm's overlay surface; edges: its border line, see-through
    set(&mut spec.popup, bg.step(0.08 * away, 0.0));
    set(&mut spec.glass_border, fg.alpha(if dark { 0.11 } else { 0.14 }));
    set(&mut spec.shadow, bg.step(-0.15, 0.0).alpha(if dark { 0.55 } else { 0.2 }));
    if spec.panel.is_none() && spec.glass.is_none() {
        spec.panel = Some(bg.step(0.04 * away, 0.0).alpha(0.2).hex());
    }
    // the background is the palette's, at the window's alpha, with nothing over it: menus
    // take the same alpha, and there's no aurora unless the theme asks for one
    if spec.popup_alpha.is_none() {
        spec.popup_alpha = spec.window_alpha;
    }
    if spec.aurora.is_none() && spec.aurora_strength.is_none() {
        spec.aurora_strength = Some(0.0);
    }
    if spec.aurora.is_none() {
        // the accent, the third highlight and the second, deep and quiet behind the glass
        let deep = |c: Lch| if dark { Lch { l: (c.l - 0.2).max(0.2), ..c } } else { Lch { l: (c.l + 0.2).min(0.9), ..c } };
        spec.aurora = Some(vec![deep(accent).hex(), deep(tertiary).hex(), deep(secondary).hex()]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pal(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn round_trips_through_oklch() {
        for h in ["#2e8799", "#a3c5cc", "#041c26", "#993d48", "#ffffff", "#000000"] {
            assert_eq!(Lch::from_color(hex(h).unwrap()).hex(), h);
        }
    }

    #[test]
    fn missing_hues_are_mixed_from_their_neighbours() {
        let p = resolve(&pal(&[("black", "#000000"), ("white", "#ffffff"), ("red", "#ff0000"), ("yellow", "#ffff00")])).unwrap();
        let o = p["orange"];
        assert!(o.h > p["red"].h && o.h < p["yellow"].h, "{o:?}");
        assert!(resolve(&pal(&[("white", "#ffffff")])).is_none());
    }

    #[test]
    fn roles_fill_only_what_is_left_out() {
        let mut s = ThemeSpec {
            palette: Some(pal(&[("black", "#041c26"), ("white", "#a3c5cc"), ("cyan", "#2e9990"), ("blue", "#2e8799")])),
            roles: Some(pal(&[("accent", "blue")])),
            accent_2: Some("#123456".into()),
            ..Default::default()
        };
        fill(&mut s);
        assert_eq!(s.dark, Some(true));
        assert_eq!(s.bg.as_deref(), Some("#041c26"));
        assert_eq!(s.text.as_deref(), Some("#a3c5cc"));
        assert_eq!(s.accent.as_deref(), Some("#2e8799"));
        assert_eq!(s.accent_2.as_deref(), Some("#123456"));
        assert!(s.popup.is_some() && s.aurora.as_ref().is_some_and(|a| a.len() == 3));
    }
}
