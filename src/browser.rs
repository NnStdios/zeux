//! A link in the default browser's private window (Shift+click on it, or its line in a
//! message's menu).
//!
//! The system's "open this link" has no way to ask for one; browsers take a flag for it on
//! their command line. So the default browser is looked up here, and its own flag used. A
//! browser this doesn't know opens nothing private: [`open_private`] says so, and the caller
//! tells the user rather than opening the link where it leaves a trace.

/// The private window's flag of the browser this program is (its file name, or a Flatpak's id).
fn flag(program: &str) -> Option<&'static str> {
    let name = program.rsplit(['/', '\\']).next().unwrap_or(program).to_ascii_lowercase();
    let name = name.strip_suffix(".exe").unwrap_or(&name);
    const BROWSERS: &[(&str, &str)] = &[
        // (before "chrome" and "opera": the first match counts)
        ("firefox", "--private-window"),
        ("librewolf", "--private-window"),
        ("waterfox", "--private-window"),
        ("floorp", "--private-window"),
        ("zen", "--private-window"),
        ("msedge", "--inprivate"),
        ("microsoft-edge", "--inprivate"),
        ("microsoft.edge", "--inprivate"),
        ("opera", "--private"),
        ("chromium", "--incognito"),
        ("chrome", "--incognito"),
        ("brave", "--incognito"),
        ("vivaldi", "--incognito"),
    ];
    // "zen" is a word in other names: only the browser's own (zen, zen-browser, app.zen_browser.zen)
    let is = |b: &str| if b == "zen" { name.split(['-', '_', '.']).any(|p| p == "zen") } else { name.contains(b) };
    BROWSERS.iter().find(|(b, _)| is(b)).map(|x| x.1)
}

/// A command line in words, as Windows and desktop files write them: spaces apart, quotes
/// around what has spaces in it. (A backslash is a letter on Windows, an escape on Linux.)
fn words(line: &str, escapes: bool) -> Vec<String> {
    let (mut out, mut word, mut quoted, mut any) = (Vec::new(), String::new(), false, false);
    let mut it = line.chars();
    while let Some(c) = it.next() {
        match c {
            '\\' if escapes => word.extend(it.next()),
            '"' => (quoted, any) = (!quoted, true),
            ' ' if !quoted => {
                if any || !word.is_empty() {
                    out.push(std::mem::take(&mut word));
                }
                any = false;
            }
            _ => word.push(c),
        }
    }
    if any || !word.is_empty() {
        out.push(word);
    }
    out
}

/// The program and arguments that open `url` in a private window, from the browser's own
/// "open a link" command line; None for a browser with no flag known here.
fn private_command(line: &str, escapes: bool, url: &str) -> Option<Vec<String>> {
    let words = words(line, escapes);
    let program = words.first()?.clone();
    // a Flatpak: `flatpak run … org.mozilla.firefox @@u %u @@` is the browser its id says, and
    // what comes before the id is Flatpak's
    if program.rsplit('/').next() == Some("flatpak") {
        let at = words.iter().skip(2).position(|w| !w.starts_with('-'))? + 2;
        let mut out = words[..=at].to_vec();
        out.extend([flag(&words[at])?.to_string(), url.to_string()]);
        return Some(out);
    }
    Some(vec![program.clone(), flag(&program)?.to_string(), url.to_string()])
}

/// Opens `url` in a private window of the default browser. False: it couldn't (a browser it
/// doesn't know, or none found), and nothing was opened.
pub fn open_private(url: &str) -> bool {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return false;
    }
    let Some(cmd) = imp::command_line().and_then(|l| private_command(&l, !cfg!(windows), url)) else { return false };
    std::process::Command::new(&cmd[0]).args(&cmd[1..]).spawn().is_ok()
}

