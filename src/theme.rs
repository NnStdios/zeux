//! Themes: built-in presets plus `.toml` files from the themes folders.
//! Every field is optional in TOML; whatever is missing falls back to the dark or light defaults.
//! `themes/README.md` documents every key. The folders are watched: saving a file re-applies it.

use serde::Deserialize;
use slint::Color;
use std::path::PathBuf;

use crate::{AppWindow, Theme, ThemePreset};
use slint::ComponentHandle;

#[derive(Debug, Clone, Deserialize, Default)]
pub struct ThemeSpec {
    pub name: Option<String>,
    pub dark: Option<bool>,
    pub bg: Option<String>,
    pub aurora: Option<Vec<String>>,
    pub aurora_strength: Option<f32>,
    /// How much of `bg` covers the system blur when the window is translucent (0..1).
    pub window_alpha: Option<f32>,
    /// The panels (sidebar, chat, lists): a color with alpha, light (`#ffffff0f`) or dark
    /// (`#0000004d`). Older themes give `glass` (the color) and `glass_alpha` instead.
    pub panel: Option<String>,
    pub glass: Option<String>,
    pub glass_alpha: Option<f32>,
    #[serde(alias = "panel_border")]
    pub glass_border: Option<String>,
    pub sheen: Option<String>,
    pub popup: Option<String>,
    /// What popovers show behind their tint: "xray" (the window's background, not the app),
    /// "blur" (a blurred snapshot of the app, not live) or "solid" (the app itself).
    pub popup_style: Option<String>,
    /// The popover tint (default: `popup`) and how much it covers: 0 = none, 1 = solid.
    pub popup_tint: Option<String>,
    pub popup_alpha: Option<f32>,
    /// "blur" style: radius in px and box-blur passes (1..6).
    pub popup_blur: Option<f32>,
    pub popup_blur_passes: Option<u32>,
    /// Fine noise over a popover, as on frosted glass: 0 (none) to 1.
    pub popup_grain: Option<f32>,
    /// Corner shape of panels and popovers (Hyprland's rounding_power): 2 = circle, higher is
    /// squarer, lower cuts the corner (1..10).
    pub rounding_power: Option<f32>,
    /// Width in px of the edge line of panels, islands and popovers (0..12, default 1).
    pub border_width: Option<f32>,
    /// Rail icons (servers, platforms): the window's corners (true, the default), or their own:
    /// `icon_round` the radius as a share of the icon's size (0.5 is a circle), `icon_power`
    /// their rounding power.
    pub icon_follow: Option<bool>,
    pub icon_round: Option<f32>,
    pub icon_power: Option<f32>,
    /// Selected text, with alpha (`#56d8f559`); default: the accent at 38 %.
    pub selection: Option<String>,
    /// Messages that mention you; default: `warning`.
    pub mention: Option<String>,
    /// Edge of popovers (default: `glass_border`).
    pub popup_border: Option<String>,
    /// The dimming behind modal popovers, with alpha (`#00000073`).
    pub scrim: Option<String>,
    pub text: Option<String>,
    pub text_muted: Option<String>,
    pub text_faint: Option<String>,
    pub accent: Option<String>,
    pub accent_2: Option<String>,
    /// The accent gradient: a list of colours spread evenly, or `{ angle = 135, stops =
    /// [["#2e8799", 0.0], ["#2e9990", 1.0]] }`; default: accent to accent_2 at 135°.
    pub accent_gradient: Option<GradientSpec>,
    /// The outer shadow's colour (its alpha is how dark it starts); `shadow_size` (px),
    /// `shadow_exponent` (how it fades: 1 evenly, higher sooner), and where it shows:
    /// `shadow_islands` and `shadow_popups` (both true by default). `shadow_strength` is older:
    /// it multiplies the colour's alpha.
    pub shadow: Option<String>,
    pub shadow_size: Option<f32>,
    pub shadow_exponent: Option<f32>,
    pub shadow_strength: Option<f32>,
    pub shadow_islands: Option<bool>,
    pub shadow_popups: Option<bool>,
    /// The shadow inside the edge of islands and popovers, the same keys (both off by default).
    pub inner_shadow: Option<String>,
    pub inner_shadow_size: Option<f32>,
    pub inner_shadow_exponent: Option<f32>,
    pub inner_shadow_strength: Option<f32>,
    pub inner_shadow_islands: Option<bool>,
    pub inner_shadow_popups: Option<bool>,
    pub danger: Option<String>,
    pub warning: Option<String>,
    pub success: Option<String>,
    pub idle: Option<String>,
    /// Protocol colors (badges, the rail, the message box edge).
    pub matrix: Option<String>,
    pub mumble: Option<String>,
    pub discord: Option<String>,
    pub radius: Option<f32>,
    /// A family name, or "system" for the desktop's UI font.
    pub font: Option<String>,
    pub font_size: Option<f32>,
    pub mono_font: Option<String>,
    /// kosm's way: black, white and the wheel's hues (`red` … `pink`); every key above that
    /// is left out is worked out from them (src/palette.rs).
    pub palette: Option<std::collections::HashMap<String, String>>,
    /// What the palette's colors mean: `accent`, `secondary`, `tertiary`, `background`,
    /// `foreground`, `error`, `warning`, `success`, `idle`, each a palette name or a color.
    pub roles: Option<std::collections::HashMap<String, String>>,
}

/// `accent_gradient` as written in a theme file.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum GradientSpec {
    /// colours spread evenly from 0 to 1
    Colors(Vec<String>),
    Full {
        #[serde(default)]
        angle: Option<f64>,
        stops: Vec<(String, f64)>,
    },
}

/// The most stops a gradient draws with (the markup has a fixed number).
pub const GRAD_STOPS: usize = 4;

/// A gradient ready to draw: 1 (a solid colour) to [`GRAD_STOPS`] stops, positions 0..1 in
/// order.
#[derive(Debug, Clone, PartialEq)]
pub struct Grad {
    pub angle: f32,
    pub stops: Vec<(Color, f32)>,
}

impl Grad {
    pub fn two(a: Color, b: Color) -> Grad {
        Grad { angle: 135.0, stops: vec![(a, 0.0), (b, 1.0)] }
    }

