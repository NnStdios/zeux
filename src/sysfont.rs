//! The desktop's UI font, for "Use the system font" (`theme.font = system`).
//!
//! Windows: the message font from the system metrics (Segoe UI unless changed).
//! Android: the font it draws its own apps in (src/android/mod.rs).
//! Linux: KDE's `kdeglobals`, else GNOME's `font-name` setting, else fontconfig's `sans-serif`.
//! [`watch`] checks again every few seconds while the option is on, and calls back on a change.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Whether the app follows the system font right now (the watcher sleeps otherwise).
static FOLLOW: AtomicBool = AtomicBool::new(false);
static LAST: Mutex<String> = Mutex::new(String::new());

/// The family name the UI should use, if the system says.
pub fn current() -> Option<String> {
    imp::current().map(|f| f.trim().to_string()).filter(|f| !f.is_empty())
}

pub fn set_follow(on: bool) {
    FOLLOW.store(on, Ordering::Relaxed);
    if on {
        if let Some(f) = current() {
            *LAST.lock().unwrap() = f;
        }
    }
}

/// Starts the background check. `changed` runs on that thread with the new family name.
pub fn watch(changed: impl Fn(String) + Send + 'static) {
    let _ = std::thread::Builder::new().name("zeux-sysfont".into()).spawn(move || loop {
        std::thread::sleep(Duration::from_secs(3));
        if !FOLLOW.load(Ordering::Relaxed) {
            continue;
        }
        let Some(f) = current() else { continue };
        let mut last = LAST.lock().unwrap();
        if *last != f {
            *last = f.clone();
            drop(last);
            changed(f);
        }
    });
}

#[cfg(windows)]
mod imp {
    use windows_sys::Win32::UI::WindowsAndMessaging::{NONCLIENTMETRICSW, SPI_GETNONCLIENTMETRICS, SystemParametersInfoW};

    pub fn current() -> Option<String> {
        // SAFETY: plain struct out-parameter, sized as the API asks.
        unsafe {
            let mut m: NONCLIENTMETRICSW = std::mem::zeroed();
            m.cbSize = size_of::<NONCLIENTMETRICSW>() as u32;
            if SystemParametersInfoW(SPI_GETNONCLIENTMETRICS, m.cbSize, &mut m as *mut _ as *mut _, 0) == 0 {
                return None;
            }
            let name = &m.lfMessageFont.lfFaceName;
            let n = name.iter().position(|&c| c == 0).unwrap_or(name.len());
            Some(String::from_utf16_lossy(&name[..n]))
        }
    }
}

#[cfg(target_os = "android")]
mod imp {
    pub fn current() -> Option<String> {
        crate::android::system_font()
    }
}

#[cfg(not(any(windows, target_os = "android")))]
mod imp {
    use std::process::Command;

    pub fn current() -> Option<String> {
        kde().or_else(gnome).or_else(fontconfig)
    }

    fn run(cmd: &str, args: &[&str]) -> Option<String> {
        let out = Command::new(cmd).args(args).output().ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    /// `[General] font=Noto Sans,10,-1,5,50,0,0,0,0,0`
    fn kde() -> Option<String> {
        let desk = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
        if !desk.to_uppercase().contains("KDE") {
            return None;
        }
        let dir = std::env::var_os("XDG_CONFIG_HOME")
            .map(std::path::PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| std::path::Path::new(&h).join(".config")))?;
        let text = std::fs::read_to_string(dir.join("kdeglobals")).ok()?;
        let mut general = false;
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with('[') {
                general = line == "[General]";
            } else if general {
                if let Some(v) = line.strip_prefix("font=") {
                    return v.split(',').next().map(String::from);
                }
            }
        }
        None
    }

    /// `'Cantarell 11'` → Cantarell
    fn gnome() -> Option<String> {
        let v = run("gsettings", &["get", "org.gnome.desktop.interface", "font-name"])?;
        let v = v.trim_matches('\'');
        let name = match v.rsplit_once(' ') {
            Some((n, size)) if size.parse::<f32>().is_ok() => n,
            _ => v,
        };
        Some(name.to_string())
    }

    fn fontconfig() -> Option<String> {
        let v = run("fc-match", &["-f", "%{family}", "sans-serif"])?;
        v.split(',').next().map(String::from)
    }
}
