//! Zeux's own video and audio player: libmpv, drawn into the window (see the plan in
//! docs/PLAN.md). Until it's ready, files open with the system's app.

use crate::AppWindow;

/// Plays a file that's on disk (an attachment fetched into the cache).
pub fn play_file(_ui: &AppWindow, path: &str) {
    open_with_system(path);
}

pub fn open_with_system(path: &str) {
    #[cfg(windows)]
    let mut c = std::process::Command::new("explorer");
    #[cfg(target_os = "macos")]
    let mut c = std::process::Command::new("open");
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut c = std::process::Command::new("xdg-open");
    let _ = c.arg(path).spawn();
}

/// libmpv can be loaded (the built-in player works).
pub fn available() -> bool {
    false
}
