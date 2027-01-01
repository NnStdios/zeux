//! Opens a file, a folder or a link in the system's app for it, as a program apart from Zeux.
//!
//! On Linux that is `xdg-open`, with two things it leaves undone. An app that runs in a terminal
//! (a folder in yazi, a text file in nvim) gets a terminal window of its own: xdg-open starts it
//! in the one Zeux was started from, over whatever is there, or nowhere. And nothing opened
//! keeps Zeux's terminal, or dies with it.

#[cfg(windows)]
pub fn open(what: &str) {
    let what = what.to_string();
    // off the UI thread: the shell may take a moment (and wants COM). ShellExecute: `explorer
    // <link>` opened a File Explorer window instead of the browser for some links (it splits
    // its argument at commas, among other things).
    let _ = std::thread::Builder::new().name("shell-open".into()).spawn(move || {
        use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx};
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
        let (verb, file) = (wide("open"), wide(&what));
        unsafe {
            CoInitializeEx(std::ptr::null(), (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32);
            ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), file.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL);
        }
    });
}

#[cfg(target_os = "android")]
pub fn open(what: &str) {
    crate::android::open(what);
}

#[cfg(target_os = "macos")]
pub fn open(what: &str) {
    let _ = std::process::Command::new("open").arg(what).spawn();
}

#[cfg(all(unix, not(any(target_os = "macos", target_os = "android"))))]
pub fn open(what: &str) {
    let what = what.to_string();
    // (asking what opens it takes a few programs, a moment each)
    let _ = std::thread::Builder::new().name("shell-open".into()).spawn(move || {
        let path = std::path::Path::new(&what);
        let in_terminal = path.exists().then(|| linux::terminal_app(path)).flatten().and_then(linux::terminal);
        linux::start(&in_terminal.unwrap_or_else(|| vec!["xdg-open".into(), what]));
    });
}

#[cfg(all(unix, not(any(target_os = "macos", target_os = "android"))))]
pub use linux::{app_command, desktop_file, desktop_files, icon_file, said, start};

