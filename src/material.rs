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
    attrs: slint::winit_030::winit::window::WindowAttributes,
    translucent: bool,
    dark: bool,
) -> slint::winit_030::winit::window::WindowAttributes {
    imp::window_attributes(attrs, translucent, dark)
}

/// Switches the material of an existing window.
pub fn apply(window: &slint::Window, translucent: bool, dark: bool) {
    TRANSLUCENT.store(translucent, std::sync::atomic::Ordering::Relaxed);
    imp::apply(window, translucent, dark);
    imp::fix_caption(window);
}

static CUSTOM_FRAME: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
static TRANSLUCENT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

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
    use slint::winit_030::winit::platform::windows::{BackdropType, CornerPreference, WindowAttributesExtWindows, WindowExtWindows};
    use slint::winit_030::winit::window::{Theme, WindowAttributes};
    use slint::winit_030::WinitWindowAccessor;
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_CAPTION_COLOR, DwmExtendFrameIntoClientArea, DwmSetWindowAttribute};
    use windows_sys::Win32::UI::Controls::{MARGINS, SetWindowThemeAttribute, WTA_NONCLIENT, WTA_OPTIONS};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetWindowLongPtrW, SetWindowPos, GWL_STYLE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
        SWP_NOZORDER, WS_SYSMENU,
    };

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

    fn hwnd(w: &slint::winit_030::winit::window::Window) -> Option<isize> {
        use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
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
                // top with the title bar color ("Show accent color on title bars"), and it showed
                // through Zeux's translucent bar. Black there counts as clear glass, so the blur
                // shows instead. The system's own title bar keeps its color (DWMWA_COLOR_DEFAULT).
                let clear = custom && super::TRANSLUCENT.load(std::sync::atomic::Ordering::Relaxed);
                let color: u32 = if clear { 0x0000_0000 } else { 0xFFFF_FFFF };
                DwmSetWindowAttribute(h, DWMWA_CAPTION_COLOR as u32, &color as *const u32 as _, 4);
            }
        });
    }

    pub fn apply(window: &slint::Window, translucent: bool, dark: bool) {
        use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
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
    use slint::winit_030::winit::window::WindowAttributes;
    pub fn blur_supported() -> bool {
        false
    }
    pub fn window_attributes(attrs: WindowAttributes, _translucent: bool, _dark: bool) -> WindowAttributes {
        attrs
    }
    pub fn apply(_window: &slint::Window, _translucent: bool, _dark: bool) {}
    pub fn fix_caption(_window: &slint::Window) {}
}
