//! What there is to share in a call: the screens and the open windows, each with a small picture, and
//! the programs that can be heard with them, for Zeux's own picker (ui/share.slint). The platform's plugin gets only the one picked
//! (`AccountCommand::Share`). Nothing is kept: the pictures go with the picker.

use zeux_core::media::Picture;

pub struct Source {
    /// As `AccountCommand::Share` has it.
    pub id: String,
    pub name: String,
    pub window: bool,
    pub picture: Option<Picture>,
    /// The program a window is of: its number in the system, or 0.
    pub program: u32,
}

/// A program whose sound can go along (`zeux_core::web::Sound::Of`).
#[derive(Clone, Debug, PartialEq)]
pub struct Program {
    pub id: u32,
    pub name: String,
}

/// What can be shared now: the screens first, then the windows, the one in front first. `picks`: the
/// platform can share one of them (else only all the screens at once). Where the system asks the user
/// itself, only that. Takes a moment (every window is asked to draw itself): not for the UI's thread.
pub fn all(picks: bool) -> Vec<Source> {
    #[cfg(windows)]
    return windows::all(picks);
    #[cfg(not(windows))]
    {
        let _ = picks;
        vec![Source { id: String::new(), name: "Your system asks which screen or window".into(), window: false, picture: None, program: 0 }]
    }
}

/// It as it looks now, small (`what`: a [`Source::id`]). None: it can't be drawn, or isn't there any
/// longer, or only the system knows what the user picked. Not for the UI's thread.
pub fn one(what: &str) -> Option<Picture> {
    #[cfg(windows)]
    return windows::one(what);
    #[cfg(not(windows))]
    {
        let _ = what;
        None
    }
}

/// The programs that can be heard, the ones that play something now first. None: the sound can't be
/// had here. (Not Zeux: the others in the call would hear themselves.) Not for the UI's thread.
pub fn programs() -> Option<Vec<Program>> {
    #[cfg(windows)]
    return Some(programs::all());
    #[cfg(not(windows))]
    pulse::all()
}

/// The programs with a window, Zeux too: the ones that can be in the picture of a screen, or left out
/// of it (`crate::compose`). Not for the UI's thread.
pub fn seen() -> Vec<Program> {
    #[cfg(windows)]
    return programs::seen();
    #[cfg(not(windows))]
    Vec::new()
}

#[cfg(windows)]
pub use programs::Owners;
#[cfg(all(windows, test))]
pub use programs::of as owner;
#[cfg(windows)]
pub use windows::screen_at;

/// Each once, and no two called the same.
fn tidy(found: Vec<Program>) -> Vec<Program> {
    let mut v: Vec<Program> = Vec::new();
    for mut p in found {
        if p.name.is_empty() || v.iter().any(|o| o.id == p.id) {
            continue;
        }
        let (name, mut n) = (p.name.clone(), 1);
        while v.iter().any(|o| o.name == p.name) {
            n += 1;
            p.name = format!("{name} ({n})");
        }
        v.push(p);
    }
    v
}

#[cfg(not(windows))]
mod pulse {
    use std::process::{Command, Stdio};

    use serde_json::Value;

    use super::{Program, tidy};

    /// Those with a stream now. (As zeux-web's sound.rs records them: with PulseAudio's own tools,
    /// which PipeWire has too.)
    pub fn all() -> Option<Vec<Program>> {
        Command::new("parec").arg("--version").stdin(Stdio::null()).output().ok()?;
        let out = Command::new("pactl").args(["-f", "json", "list", "sink-inputs"]).stdin(Stdio::null()).output().ok().filter(|o| o.status.success())?;
        streams(&out.stdout)
    }

