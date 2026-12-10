//! Instant start: the loading screen.
//!
//! A GPU window cannot show anything before the graphics driver is up: on some machines
//! (for example NVIDIA + OpenGL or Direct3D) that alone takes 0.5–1 s, even for an empty window.
//! So the launcher (`zeux.exe`, small on purpose) first shows a loading screen that needs no GPU:
//!
//! - a plain Win32 window on its own thread, at exactly the place and size where Zeux's window
//!   will open, with the same material (Windows 11 Acrylic blur, or the opaque theme color);
//! - on it, the outline of the app (title bar, rail, sidebar, chat, members) with placeholder
//!   "bones" and a soft shimmer running over them, drawn on the CPU (~30 ms to first paint);
//! - the real window opens underneath; once it has presented its first frame, the loading
//!   screen goes away. The panels line up, so it looks like the content just arrived.
//!
//! Only the window placement and the theme colors are saved (`%LOCALAPPDATA%\Zeux\window.txt`),
//! never what the window showed. Windows checks every executable file in full before it runs it,
//! which takes longer the bigger the file is, so the UI lives in `zeux_ui.dll` and is loaded
//! while the loading screen is already up.
//!
//! `ZEUX_NO_SPLASH=1` switches it off. Linux: no-op (Mesa drivers start fast).
//!
//! This file is compiled into both the launcher (`start`, `close`, `shown_us`) and the UI
//! library (`save`, `process_age_ms`, `blur_supported`); each uses its own part.
#![allow(dead_code)]

/// What the window looked like and where it was, saved on close for the next start.
#[derive(Clone, Copy, Debug)]
pub struct Look {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    pub maximized: bool,
    pub translucent: bool,
    /// The members column was open (the loading screen draws it too).
    pub members: bool,
    pub dark: bool,
    /// Slint's scale factor (physical pixels per logical pixel).
    pub scale: f32,
    /// 0xRRGGBB
    pub bg: u32,
    pub window_alpha: f32,
    pub accent: u32,
    pub accent_2: u32,
    /// panel corner radius, logical px
    pub radius: f32,
}

impl Look {
    /// Zeux's defaults (Frost theme), for the very first start.
    pub fn default_with(x: i32, y: i32, w: u32, h: u32, scale: f32, translucent: bool) -> Self {
        Look {
            x,
            y,
            w,
            h,
            maximized: false,
            translucent,
            members: true,
            dark: true,
            scale,
            bg: 0x15171c,
            window_alpha: 0.2,
            accent: 0x6cc4f0,
            accent_2: 0x9a8cff,
            radius: 20.0,
        }
    }

    fn to_text(self) -> String {
        format!(
            "x={}\ny={}\nw={}\nh={}\nmaximized={}\ntranslucent={}\nmembers={}\ndark={}\nscale={}\nbg={:06x}\nwindow_alpha={}\naccent={:06x}\naccent_2={:06x}\nradius={}\n",
            self.x, self.y, self.w, self.h, self.maximized, self.translucent, self.members, self.dark,
            self.scale, self.bg, self.window_alpha, self.accent, self.accent_2, self.radius
        )
    }

    fn from_text(s: &str) -> Option<Self> {
        let get = |k: &str| {
            s.lines().find_map(|l| l.strip_prefix(k).and_then(|r| r.strip_prefix('=')).map(str::trim))
        };
        let hex = |k: &str| get(k).and_then(|v| u32::from_str_radix(v, 16).ok());
        Some(Look {
            x: get("x")?.parse().ok()?,
            y: get("y")?.parse().ok()?,
            w: get("w")?.parse().ok()?,
            h: get("h")?.parse().ok()?,
            maximized: get("maximized")? == "true",
            translucent: get("translucent")? == "true",
            members: get("members").is_none_or(|v| v == "true"),
            dark: get("dark").is_none_or(|v| v == "true"),
            scale: get("scale")?.parse().ok().filter(|s: &f32| *s >= 0.5 && *s <= 4.0)?,
            bg: hex("bg")?,
            window_alpha: get("window_alpha")?.parse().ok()?,
            accent: hex("accent").unwrap_or(0x6cc4f0),
            accent_2: hex("accent_2").unwrap_or(0x9a8cff),
            radius: get("radius").and_then(|v| v.parse().ok()).filter(|r: &f32| (0.0..=64.0).contains(r)).unwrap_or(14.0),
        })
        .filter(|l| l.w >= 200 && l.h >= 200)
    }
}

