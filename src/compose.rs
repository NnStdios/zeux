//! A screen with only some programs in the picture, or without some: a window of ours, out of sight,
//! in which the system itself puts the other windows where they are on the screen (the live
//! thumbnails the taskbar has too, `DwmRegisterThumbnail`). That window is what's shared then. A
//! program that is left out is never in it, not even for a moment. Only on Windows: elsewhere the
//! system asks what to share itself, and gives no more than that.

/// Which programs are in the picture, by their numbers (`crate::screens::Program`).
#[derive(Clone, Debug, PartialEq)]
pub enum Which {
    Only(Vec<u32>),
    /// Everything but these, with the taskbar and what's behind the windows.
    AllBut(Vec<u32>),
}

/// The picture, for as long as this is there.
pub struct Composed {
    /// What to share, as `AccountCommand::Share` has it.
    pub id: String,
    #[cfg(windows)]
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Drop for Composed {
    fn drop(&mut self) {
        #[cfg(windows)]
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Begins one of a screen (a `Source::id`).
#[cfg(not(windows))]
pub fn of(_: &str, _: Which) -> Option<Composed> {
    None
}

#[cfg(windows)]
pub use dwm::of;

#[cfg(windows)]
mod dwm {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, mpsc};
    use std::time::Duration;

    use windows_sys::Win32::Foundation::{HWND, LPARAM, POINT, RECT, SIZE};
    use windows_sys::Win32::Graphics::Dwm::*;
    use windows_sys::Win32::Graphics::Gdi::*;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext};
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    use windows_sys::core::w;

    use super::{Composed, Which};
    use crate::screens::{Owners, screen_at};

    /// How often it's looked at where the windows are. (What's in them is live by itself.)
    const LOOKS: Duration = Duration::from_millis(20);
    /// How many of those until the screen's size is looked at too.
    const SCREEN: u32 = 50;
    /// The largest cursor drawn.
    const CURSOR: i32 = 96;

    pub fn of(screen: &str, which: Which) -> Option<Composed> {
        let screen = screen.strip_prefix("screen:")?.split(':').next()?.parse().ok()?;
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let ends = stop.clone();
        std::thread::spawn(move || {
            // SAFETY: only for this thread: the places are in the screen's own pixels
            unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
            let Some(mut s) = Stage::new(screen, which) else { return };
            s.look();
            let _ = tx.send(s.host as usize);
            let mut n = 0u32;
            while !ends.load(Ordering::Relaxed) {
                messages();
                n += 1;
                if n.is_multiple_of(SCREEN) {
                    s.fit(screen);
                }
                s.look();
                std::thread::sleep(LOOKS);
            }
        });
        let host = rx.recv_timeout(Duration::from_secs(3)).ok()?;
        Some(Composed { id: format!("window:{host}:0"), stop })
    }

    fn messages() {
        // SAFETY: plain calls, for this thread's windows
        unsafe {
            let mut m: MSG = std::mem::zeroed();
            while PeekMessageW(&mut m, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                DispatchMessageW(&m);
            }
        }
    }

    /// A window in the picture.
    struct Shown {
        window: HWND,
        at: (i32, i32, i32, i32),
        thumbnail: isize,
    }

    struct Stage {
        host: HWND,
        cursor: Cursor,
        /// The screen: its left and top, width and height.
        at: (i32, i32, i32, i32),
        which: Which,
        owners: Owners,
        /// From the one at the back to the one in front: each is over the ones registered before it.
        shown: Vec<Shown>,
    }

    impl Drop for Stage {
        fn drop(&mut self) {
            // SAFETY: ours, and this is the thread they were made in
            unsafe {
                for s in &self.shown {
                    DwmUnregisterThumbnail(s.thumbnail);
                }
                DestroyWindow(self.host);
                DestroyWindow(self.cursor.window);
            }
        }
    }

    /// Where nobody sees a window, however the screens are.
    fn away(width: i32) -> i32 {
        // SAFETY: a plain call
        unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) - width - 400 }
    }

    impl Stage {
        fn new(screen: u32, which: Which) -> Option<Stage> {
            let at = screen_at(screen)?;
            // (out of the taskbar and Alt+Tab, never in front, and clicks go through it)
            let quiet = WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT;
            // SAFETY: the class and its name are there for as long as the program
            unsafe {
                let class = WNDCLASSW { lpfnWndProc: Some(DefWindowProcW), hInstance: GetModuleHandleW(std::ptr::null()), hbrBackground: GetStockObject(BLACK_BRUSH), lpszClassName: w!("ZeuxComposed"), ..std::mem::zeroed() };
                // (the second time it's there already)
                RegisterClassW(&class);
                let make = |style, w, h| CreateWindowExW(quiet | style, class.lpszClassName, w!("Zeux"), WS_POPUP, away(w), at.1, w, h, std::ptr::null_mut(), std::ptr::null_mut(), class.hInstance, std::ptr::null());
                let host = make(0, at.2, at.3);
                let cursor = make(WS_EX_LAYERED, CURSOR, CURSOR);
                let s = Stage { host, cursor: Cursor { window: cursor, shape: 0, hot: (0, 0) }, at, which, owners: Owners::default(), shown: vec![] };
                if host.is_null() || cursor.is_null() {
                    return None;
                }
                ShowWindow(host, SW_SHOWNOACTIVATE);
                ShowWindow(cursor, SW_SHOWNOACTIVATE);
                Some(s)
            }
        }

        /// The screen may be another size now.
        fn fit(&mut self, screen: u32) {
            if let Some(at) = screen_at(screen).filter(|at| *at != self.at) {
                self.at = at;
                // SAFETY: ours
                unsafe { SetWindowPos(self.host, std::ptr::null_mut(), away(at.2), at.1, at.2, at.3, SWP_NOACTIVATE | SWP_NOZORDER) };
            }
        }

        /// Every window goes where it is now.
        fn look(&mut self) {
            let mut now = self.windows();
            now.reverse();
            if let Some((x, y)) = self.cursor.look() {
                let (l, t, w, h) = self.at;
                let over = |r: &(i32, i32, i32, i32)| x >= r.0 && x < r.0 + r.2 && y >= r.1 && y < r.1 + r.3;
                // (only over what's in the picture)
                if over(&(l, t, w, h)) && now.iter().any(|n| over(&n.1)) {
                    now.push((self.cursor.window, (x - self.cursor.hot.0, y - self.cursor.hot.1, CURSOR, CURSOR)));
                }
            }
            let same = self.shown.iter().zip(&now).take_while(|(s, n)| s.window == n.0).count();
            for (s, (_, at)) in self.shown.iter_mut().zip(&now).take(same).filter(|(s, n)| s.at != n.1) {
                s.at = *at;
                place(s.thumbnail, *at, self.at);
            }
            // (first the new ones, over the old ones, then the old ones go: nothing flickers)
            let old = self.shown.split_off(same);
            for (window, at) in now.into_iter().skip(same) {
                let mut thumbnail = 0;
                // SAFETY: the host is ours; a window that is gone by now is refused
                if unsafe { DwmRegisterThumbnail(self.host, window, &mut thumbnail) } == 0 {
                    place(thumbnail, at, self.at);
                    self.shown.push(Shown { window, at, thumbnail });
                }
            }
            for s in old {
                // SAFETY: registered above
                unsafe { DwmUnregisterThumbnail(s.thumbnail) };
            }
        }

        /// The windows that are to be in the picture and where they are, the one in front first.
        fn windows(&mut self) -> Vec<(HWND, (i32, i32, i32, i32))> {
            unsafe extern "system" fn each(w: HWND, to: LPARAM) -> i32 {
                // SAFETY: the list below, which is there until EnumWindows returns
                unsafe { &mut *(to as *mut Vec<HWND>) }.push(w);
                1
            }
            let mut all: Vec<HWND> = Vec::new();
            // SAFETY: as above
            unsafe { EnumWindows(Some(each), &raw mut all as LPARAM) };
            all.retain(|w| *w != self.host && *w != self.cursor.window && visible(*w));
            self.owners.now(&all);
            let of_screen = |r: &(i32, i32, i32, i32)| r.0 < self.at.0 + self.at.2 && r.0 + r.2 > self.at.0 && r.1 < self.at.1 + self.at.3 && r.1 + r.3 > self.at.1;
            all.into_iter().filter(|w| self.wanted(*w)).filter_map(|w| Some((w, rect(w)?))).filter(|(_, r)| of_screen(r)).collect()
        }

        fn wanted(&self, w: HWND) -> bool {
            let class = class(w);
            let shell = ["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd"].contains(&class.as_str());
            match (&self.which, self.owners.of(w)) {
                // (small pictures of every window are in these: the taskbar's, and Alt+Tab's)
                _ if ["TaskListThumbnailWnd", "XamlExplorerHostIslandWindow", "MultitaskingViewFrame", "TaskSwitcherWnd", "ForegroundStaging"].contains(&class.as_str()) => false,
                // the taskbar and the desktop are the Explorer's too, but not what's meant by it
                (Which::Only(v), Some(p)) => !shell && v.contains(&p.id),
                (Which::AllBut(_), _) if shell => true,
                // (notifications are the system's windows, with what a program that is left out says
                // in them)
                (Which::AllBut(v), Some(p)) => !v.contains(&p.id) && p.file != "shellexperiencehost.exe",
                // (whose it is isn't known yet)
                (_, None) => false,
            }
        }
    }

    fn visible(w: HWND) -> bool {
        // SAFETY: plain calls, which refuse a window that is gone
        unsafe {
            let mut hidden = 0u32;
            IsWindowVisible(w) != 0 && IsIconic(w) == 0 && {
                DwmGetWindowAttribute(w, DWMWA_CLOAKED as u32, (&raw mut hidden).cast(), 4);
                hidden == 0
            }
        }
    }

    fn rect(w: HWND) -> Option<(i32, i32, i32, i32)> {
        let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        // SAFETY: as above
        let ok = unsafe { GetWindowRect(w, &mut r) } != 0;
        Some((r.left, r.top, r.right - r.left, r.bottom - r.top)).filter(|r| ok && r.2 > 0 && r.3 > 0)
    }

    fn class(w: HWND) -> String {
        let mut c = [0u16; 64];
        // SAFETY: the length is the buffer's
        let n = unsafe { GetClassNameW(w, c.as_mut_ptr(), c.len() as i32) }.max(0) as usize;
        String::from_utf16_lossy(&c[..n])
    }

    fn place(thumbnail: isize, (x, y, w, h): (i32, i32, i32, i32), screen: (i32, i32, i32, i32)) {
        let (left, top) = (x - screen.0, y - screen.1);
        let p = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE,
            rcDestination: RECT { left, top, right: left + w, bottom: top + h },
            rcSource: RECT { left: 0, top: 0, right: 0, bottom: 0 },
            opacity: 255,
            fVisible: 1,
            fSourceClientAreaOnly: 0,
        };
        // SAFETY: a thumbnail that is gone is refused
        unsafe { DwmUpdateThumbnailProperties(thumbnail, &p) };
    }

    /// The mouse's cursor isn't a window: it's drawn into one of ours.
    struct Cursor {
        window: HWND,
        shape: usize,
        hot: (i32, i32),
    }

    impl Cursor {
        /// Where it is, if it's seen.
        fn look(&mut self) -> Option<(i32, i32)> {
            // SAFETY: `c` is there for the call
            let c = unsafe {
                let mut c: CURSORINFO = std::mem::zeroed();
                c.cbSize = size_of::<CURSORINFO>() as u32;
                (GetCursorInfo(&mut c) != 0 && c.flags == CURSOR_SHOWING).then_some(c)?
            };
            if self.shape != c.hCursor as usize {
                self.shape = c.hCursor as usize;
                self.draw(c.hCursor);
            }
            Some((c.ptScreenPos.x, c.ptScreenPos.y))
        }

        fn draw(&mut self, shape: HCURSOR) {
            // SAFETY: everything made here is let go of here; the picture is CURSOR × CURSOR of four
            // bytes, as asked for
            unsafe {
                let mut icon: ICONINFO = std::mem::zeroed();
                if GetIconInfo(shape, &mut icon) != 0 {
                    self.hot = (icon.xHotspot as i32, icon.yHotspot as i32);
                    DeleteObject(icon.hbmMask);
                    DeleteObject(icon.hbmColor);
                }
                let screen = GetDC(std::ptr::null_mut());
                let dc = CreateCompatibleDC(screen);
                let mut info: BITMAPINFO = std::mem::zeroed();
                info.bmiHeader = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: CURSOR, biHeight: -CURSOR, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB, ..std::mem::zeroed() };
                let mut bits: *mut c_void = std::ptr::null_mut();
                let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
                if !bitmap.is_null() {
                    let before = SelectObject(dc, bitmap);
                    let pixels = std::slice::from_raw_parts_mut(bits.cast::<u32>(), (CURSOR * CURSOR) as usize);
                    let mut on = |ground: u32| {
                        pixels.fill(ground);
                        DrawIconEx(dc, 0, 0, shape, 0, 0, 0, std::ptr::null_mut(), DI_NORMAL);
                        GdiFlush();
                        pixels.to_vec()
                    };
                    // (how much of it is see-through is known from it on black and on white: the older
                    // ones don't say)
                    let (black, white) = (on(0), on(0xffffff));
                    for ((p, b), w) in pixels.iter_mut().zip(black).zip(white) {
                        *p = over_both(b, w);
                    }
                    let (at, size, from) = (POINT { x: away(CURSOR), y: 0 }, SIZE { cx: CURSOR, cy: CURSOR }, POINT { x: 0, y: 0 });
                    let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
                    UpdateLayeredWindow(self.window, screen, &at, &size, dc, &from, 0, &blend, ULW_ALPHA);
                    SelectObject(dc, before);
                    DeleteObject(bitmap);
                }
                DeleteDC(dc);
                ReleaseDC(std::ptr::null_mut(), screen);
            }
        }
    }

    /// A pixel with how much it covers, from what it is on black and on white (0xRRGGBB); one that
    /// turns what's under it around is grey, which is seen on both.
    fn over_both(black: u32, white: u32) -> u32 {
        let (b, w) = (black.to_le_bytes(), white.to_le_bytes());
        let through = (0..3).map(|i| w[i] as i32 - b[i] as i32).max().unwrap_or(0);
        if through < 0 {
            return 0xff80_8080;
        }
        (black & 0xffffff) | ((255 - through) as u32) << 24
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::screens;

        #[test]
        fn what_a_cursor_covers() {
            assert_eq!([over_both(0, 0xffffff), over_both(0xffffff, 0xffffff), over_both(0, 0), over_both(0xffffff, 0)], [0x00000000, 0xffffffff, 0xff000000, 0xff808080]);
            assert_eq!(over_both(0x404040, 0xbfbfbf), 0x80404040);
        }

        /// By hand (it shows a window for a moment): `cargo test a_screen_with_only -- --ignored`.
        #[test]
        #[ignore]
        fn a_screen_with_only_some_of_it() {
            unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
            let me = std::process::id();
            let screen = format!("screen:{}:0", (0..9).find(|n| screen_at(*n).is_some_and(|a| (a.0, a.1) == (0, 0))).unwrap());
            let at = screen_at(screen.split(':').nth(1).unwrap().parse().unwrap()).unwrap();
            let make = |color, x, style| unsafe {
                let name: Vec<u16> = format!("zeux-test-{color}\0").encode_utf16().collect();
                let class = WNDCLASSW { lpfnWndProc: Some(DefWindowProcW), hbrBackground: CreateSolidBrush(color), lpszClassName: name.as_ptr(), ..std::mem::zeroed() };
                RegisterClassW(&class);
                let w = CreateWindowExW(WS_EX_NOACTIVATE | WS_EX_TOPMOST, name.as_ptr(), name.as_ptr(), style, x, at.3 / 4, at.2 / 4, at.3 / 4, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null());
                ShowWindow(w, SW_SHOWNOACTIVATE);
                UpdateWindow(w);
                w
            };
            // a red one, and over a half of it a green one with a frame of the system's
            let red = make(0x0000ff, at.2 / 4, WS_POPUP);
            let green = make(0x00ff00, at.2 * 3 / 8, WS_OVERLAPPEDWINDOW);
            let wait = |ms| for _ in 0..ms / 10 { messages(); std::thread::sleep(Duration::from_millis(10)) };
            wait(400);
            // what's at a place of the picture (in eighths of the screen)
            let pixel = |c: &Composed, x: f32, y: f32| {
                let p = screens::one(&c.id).unwrap();
                let i = ((p.height as f32 * y / 8.0) as u32 * p.width + (p.width as f32 * x / 8.0) as u32) as usize * 4;
                p.rgba[i..i + 3].iter().map(|c| (*c > 128) as u8).collect::<Vec<_>>()
            };
            let (is_red, is_green) = (vec![1, 0, 0], vec![0, 1, 0]);
            let only = of(&screen, Which::Only(vec![screens::owner(me)])).unwrap();
            wait(400);
            assert_eq!((pixel(&only, 2.5, 3.0), pixel(&only, 3.5, 3.3), pixel(&only, 4.5, 3.3)), (is_red.clone(), is_green.clone(), is_green.clone()));
            assert_eq!(pixel(&only, 7.0, 7.0), [0, 0, 0]);
            // the red one comes to the front, and the green one goes elsewhere
            unsafe {
                SetWindowPos(red, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                SetWindowPos(green, std::ptr::null_mut(), at.2 / 2, at.3 / 2, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER);
            }
            wait(400);
            assert_eq!((pixel(&only, 3.5, 3.3), pixel(&only, 5.0, 5.3)), (is_red.clone(), is_green));
            // left out, there's none of it
            let but = of(&screen, Which::AllBut(vec![screens::owner(me)])).unwrap();
            wait(400);
            let p = screens::one(&but.id).unwrap();
            assert!(p.rgba.chunks_exact(4).filter(|p| p[0] > 250 && p[1] < 5 && p[2] < 5).count() < 20);
            assert!(p.rgba.chunks_exact(4).filter(|p| p[..3] != [0, 0, 0]).count() > 1000);
            let id = only.id.clone();
            drop((only, but));
            wait(200);
            assert!(screens::one(&id).is_none());
            unsafe { DestroyWindow(red); DestroyWindow(green); }
        }
    }
}