    fn streams(json: &[u8]) -> Option<Vec<Program>> {
        let v: Vec<Value> = serde_json::from_slice(json).ok()?;
        let of = |s: &Value| {
            let p = |k: &str| s.get("properties")?.get(k)?.as_str();
            // (Zeux's own, and its browser's)
            if p("application.process.binary").is_some_and(|b| b.starts_with("zeux")) {
                return None;
            }
            Some(Program { id: p("application.process.id")?.parse().ok()?, name: p("application.name")?.trim().to_string() })
        };
        Some(tidy(v.iter().filter_map(of).collect()))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn what_plays() {
            let json = br#"[{"index": 1, "properties": {"application.name": "Firefox", "application.process.id": "812", "application.process.binary": "firefox"}},
                {"index": 2, "properties": {"application.name": "Firefox", "application.process.id": "812"}}, {"index": 3, "properties": {}},
                {"index": 4, "properties": {"application.name": "Chromium", "application.process.id": "900", "application.process.binary": "zeux-web"}}]"#;
            assert_eq!(streams(json), Some(vec![Program { id: 812, name: "Firefox".into() }]));
        }
    }
}

#[cfg(windows)]
mod programs {
    use std::collections::HashMap;

    use windows::Win32::Media::Audio::*;
    use windows::Win32::System::Com::*;
    use windows::core::Interface;
    use windows_sys::Win32::Foundation::{CloseHandle, HWND, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};

    use super::{Program, tidy};

    pub fn all() -> Vec<Program> {
        let running = Running::now();
        let (playing, quiet) = sessions();
        // (a player may have no window at all, or a small one)
        let windows = with_a_window(&running).into_iter().filter_map(|id| running.program(id));
        let with_sound = playing.into_iter().chain(quiet).filter_map(|id| running.program(id));
        tidy(with_sound.chain(by_name(windows.collect())).collect())
    }

    pub fn seen() -> Vec<Program> {
        let running = Running::now();
        let zeux = |id| running.0.get(&id).filter(|p| p.1 == "zeux.exe").map(|_| Program { id, name: "Zeux".into() });
        tidy(by_name(with_a_window(&running).into_iter().filter_map(|id| zeux(id).or_else(|| running.program(id))).collect()))
    }

    fn with_a_window(running: &Running) -> Vec<u32> {
        super::windows::programs().into_iter().map(|id| running.first(id)).collect()
    }

    fn by_name(mut v: Vec<Program>) -> Vec<Program> {
        v.sort_by_key(|p| p.name.to_lowercase());
        v
    }

    /// The program a window's or a sound's process is of.
    pub fn of(id: u32) -> u32 {
        Running::now().first(id)
    }

    /// Whose a window is.
    pub struct Owner {
        pub id: u32,
        /// What the program's file is called, in small letters.
        pub file: String,
    }

    /// Whose the windows are, looked up once for each.
    #[derive(Default)]
    pub struct Owners(HashMap<usize, Owner>);

    impl Owners {
        /// These are there now, and no others.
        pub fn now(&mut self, all: &[HWND]) {
            self.0.retain(|w, _| all.contains(&(*w as HWND)));
            let mut running = None;
            for w in all.iter().filter(|w| !self.0.contains_key(&(**w as usize))).collect::<Vec<_>>() {
                let Some(id) = super::windows::process_in(*w) else { continue };
                let running = running.get_or_insert_with(Running::now);
                // (one that isn't in the list ran after it, or is gone)
                if let Some((_, file)) = running.0.get(&id) {
                    self.0.insert(*w as usize, Owner { id: running.first(id), file: file.clone() });
                }
            }
        }

        /// None: that isn't known (yet).
        pub fn of(&self, w: HWND) -> Option<&Owner> {
            self.0.get(&(w as usize))
        }
    }

    /// What runs: each process with who started it, and what its file is called.
    struct Running(HashMap<u32, (u32, String)>);

