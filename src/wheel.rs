//! How far a notch of the mouse wheel scrolls, as the desktop is set up: Windows' "lines to
//! scroll at a time", KDE's `WheelScrollLines`, Hyprland's `input:scroll_factor`. Everything
//! else: 3 lines, what most desktops and browsers use. The chat scrolls this many times
//! Slint's line (60 px) per notch, times the Scroll speed setting.

/// Lines per wheel notch (0.5 to 20). Read once at start: fast, no process started.
pub fn lines() -> f32 {
    imp::lines().filter(|l| l.is_finite() && *l > 0.0).unwrap_or(3.0).clamp(0.5, 20.0)
}

#[cfg(windows)]
mod imp {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SPI_GETWHEELSCROLLLINES, SystemParametersInfoW};

    pub fn lines() -> Option<f32> {
        let mut n: u32 = 0;
        // SAFETY: a u32 out-parameter, as the API asks for this setting.
        let ok = unsafe { SystemParametersInfoW(SPI_GETWHEELSCROLLLINES, 0, &mut n as *mut u32 as *mut _, 0) } != 0;
        // u32::MAX: "a screen at a time"; the chat takes that as 10 lines
        ok.then_some(if n == u32::MAX { 10.0 } else { n as f32 })
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn lines() -> Option<f32> {
        kde().or_else(hyprland)
    }

    /// `[KDE] WheelScrollLines=3` in kdeglobals
    fn kde() -> Option<f32> {
        let desk = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
        if !desk.to_uppercase().contains("KDE") {
            return None;
        }
        let dir = std::env::var_os("XDG_CONFIG_HOME")
            .map(std::path::PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| std::path::Path::new(&h).join(".config")))?;
        let text = std::fs::read_to_string(dir.join("kdeglobals")).ok()?;
        let mut kde = false;
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with('[') {
                kde = line == "[KDE]";
            } else if kde && let Some(v) = line.strip_prefix("WheelScrollLines=") {
                return v.trim().parse().ok();
            }
        }
        None
    }

    /// Hyprland's `input:scroll_factor` (1 = as is) on the usual 3 lines, asked on its socket
    /// (what `hyprctl getoption` does), with a short timeout so a stuck socket can't hold up
    /// the start.
    fn hyprland() -> Option<f32> {
        use std::io::{Read, Write};
        let sig = std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE")?;
        let run = std::env::var_os("XDG_RUNTIME_DIR")?;
        let path = std::path::Path::new(&run).join("hypr").join(sig).join(".socket.sock");
        let mut s = std::os::unix::net::UnixStream::connect(path).ok()?;
        let t = Some(std::time::Duration::from_millis(150));
        s.set_read_timeout(t).ok()?;
        s.set_write_timeout(t).ok()?;
        s.write_all(b"j/getoption input:scroll_factor").ok()?;
        let mut out = String::new();
        s.take(4096).read_to_string(&mut out).ok()?;
        // {"option": "input:scroll_factor", "float": 1.000000, "set": false}
        let v = out.split("\"float\":").nth(1)?.split([',', '}']).next()?.trim().parse::<f32>().ok()?;
        Some(3.0 * v)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn always_a_sane_number() {
        let l = super::lines();
        assert!((0.5..=20.0).contains(&l));
    }
}