    /// Positions clamped and in order, 1 to 4 stops (past 4, the first three and the last are
    /// kept), the angle within 0..360.
    pub fn tidy(mut self) -> Grad {
        for s in &mut self.stops {
            s.1 = if s.1.is_finite() { s.1.clamp(0.0, 1.0) } else { 0.0 };
        }
        self.stops.sort_by(|a, b| a.1.total_cmp(&b.1));
        if self.stops.len() > GRAD_STOPS {
            let last = *self.stops.last().expect("stops");
            self.stops.truncate(GRAD_STOPS - 1);
            self.stops.push(last);
        }
        if self.stops.is_empty() {
            self.stops = vec![(Color::from_rgb_u8(255, 255, 255), 0.0)];
        }
        self.angle = if self.angle.is_finite() { self.angle.rem_euclid(360.0) } else { 135.0 };
        self
    }

    /// The colour at `at` (0..1) along the stops.
    pub fn sample(&self, at: f32) -> Color {
        let s = &self.stops;
        let first = s.first().expect("stops");
        if at <= first.1 {
            return first.0;
        }
        for w in s.windows(2) {
            let ((a, pa), (b, pb)) = (w[0], w[1]);
            if at <= pb {
                let t = if pb > pa { (at - pa) / (pb - pa) } else { 1.0 };
                let mix = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
                return Color::from_argb_u8(mix(a.alpha(), b.alpha()), mix(a.red(), b.red()), mix(a.green(), b.green()), mix(a.blue(), b.blue()));
            }
        }
        s.last().expect("stops").0
    }

    /// One line for the settings file: `135;#rrggbbaa 0.000;…`.
    pub fn to_text(&self) -> String {
        format!("{};{}", (self.angle * 10.0).round() / 10.0, self.stops_text())
    }

    /// The stops alone (`#rrggbbaa 0.000;…`): the gradient's override is compared by them, the
    /// angle is a setting of its own.
    pub fn stops_text(&self) -> String {
        self.stops.iter().map(|(c, p)| format!("{} {:.3}", key_color(*c), p)).collect::<Vec<_>>().join(";")
    }

    pub fn from_text(t: &str) -> Option<Grad> {
        let mut parts = t.split(';');
        let angle = parts.next()?.trim().parse::<f32>().ok()?;
        let stops = parts
            .map(|p| {
                let (c, at) = p.trim().split_once(' ')?;
                Some((hex(c)?, at.trim().parse::<f32>().ok()?))
            })
            .collect::<Option<Vec<_>>>()?;
        (!stops.is_empty()).then(|| Grad { angle, stops }.tidy())
    }

    /// The theme file's form (`accent_gradient = { … }`).
    pub fn to_toml(&self) -> String {
        let stops: Vec<String> = self.stops.iter().map(|(c, p)| format!("[{}, {}]", hx(*c), (p * 1000.0).round() / 1000.0)).collect();
        format!("{{ angle = {}, stops = [{}] }}", (self.angle * 10.0).round() / 10.0, stops.join(", "))
    }
}

/// A theme's gradient, given the accent colours it ends up with.
pub fn gradient(spec: &ThemeSpec, accent: Color, accent_2: Color) -> Grad {
    let g = match &spec.accent_gradient {
        Some(GradientSpec::Colors(cs)) => {
            let cs: Vec<Color> = cs.iter().filter_map(|c| hex(c)).collect();
            let n = cs.len().max(2) - 1;
            Grad { angle: 135.0, stops: cs.into_iter().enumerate().map(|(i, c)| (c, i as f32 / n as f32)).collect() }
        }
        Some(GradientSpec::Full { angle, stops }) => Grad {
            angle: angle.unwrap_or(135.0) as f32,
            stops: stops.iter().filter_map(|(c, p)| Some((hex(c)?, *p as f32))).collect(),
        },
        None => Grad::two(accent, accent_2),
    };
    if g.stops.is_empty() { Grad::two(accent, accent_2) } else { g.tidy() }
}

/// Puts a gradient on screen: unused stops repeat the last one.
pub fn set_gradient(ui: &AppWindow, g: &Grad) {
    let t = ui.global::<Theme>();
    let at = |i: usize| g.stops.get(i).or(g.stops.last()).copied().unwrap_or((Color::from_rgb_u8(255, 255, 255), 1.0));
    t.set_grad_angle(g.angle);
    t.set_grad_n(g.stops.len().min(GRAD_STOPS) as i32);
    t.set_grad_c1(at(0).0);
    t.set_grad_p1(at(0).1);
    t.set_grad_c2(at(1).0);
    t.set_grad_p2(at(1).1);
    t.set_grad_c3(at(2).0);
    t.set_grad_p3(at(2).1);
    t.set_grad_c4(at(3).0);
    t.set_grad_p4(at(3).1);
}

/// The gradient on screen now.
pub fn gradient_now(ui: &AppWindow) -> Grad {
    let t = ui.global::<Theme>();
    let all = [(t.get_grad_c1(), t.get_grad_p1()), (t.get_grad_c2(), t.get_grad_p2()), (t.get_grad_c3(), t.get_grad_p3()), (t.get_grad_c4(), t.get_grad_p4())];
    let n = (t.get_grad_n().max(1) as usize).min(GRAD_STOPS);
    Grad { angle: t.get_grad_angle(), stops: all[..n].to_vec() }
}

pub fn hex(s: &str) -> Option<Color> {
    let s = s.trim().trim_start_matches('#');
    let v = u32::from_str_radix(s, 16).ok()?;
    match s.len() {
        6 => Some(Color::from_rgb_u8((v >> 16) as u8, (v >> 8) as u8, v as u8)),
        8 => Some(Color::from_argb_u8(v as u8, (v >> 24) as u8, (v >> 16) as u8, (v >> 8) as u8)),
        _ => None,
    }
}

fn h(s: &str) -> Color {
    hex(s).unwrap_or(Color::from_rgb_u8(255, 0, 255))
}

