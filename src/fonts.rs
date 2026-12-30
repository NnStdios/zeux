//! The bundled font: Maple Mono, built from the `fonts/maple-font` submodule with its
//! `config.json` (`scripts/build-font.ps1` / `.sh` put the files in `fonts/bundled/`, and the
//! dist scripts copy them to `fonts/` next to the program). It is the default for the whole UI
//! and for code; the system font is used only when "Use the system font" is on, or when a theme
//! or the user names another family.
//!
//! The files are not compiled into the program: Slint loads every font listed in
//! `SLINT_FONT_PATH` when it starts, so [`install`] points it at ours (the weights the UI uses)
//! before anything else runs.
//! Without the folder (a build without fonts) everything falls back to the old defaults.

use std::path::PathBuf;
use std::sync::OnceLock;

static FAMILY: OnceLock<Option<String>> = OnceLock::new();

/// Where the bundled fonts are: `fonts/` next to the program, or in a development checkout
/// `fonts/bundled/`. The folder counts only with its `family.txt` (written by the build script).
fn dir() -> Option<PathBuf> {
    // (Android: out of the app's package, src/android/mod.rs)
    if cfg!(target_os = "android") {
        return std::env::var_os("HOME").map(|h| PathBuf::from(h).join("fonts")).filter(|d| d.join("family.txt").is_file());
    }
    let next_to_exe = std::env::current_exe().ok().and_then(|e| Some(e.parent()?.join("fonts")));
    let checkout = Some(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fonts").join("bundled"));
    [next_to_exe, checkout].into_iter().flatten().find(|d| d.join("family.txt").is_file())
}

/// Tells Slint about the bundled fonts. Call first thing, before any window or font exists.
pub fn install() {
    FAMILY.get_or_init(|| {
        let dir = dir()?;
        let family = std::fs::read_to_string(dir.join("family.txt")).ok()?.trim().to_string();
        if family.is_empty() {
            return None;
        }
        // Slint reads every font it is given into memory: only the weights the UI uses (no
        // italics, Light or Medium), about 10 MB instead of 29. A folder named differently
        // (another build) is given whole.
        let used: Vec<PathBuf> = std::fs::read_dir(&dir)
            .map(|d| d.flatten().map(|e| e.path()).filter(|p| used_weight(p)).collect())
            .unwrap_or_default();
        // emoji drawn in colour: the font's own black-and-white ones taken out (see emoji_free)
        let used: Vec<PathBuf> = used.into_iter().map(|p| emoji_free(&p).unwrap_or(p)).collect();
        let mut paths = if used.is_empty() { vec![dir] } else { used };
        if let Some(old) = std::env::var_os("SLINT_FONT_PATH") {
            paths.extend(std::env::split_paths(&old));
        }
        let joined = std::env::join_paths(paths).ok()?;
        // SAFETY: runs at the very start of the UI, before Slint or any thread of ours reads the
        // environment (the Windows loading screen's thread never does).
        unsafe { std::env::set_var("SLINT_FONT_PATH", joined) };
        Some(family)
    });
}

/// Where fonts downloaded from Google Fonts are kept, a folder for each family.
pub fn downloads() -> Option<PathBuf> {
    Some(crate::prefs::config_dir()?.join("fonts"))
}

/// Those Slint has now.
static LOADED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Deletes a downloaded family's files (its folder, only if it is one of [`downloaded`]).
/// What is drawn in it stays so until Zeux starts again.
pub fn remove(family: &str) -> std::io::Result<()> {
    let dir = downloads().filter(|_| downloaded().iter().any(|f| f == family)).ok_or(std::io::ErrorKind::NotFound)?;
    std::fs::remove_dir_all(dir.join(family))
}

/// The families downloaded so far.
pub fn downloaded() -> Vec<String> {
    let Some(dirs) = downloads().and_then(|d| std::fs::read_dir(d).ok()) else { return Vec::new() };
    let mut v: Vec<String> = dirs.flatten().filter(|d| !files(&d.path()).is_empty()).filter_map(|d| d.file_name().into_string().ok()).collect();
    v.sort_by_key(|f| f.to_lowercase());
    v
}

fn files(dir: &std::path::Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir).into_iter().flatten().flatten().map(|f| f.path()).filter(|p| p.extension().is_some_and(|e| e == "ttf")).collect()
}

/// Gives Slint a downloaded family's files, once. `false`: it isn't downloaded.
pub fn load(family: &str) -> bool {
    use slint::fontique_012::{fontique, shared_collection};
    let Some(dir) = downloads().filter(|_| zeux_cloud::fonts::is_name(family)).map(|d| d.join(family)) else { return false };
    let files = files(&dir);
    let Ok(mut loaded) = LOADED.lock() else { return false };
    if files.is_empty() || loaded.iter().any(|f| f == family) {
        return !files.is_empty();
    }
    let mut fonts = shared_collection();
    for f in &files {
        let Ok(b) = std::fs::read(f) else { continue };
        // the names in Google's files are those of the font's first weight ("Victor Mono Thin"
        // in all of them): the folder and the file say which it is
        let weight = f.file_stem().and_then(|w| w.to_str()?.parse().ok()).map(fontique::FontWeight::new);
        let name = fontique::FontInfoOverride { family_name: Some(family), weight, ..Default::default() };
        fonts.register_fonts(fontique::Blob::new(std::sync::Arc::new(b)), Some(name));
    }
    loaded.push(family.to_string());
    true
}