#[cfg(all(unix, not(any(target_os = "macos", target_os = "android"))))]
mod linux {
    use crate::browser::{entry, words};
    #[cfg(target_os = "linux")]
    use std::os::unix::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};

    /// Starts a program apart from Zeux: not in its terminal, and not stopped with it.
    pub fn start(cmd: &[String]) -> bool {
        let mut c = Command::new(&cmd[0]);
        c.args(&cmd[1..]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        // (a session of its own has no terminal, whatever the program asks for)
        #[cfg(target_os = "linux")]
        unsafe {
            c.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
        match c.spawn() {
            Ok(mut child) => {
                // (one that is done and not waited for stays in the list of processes)
                let _ = std::thread::Builder::new().name("opened".into()).stack_size(64 << 10).spawn(move || child.wait());
                true
            }
            Err(e) => {
                eprintln!("zeux: can't start {}: {e}", cmd[0]);
                false
            }
        }
    }

    /// What a program answers, if it does.
    pub fn said(cmd: &str, args: &[&str]) -> Option<String> {
        let o = Command::new(cmd).args(args).stdin(Stdio::null()).output().ok()?;
        let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
        (o.status.success() && !s.is_empty()).then_some(s)
    }

    /// Where desktop files and icons are, the user's own first.
    fn shares() -> Vec<PathBuf> {
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
        let own = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".local/share"));
        let shared = std::env::var("XDG_DATA_DIRS").ok().filter(|d| !d.is_empty()).unwrap_or_else(|| "/usr/local/share:/usr/share".into());
        let mut dirs = vec![own.clone(), own.join("flatpak/exports/share"), "/var/lib/flatpak/exports/share".into()];
        dirs.extend(shared.split(':').map(PathBuf::from));
        dirs
    }

    /// A desktop file's text, by its name.
    pub fn desktop_file(name: &str) -> Option<String> {
        shares().iter().find_map(|d| std::fs::read_to_string(d.join("applications").join(name)).ok())
    }

    /// Every desktop file's name and text, once each.
    pub fn desktop_files() -> Vec<(String, String)> {
        let mut seen = std::collections::HashSet::new();
        let all = shares().into_iter().filter_map(|d| std::fs::read_dir(d.join("applications")).ok()).flatten().flatten();
        all.filter_map(|e| {
            let name = e.file_name().into_string().ok().filter(|n| n.ends_with(".desktop"))?;
            let text = std::fs::read_to_string(e.path()).ok()?;
            seen.insert(name.clone()).then_some((name, text))
        })
        .collect()
    }

    /// An app's icon by the name its desktop file gives (or its path there).
    pub fn icon_file(name: &str) -> Option<String> {
        let found = |p: PathBuf| p.is_file().then(|| p.to_string_lossy().into_owned());
        if name.starts_with('/') {
            return found(name.into());
        }
        if name.is_empty() {
            return None;
        }
        let sizes = ["128x128", "96x96", "64x64", "48x48", "256x256", "scalable", "512x512", "32x32"];
        shares().iter().find_map(|d| {
            let of = |s: &&str| found(d.join("icons/hicolor").join(s).join("apps").join(format!("{name}.{}", if *s == "scalable" { "svg" } else { "png" })));
            sizes.iter().find_map(of).or_else(|| ["png", "svg"].iter().find_map(|e| found(d.join("pixmaps").join(format!("{name}.{e}")))))
        })
    }

    /// The command that opens a link in this app (in a terminal of its own, if it's one for that).
    pub fn app_command(desktop: &str, url: &str) -> Option<Vec<String>> {
        let cmd = filled(desktop, url)?;
        if entry(desktop, "Terminal") == Some("true") { terminal(cmd) } else { Some(cmd) }
    }

    /// The command that opens `path`, when its app is one for a terminal.
    pub fn terminal_app(path: &Path) -> Option<Vec<String>> {
        let kind = if path.is_dir() { "inode/directory".into() } else { said("xdg-mime", &["query", "filetype", path.to_str()?])? };
        super::in_a_terminal(&desktop_file(&said("xdg-mime", &["query", "default", &kind])?)?, path.to_str()?)
    }

    /// `cmd` in a new terminal window: the one the user picked, else one that is here.
    pub fn terminal(cmd: Vec<String>) -> Option<Vec<String>> {
        let here = |p: &str| p.contains('/') && Path::new(p).is_file() || std::env::var_os("PATH").is_some_and(|d| std::env::split_paths(&d).any(|d| d.join(p).is_file()));
        let own = std::env::var("TERMINAL").unwrap_or_default();
        let known = ["kitty", "ghostty", "foot", "alacritty", "wezterm", "konsole", "gnome-terminal", "xfce4-terminal", "xterm"];
        let t = std::iter::once("xdg-terminal-exec").chain([own.as_str()]).chain(known).find(|t| !t.is_empty() && here(t))?;
        let mut out = vec![t.to_string()];
        out.extend(match t.rsplit('/').next().unwrap_or(t) {
            "xdg-terminal-exec" | "kitty" | "foot" => vec![],
            "wezterm" => vec!["start".to_string(), "--".into()],
            "gnome-terminal" => vec!["--".into()],
            "xfce4-terminal" => vec!["-x".into()],
            _ => vec!["-e".into()],
        });
        out.extend(cmd);
        Some(out)
    }

    pub(super) fn command(desktop: &str, path: &str) -> Option<Vec<String>> {
        if entry(desktop, "Terminal") == Some("true") { filled(desktop, path) } else { None }
    }

    /// An app's command with what it's to open in it.
    fn filled(desktop: &str, path: &str) -> Option<Vec<String>> {
        let mut cmd = Vec::new();
        for w in words(entry(desktop, "Exec")?, true) {
            match w.as_str() {
                "%f" | "%F" | "%u" | "%U" => cmd.push(path.to_string()),
                // (its icon, name and place, which it doesn't need)
                "%i" | "%c" | "%k" => {}
                _ => cmd.push(w.replace("%%", "%")),
            }
        }
        if !cmd.iter().any(|w| w == path) {
            cmd.push(path.to_string());
        }
        (cmd.len() > 1).then_some(cmd)
    }
}

#[cfg(all(unix, not(any(target_os = "macos", target_os = "android"))))]
use linux::command as in_a_terminal;

#[cfg(all(test, unix, not(any(target_os = "macos", target_os = "android"))))]
mod tests {
    use super::*;

    #[test]
    fn only_terminal_apps_need_a_window() {
        let yazi = "[Desktop Entry]\nName=Yazi\nTerminal=true\nExec=yazi %f\nType=Application\n";
        assert_eq!(in_a_terminal(yazi, "/a b/plugins").unwrap(), ["yazi", "/a b/plugins"]);
        let vim = "[Desktop Entry]\nExec=\"/opt/n vim/nvim\" -p\nTerminal=true\n[Desktop Action x]\nExec=other\n";
        assert_eq!(in_a_terminal(vim, "/x").unwrap(), ["/opt/n vim/nvim", "-p", "/x"]);
        assert!(in_a_terminal("[Desktop Entry]\nExec=dolphin %u\nTerminal=false\n", "/x").is_none());
        assert!(in_a_terminal("[Desktop Entry]\nExec=dolphin %u\n", "/x").is_none());
    }
}
