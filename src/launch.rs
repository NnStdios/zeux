//! What the launcher (`zeux.exe`) hands to the UI (`zeux_ui`).
//!
//! On Windows the UI lives in `zeux_ui.dll` so that the small launcher can put the
//! loading screen on screen before Windows has checked and mapped the big UI binary
//! (see splash.rs). This struct crosses that DLL boundary, hence `repr(C)` and C function
//! pointers only. On Linux the launcher calls the library directly with [`Launch::none`].

/// Startup data from the launcher.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Launch {
    /// Whether `x`/`y`/`w`/`h`/`maximized` are set: the window must open exactly there,
    /// under the loading screen. Physical pixels.
    pub has_placement: bool,
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    pub maximized: bool,
    /// Translucent (blurred) window, as the user left it last time. Only with `has_placement`.
    pub translucent: bool,
    /// Removes the loading screen. Called once the live window has presented its first frame.
    pub close_splash: Option<extern "C" fn()>,
    /// When the loading screen appeared, in µs since process creation (0: not shown, or not yet).
    pub splash_shown_us: Option<extern "C" fn() -> u64>,
    /// `watch::Crashed`: this start is one after a crash.
    pub crashes: u32,
    pub crash_code: u32,
}

impl Launch {
    /// No loading screen, no saved placement.
    pub const fn none() -> Self {
        Launch {
            has_placement: false,
            x: 0,
            y: 0,
            w: 0,
            h: 0,
            maximized: false,
            translucent: false,
            close_splash: None,
            splash_shown_us: None,
            crashes: 0,
            crash_code: 0,
        }
    }
}
