//! Window material: the translucent, blurred window background (like macOS vibrancy).
//!
//! Windows 11 (22H2+): the window is see-through and DWM puts "Acrylic" (blurred desktop)
//! behind it; the theme background only tints that blur (`Theme.window-alpha`).
//! Elsewhere: the window can still be see-through (Linux with a compositor), without blur.

/// Whether the OS blurs what is behind a translucent window.
pub fn blur_supported() -> bool {
    imp::blur_supported()
}

/// Hook for the window attributes, before the window exists (so the first frame is right).
pub fn window_attributes(
    attrs: crate::winit_030::winit::window::WindowAttributes,
    translucent: bool,
    dark: bool,
) -> crate::winit_030::winit::window::WindowAttributes {
    imp::window_attributes(attrs, translucent, dark)
}

/// Switches the material of an existing window.
pub fn apply(window: &slint::Window, translucent: bool, dark: bool) {
    imp::apply(window, translucent, dark);
    imp::fix_caption(window);
}

static CUSTOM_FRAME: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// Zeux draws its own title bar (true) or the system does (false).
pub fn set_custom_frame(window: &slint::Window, custom: bool) {
    CUSTOM_FRAME.store(custom, std::sync::atomic::Ordering::Relaxed);
    imp::fix_caption(window);
}

/// Again after the window changed (winit resets the window style on resize / focus).
pub fn refresh_frame(window: &slint::Window) {
    imp::fix_caption(window);
}

#[cfg_attr(not(windows), allow(dead_code))]
fn custom_frame() -> bool {
    CUSTOM_FRAME.load(std::sync::atomic::Ordering::Relaxed)
}

