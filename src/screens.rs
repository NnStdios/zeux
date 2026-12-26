//! What there is to share in a call: the screens and the open windows, each with a small picture, for
//! Zeux's own picker (ui/stream.slint). The platform's plugin gets only the one picked
//! (`AccountCommand::Share`). Nothing is kept: the pictures go with the picker.

use zeux_core::media::Picture;

pub struct Source {
    /// As `AccountCommand::Share` has it.
    pub id: String,
    pub name: String,
    pub window: bool,
    pub picture: Option<Picture>,
}

/// What can be shared now: the screens first, then the windows, the one in front first. `picks`: the
/// platform can share one of them (else only all the screens at once). Nothing where the system asks
/// the user itself. Takes a moment (every window is asked to draw itself): not for the UI's thread.
pub fn all(picks: bool) -> Vec<Source> {
    #[cfg(windows)]
    return windows::all(picks);
    #[cfg(not(windows))]
    {
        let _ = picks;
        vec![]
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
            let at = |i| unsafe { GetSystemMetrics(i) };
            let whole = (at(SM_XVIRTUALSCREEN), at(SM_YVIRTUALSCREEN), at(SM_CXVIRTUALSCREEN), at(SM_CYVIRTUALSCREEN));
            return vec![Source { id: String::new(), name: name.into(), window: false, picture: of_screen(whole) }];
        }
        let screens = screens.into_iter().enumerate().map(|(i, (id, at))| Source {
            id: format!("screen:{id}:0"),
            name: format!("Screen {} · {} × {}", i + 1, at.2, at.3),
            window: false,
            picture: of_screen(at),
        });
        let windows = windows().into_iter().map(|(w, name)| Source { id: format!("window:{}:0", w as usize), name, window: true, picture: of_window(w) });
        screens.chain(windows).collect()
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
            if IsWindowVisible(w) == 0 || IsIconic(w) != 0 {
                return None;
            }
            let style = GetWindowLongW(w, GWL_EXSTYLE) as u32;
            let own = style & WS_EX_APPWINDOW != 0;
            if !own && (style & (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) != 0 || !GetWindow(w, GW_OWNER).is_null()) {
                return None;
            }
            let mut hidden = 0u32;
            DwmGetWindowAttribute(w, DWMWA_CLOAKED as u32, (&raw mut hidden).cast(), 4);
            let mut class = [0u16; 32];
            let n = GetClassNameW(w, class.as_mut_ptr(), class.len() as i32).max(0) as usize;
            if hidden != 0 || String::from_utf16_lossy(&class[..n]) == "Progman" {
                return None;
            }
            let mut title = [0u16; 256];
            // (of another program's window it's what the system has: that doesn't wait for the program)
            let n = GetWindowTextW(w, title.as_mut_ptr(), title.len() as i32).max(0) as usize;
            let title = String::from_utf16_lossy(&title[..n]).trim().to_string();
            Some(title).filter(|t| !t.is_empty())
        }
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