#[cfg(windows)]
pub use imp::*;

#[cfg(not(windows))]
mod stub {
    use super::Look;
    pub fn save(_window: &slint::Window, _look: Look) {}
    pub fn process_age_ms() -> Option<f64> {
        None
    }
    pub fn blur_supported() -> bool {
        false
    }
}
#[cfg(not(windows))]
pub use stub::*;

#[cfg(windows)]
mod imp {
    use super::Look;
    use std::ptr::null_mut;
    use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering::SeqCst};
    use std::sync::{Mutex, OnceLock};
    use std::time::Instant;
    use windows_sys::Win32::Foundation::{FILETIME, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows_sys::Win32::Graphics::Dwm::{DwmExtendFrameIntoClientArea, DwmSetWindowAttribute};
    use windows_sys::Win32::Graphics::Gdi::{
        BeginPaint, BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, EndPaint,
        GetMonitorInfoW, InvalidateRect, MonitorFromPoint, MonitorFromRect, SelectObject, UpdateWindow,
        BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC, MONITORINFO,
        MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL, MONITOR_DEFAULTTOPRIMARY, PAINTSTRUCT, SRCCOPY,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};
    use windows_sys::Win32::System::SystemInformation::GetSystemTimePreciseAsFileTime;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    use windows_sys::Win32::UI::Controls::MARGINS;
    use windows_sys::Win32::UI::HiDpi::{
        GetDpiForSystem, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
        GetWindowRect, IsIconic, KillTimer, LoadCursorW, PostMessageW, PostQuitMessage,
        RegisterClassW, SetTimer, ShowWindow, TranslateMessage, IDC_APPSTARTING, MSG,
        SW_SHOWNOACTIVATE, WM_CLOSE, WM_DESTROY, WM_ERASEBKGND, WM_PAINT, WM_TIMER, WNDCLASSW,
        WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    };

    static HWND_SPLASH: AtomicIsize = AtomicIsize::new(0);
    static CLOSED: AtomicBool = AtomicBool::new(false);
    /// When the loading screen was first painted, in µs since process creation (0 = not yet).
    static SHOWN_US: AtomicU64 = AtomicU64::new(0);
    static SCENE: OnceLock<Mutex<Scene>> = OnceLock::new();

    fn dir() -> Option<std::path::PathBuf> {
        let base = std::env::var_os("LOCALAPPDATA")?;
        Some(std::path::Path::new(&base).join("Zeux"))
    }

    fn filetime_us(ft: FILETIME) -> u64 {
        ((ft.dwHighDateTime as u64) << 32 | ft.dwLowDateTime as u64) / 10
    }

    /// Milliseconds since the OS created this process (includes loading the .exe).
    pub fn process_age_ms() -> Option<f64> {
        unsafe {
            let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
            let (mut created, mut a, mut b, mut c) = (zero, zero, zero, zero);
            if GetProcessTimes(GetCurrentProcess(), &mut created, &mut a, &mut b, &mut c) == 0 {
                return None;
            }
            let mut now = zero;
            GetSystemTimePreciseAsFileTime(&mut now);
            Some(filetime_us(now).saturating_sub(filetime_us(created)) as f64 / 1000.0)
        }
    }

    /// When the loading screen appeared, in µs since process creation (0: not yet).
    pub fn shown_us() -> u64 {
        SHOWN_US.load(SeqCst)
    }

    /// Whether DWM can blur behind a window (Windows 11 22H2, build 22621, and later).
    pub fn blur_supported() -> bool {
        let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
        let key = wide(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion");
        let value = wide("CurrentBuildNumber");
        let mut buf = [0u16; 32];
        let mut len = std::mem::size_of_val(&buf) as u32;
        let ok = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                key.as_ptr(),
                value.as_ptr(),
                RRF_RT_REG_SZ,
                null_mut(),
                buf.as_mut_ptr() as *mut _,
                &mut len,
            )
        } == 0;
        let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        ok && String::from_utf16_lossy(&buf[..n]).trim().parse::<u32>().is_ok_and(|b| b >= 22621)
    }

    fn work_area(r: &RECT) -> RECT {
        unsafe {
            let mon = MonitorFromRect(r, MONITOR_DEFAULTTONEAREST);
            let mut mi: MONITORINFO = std::mem::zeroed();
            mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            GetMonitorInfoW(mon, &mut mi);
            mi.rcWork
        }
    }

    fn load() -> Look {
        let saved = dir()
            .and_then(|d| std::fs::read_to_string(d.join("window.txt")).ok())
            .and_then(|s| Look::from_text(&s))
            .filter(|l| {
                // Still on some monitor?
                let r = RECT { left: l.x, top: l.y, right: l.x + l.w as i32, bottom: l.y + l.h as i32 };
                !unsafe { MonitorFromRect(&r, MONITOR_DEFAULTTONULL) }.is_null()
            });
        saved.unwrap_or_else(|| unsafe {
            // First start: 1440×900 (logical) centered on the primary monitor.
            let scale = GetDpiForSystem() as f32 / 96.0;
            let mon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
            let mut mi: MONITORINFO = std::mem::zeroed();
            mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            GetMonitorInfoW(mon, &mut mi);
            let wa = mi.rcWork;
            let (aw, ah) = (wa.right - wa.left, wa.bottom - wa.top);
            let w = ((1440.0 * scale) as i32).min(aw);
            let h = ((900.0 * scale) as i32).min(ah);
            Look::default_with(wa.left + (aw - w) / 2, wa.top + (ah - h) / 2, w as u32, h as u32, scale, blur_supported())
        })
    }

    /// Shows the loading screen right away, on its own thread. Returns where (and how) the real
    /// window has to open so that it lines up with it. `None`: switched off.
    pub fn start() -> Option<Look> {
        if std::env::var_os("ZEUX_NO_SPLASH").is_some() {
            return None;
        }
        // Physical pixels everywhere; winit asks for the same mode later (and gets it).
        unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        let mut look = load();
        if look.translucent && !blur_supported() {
            look.translucent = false;
        }
        std::thread::Builder::new().name("zeux-splash".into()).spawn(move || run(look)).ok()?;
        Some(look)
    }

    /// Removes the loading screen. Call once the real window has presented its first frame.
    pub fn close() {
        CLOSED.store(true, SeqCst);
        let h = HWND_SPLASH.load(SeqCst);
        if h != 0 {
            unsafe { PostMessageW(h as HWND, WM_CLOSE, 0, 0) };
        }
    }

    fn run(look: Look) {
        unsafe {
            let (mut x, mut y, mut w, mut h) = (look.x, look.y, look.w as i32, look.h as i32);
            if look.maximized {
                let wa = work_area(&RECT { left: x, top: y, right: x + w, bottom: y + h });
                (x, y, w, h) = (wa.left, wa.top, wa.right - wa.left, wa.bottom - wa.top);
            }
            let _ = SCENE.set(Mutex::new(Scene::new(look, w, h)));

            let class: Vec<u16> = "ZeuxSplash\0".encode_utf16().collect();
            let hinstance = GetModuleHandleW(null_mut());
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: hinstance,
                lpszClassName: class.as_ptr(),
                hCursor: LoadCursorW(null_mut(), IDC_APPSTARTING),
                ..std::mem::zeroed()
            };
            RegisterClassW(&wc);
            let hwnd = CreateWindowExW(
                // Topmost so the real window can appear (still unpainted) underneath it;
                // no-activate so the real window gets the focus; tool window: no taskbar button.
                WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                class.as_ptr(),
                class.as_ptr(),
                WS_POPUP,
                x,
                y,
                w,
                h,
                null_mut(),
                null_mut(),
                hinstance,
                null_mut(),
            );
            if hwnd.is_null() {
                return;
            }
            // Same material as the real window: dark/light, rounded corners, Acrylic.
            let set = |attr: u32, v: i32| {
                DwmSetWindowAttribute(hwnd, attr, &v as *const i32 as *const _, 4);
            };
            set(20, look.dark as i32); // DWMWA_USE_IMMERSIVE_DARK_MODE
            set(33, if look.maximized { 1 } else { 2 }); // DWMWA_WINDOW_CORNER_PREFERENCE: round
            if look.translucent {
                set(38, 3); // DWMWA_SYSTEMBACKDROP_TYPE: DWMSBT_TRANSIENTWINDOW (Acrylic)
                let m = MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 };
                DwmExtendFrameIntoClientArea(hwnd, &m);
            }
            HWND_SPLASH.store(hwnd as isize, SeqCst);
            if CLOSED.load(SeqCst) {
                DestroyWindow(hwnd);
                return;
            }
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            UpdateWindow(hwnd); // paint now, not after the next message
            SetTimer(hwnd, 1, 16, None); // shimmer animation
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        unsafe {
            match msg {
                WM_ERASEBKGND => 1,
                WM_TIMER => {
                    InvalidateRect(hwnd, null_mut(), 0);
                    0
                }
                WM_PAINT => {
                    let mut ps: PAINTSTRUCT = std::mem::zeroed();
                    let hdc = BeginPaint(hwnd, &mut ps);
                    if let Some(scene) = SCENE.get() {
                        if let Ok(mut scene) = scene.lock() {
                            scene.paint(hdc);
                        }
                    }
                    EndPaint(hwnd, &ps);
                    if SHOWN_US.load(SeqCst) == 0 {
                        let ms = process_age_ms().unwrap_or(0.0);
                        SHOWN_US.store((ms * 1000.0).max(1.0) as u64, SeqCst);
                    }
                    0
                }
                WM_CLOSE => {
                    KillTimer(hwnd, 1);
                    DestroyWindow(hwnd);
                    0
                }
                WM_DESTROY => {
                    PostQuitMessage(0);
                    0
                }
                _ => DefWindowProcW(hwnd, msg, wp, lp),
            }
        }
    }

    // ------------------------------------------------------------------ drawing
    // A tiny CPU painter: premultiplied BGRA, anti-aliased rounded rectangles. DWM composes the
    // alpha over the Acrylic blur, the same way the real window's transparent pixels are.

    #[derive(Clone, Copy)]
    struct RRect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        r: f32,
    }

    impl RRect {
        fn new(x: f32, y: f32, w: f32, h: f32, r: f32) -> Self {
            let (w, h) = (w.max(0.0), h.max(0.0));
            RRect { x, y, w, h, r: r.min(w.min(h) / 2.0).max(0.0) }
        }
        /// Coverage of the pixel whose top-left corner is (px, py), 0..1.
        fn coverage(&self, px: f32, py: f32) -> f32 {
            let (cx, cy) = (self.x + self.w / 2.0, self.y + self.h / 2.0);
            let qx = (px + 0.5 - cx).abs() - (self.w / 2.0 - self.r);
            let qy = (py + 0.5 - cy).abs() - (self.h / 2.0 - self.r);
            let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
            let d = outside + qx.max(qy).min(0.0) - self.r;
            (0.5 - d).clamp(0.0, 1.0)
        }
        fn inset(&self, by: f32) -> Self {
            RRect::new(self.x + by, self.y + by, self.w - 2.0 * by, self.h - 2.0 * by, (self.r - by).max(0.0))
        }
        /// Pixel bounds clipped to a w×h buffer.
        fn bounds(&self, w: i32, h: i32) -> (i32, i32, i32, i32) {
            (
                self.x.floor().max(0.0) as i32,
                self.y.floor().max(0.0) as i32,
                ((self.x + self.w).ceil() as i32).min(w),
                ((self.y + self.h).ceil() as i32).min(h),
            )
        }
    }

    struct Scene {
        w: i32,
        h: i32,
        base: Vec<u32>,
        frame: Vec<u32>,
        bones: Vec<RRect>,
        tint: [f32; 3],
        start: Instant,
        dib: Option<(HDC, HBITMAP, *mut u32)>,
    }
    // The GDI handles and the pointer are only ever used on the splash thread.
    unsafe impl Send for Scene {}

    fn rgb(c: u32) -> [f32; 3] {
        [((c >> 16) & 0xff) as f32 / 255.0, ((c >> 8) & 0xff) as f32 / 255.0, (c & 0xff) as f32 / 255.0]
    }

    /// Source-over with a premultiplied source (`rgb` already multiplied by `a`).
    fn blend(dst: &mut u32, rgb: [f32; 3], a: f32) {
        if a <= 0.0 {
            return;
        }
        let d = *dst;
        let k = 1.0 - a;
        let ch = |shift: u32, s: f32| -> u32 {
            let v = s * 255.0 + ((d >> shift) & 0xff) as f32 * k;
            (v.round().clamp(0.0, 255.0) as u32) << shift
        };
        *dst = ch(24, a) | ch(16, rgb[0]) | ch(8, rgb[1]) | ch(0, rgb[2]);
    }

    /// Fills `r` with `tint` at `alpha`; with `hole`, only the ring between `r` and `hole`.
    fn fill(buf: &mut [u32], w: i32, h: i32, r: RRect, hole: Option<RRect>, tint: [f32; 3], alpha: f32) {
        let (x0, y0, x1, y1) = r.bounds(w, h);
        // Pixels well inside a rounded rect are fully covered: no distance math for them.
        let solid = |q: &RRect, x: f32, y: f32| {
            let band_x = x >= q.x + q.r + 1.0 && x + 1.0 <= q.x + q.w - q.r - 1.0 && y >= q.y + 1.0 && y + 1.0 <= q.y + q.h - 1.0;
            let band_y = y >= q.y + q.r + 1.0 && y + 1.0 <= q.y + q.h - q.r - 1.0 && x >= q.x + 1.0 && x + 1.0 <= q.x + q.w - 1.0;
            band_x || band_y
        };
        let a = alpha;
        let full = [tint[0] * a, tint[1] * a, tint[2] * a];
        for y in y0..y1 {
            let fy = y as f32;
            let mut x = x0;
            while x < x1 {
                let fx = x as f32;
                if let Some(i) = hole {
                    if solid(&i, fx, fy) {
                        // Inside the hole: jump to its right edge.
                        x = ((i.x + i.w - i.r - 1.0).floor() as i32).max(x + 1);
                        continue;
                    }
                } else if solid(&r, fx, fy) {
                    blend(&mut buf[(y * w + x) as usize], full, a);
                    x += 1;
                    continue;
                }
                let c = r.coverage(fx, fy) - hole.map_or(0.0, |i| i.coverage(fx, fy));
                if c > 0.0 {
                    let a = alpha * c;
                    blend(&mut buf[(y * w + x) as usize], [tint[0] * a, tint[1] * a, tint[2] * a], a);
                }
                x += 1;
            }
        }
    }

    impl Scene {
        fn new(look: Look, w: i32, h: i32) -> Self {
            let s = look.scale;
            let fw = w as f32;
            let fh = h as f32;
            let bg = rgb(look.bg);
            let a = if look.translucent { look.window_alpha.clamp(0.0, 1.0) } else { 1.0 };
            let px = ((a * 255.0) as u32) << 24
                | ((bg[0] * a * 255.0) as u32) << 16
                | ((bg[1] * a * 255.0) as u32) << 8
                | (bg[2] * a * 255.0) as u32;
            let mut base = vec![px; (w * h) as usize];
            // Glass and bones are white on dark themes, ink on light ones.
            let tint = if look.dark { [1.0, 1.0, 1.0] } else { [0.06, 0.09, 0.16] };

            // ---- layout, mirroring ui/app.slint: title bar 46, padding 10, spacing 10 ----
            let (pad, gap, top, rad) = (10.0 * s, 10.0 * s, 46.0 * s, look.radius * s);
            let ph = fh - top - pad;
            let rail = RRect::new(pad, top, 74.0 * s, ph, rad);
            let side = RRect::new(rail.x + rail.w + gap, top, 264.0 * s, ph, rad);
            let members_w = if look.members { 248.0 * s } else { 0.0 };
            let cx = side.x + side.w + gap;
            let cw = fw - pad - cx - if look.members { members_w + gap } else { 0.0 };
            let chat = RRect::new(cx, top, cw, ph, rad);
            let members = RRect::new(cx + cw + gap, top, members_w, ph, rad);
            let mut panels = vec![rail, side, chat];
            if look.members {
                panels.push(members);
            }
            let (glass, border) = if look.dark { (0.045, 0.085) } else { (0.35, 0.10) };
            for p in &panels {
                fill(&mut base, w, h, *p, None, tint, glass);
                fill(&mut base, w, h, *p, Some(p.inset(s.max(1.0))), tint, border);
            }

            let mut bones = Vec::new();
            let bar = |x: f32, y: f32, bw: f32, bh: f32| RRect::new(x, y, bw, bh, bh / 2.0);
            // title bar: name, profile chip, search pill (the logo is drawn below)
            bones.push(bar(44.0 * s, 16.0 * s, 46.0 * s, 13.0 * s));
            bones.push(RRect::new(104.0 * s, 9.0 * s, 104.0 * s, 28.0 * s, 14.0 * s));
            let search_w = (fw * 0.32).clamp(240.0 * s, 460.0 * s);
            bones.push(RRect::new((fw - search_w) / 2.0, 8.0 * s, search_w, 30.0 * s, 15.0 * s));
            // rail: workspaces, then servers
            for i in 0..4 {
                let y = top + 14.0 * s + i as f32 * 60.0 * s;
                bones.push(RRect::new(rail.x + 17.0 * s, y, 40.0 * s, 36.0 * s, 11.0 * s));
            }
            for i in 0..4 {
                let y = top + 270.0 * s + i as f32 * 56.0 * s;
                if y + 46.0 * s < rail.y + rail.h - 10.0 * s {
                    bones.push(RRect::new(rail.x + 14.0 * s, y, 46.0 * s, 46.0 * s, 15.0 * s));
                }
            }
            // sidebar: banner, channel rows, user panel
            bones.push(RRect::new(side.x + 1.0, side.y + 1.0, side.w - 2.0, 104.0 * s, rad));
            let widths = [0.42, 0.62, 0.5, 0.36, 0.7, 0.55, 0.46, 0.6, 0.4, 0.52];
            let mut y = side.y + 130.0 * s;
            for (i, f) in widths.iter().enumerate() {
                if i % 4 == 0 {
                    bones.push(bar(side.x + 16.0 * s, y, 70.0 * s, 8.0 * s));
                    y += 26.0 * s;
                }
                bones.push(bar(side.x + 40.0 * s, y, (side.w - 60.0 * s) * f, 11.0 * s));
                y += 32.0 * s;
                if y > side.y + side.h - 100.0 * s {
                    break;
                }
            }
            bones.push(RRect::new(side.x + 10.0 * s, side.y + side.h - 64.0 * s, side.w - 20.0 * s, 54.0 * s, 12.0 * s));
            // chat: header, messages, composer
            bones.push(bar(chat.x + 20.0 * s, chat.y + 20.0 * s, 150.0 * s, 15.0 * s));
            bones.push(bar(chat.x + chat.w - 260.0 * s, chat.y + 15.0 * s, 240.0 * s, 26.0 * s));
            let texts = [0.55, 0.38, 0.7, 0.3, 0.62, 0.45, 0.5, 0.35];
            let mut y = chat.y + 84.0 * s;
            for f in texts {
                if y > chat.y + chat.h - 160.0 * s {
                    break;
                }
                bones.push(RRect::new(chat.x + 16.0 * s, y, 38.0 * s, 38.0 * s, 19.0 * s));
                bones.push(bar(chat.x + 68.0 * s, y + 3.0 * s, 110.0 * s, 11.0 * s));
                bones.push(bar(chat.x + 68.0 * s, y + 23.0 * s, (chat.w - 100.0 * s) * f, 11.0 * s));
                y += 78.0 * s;
            }
            bones.push(RRect::new(chat.x + 16.0 * s, chat.y + chat.h - 80.0 * s, chat.w - 32.0 * s, 48.0 * s, 14.0 * s));
            // members
            if look.members {
                bones.push(bar(members.x + 16.0 * s, members.y + 22.0 * s, 110.0 * s, 13.0 * s));
                let mut y = members.y + 62.0 * s;
                for i in 0..12 {
                    if y > members.y + members.h - 50.0 * s {
                        break;
                    }
                    bones.push(RRect::new(members.x + 14.0 * s, y, 32.0 * s, 32.0 * s, 16.0 * s));
                    bones.push(bar(members.x + 56.0 * s, y + 11.0 * s, (70 + (i * 37) % 60) as f32 * s, 10.0 * s));
                    y += 44.0 * s;
                }
            }
            let bone_alpha = if look.dark { 0.055 } else { 0.07 };
            for b in &bones {
                fill(&mut base, w, h, *b, None, tint, bone_alpha);
            }
            // the logo: an accent gradient tile where the crystal sits in the title bar
            let logo = RRect::new(14.0 * s, 12.0 * s, 22.0 * s, 22.0 * s, 6.0 * s);
            let (a1, a2) = (rgb(look.accent), rgb(look.accent_2));
            let (x0, y0, x1, y1) = logo.bounds(w, h);
            for y in y0..y1 {
                for x in x0..x1 {
                    let c = logo.coverage(x as f32, y as f32);
                    if c > 0.0 {
                        let t = ((y as f32 - logo.y) / logo.h).clamp(0.0, 1.0);
                        let col = [0, 1, 2].map(|i| (a1[i] * (1.0 - t) + a2[i] * t) * c);
                        blend(&mut base[(y * w + x) as usize], col, c);
                    }
                }
            }

            Scene { w, h, frame: base.clone(), base, bones, tint, start: Instant::now(), dib: None }
        }

        /// The base picture plus a soft band of light sweeping over the bones.
        fn render(&mut self) {
            self.frame.copy_from_slice(&self.base);
            let t = self.start.elapsed().as_secs_f32();
            let span = self.w as f32 + self.h as f32 * 0.5;
            let center = ((t / 1.4).fract() * 1.4 - 0.2) * span; // one sweep every 1.4 s
            let width = 0.12 * span;
            for b in &self.bones {
                let (x0, y0, x1, y1) = b.bounds(self.w, self.h);
                for y in y0..y1 {
                    for x in x0..x1 {
                        let d = (x as f32 + y as f32 * 0.5 - center) / width;
                        if d.abs() > 2.5 {
                            continue;
                        }
                        let c = b.coverage(x as f32, y as f32);
                        if c > 0.0 {
                            let a = 0.07 * (-d * d).exp() * c;
                            let tint = self.tint;
                            blend(&mut self.frame[(y * self.w + x) as usize], [tint[0] * a, tint[1] * a, tint[2] * a], a);
                        }
                    }
                }
            }
        }

        fn paint(&mut self, hdc: HDC) {
            unsafe {
                if self.dib.is_none() {
                    let mut bmi: BITMAPINFO = std::mem::zeroed();
                    bmi.bmiHeader = BITMAPINFOHEADER {
                        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: self.w,
                        biHeight: -self.h, // top-down
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB,
                        ..std::mem::zeroed()
                    };
                    let mem = CreateCompatibleDC(hdc);
                    let mut bits: *mut core::ffi::c_void = null_mut();
                    let bmp = CreateDIBSection(mem, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
                    if bmp.is_null() {
                        DeleteDC(mem);
                        return;
                    }
                    SelectObject(mem, bmp);
                    self.dib = Some((mem, bmp, bits as *mut u32));
                }
                let Some((mem, _, bits)) = self.dib else { return };
                self.render();
                std::ptr::copy_nonoverlapping(self.frame.as_ptr(), bits, self.frame.len());
                // BitBlt keeps the alpha byte, so DWM blends it over the blur.
                BitBlt(hdc, 0, 0, self.w, self.h, mem, 0, 0, SRCCOPY);
            }
        }
    }

    impl Drop for Scene {
        fn drop(&mut self) {
            if let Some((mem, bmp, _)) = self.dib.take() {
                unsafe {
                    DeleteObject(bmp);
                    DeleteDC(mem);
                }
            }
        }
    }

    /// Saves where the window is and how it looks, for the next loading screen.
    /// Call while the window is still visible.
    pub fn save(window: &slint::Window, mut look: Look) {
        use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use slint::winit_030::WinitWindowAccessor;
        let Some(Some((hwnd, maximized))) = window.with_winit_window(|w| {
            let maximized = w.is_maximized();
            match w.window_handle().ok()?.as_raw() {
                RawWindowHandle::Win32(h) => Some((h.hwnd.get() as HWND, maximized)),
                _ => None,
            }
        }) else {
            return;
        };
        unsafe {
            if IsIconic(hwnd) != 0 {
                return; // minimized: keep what was saved before
            }
            let mut r: RECT = std::mem::zeroed();
            if GetWindowRect(hwnd, &mut r) == 0 {
                return;
            }
            look.x = r.left;
            look.y = r.top;
            look.w = (r.right - r.left).max(0) as u32;
            look.h = (r.bottom - r.top).max(0) as u32;
            look.maximized = maximized;
        }
        if let Some(d) = dir() {
            let _ = std::fs::create_dir_all(&d);
            let _ = std::fs::write(d.join("window.txt"), look.to_text());
            // Older versions saved a picture of the window here; it is not used any more.
            let _ = std::fs::remove_file(d.join("last-frame.bin"));
        }
    }
}