#[cfg(windows)]
mod imp {
    use crate::winit_030::winit::platform::windows::{BackdropType, CornerPreference, WindowAttributesExtWindows, WindowExtWindows};
    use crate::winit_030::winit::window::{Theme, WindowAttributes};
    use crate::winit_030::WinitWindowAccessor;
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_CAPTION_COLOR, DwmExtendFrameIntoClientArea, DwmSetWindowAttribute};
    use windows_sys::Win32::UI::Controls::{MARGINS, SetWindowThemeAttribute, WTA_NONCLIENT, WTA_OPTIONS};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetWindowLongPtrW, SetWindowPos, GWL_STYLE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
        SWP_NOZORDER, WS_SYSMENU,
    };
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows_sys::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallWindowProcW, GetWindowRect, IsZoomed, GWLP_WNDPROC, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTLEFT, HTRIGHT, HTTOP,
        HTTOPLEFT, HTTOPRIGHT, SM_CXFRAME, SM_CXPADDEDBORDER, WM_NCHITTEST, WNDPROC, WS_THICKFRAME,
    };
    use std::sync::atomic::{AtomicIsize, Ordering};

    pub fn blur_supported() -> bool {
        crate::splash::blur_supported()
    }

    fn backdrop(translucent: bool) -> BackdropType {
        if translucent && blur_supported() { BackdropType::TransientWindow } else { BackdropType::None }
    }

    fn theme(dark: bool) -> Theme {
        // Also decides whether the Acrylic tint is dark or light.
        if dark { Theme::Dark } else { Theme::Light }
    }

    pub fn window_attributes(attrs: WindowAttributes, translucent: bool, dark: bool) -> WindowAttributes {
        attrs
            .with_system_backdrop(backdrop(translucent))
            .with_corner_preference(CornerPreference::Round)
            .with_theme(Some(theme(dark)))
    }

    fn hwnd(w: &crate::winit_030::winit::window::Window) -> Option<isize> {
        use crate::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        match w.window_handle().ok()?.as_raw() {
            RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
            _ => None,
        }
    }

    /// The window is borderless but keeps WS_CAPTION (winit, for snapping and the shadow), and
    /// its frame is stretched over all of it for the blur: DWM then paints its own caption
    /// buttons and title into it, under Zeux's. With Zeux's title bar: no system menu (no DWM
    /// buttons) and no caption text or icon. With the system's: all back.
    pub fn fix_caption(window: &slint::Window) {
        let custom = super::custom_frame();
        window.with_winit_window(|w| {
            let Some(h) = hwnd(w) else { return };
            let h = h as _;
            hook_edges(h);
            unsafe {
                let style = GetWindowLongPtrW(h, GWL_STYLE);
                let want = if custom { style & !(WS_SYSMENU as isize) } else { style | WS_SYSMENU as isize };
                if want != style {
                    SetWindowLongPtrW(h, GWL_STYLE, want);
                    SetWindowPos(h, std::ptr::null_mut(), 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                }
                // WTNCA_NODRAWCAPTION | WTNCA_NODRAWICON
                let opts = WTA_OPTIONS { dwFlags: if custom { 1 | 2 } else { 0 }, dwMask: 1 | 2 };
                SetWindowThemeAttribute(h, WTA_NONCLIENT, &opts as *const _ as _, std::mem::size_of::<WTA_OPTIONS>() as u32);
                // With the frame stretched over the window, DWM fills the caption strip at the
                // top with the title bar color (or the accent with "Show accent color on title
                // bars"), over the blur, and it showed through Zeux's translucent bar. Black
                // didn't help (it painted black). DWMWA_COLOR_NONE paints nothing, so the strip
                // is the same blur as the rest. The system's own title bar keeps its color.
                let color: u32 = if custom { 0xFFFF_FFFE } else { 0xFFFF_FFFF };
                DwmSetWindowAttribute(h, DWMWA_CAPTION_COLOR as u32, &color as *const u32 as _, 4);
            }
        });
    }

    /// winit's window procedure, which ours hands every message on to.
    static WINIT_PROC: AtomicIsize = AtomicIsize::new(0);

    /// Without the system's frame winit makes all of the window client area, so Windows finds
    /// no edge to resize the window by: only Zeux's thin strips along the sides did, and the
    /// top one left out the title bar's buttons. This answers WM_NCHITTEST with the edges
    /// and corners itself, as thick as the system's frame, so the window resizes from every
    /// side and corner (the title bar's top too), with the system's cursors.
    fn hook_edges(h: HWND) {
        unsafe {
            let now = GetWindowLongPtrW(h, GWLP_WNDPROC);
            if now == 0 || now == edges_proc as *const () as isize {
                return;
            }
            WINIT_PROC.store(now, Ordering::Relaxed);
            SetWindowLongPtrW(h, GWLP_WNDPROC, edges_proc as *const () as isize);
        }
    }

    unsafe extern "system" fn edges_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if msg == WM_NCHITTEST && super::custom_frame() {
            if let Some(hit) = unsafe { edge_at(h, lp) } {
                return hit as LRESULT;
            }
        }
        let winit: WNDPROC = unsafe { std::mem::transmute(WINIT_PROC.load(Ordering::Relaxed)) };
        unsafe { CallWindowProcW(winit, h, msg, wp, lp) }
    }

    /// The edge or corner under the point (screen pixels in `lp`), if the window can be resized:
    /// not maximized, not full screen (no thick frame then).
    unsafe fn edge_at(h: HWND, lp: LPARAM) -> Option<u32> {
        unsafe {
            if IsZoomed(h) != 0 || GetWindowLongPtrW(h, GWL_STYLE) & WS_THICKFRAME as isize == 0 {
                return None;
            }
            let (x, y) = ((lp & 0xFFFF) as i16 as i32, ((lp >> 16) & 0xFFFF) as i16 as i32);
            let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
            if GetWindowRect(h, &mut r) == 0 || x < r.left || x >= r.right || y < r.top || y >= r.bottom {
                return None;
            }
            let dpi = GetDpiForWindow(h);
            let b = (GetSystemMetricsForDpi(SM_CXFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi)).max(4);
            // on an edge; a corner reaches twice as far along the edges, to be easy to catch
            let (left, right, top, bottom) = (x < r.left + b, x >= r.right - b, y < r.top + b, y >= r.bottom - b);
            let c = 2 * b;
            let (near_l, near_r, near_t, near_b) = (x < r.left + c, x >= r.right - c, y < r.top + c, y >= r.bottom - c);
            Some(if (top && near_l) || (left && near_t) {
                HTTOPLEFT
            } else if (top && near_r) || (right && near_t) {
                HTTOPRIGHT
            } else if (bottom && near_l) || (left && near_b) {
                HTBOTTOMLEFT
            } else if (bottom && near_r) || (right && near_b) {
                HTBOTTOMRIGHT
            } else if top {
                HTTOP
            } else if bottom {
                HTBOTTOM
            } else if left {
                HTLEFT
            } else if right {
                HTRIGHT
            } else {
                return None;
            })
        }
    }

    pub fn apply(window: &slint::Window, translucent: bool, dark: bool) {
        use crate::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        window.with_winit_window(|w| {
            w.set_theme(Some(theme(dark)));
            w.set_system_backdrop(backdrop(translucent));
            // The backdrop shows only where the "frame" is; extend it over the whole window
            // (-1), so every transparent pixel shows the blur.
            if let Ok(h) = w.window_handle() {
                if let RawWindowHandle::Win32(h) = h.as_raw() {
                    let m = if translucent { -1 } else { 0 };
                    let margins = MARGINS { cxLeftWidth: m, cxRightWidth: m, cyTopHeight: m, cyBottomHeight: m };
                    unsafe { DwmExtendFrameIntoClientArea(h.hwnd.get() as _, &margins) };
                }
            }
        });
    }
}

#[cfg(not(windows))]
mod imp {
    use crate::winit_030::winit::window::WindowAttributes;
    pub fn blur_supported() -> bool {
        false
    }
    pub fn window_attributes(attrs: WindowAttributes, _translucent: bool, _dark: bool) -> WindowAttributes {
        attrs
    }
    pub fn apply(_window: &slint::Window, _translucent: bool, _dark: bool) {}
    pub fn fix_caption(_window: &slint::Window) {}
}
