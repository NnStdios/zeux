//! Zeux launcher.
//!
//! Windows: puts the loading screen on screen first (splash.rs), then loads the UI from
//! `zeux_ui.dll` next to the .exe and runs it. This file stays tiny on purpose: Windows checks the
//! whole .exe before `main()` runs, and that takes longer the bigger the file is.
//! Elsewhere: runs the UI library directly.
#![cfg_attr(all(not(debug_assertions), windows), windows_subsystem = "windows")]

#[cfg(windows)]
#[path = "launch.rs"]
mod launch;
#[cfg(windows)]
#[path = "splash.rs"]
mod splash;
#[cfg(windows)]
#[path = "watch.rs"]
mod watch;

#[cfg(not(windows))]
fn main() {
    if zeux_ui::platform() {
        return;
    }
    // (only the half that is the app gets past this; before any thread is started)
    zeux_ui::run(zeux_ui::watched());
}

#[cfg(windows)]
fn main() {
    use launch::Launch;
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR};

    let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    // Full path: never pick up a zeux_ui.dll from the DLL search path.
    let dll = std::env::current_exe().ok().and_then(|exe| Some(exe.parent()?.join("zeux_ui.dll")));
    let load = |name: &std::ffi::CStr| unsafe {
        let module = LoadLibraryW(wide(&dll.as_ref()?.to_string_lossy()).as_ptr());
        if module.is_null() {
            return None;
        }
        GetProcAddress(module, name.as_ptr() as *const u8)
    };
    // One platform by itself, started by Zeux: no loading screen, no window.
    if std::env::args_os().nth(1).is_some_and(|a| a == "--platform") {
        if let Some(f) = load(c"zeux_platform") {
            // SAFETY: zeux_platform in src/lib.rs has exactly this signature.
            let run: extern "C" fn() -> bool = unsafe { std::mem::transmute(f) };
            run();
        }
        std::process::exit(1);
    }

    // The watcher, which opens Zeux again after a crash: no window of its own.
    let gave_up = |c: &watch::Crashed| {
        let text = wide(&format!("Zeux keeps crashing, so it stays closed for now. The last time it was {}.\n\nMore is in %LOCALAPPDATA%\\Zeux\\logs\\crash.log.", c.why()));
        unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), wide("Zeux").as_ptr(), MB_ICONERROR) };
    };
    if watch::watch(gave_up) {
        return;
    }

    let look = splash::start();
    if std::env::var_os("ZEUX_SPLASH_ONLY").is_some() {
        // Design review of the loading screen: keep it up, never load the UI.
        std::thread::sleep(std::time::Duration::from_secs(4));
        return;
    }

    extern "C" fn close_splash() {
        splash::close();
    }
    extern "C" fn splash_shown_us() -> u64 {
        splash::shown_us()
    }
    let mut launch = Launch::none();
    let crashed = watch::from_args();
    (launch.crashes, launch.crash_code) = (crashed.times, crashed.code);
    if let Some(l) = look {
        launch.has_placement = true;
        (launch.x, launch.y, launch.w, launch.h, launch.maximized) = (l.x, l.y, l.w, l.h, l.maximized);
        launch.translucent = l.translucent;
        launch.close_splash = Some(close_splash);
        launch.splash_shown_us = Some(splash_shown_us);
    }

    match load(c"zeux_run") {
        Some(f) => {
            // SAFETY: zeux_run in src/lib.rs has exactly this signature.
            let run: extern "C" fn(&Launch) = unsafe { std::mem::transmute(f) };
            run(&launch);
        }
        None => {
            splash::close();
            let text = wide("zeux_ui.dll is missing or damaged. It has to be next to zeux.exe.");
            unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), wide("Zeux").as_ptr(), MB_ICONERROR) };
        }
    }
}
