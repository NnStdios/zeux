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
}