/// Raised when the pictographs left out change: older copies aren't used.
const EMOJI_FREE_REV: u32 = 1;

/// A copy of the font file without its glyphs for pictographs, kept in the cache folder (made
/// once per file). Text shaping takes a character from the first font that has it, before the
/// emoji font, so a ☠ Maple Mono draws itself would stay black and white even with U+FE0F after
/// it. `None`: the file has none of them (or can't be read): use it as it is.
fn emoji_free(src: &std::path::Path) -> Option<PathBuf> {
    use write_fonts::read::{FontRef, TableProvider};
    let meta = std::fs::metadata(src).ok()?;
    let secs = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    let stem = src.file_stem()?.to_str()?;
    let out = crate::prefs::config_dir()?.join("cache").join("fonts").join(format!("{stem}-{:x}-{secs:x}-e{EMOJI_FREE_REV}.ttf", meta.len()));
    if out.is_file() {
        return Some(out);
    }
    let bytes = std::fs::read(src).ok()?;
    let font = FontRef::new(&bytes).ok()?;
    let (_, _, sub) = font.cmap().ok()?.best_subtable()?;
    let all: Vec<(char, write_fonts::types::GlyphId)> = sub.iter().filter_map(|(cp, g)| Some((char::from_u32(cp)?, g))).collect();
    let kept: Vec<_> = all.iter().copied().filter(|(c, _)| !zeux_core::emoji::is_pictograph(*c)).collect();
    if kept.len() == all.len() || kept.is_empty() {
        return None;
    }
    let cmap = write_fonts::tables::cmap::Cmap::from_mappings(kept).ok()?;
    let mut b = write_fonts::FontBuilder::new();
    b.add_table(&cmap).ok()?;
    b.copy_missing_tables(font);
    let data = b.build();
    std::fs::create_dir_all(out.parent()?).ok()?;
    // under its name only once it's whole
    let tmp = out.with_extension("tmp");
    std::fs::write(&tmp, data).ok()?;
    std::fs::rename(&tmp, &out).ok()?;
    Some(out)
}

/// A bundled file the UI draws with: Regular (400), SemiBold (600), Bold (700) or ExtraBold
/// (800); the 650 and 750 in the UI land on Bold and ExtraBold.
fn used_weight(p: &std::path::Path) -> bool {
    let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else { return false };
    let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let style = stem.rsplit('-').next().unwrap_or("").to_ascii_lowercase();
    (ext == "ttf" || ext == "otf") && matches!(style.as_str(), "regular" | "semibold" | "bold" | "extrabold")
}

/// The bundled family's name ("Maple Mono NF" …), if it was found.
pub fn family() -> Option<&'static str> {
    FAMILY.get().and_then(|f| f.as_deref())
}

/// The family `scripts/build-font` makes from our `config.json`.
pub const NAME: &str = "Maple Mono NFP";

/// The bundled family's name, found or not: the default font list always starts with it, so a
/// build whose fonts are missing (not built yet) shows it as missing and uses the next entry,
/// instead of saving another font as the default.
pub fn name() -> &'static str {
    family().unwrap_or(NAME)
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_the_weights_the_ui_uses() {
        let ok = |f: &str| super::used_weight(std::path::Path::new(f));
        assert!(ok("MapleMono-NFP-Regular.ttf") && ok("MapleMono-NFP-SemiBold.ttf") && ok("MapleMono-NFP-ExtraBold.ttf"));
        assert!(!ok("MapleMono-NFP-BoldItalic.ttf") && !ok("MapleMono-NFP-Light.ttf") && !ok("MapleMono-NFP-Medium.ttf"));
        assert!(!ok("OFL.txt") && !ok("family.txt"));
    }

    /// `ZEUX_FONT_SAMPLE=<a .ttf with ☠ in it> cargo test -- --ignored`: the copy loses ☠, keeps
    /// the rest (LOCALAPPDATA decides where the copy goes).
    #[test]
    #[ignore]
    fn a_real_font_loses_its_pictographs() {
        use write_fonts::read::{FontRef, TableProvider};
        let src = std::path::PathBuf::from(std::env::var("ZEUX_FONT_SAMPLE").expect("ZEUX_FONT_SAMPLE"));
        let out = super::emoji_free(&src).expect("a copy");
        let bytes = std::fs::read(out).unwrap();
        let cmap = FontRef::new(&bytes).unwrap().cmap().unwrap();
        assert!(cmap.map_codepoint('☠').is_none());
        assert!(cmap.map_codepoint('A').is_some() && cmap.map_codepoint('→').is_some());
    }
}