/// Readable text color on top of the accent.
pub fn on_color(c: Color) -> Color {
    let l = 0.2126 * c.red() as f32 + 0.7152 * c.green() as f32 + 0.0722 * c.blue() as f32;
    if l > 150.0 { h("#06131a") } else { h("#ffffff") }
}

pub fn builtin() -> Vec<ThemeSpec> {
    let t = |s: &str| toml::from_str::<ThemeSpec>(s).expect("builtin theme");
    vec![
        // Default: calm graphite glass, barely any color in the background.
        t(r##"name = "Frost"
            bg = "#15171c"
            aurora = ["#3b4b6e", "#4a4470", "#2d5a66"]
            aurora_strength = 0.16
            window_alpha = 0.2
            panel = "#00000019"
            glass_border = "#ffffff1c"
            sheen = "#ffffff0a"
            popup = "#1b1e25"
            popup_style = "xray"
            popup_alpha = 0
            rounding_power = 2.5
            radius = 20
            text = "#f4f6fa"
            text_muted = "#c3c9d4"
            text_faint = "#959cab"
            accent = "#6cc4f0"
            accent_2 = "#9a8cff""##),
        // kosm's Krystallos: the sea of glass, its palette with the blue as the accent
        t(r##"name = "Krystallos"
            window_alpha = 0.5
            border_width = 2
            # messages that mention or answer you: its blue, not the palette's yellow-green
            mention = "#2e8799"
            [palette]
            black = "#041c26"
            white = "#a3c5cc"
            red = "#993d48"
            orange = "#995b2e"
            yellow = "#7a993d"
            green = "#3d9960"
            cyan = "#2e9990"
            blue = "#2e8799"
            purple = "#4d7399"
            magenta = "#845c99"
            [roles]
            accent = "blue"
            secondary = "cyan""##),
        t(r##"name = "Glacier Glass"
            bg = "#080a12"
            popup_alpha = 0.55
            aurora = ["#1d4ed8", "#7c3aed", "#0e7490"]
            accent = "#56d8f5"
            accent_2 = "#8b7bff""##),
        t(r##"name = "Midnight Ember"
            bg = "#0c0807"
            aurora = ["#9a3412", "#7f1d1d", "#a16207"]
            aurora_strength = 0.5
            accent = "#ff8a5b"
            accent_2 = "#ff5d8f""##),
        t(r##"name = "Nordic Mist"
            dark = false
            bg = "#e6ecf5"
            aurora = ["#7cb6ff", "#c4b5fd", "#7ee8d8"]
            aurora_strength = 0.75
            window_alpha = 0.5
            panel = "#ffffff80"
            glass_border = "#0f172a1f"
            sheen = "#ffffff99"
            popup = "#f7f9fc"
            popup_alpha = 0.6
            scrim = "#0f172a40"
            text = "#0f172a"
            text_muted = "#475569"
            text_faint = "#7b8598"
            shadow = "#0f172a33"
            accent = "#0e8fb0"
            accent_2 = "#6d5dfc""##),
        t(r##"name = "OLED Black"
            bg = "#000000"
            aurora = ["#000000", "#000000", "#000000"]
            aurora_strength = 0
            panel = "#00000000"
            popup = "#000000"
            popup_alpha = 1
            sheen = "#00000000"
            shadow = "#00000000"
            accent = "#a3e635"
            accent_2 = "#22d3ee""##),
        t(r##"name = "Sakura Night"
            bg = "#110a12"
            aurora = ["#be185d", "#7e22ce", "#db2777"]
            aurora_strength = 0.45
            popup_alpha = 0.55
            accent = "#f9a8d4"
            accent_2 = "#c084fc""##),
        t(r##"name = "Terminal"
            bg = "#020805"
            aurora = ["#065f46", "#14532d", "#0f766e"]
            aurora_strength = 0.5
            radius = 6
            accent = "#34d399"
            accent_2 = "#a3e635""##),
    ]
}

/// Where Zeux keeps the user's own themes (made on first start, with a README).
pub fn user_dir() -> Option<PathBuf> {
    Some(crate::prefs::config_dir()?.join("themes"))
}

/// Makes the user themes folder with the key reference in it, once.
pub fn ensure_user_dir() {
    let Some(d) = user_dir() else { return };
    if d.exists() {
        return;
    }
    if std::fs::create_dir_all(&d).is_ok() {
        let _ = std::fs::write(d.join("README.md"), README);
    }
}

pub const README: &str = include_str!("../themes/README.md");

/// Folders that are searched for themes: the user's folder, next to the exe, the current directory.
pub fn theme_dirs() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = user_dir().into_iter().collect();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(d) = exe.parent() {
            let d = d.join("themes");
            if !v.contains(&d) {
                v.push(d);
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        let d = cwd.join("themes");
        if !v.contains(&d) {
            v.push(d);
        }
    }
    v
}

pub fn load_user_themes() -> Vec<ThemeSpec> {
    let mut out = Vec::new();
    for dir in theme_dirs() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        let mut files: Vec<_> = rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "toml")).collect();
        files.sort();
        for p in files {
            match std::fs::read_to_string(&p).map(|s| toml::from_str::<ThemeSpec>(&s)) {
                Ok(Ok(mut spec)) => {
                    if spec.name.is_none() {
                        spec.name = p.file_stem().map(|s| s.to_string_lossy().into_owned());
                    }
                    out.push(spec);
                }
                Ok(Err(e)) => eprintln!("theme {}: {e}", p.display()),
                Err(e) => eprintln!("theme {}: {e}", p.display()),
            }
        }
    }
    out
}

/// What the theme files look like now (paths, sizes, times), to notice edits.
fn files_stamp() -> Vec<(PathBuf, u64, std::time::SystemTime)> {
    let mut v = Vec::new();
    for dir in theme_dirs() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().is_some_and(|e| e == "toml") {
                if let Ok(m) = e.metadata() {
                    v.push((p, m.len(), m.modified().unwrap_or(std::time::UNIX_EPOCH)));
                }
            }
        }
    }
    v.sort();
    v
}

/// Checks the theme folders twice a second; `changed` runs (on that thread) after a file is
/// added, saved or removed, once the writes settle.
pub fn watch(changed: impl Fn() + Send + 'static) {
    let _ = std::thread::Builder::new().name("zeux-themes".into()).spawn(move || {
        let mut last = files_stamp();
        loop {
            std::thread::sleep(std::time::Duration::from_millis(500));
            let now = files_stamp();
            if now != last {
                // an editor or tool may still be writing: wait for it to settle
                std::thread::sleep(std::time::Duration::from_millis(150));
                last = files_stamp();
                changed();
            }
        }
    });
}

fn hx(c: Color) -> String {
    if c.alpha() == 255 {
        format!("\"#{:02x}{:02x}{:02x}\"", c.red(), c.green(), c.blue())
    } else {
        format!("\"#{:02x}{:02x}{:02x}{:02x}\"", c.red(), c.green(), c.blue(), c.alpha())
    }
}

/// The look on screen now as a theme file, every key filled in.
pub fn export(ui: &AppWindow, name: &str, font_system: bool) -> String {
    let t = ui.global::<Theme>();
    let f = |v: f32| format!("{}", (v * 1000.0).round() / 1000.0);
    let font = if font_system { "system".to_string() } else { t.get_font_family().to_string() };
    let lines = [
        format!("name = \"{name}\""),
        format!("dark = {}", t.get_dark()),
        format!("bg = {}", hx(t.get_bg())),
        format!("aurora = [{}, {}, {}]", hx(t.get_aurora_1()), hx(t.get_aurora_2()), hx(t.get_aurora_3())),
        format!("aurora_strength = {}", f(t.get_aurora_strength())),
        format!("window_alpha = {}", f(t.get_window_alpha())),
        format!("panel = {}", hx(t.get_glass_tint().with_alpha(t.get_glass_alpha()))),
        format!("panel_border = {}", hx(t.get_glass_border())),
        format!("sheen = {}", hx(t.get_sheen())),
        format!("popup = {}", hx(t.get_popup())),
        format!("popup_style = \"{}\"", t.get_popup_style()),
        format!("popup_tint = {}", hx(t.get_popup_tint())),
        format!("popup_alpha = {}", f(t.get_popup_alpha())),
        format!("popup_blur = {}", f(t.get_popup_blur())),
        format!("popup_blur_passes = {}", t.get_popup_blur_passes()),
        format!("popup_grain = {}", f(t.get_popup_grain())),
        format!("rounding_power = {}", f(t.get_rounding_power())),
        format!("border_width = {}", f(t.get_border_w())),
        format!("icon_follow = {}", t.get_icon_follow()),
        format!("icon_round = {}", f(t.get_icon_round())),
        format!("icon_power = {}", f(t.get_icon_power())),
        format!("popup_border = {}", hx(t.get_popup_border())),
        if t.get_selection_custom() { format!("selection = {}", hx(t.get_selection_color())) } else { "# selection = \"#rrggbbaa\"  (default: the accent)".into() },
        format!("scrim = {}", hx(t.get_scrim())),
        format!("text = {}", hx(t.get_text())),
        format!("text_muted = {}", hx(t.get_text_muted())),
        format!("text_faint = {}", hx(t.get_text_faint())),
        format!("accent = {}", hx(t.get_accent())),
        format!("accent_2 = {}", hx(t.get_accent_2())),
        format!("accent_gradient = {}", gradient_now(ui).to_toml()),
        format!("shadow = {}", hx(t.get_shadow())),
        format!("shadow_size = {}", f(t.get_shadow_size())),
        format!("shadow_exponent = {}", f(t.get_shadow_exponent())),
        format!("shadow_islands = {}", t.get_shadow_islands()),
        format!("shadow_popups = {}", t.get_shadow_popups()),
        format!("inner_shadow = {}", hx(t.get_inner_shadow())),
        format!("inner_shadow_size = {}", f(t.get_inner_shadow_size())),
        format!("inner_shadow_exponent = {}", f(t.get_inner_shadow_exponent())),
        format!("inner_shadow_islands = {}", t.get_inner_shadow_islands()),
        format!("inner_shadow_popups = {}", t.get_inner_shadow_popups()),
        format!("danger = {}", hx(t.get_danger())),
        format!("warning = {}", hx(t.get_warning())),
        format!("success = {}", hx(t.get_success())),
        format!("idle = {}", hx(t.get_idle())),
        if t.get_mention_custom() { format!("mention = {}", hx(t.get_mention_color())) } else { "# mention = \"#rrggbb\"  (default: warning)".into() },
        format!("matrix = {}", hx(t.get_matrix())),
        format!("mumble = {}", hx(t.get_mumble())),
        format!("discord = {}", hx(t.get_discord())),
        format!("radius = {}", f(t.get_radius())),
        format!("font = \"{}\"", font.replace('"', "")),
        format!("font_size = {}", f(t.get_font_size())),
        format!("mono_font = \"{}\"", t.get_mono_family().replace('"', "")),
    ];
    format!("# Zeux theme. Every key is optional; see README.md in this folder.\n{}\n", lines.join("\n"))
}

/// Preview card for the theme picker.
pub fn preview(spec: &ThemeSpec) -> ThemePreset {
    let mut spec = spec.clone();
    crate::palette::fill(&mut spec);
    let spec = &spec;
    let base = &builtin()[0];
    let get = |a: &Option<String>, b: &Option<String>, d: &str| h(a.as_deref().or(b.as_deref()).unwrap_or(d));
    let aurora = spec.aurora.clone().or(base.aurora.clone()).unwrap_or_default();
    let dark = spec.dark.unwrap_or(true);
    let (glass_tint, alpha) = panel(spec, dark, 0.07);
    ThemePreset {
        name: spec.name.clone().unwrap_or_default().into(),
        bg: get(&spec.bg, &base.bg, "#080a12"),
        a1: h(aurora.first().map(|s| s.as_str()).unwrap_or("#1d4ed8")),
        a2: h(aurora.get(1).map(|s| s.as_str()).unwrap_or("#7c3aed")),
        a3: h(aurora.get(2).map(|s| s.as_str()).unwrap_or("#0e7490")),
        accent: get(&spec.accent, &base.accent, "#56d8f5"),
        text: get(&spec.text, &None, if dark { "#eef1f8" } else { "#0f172a" }),
        glass: glass_tint.with_alpha(alpha.max(0.12)),
        dark,
    }
}

/// The panel color without alpha, and its alpha: `panel`, else the older `glass` and
/// `glass_alpha`, else white at `dark_alpha` (dark themes) or half (light ones).
fn panel(spec: &ThemeSpec, dark: bool, dark_alpha: f32) -> (Color, f32) {
    if let Some(c) = spec.panel.as_deref().and_then(hex) {
        return (c.with_alpha(1.0), c.alpha() as f32 / 255.0);
    }
    let tint = spec.glass.as_deref().and_then(hex).unwrap_or(Color::from_rgb_u8(255, 255, 255));
    (tint.with_alpha(1.0), spec.glass_alpha.unwrap_or(if dark { dark_alpha } else { 0.5 }).clamp(0.0, 1.0))
}

/// One of the two shadows (outer or inner): where it shows, its size in px, how it fades
/// (`exponent`: the opacity at a share t of the way out is (1 − t)^exponent of the colour's)
/// and its colour.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shadow {
    pub islands: bool,
    pub popups: bool,
    pub size: f32,
    pub exponent: f32,
    pub color: Color,
}

/// A shadow's settings, each set over the theme on its own (Settings' override keys): where,
/// size, exponent, colour.
pub const SHADOW_PARTS: usize = 4;
pub fn shadow_keys(inner: bool) -> [&'static str; SHADOW_PARTS] {
    if inner {
        ["inner_shadow_where", "inner_shadow_size", "inner_shadow_exponent", "inner_shadow_color"]
    } else {
        ["shadow_where", "shadow_size", "shadow_exponent", "shadow_color"]
    }
}

impl Shadow {
    /// Part `i` (as in [`shadow_keys`]) as text: an override's form, and what it's compared by.
    pub fn part(&self, i: usize) -> String {
        match i {
            0 => format!("{} {}", self.islands, self.popups),
            1 => key_num(self.size),
            2 => key_num(self.exponent),
            _ => key_color(self.color),
        }
    }

    /// Sets part `i` from its text; false if it doesn't read.
    pub fn set_part(&mut self, i: usize, t: &str) -> bool {
        let t = t.trim();
        match i {
            0 => {
                let mut w = t.split_whitespace().map(|b| b.parse::<bool>().ok());
                match (w.next().flatten(), w.next().flatten()) {
                    (Some(a), Some(b)) => (self.islands, self.popups) = (a, b),
                    _ => return false,
                }
            }
            1 => match t.parse::<f32>() {
                Ok(v) if v.is_finite() => self.size = v.clamp(0.0, 400.0),
                _ => return false,
            },
            2 => match t.parse::<f32>() {
                Ok(v) if v.is_finite() => self.exponent = v.clamp(0.25, 8.0),
                _ => return false,
            },
            _ => match hex(t) {
                Some(c) => self.color = c,
                None => return false,
            },
        }
        true
    }

    /// Part `i` taken from another.
    pub fn take(&mut self, from: &Shadow, i: usize) {
        let t = from.part(i);
        self.set_part(i, &t);
    }

    /// The parts in `set` for the settings file, `-` for the others: `true true;48.000;-;-`.
    pub fn parts_text(&self, set: [bool; SHADOW_PARTS]) -> String {
        (0..SHADOW_PARTS).map(|i| if set[i] { self.part(i) } else { "-".into() }).collect::<Vec<_>>().join(";")
    }

    /// Reads [`parts_text`]'s form over `self`: which parts it set.
    pub fn read_parts(&mut self, t: &str) -> [bool; SHADOW_PARTS] {
        let mut set = [false; SHADOW_PARTS];
        for (i, p) in t.split(';').take(SHADOW_PARTS).enumerate() {
            set[i] = p.trim() != "-" && self.set_part(i, p);
        }
        set
    }

    /// The older settings form (`islands popups size strength #rrggbbaa`, all set together):
    /// the strength goes into the colour's alpha.
    pub fn read_old(&mut self, t: &str) -> [bool; SHADOW_PARTS] {
        let p: Vec<&str> = t.split_whitespace().collect();
        let (Some(i), Some(pp), Some(size), Some(k), Some(c)) =
            (p.first().and_then(|v| v.parse().ok()), p.get(1).and_then(|v| v.parse().ok()), p.get(2).and_then(|v| v.parse::<f32>().ok()), p.get(3).and_then(|v| v.parse::<f32>().ok()), p.get(4).and_then(|v| hex(v)))
        else {
            return [false; SHADOW_PARTS];
        };
        (self.islands, self.popups, self.size) = (i, pp, size.clamp(0.0, 400.0));
        self.color = scale_alpha(c, k);
        [true, true, false, true]
    }
}

fn scale_alpha(c: Color, k: f32) -> Color {
    c.with_alpha((c.alpha() as f32 / 255.0 * k.clamp(0.0, 4.0)).clamp(0.0, 1.0))
}

fn outer_shadow(spec: &ThemeSpec, dark: bool) -> Shadow {
    Shadow {
        islands: spec.shadow_islands.unwrap_or(true),
        popups: spec.shadow_popups.unwrap_or(true),
        size: spec.shadow_size.unwrap_or(10.0).clamp(0.0, 400.0),
        exponent: spec.shadow_exponent.unwrap_or(3.0).clamp(0.25, 8.0),
        color: scale_alpha(h(spec.shadow.as_deref().unwrap_or(if dark { "#00000088" } else { "#0f172a33" })), spec.shadow_strength.unwrap_or(1.0)),
    }
}

fn inner_shadow(spec: &ThemeSpec, dark: bool) -> Shadow {
    Shadow {
        islands: spec.inner_shadow_islands.unwrap_or(false),
        popups: spec.inner_shadow_popups.unwrap_or(false),
        size: spec.inner_shadow_size.unwrap_or(10.0).clamp(0.0, 400.0),
        exponent: spec.inner_shadow_exponent.unwrap_or(3.0).clamp(0.25, 8.0),
        color: scale_alpha(h(spec.inner_shadow.as_deref().unwrap_or(if dark { "#00000066" } else { "#0f172a1f" })), spec.inner_shadow_strength.unwrap_or(1.0)),
    }
}

/// The outer (`inner` false) or the inner shadow on screen now.
pub fn shadow_now(ui: &AppWindow, inner: bool) -> Shadow {
    let t = ui.global::<Theme>();
    if inner {
        Shadow {
            islands: t.get_inner_shadow_islands(),
            popups: t.get_inner_shadow_popups(),
            size: t.get_inner_shadow_size(),
            exponent: t.get_inner_shadow_exponent(),
            color: t.get_inner_shadow(),
        }
    } else {
        Shadow {
            islands: t.get_shadow_islands(),
            popups: t.get_shadow_popups(),
            size: t.get_shadow_size(),
            exponent: t.get_shadow_exponent(),
            color: t.get_shadow(),
        }
    }
}

pub fn set_shadow(ui: &AppWindow, inner: bool, s: &Shadow) {
    let t = ui.global::<Theme>();
    if inner {
        t.set_inner_shadow_islands(s.islands);
        t.set_inner_shadow_popups(s.popups);
        t.set_inner_shadow_size(s.size);
        t.set_inner_shadow_exponent(s.exponent);
        t.set_inner_shadow(s.color);
    } else {
        t.set_shadow_islands(s.islands);
        t.set_shadow_popups(s.popups);
        t.set_shadow_size(s.size);
        t.set_shadow_exponent(s.exponent);
        t.set_shadow(s.color);
    }
}

fn key_color(c: Color) -> String {
    format!("#{:02x}{:02x}{:02x}{:02x}", c.red(), c.green(), c.blue(), c.alpha())
}

fn key_num(v: f32) -> String {
    format!("{:.3}", v)
}

/// What a theme gives each setting that can be set over it (Settings' override keys), as
/// text to compare: the same values `apply` sets. A setting the user picked that matches its
/// theme's own value isn't an override.
pub fn key_values(spec: &ThemeSpec) -> std::collections::BTreeMap<&'static str, String> {
    let mut spec = spec.clone();
    crate::palette::fill(&mut spec);
    let spec = &spec;
    let dark = spec.dark.unwrap_or(true);
    let pick = |v: &Option<String>, d_dark: &str, d_light: &str| h(v.as_deref().unwrap_or(if dark { d_dark } else { d_light }));
    let (tint, alpha) = panel(spec, dark, 0.055);
    let style = match spec.popup_style.as_deref() {
        Some(s @ ("xray" | "blur" | "solid")) => s,
        _ if spec.popup_blur.is_some_and(|b| b > 0.0) => "blur",
        _ => "xray",
    };
    let warning = pick(&spec.warning, "#f5a524", "#d97706");
    let mut m = std::collections::BTreeMap::new();
    let accent = pick(&spec.accent, "#56d8f5", "#0e8fb0");
    m.insert("accent", key_color(accent));
    let g = gradient(spec, accent, pick(&spec.accent_2, "#8b7bff", "#6d5dfc"));
    m.insert("accent_gradient", g.stops_text());
    m.insert("gradient_angle", key_num(g.angle));
    m.insert("radius", key_num(spec.radius.unwrap_or(14.0)));
    m.insert("panel", format!("{} {}", key_color(tint.with_alpha(1.0)), key_num(alpha)));
    m.insert("window_alpha", key_num(spec.window_alpha.unwrap_or(if dark { 0.62 } else { 0.5 })));
    m.insert("popup_alpha", key_num(spec.popup_alpha.unwrap_or(0.94).clamp(0.0, 1.0)));
    m.insert("popup_blur", key_num(spec.popup_blur.unwrap_or(24.0).clamp(0.0, 400.0)));
    m.insert("popup_style", style.to_string());
    m.insert("popup_grain", key_num(spec.popup_grain.unwrap_or(0.0).clamp(0.0, 1.0)));
    m.insert("popup_blur_passes", spec.popup_blur_passes.unwrap_or(3).clamp(1, 12).to_string());
    m.insert("rounding_power", key_num(spec.rounding_power.unwrap_or(2.0).clamp(1.0, 50.0)));
    m.insert("border_width", key_num(spec.border_width.unwrap_or(1.0).clamp(0.0, 12.0)));
    for inner in [false, true] {
        let sh = if inner { inner_shadow(spec, dark) } else { outer_shadow(spec, dark) };
        for (i, k) in shadow_keys(inner).into_iter().enumerate() {
            m.insert(k, sh.part(i));
        }
    }
    m.insert(
        "icon_shape",
        format!(
            "{} {} {}",
            spec.icon_follow.unwrap_or(true),
            key_num(spec.icon_round.unwrap_or(0.5).clamp(0.0, 0.5)),
            key_num(spec.icon_power.unwrap_or(2.0).clamp(1.0, 50.0))
        ),
    );
    m.insert("selection", spec.selection.as_deref().and_then(hex).map(key_color).unwrap_or_else(|| "theme".into()));
    m.insert("mention", key_color(spec.mention.as_deref().and_then(hex).unwrap_or(warning)));
    m
}

/// The same settings as they are now (`key_values`' form).
pub fn key_value_now(ui: &AppWindow, key: &str) -> Option<String> {
    let t = ui.global::<Theme>();
    Some(match key {
        "accent" => key_color(t.get_accent()),
        "radius" => key_num(t.get_radius()),
        "panel" => format!("{} {}", key_color(t.get_glass_tint().with_alpha(1.0)), key_num(t.get_glass_alpha())),
        "window_alpha" => key_num(t.get_window_alpha()),
        "popup_alpha" => key_num(t.get_popup_alpha()),
        "popup_blur" => key_num(t.get_popup_blur()),
        "popup_style" => t.get_popup_style().to_string(),
        "popup_grain" => key_num(t.get_popup_grain()),
        "popup_blur_passes" => t.get_popup_blur_passes().to_string(),
        "rounding_power" => key_num(t.get_rounding_power()),
        "border_width" => key_num(t.get_border_w()),
        k if shadow_keys(false).contains(&k) || shadow_keys(true).contains(&k) => {
            let inner = shadow_keys(true).contains(&k);
            let i = shadow_keys(inner).iter().position(|x| *x == k).unwrap_or(0);
            shadow_now(ui, inner).part(i)
        }
        "icon_shape" => format!("{} {} {}", t.get_icon_follow(), key_num(t.get_icon_round()), key_num(t.get_icon_power())),
        "selection" => if t.get_selection_custom() { key_color(t.get_selection_color()) } else { "theme".into() },
        "mention" => key_color(t.get_mention()),
        "accent_gradient" => gradient_now(ui).stops_text(),
        "gradient_angle" => key_num(t.get_grad_angle()),
        _ => return None,
    })
}

/// Applies a theme to the global Theme. Missing fields fall back to the dark/light defaults.
pub fn apply(ui: &AppWindow, spec: &ThemeSpec) {
    let mut spec = spec.clone();
    crate::palette::fill(&mut spec);
    let spec = &spec;
    let t = ui.global::<Theme>();
    let dark = spec.dark.unwrap_or(true);
    let pick = |v: &Option<String>, d_dark: &str, d_light: &str| h(v.as_deref().unwrap_or(if dark { d_dark } else { d_light }));

    t.set_dark(dark);
    t.set_bg(pick(&spec.bg, "#080a12", "#e6ecf5"));
    let aurora = spec.aurora.clone().unwrap_or_else(|| vec!["#1d4ed8".into(), "#7c3aed".into(), "#0e7490".into()]);
    t.set_aurora_1(h(aurora.first().map(|s| s.as_str()).unwrap_or("#1d4ed8")));
    t.set_aurora_2(h(aurora.get(1).map(|s| s.as_str()).unwrap_or("#7c3aed")));
    t.set_aurora_3(h(aurora.get(2).map(|s| s.as_str()).unwrap_or("#0e7490")));
    t.set_aurora_strength(spec.aurora_strength.unwrap_or(0.55));
    t.set_window_alpha(spec.window_alpha.unwrap_or(if dark { 0.62 } else { 0.5 }));
    let (tint, alpha) = panel(spec, dark, 0.055);
    t.set_glass_tint(tint);
    t.set_glass_alpha(alpha);
    t.set_glass_border(pick(&spec.glass_border, "#ffffff1a", "#0f172a1f"));
    t.set_sheen(pick(&spec.sheen, "#ffffff0c", "#ffffff99"));
    t.set_popup(pick(&spec.popup, "#141826", "#f7f9fc"));
    t.set_text(pick(&spec.text, "#eef1f8", "#0f172a"));
    t.set_text_muted(pick(&spec.text_muted, "#a4adc3", "#475569"));
    t.set_text_faint(pick(&spec.text_faint, "#69728c", "#7b8598"));
    set_shadow(ui, false, &outer_shadow(spec, dark));
    set_shadow(ui, true, &inner_shadow(spec, dark));
    let accent = pick(&spec.accent, "#56d8f5", "#0e8fb0");
    t.set_accent(accent);
    t.set_accent_fg(on_color(accent));
    let accent_2 = pick(&spec.accent_2, "#8b7bff", "#6d5dfc");
    t.set_accent_2(accent_2);
    set_gradient(ui, &gradient(spec, accent, accent_2));
    t.set_popup_alpha(spec.popup_alpha.unwrap_or(0.94).clamp(0.0, 1.0));
    t.set_popup_tint(spec.popup_tint.as_deref().and_then(hex).unwrap_or(t.get_popup()));
    // an older theme file with just a blur radius meant the blur
    let style = match spec.popup_style.as_deref() {
        Some(s @ ("xray" | "blur" | "solid")) => s,
        _ if spec.popup_blur.is_some_and(|b| b > 0.0) => "blur",
        _ => "xray",
    };
    t.set_popup_style(style.into());
    t.set_popup_blur(spec.popup_blur.unwrap_or(24.0).clamp(0.0, 400.0));
    t.set_popup_grain(spec.popup_grain.unwrap_or(0.0).clamp(0.0, 1.0));
    t.set_popup_blur_passes(spec.popup_blur_passes.unwrap_or(3).clamp(1, 12) as i32);
    t.set_rounding_power(spec.rounding_power.unwrap_or(2.0).clamp(1.0, 50.0));
    t.set_border_w(spec.border_width.unwrap_or(1.0).clamp(0.0, 12.0));
    t.set_icon_follow(spec.icon_follow.unwrap_or(true));
    t.set_icon_round(spec.icon_round.unwrap_or(0.5).clamp(0.0, 0.5));
    t.set_icon_power(spec.icon_power.unwrap_or(2.0).clamp(1.0, 50.0));
    match spec.selection.as_deref().and_then(hex) {
        Some(c) => {
            t.set_selection_custom(true);
            t.set_selection_color(c);
        }
        None => t.set_selection_custom(false),
    }
    if let Some(c) = spec.popup_border.as_deref().and_then(hex) {
        t.set_popup_border(c);
    } else {
        t.set_popup_border(t.get_glass_border());
    }
    t.set_scrim(pick(&spec.scrim, "#00000073", "#0f172a40"));
    t.set_danger(pick(&spec.danger, "#ff5d6c", "#e11d48"));
    t.set_warning(pick(&spec.warning, "#f5a524", "#d97706"));
    t.set_success(pick(&spec.success, "#3bd671", "#16a34a"));
    t.set_idle(pick(&spec.idle, "#f5c542", "#ca8a04"));
    match spec.mention.as_deref().and_then(hex) {
        Some(c) => {
            t.set_mention_custom(true);
            t.set_mention_color(c);
        }
        None => t.set_mention_custom(false),
    }
    t.set_matrix(pick(&spec.matrix, "#0dbd8b", "#0a9a71"));
    t.set_mumble(pick(&spec.mumble, "#f59e0b", "#d97706"));
    t.set_discord(pick(&spec.discord, "#5865f2", "#4752c4"));
    t.set_mono_family(spec.mono_font.clone().unwrap_or_else(|| default_mono().into()).into());
    t.set_radius(spec.radius.unwrap_or(14.0));
    if let Some(f) = &spec.font {
        // "system": the desktop's UI font
        let f = if f == "system" { crate::sysfont::current().unwrap_or_else(|| default_font().into()) } else { f.clone() };
        t.set_font_family(f.into());
    }
    if let Some(s) = spec.font_size {
        t.set_font_size(s);
    }
}

/// The UI font when nothing else is chosen: the bundled Maple Mono (src/fonts.rs), also when
/// its files are missing (the font list then falls through to the system font).
pub fn default_font() -> &'static str {
    crate::fonts::name()
}