    impl Running {
        fn now() -> Running {
            let mut v = HashMap::new();
            unsafe {
                let all = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
                if all != INVALID_HANDLE_VALUE {
                    let mut p: PROCESSENTRY32W = std::mem::zeroed();
                    p.dwSize = size_of::<PROCESSENTRY32W>() as u32;
                    let mut more = Process32FirstW(all, &mut p) != 0;
                    while more {
                        v.insert(p.th32ProcessID, (p.th32ParentProcessID, text(&p.szExeFile).to_lowercase()));
                        more = Process32NextW(all, &mut p) != 0;
                    }
                    CloseHandle(all);
                }
            }
            Running(v)
        }

        /// The first process of the same program (a browser's sound is of one of its others).
        fn first(&self, mut id: u32) -> u32 {
            for _ in 0..16 {
                let Some((by, file)) = self.0.get(&id) else { break };
                match self.0.get(by) {
                    Some((_, f)) if f == file && *by != id => id = *by,
                    _ => break,
                }
            }
            id
        }

        fn program(&self, id: u32) -> Option<Program> {
            let id = self.first(id);
            let (_, file) = self.0.get(&id)?;
            // (0 is the system's own sounds)
            if id == 0 || file.starts_with("zeux") {
                return None;
            }
            let name = described(id).unwrap_or_else(|| file.trim_end_matches(".exe").to_string());
            Some(Program { id, name })
        }
    }

    /// The processes that can be heard: those that play something now, and those that don't.
    fn sessions() -> (Vec<u32>, Vec<u32>) {
        let (mut playing, mut quiet) = (vec![], vec![]);
        let mut look = || -> windows::core::Result<()> {
            unsafe {
                let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
                let devices = devices.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
                for i in 0..devices.GetCount()? {
                    let sessions: IAudioSessionManager2 = devices.Item(i)?.Activate(CLSCTX_ALL, None)?;
                    let sessions = sessions.GetSessionEnumerator()?;
                    for i in 0..sessions.GetCount()? {
                        let s: IAudioSessionControl2 = sessions.GetSession(i)?.cast()?;
                        let id = s.GetProcessId().unwrap_or(0);
                        let state = s.GetState()?;
                        if state == AudioSessionStateActive {
                            playing.push(id);
                        } else if state == AudioSessionStateInactive {
                            quiet.push(id);
                        }
                    }
                }
                Ok(())
            }
        };
        unsafe {
            // (this thread may have it already, for something else)
            let ours = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
            if let Err(e) = look() {
                eprintln!("what plays isn't known: {e}");
            }
            if ours {
                CoUninitialize();
            }
        }
        (playing, quiet)
    }

    /// What its maker calls it ("Google Chrome").
    fn described(id: u32) -> Option<String> {
        unsafe {
            let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, id);
            if p.is_null() {
                return None;
            }
            let (mut path, mut n) = ([0u16; 1024], 1023);
            let got = QueryFullProcessImageNameW(p, 0, path.as_mut_ptr(), &mut n);
            CloseHandle(p);
            let size = if got != 0 { GetFileVersionInfoSizeW(path.as_ptr(), std::ptr::null_mut()) } else { 0 };
            if size == 0 {
                return None;
            }
            let mut info = vec![0u8; size as usize];
            if GetFileVersionInfoW(path.as_ptr(), 0, size, info.as_mut_ptr().cast()) == 0 {
                return None;
            }
            let ask = |what: &str| {
                let what: Vec<u16> = what.encode_utf16().chain([0]).collect();
                let (mut at, mut n) = (std::ptr::null_mut(), 0u32);
                (VerQueryValueW(info.as_ptr().cast(), what.as_ptr(), &mut at, &mut n) != 0 && n > 0 && !at.is_null()).then_some((at, n as usize))
            };
            // the language it's in, and then the name in it
            let (at, n) = ask("\\VarFileInfo\\Translation")?;
            if n < 4 {
                return None;
            }
            let [lang, page] = std::ptr::read_unaligned(at.cast::<[u16; 2]>());
            let (at, n) = ask(&format!("\\StringFileInfo\\{lang:04x}{page:04x}\\FileDescription"))?;
            let name = text(std::slice::from_raw_parts(at.cast::<u16>(), n)).trim().to_string();
            Some(name).filter(|n| !n.is_empty() && n.chars().count() <= 60)
        }
    }

    fn text(s: &[u16]) -> String {
        String::from_utf16_lossy(&s[..s.iter().position(|c| *c == 0).unwrap_or(s.len())])
    }

    /// By hand: `cargo test what_can_be_heard -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn what_can_be_heard() {
        println!("{} programs", all().len());
        assert!(sessions().0.len() < 1000);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What is shared now, small: only what's really there, and never larger than the picker's.
    #[test]
    fn a_picture_of_one() {
        assert!(["window:1:0", "window:x:0", "screen:77:0", "tab:1:0", "nothing"].iter().all(|w| one(w).is_none()));
        for p in ["", "screen:0:0"].iter().filter_map(|w| one(w)) {
            assert!(p.width <= 420 && p.height <= 240 && p.rgba.len() == (p.width * p.height * 4) as usize);
        }
    }

    #[test]
    fn each_program_once() {
        let p = |id, name: &str| Program { id, name: name.into() };
        assert_eq!(tidy(vec![p(1, "Java"), p(1, "Java"), p(2, "Java"), p(3, ""), p(4, "Java"), p(5, "mpv")]), [p(1, "Java"), p(2, "Java (2)"), p(4, "Java (3)"), p(5, "mpv")]);
    }
}

