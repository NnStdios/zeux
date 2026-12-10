//! Themes: built-in presets plus `.toml` files from the `themes/` folder.
//! Every field is optional in TOML; whatever is missing is taken from the base theme ("Glacier Glass").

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
    pub glass: Option<String>,
    pub glass_alpha: Option<f32>,
    pub glass_border: Option<String>,
    pub sheen: Option<String>,
    pub popup: Option<String>,
    pub text: Option<String>,
    pub text_muted: Option<String>,
    pub text_faint: Option<String>,
    pub accent: Option<String>,
    pub accent_2: Option<String>,
    pub shadow: Option<String>,
    pub radius: Option<f32>,
    pub font: Option<String>,
    pub font_size: Option<f32>,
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
            window_alpha = 0.5
            glass_alpha = 0.045
            glass_border = "#ffffff15"
            sheen = "#ffffff07"
            popup = "#1b1e25"
            text = "#eceef3"
            text_muted = "#a3a9b6"
            text_faint = "#6c7281"
            accent = "#6cc4f0"
            accent_2 = "#9a8cff""##),
        t(r##"name = "Glacier Glass"
            bg = "#080a12"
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
            glass = "#ffffff"
            glass_alpha = 0.5
            glass_border = "#0f172a1f"
            sheen = "#ffffff99"
            popup = "#f7f9fc"
            text = "#0f172a"
            text_muted = "#475569"
            text_faint = "#7b8598"
            shadow = "#0f172a33"
            accent = "#0e8fb0"
            accent_2 = "#6d5dfc""##),
        t(r##"name = "OLED Black"
            bg = "#000000"
            aurora = ["#0b1a12", "#101010", "#0a1418"]
            aurora_strength = 0.9
            glass_alpha = 0.04
            popup = "#0a0a0a"
            accent = "#a3e635"
            accent_2 = "#22d3ee""##),
        t(r##"name = "Sakura Night"
            bg = "#110a12"
            aurora = ["#be185d", "#7e22ce", "#db2777"]
            aurora_strength = 0.45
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

/// Folders that are searched for user themes: next to the exe and the current directory.
pub fn theme_dirs() -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(d) = exe.parent() {
            v.push(d.join("themes"));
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

/// Preview card for the theme picker.
pub fn preview(spec: &ThemeSpec) -> ThemePreset {
    let base = &builtin()[0];
    let get = |a: &Option<String>, b: &Option<String>, d: &str| h(a.as_deref().or(b.as_deref()).unwrap_or(d));
    let aurora = spec.aurora.clone().or(base.aurora.clone()).unwrap_or_default();
    let dark = spec.dark.unwrap_or(true);
    let glass_tint = get(&spec.glass, &None, "#ffffff");
    let alpha = spec.glass_alpha.unwrap_or(if dark { 0.07 } else { 0.5 });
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

/// Applies a theme to the global Theme. Missing fields fall back to the dark/light defaults.
pub fn apply(ui: &AppWindow, spec: &ThemeSpec) {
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
    t.set_glass_tint(pick(&spec.glass, "#ffffff", "#ffffff"));
    t.set_glass_alpha(spec.glass_alpha.unwrap_or(if dark { 0.055 } else { 0.5 }));
    t.set_glass_border(pick(&spec.glass_border, "#ffffff1a", "#0f172a1f"));
    t.set_sheen(pick(&spec.sheen, "#ffffff0c", "#ffffff99"));
    t.set_popup(pick(&spec.popup, "#141826", "#f7f9fc"));
    t.set_text(pick(&spec.text, "#eef1f8", "#0f172a"));
    t.set_text_muted(pick(&spec.text_muted, "#a4adc3", "#475569"));
    t.set_text_faint(pick(&spec.text_faint, "#69728c", "#7b8598"));
    t.set_shadow(pick(&spec.shadow, "#00000088", "#0f172a33"));
    let accent = pick(&spec.accent, "#56d8f5", "#0e8fb0");
    t.set_accent(accent);
    t.set_accent_fg(on_color(accent));
    t.set_accent_2(pick(&spec.accent_2, "#8b7bff", "#6d5dfc"));
    t.set_radius(spec.radius.unwrap_or(14.0));
    if let Some(f) = &spec.font {
        t.set_font_family(f.into());
    }
    if let Some(s) = spec.font_size {
        t.set_font_size(s);
    }
}

pub fn default_font() -> &'static str {
    if cfg!(windows) { "Segoe UI" } else { "Inter" }
}

pub fn default_mono() -> &'static str {
    if cfg!(windows) { "Cascadia Mono" } else { "JetBrains Mono" }
}