/// The font for code and the message box when the theme names none.
/// The colour emoji font for reactions and the pickers.
pub fn emoji_font() -> &'static str {
    if cfg!(windows) {
        "Segoe UI Emoji"
    } else if cfg!(target_os = "macos") {
        "Apple Color Emoji"
    } else {
        "Noto Color Emoji"
    }
}

pub fn default_mono() -> &'static str {
    crate::fonts::family().unwrap_or(if cfg!(windows) { "Cascadia Mono" } else if cfg!(target_os = "android") { "Droid Sans Mono" } else { "JetBrains Mono" })
}

/// The default UI font before the bundled one. Saved settings hold the font in use, so a saved
/// one equal to this was most likely never picked: it becomes the new default.
pub const LEGACY_FONT: &str = if cfg!(windows) { "Segoe UI" } else if cfg!(target_os = "android") { "Roboto" } else { "Inter" };

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(t: &str) -> ThemeSpec {
        toml::from_str(t).expect("theme")
    }
    const A: Color = Color::from_rgb_u8(1, 2, 3);
    const B: Color = Color::from_rgb_u8(4, 5, 6);

    #[test]
    fn gradient_forms() {
        // none: the accents
        assert_eq!(gradient(&spec(""), A, B), Grad::two(A, B));
        // a colour list, spread evenly
        let g = gradient(&spec(r##"accent_gradient = ["#ff0000", "#00ff00", "#0000ff"]"##), A, B);
        assert_eq!(g.stops.iter().map(|s| s.1).collect::<Vec<_>>(), [0.0, 0.5, 1.0]);
        assert_eq!(g.stops[1].0, Color::from_rgb_u8(0, 255, 0));
        // the full form, whole numbers too, out of order and out of range
        let g = gradient(&spec(r##"accent_gradient = { angle = 90, stops = [["#ffffff", 1], ["#000000", -0.5]] }"##), A, B);
        assert_eq!(g.angle, 90.0);
        assert_eq!(g.stops, vec![(Color::from_rgb_u8(0, 0, 0), 0.0), (Color::from_rgb_u8(255, 255, 255), 1.0)]);
        // more than 4: the first three and the last
        let g = gradient(&spec(r##"accent_gradient = ["#000001", "#000002", "#000003", "#000004", "#000005"]"##), A, B);
        assert_eq!(g.stops.len(), GRAD_STOPS);
        assert_eq!(g.stops[3], (Color::from_rgb_u8(0, 0, 5), 1.0));
        // one colour: a solid gradient
        assert_eq!(gradient(&spec(r##"accent_gradient = ["#000001"]"##), A, B).stops, vec![(Color::from_rgb_u8(0, 0, 1), 0.0)]);
    }

    #[test]
    fn gradient_round_trips() {
        let g = Grad { angle: 200.0, stops: vec![(Color::from_argb_u8(128, 10, 20, 30), 0.0), (Color::from_rgb_u8(40, 50, 60), 0.25), (Color::from_rgb_u8(70, 80, 90), 1.0)] };
        // the theme file's form
        let back = gradient(&spec(&format!("accent_gradient = {}", g.to_toml())), A, B);
        assert_eq!(back, g);
        // the settings file's form
        assert_eq!(Grad::from_text(&g.to_text()), Some(g.clone()));
        assert_eq!(Grad::from_text("135;#ffffff 0").map(|g| g.stops.len()), Some(1));
        assert_eq!(Grad::from_text("135"), None);
        // halfway between two stops
        assert_eq!(g.sample(0.625), Color::from_argb_u8(255, 55, 65, 75));
        assert_eq!(g.sample(0.0), g.stops[0].0);
    }

    #[test]
    fn shadows() {
        // defaults: the outer one round islands and popovers, the inner one off
        let o = outer_shadow(&spec(""), true);
        assert!(o.popups && o.islands);
        assert_eq!(o.size, 10.0);
        assert!(!inner_shadow(&spec(""), true).islands && !inner_shadow(&spec(""), true).popups);
        assert_eq!(o.exponent, 3.0);
        let s = spec("shadow = \"#10203040\"\nshadow_popups = false\nshadow_size = 900\nshadow_exponent = 4\ninner_shadow_popups = true\ninner_shadow_strength = 2");
        let o = outer_shadow(&s, true);
        assert!(o.islands && !o.popups);
        assert_eq!(o.size, 400.0);
        assert_eq!(o.exponent, 4.0);
        assert_eq!(o.color, Color::from_argb_u8(0x40, 0x10, 0x20, 0x30));
        // the older strength: into the colour's alpha
        let i = inner_shadow(&s, true);
        assert!(i.popups && !i.islands);
        assert_eq!(i.color.alpha(), 0xcc);
        // the settings file's form: only the parts set over the theme
        let mut back = inner_shadow(&spec(""), true);
        let set = back.read_parts(&o.parts_text([false, true, true, false]));
        assert_eq!(set, [false, true, true, false]);
        assert_eq!((back.size, back.exponent, back.islands), (400.0, 4.0, false));
        // the older form: all but the exponent, the strength in the colour
        let mut old = inner_shadow(&spec(""), true);
        assert_eq!(old.read_old("true false 12 0.5 #00000080"), [true, true, false, true]);
        assert_eq!((old.islands, old.popups, old.size, old.color.alpha()), (true, false, 12.0, 0x40));
        assert_eq!(old.read_old("true true 12"), [false; SHADOW_PARTS]);
    }
}