#[cfg(windows)]
mod imp {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY, HKEY_CLASSES_ROOT, HKEY_CURRENT_USER, RRF_RT_REG_SZ};

    fn read(root: HKEY, key: &str, value: Option<&str>) -> Option<String> {
        let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
        let (key, value) = (wide(key), value.map(wide));
        let mut buf = [0u16; 2048];
        let mut len = std::mem::size_of_val(&buf) as u32;
        let name = value.as_ref().map_or(std::ptr::null(), |v| v.as_ptr());
        // (expandable strings, %ProgramFiles%…, come expanded)
        let got = unsafe { RegGetValueW(root, key.as_ptr(), name, RRF_RT_REG_SZ, std::ptr::null_mut(), buf.as_mut_ptr() as *mut _, &mut len) };
        let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        (got == 0 && n > 0).then(|| String::from_utf16_lossy(&buf[..n]))
    }

    /// What the default browser is started with for a link.
    pub fn command_line() -> Option<String> {
        let id = read(HKEY_CURRENT_USER, r"Software\Microsoft\Windows\Shell\Associations\UrlAssociations\https\UserChoice", Some("ProgId"))?;
        read(HKEY_CLASSES_ROOT, &format!(r"{id}\shell\open\command"), None)
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod imp {
    use std::path::PathBuf;

    /// The `Exec=` line of the default browser's desktop file.
    pub fn command_line() -> Option<String> {
        let out = |cmd: &str, args: &[&str]| {
            let o = std::process::Command::new(cmd).args(args).output().ok()?;
            let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
            (o.status.success() && !s.is_empty()).then_some(s)
        };
        let file = out("xdg-settings", &["get", "default-web-browser"]).or_else(|| out("xdg-mime", &["query", "default", "x-scheme-handler/https"]))?;
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
        let own = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".local/share"));
        let shared = std::env::var("XDG_DATA_DIRS").ok().filter(|d| !d.is_empty()).unwrap_or_else(|| "/usr/local/share:/usr/share".into());
        let mut dirs = vec![own.clone(), own.join("flatpak/exports/share"), "/var/lib/flatpak/exports/share".into()];
        dirs.extend(shared.split(':').map(PathBuf::from));
        let text = dirs.iter().find_map(|d| std::fs::read_to_string(d.join("applications").join(&file)).ok())?;
        super::exec_line(&text).map(str::to_string)
    }
}

#[cfg(target_os = "macos")]
mod imp {
    pub fn command_line() -> Option<String> {
        None
    }
}

/// The program's own `Exec=` in a desktop file (its actions, "New Window", have theirs further on).
#[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
fn exec_line(desktop: &str) -> Option<&str> {
    let own = desktop.split("[Desktop Entry]").nth(1)?;
    own.lines().take_while(|l| !l.starts_with('[')).find_map(|l| l.strip_prefix("Exec="))
}

#[cfg(test)]
mod tests {
    use super::*;

    const URL: &str = "https://example.org/a,b?c=1";

    #[test]
    fn windows_browsers() {
        let of = |l: &str| private_command(l, false, URL);
        assert_eq!(
            of(r#""C:\Program Files\Mozilla Firefox\firefox.exe" -osint -url "%1""#).unwrap(),
            vec![r"C:\Program Files\Mozilla Firefox\firefox.exe", "--private-window", URL]
        );
        assert_eq!(of(r#""C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe" --single-argument %1"#).unwrap()[1], "--inprivate");
        assert_eq!(of(r#""C:\Program Files\BraveSoftware\Brave-Browser\Application\brave.exe" --single-argument %1"#).unwrap()[1], "--incognito");
        assert_eq!(of(r#""C:\Program Files\Zen Browser\zen.exe" -osint -url "%1""#).unwrap()[1], "--private-window");
        // not a browser it knows, though its folder is named as one
        assert!(of(r#""C:\firefox\something.exe" "%1""#).is_none() && of(r"C:\tools\frozen.exe %1").is_none() && of("").is_none());
    }

    #[test]
    fn desktop_files() {
        let text = "[Desktop Entry]\nName=Firefox\nExec=/usr/lib/firefox/firefox %u\n\n[Desktop Action new-window]\nExec=/usr/lib/firefox/firefox --new-window %u\n";
        assert_eq!(private_command(exec_line(text).unwrap(), true, URL).unwrap(), vec!["/usr/lib/firefox/firefox", "--private-window", URL]);
        let flatpak = "/usr/bin/flatpak run --branch=stable --command=launch-script.sh --file-forwarding app.zen_browser.zen @@u %u @@";
        let got = private_command(flatpak, true, URL).unwrap();
        assert_eq!(got[got.len() - 3..], ["app.zen_browser.zen", "--private-window", URL]);
        assert_eq!(got[1], "run");
        assert!(private_command("/usr/bin/epiphany %U", true, URL).is_none());
    }
}
