//! The bundled font: Maple Mono, built from the `fonts/maple-font` submodule with its
//! `config.json` (`scripts/build-font.ps1` / `.sh` put the files in `fonts/bundled/`, and the
//! dist scripts copy them to `fonts/` next to the program). It is the default for the whole UI
//! and for code; the system font is used only when "Use the system font" is on, or when a theme
//! or the user names another family.
//!
//! The files are not compiled into the program: Slint loads every font in the folders listed in
//! `SLINT_FONT_PATH` when it starts, so [`install`] points it at ours before anything else runs.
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
        let mut paths = vec![dir];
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

/// The bundled family's name ("Maple Mono NF" …), if it was found.
pub fn family() -> Option<&'static str> {
    FAMILY.get().and_then(|f| f.as_deref())
}