#[cfg(windows)]
mod windows {
    use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT};
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
    use windows_sys::Win32::Graphics::Gdi::*;
    use windows_sys::Win32::Storage::Xps::PrintWindow;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    use super::{Picture, Source};

    /// A picture's largest size, in the screen's own pixels (it's shown at half that or less).
    const PICTURE: (i32, i32) = (420, 240);
    /// More windows than anybody looks through.
    const MOST: usize = 60;

    pub fn all(picks: bool) -> Vec<Source> {
        let screens = screens();
        if !picks {
            let name = if screens.len() > 1 { "All your screens" } else { "Your screen" };
            return vec![Source { id: String::new(), name: name.into(), window: false, picture: of_screen(whole()), program: 0 }];
        }
        let screens = screens.into_iter().enumerate().map(|(i, (id, at))| Source {
            id: format!("screen:{id}:0"),
            name: format!("Screen {} · {} × {}", i + 1, at.2, at.3),
            window: false,
            picture: of_screen(at),
            program: 0,
        });
        let windows = windows().into_iter().map(|(w, name)| Source { id: format!("window:{}:0", w as usize), name, window: true, picture: of_window(w), program: super::programs::of(process(w)) });
        screens.chain(windows).collect()
    }

    pub fn one(what: &str) -> Option<Picture> {
        let mut parts = what.split(':');
        match (parts.next()?, parts.next().and_then(|n| n.parse::<usize>().ok())) {
            ("screen", Some(n)) => screens().into_iter().find(|(id, _)| *id as usize == n).and_then(|(_, at)| of_screen(at)),
            // (a minimized one has nothing to draw)
            ("window", Some(w)) => Some(w as HWND).filter(|w| unsafe { IsWindow(*w) != 0 && IsIconic(*w) == 0 }).and_then(of_window),
            ("", _) => of_screen(whole()),
            _ => None,
        }
    }

    /// Where all the screens are, together.
    fn whole() -> (i32, i32, i32, i32) {
        let at = |i| unsafe { GetSystemMetrics(i) };
        (at(SM_XVIRTUALSCREEN), at(SM_YVIRTUALSCREEN), at(SM_CXVIRTUALSCREEN), at(SM_CYVIRTUALSCREEN))
    }

    /// Where a screen is (its left and top, width and height), by its number.
    pub fn screen_at(n: u32) -> Option<(i32, i32, i32, i32)> {
        screens().into_iter().find(|(id, _)| *id == n).map(|(_, at)| at)
    }

    /// The screens in use: their numbers (the browser's too) and where they are.
    fn screens() -> Vec<(u32, (i32, i32, i32, i32))> {
        let mut v = Vec::new();
        for i in 0.. {
            unsafe {
                let mut d: DISPLAY_DEVICEW = std::mem::zeroed();
                d.cb = size_of::<DISPLAY_DEVICEW>() as u32;
                if EnumDisplayDevicesW(std::ptr::null(), i, &mut d, 0) == 0 {
                    break;
                }
                let mut m: DEVMODEW = std::mem::zeroed();
                m.dmSize = size_of::<DEVMODEW>() as u16;
                if d.StateFlags & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP != 0 && EnumDisplaySettingsW(d.DeviceName.as_ptr(), ENUM_CURRENT_SETTINGS, &mut m) != 0 {
                    let p = m.Anonymous1.Anonymous2.dmPosition;
                    v.push((i, (p.x, p.y, m.dmPelsWidth as i32, m.dmPelsHeight as i32)));
                }
            }
        }
        v
    }

    /// The windows somebody would share, the one in front first.
    fn windows() -> Vec<(HWND, String)> {
        unsafe extern "system" fn each(w: HWND, to: LPARAM) -> i32 {
            let v = unsafe { &mut *(to as *mut Vec<(HWND, String)>) };
            if let Some(name) = unsafe { shareable(w) } {
                v.push((w, name));
            }
            (v.len() < MOST) as i32
        }
        let mut v: Vec<(HWND, String)> = Vec::new();
        unsafe { EnumWindows(Some(each), &mut v as *mut _ as LPARAM) };
        v
    }

    /// Its title, if it's one: shown on this desktop, not minimized (there's nothing of such a one to
    /// capture), a window of its own.
    unsafe fn shareable(w: HWND) -> Option<String> {
        unsafe {
            if IsIconic(w) != 0 {
                return None;
            }
            titled(w)
        }
    }

    unsafe fn titled(w: HWND) -> Option<String> {
        unsafe {
            if IsWindowVisible(w) == 0 {
                return None;
            }
            let style = GetWindowLongW(w, GWL_EXSTYLE) as u32;
            let own = style & WS_EX_APPWINDOW != 0;
            if !own && (style & (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) != 0 || !GetWindow(w, GW_OWNER).is_null()) {
                return None;
            }
            let mut hidden = 0u32;
            DwmGetWindowAttribute(w, DWMWA_CLOAKED as u32, (&raw mut hidden).cast(), 4);
            if hidden != 0 || class(w) == "Progman" {
                return None;
            }
            let mut title = [0u16; 256];
            // (of another program's window it's what the system has: that doesn't wait for the program)
            let n = GetWindowTextW(w, title.as_mut_ptr(), title.len() as i32).max(0) as usize;
            let title = String::from_utf16_lossy(&title[..n]).trim().to_string();
            Some(title).filter(|t| !t.is_empty())
        }
    }

    /// The processes with a window, also a minimized one.
    pub fn programs() -> Vec<u32> {
        unsafe extern "system" fn each(w: HWND, to: LPARAM) -> i32 {
            let v = unsafe { &mut *(to as *mut Vec<u32>) };
            if unsafe { titled(w) }.is_some() {
                v.push(process(w));
            }
            (v.len() < MOST) as i32
        }
        let mut v: Vec<u32> = Vec::new();
        unsafe { EnumWindows(Some(each), &mut v as *mut _ as LPARAM) };
        v
    }

    fn process(w: HWND) -> u32 {
        let (outer, inner) = processes(w);
        inner.unwrap_or(outer)
    }

    /// Whose a window is. None: it's of a Store app that isn't in it yet.
    pub fn process_in(w: HWND) -> Option<u32> {
        let (outer, inner) = processes(w);
        inner.or((class(w) != STORE_APP).then_some(outer))
    }

    /// A Store app's window is the system's, with the app's own in it.
    const STORE_APP: &str = "ApplicationFrameWindow";

    /// Whose a window is, and whose the one in it, if it's a Store app's.
    fn processes(w: HWND) -> (u32, Option<u32>) {
        unsafe extern "system" fn each(w: HWND, to: LPARAM) -> i32 {
            let (outer, inner) = unsafe { &mut *(to as *mut (u32, u32)) };
            let mut id = 0;
            unsafe { GetWindowThreadProcessId(w, &mut id) };
            if id != *outer {
                *inner = id;
            }
            (*inner == 0) as i32
        }
        unsafe {
            let mut of = (0, 0);
            GetWindowThreadProcessId(w, &mut of.0);
            if class(w) == STORE_APP {
                EnumChildWindows(w, Some(each), &mut of as *mut _ as LPARAM);
            }
            (of.0, Some(of.1).filter(|i| *i != 0))
        }
    }

    fn class(w: HWND) -> String {
        let mut class = [0u16; 32];
        let n = unsafe { GetClassNameW(w, class.as_mut_ptr(), class.len() as i32) }.max(0) as usize;
        String::from_utf16_lossy(&class[..n])
    }

    fn of_screen((x, y, w, h): (i32, i32, i32, i32)) -> Option<Picture> {
        unsafe {
            let screen = GetDC(std::ptr::null_mut());
            let p = small(screen, x, y, w, h);
            ReleaseDC(std::ptr::null_mut(), screen);
            p
        }
    }

    fn of_window(w: HWND) -> Option<Picture> {
        /// Also what a window draws with the graphics card.
        const PW_RENDERFULLCONTENT: u32 = 2;
        unsafe {
            let mut r: RECT = std::mem::zeroed();
            // (one that hangs would have us wait)
            if IsHungAppWindow(w) != 0 || GetWindowRect(w, &mut r) == 0 {
                return None;
            }
            let (width, height) = (r.right - r.left, r.bottom - r.top);
            if width <= 0 || height <= 0 {
                return None;
            }
            let screen = GetDC(std::ptr::null_mut());
            let (dc, bits) = (CreateCompatibleDC(screen), CreateCompatibleBitmap(screen, width, height));
            let before = SelectObject(dc, bits);
            let p = if PrintWindow(w, dc, PW_RENDERFULLCONTENT) != 0 { small(dc, 0, 0, width, height) } else { None };
            SelectObject(dc, before);
            DeleteObject(bits);
            DeleteDC(dc);
            ReleaseDC(std::ptr::null_mut(), screen);
            p
        }
    }

    /// A part of a drawing, made small.
    unsafe fn small(from: HDC, x: i32, y: i32, w: i32, h: i32) -> Option<Picture> {
        let by = (PICTURE.0 as f32 / w as f32).min(PICTURE.1 as f32 / h as f32).min(1.0);
        let (tw, th) = (((w as f32 * by) as i32).max(1), ((h as f32 * by) as i32).max(1));
        unsafe {
            let (dc, bits) = (CreateCompatibleDC(from), CreateCompatibleBitmap(from, tw, th));
            let before = SelectObject(dc, bits);
            SetStretchBltMode(dc, HALFTONE);
            let drawn = StretchBlt(dc, 0, 0, tw, th, from, x, y, w, h, SRCCOPY) != 0;
            SelectObject(dc, before);
            let mut info: BITMAPINFO = std::mem::zeroed();
            info.bmiHeader = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: tw, biHeight: -th, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB, ..std::mem::zeroed() };
            let mut rgba = vec![0u8; tw as usize * th as usize * 4];
            let got = drawn && GetDIBits(dc, bits, 0, th as u32, rgba.as_mut_ptr().cast(), &mut info, DIB_RGB_COLORS) == th;
            DeleteObject(bits);
            DeleteDC(dc);
            for p in rgba.chunks_exact_mut(4) {
                p.swap(0, 2);
                p[3] = 255;
            }
            got.then(|| Picture { width: tw as u32, height: th as u32, rgba: rgba.into() })
        }
    }
}
