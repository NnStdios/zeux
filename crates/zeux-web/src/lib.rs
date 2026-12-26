//! Zeux: the hidden browser that platforms without an API of their own share (docs/PLAN.md §9.2).
//! It's a part (plugin.toml): it runs while a platform's plugin has a page open in it.
//!
//! - [`engine`]: the browser (Chromium through CEF) and its pages.
//! - [`gate`]: starts it when a page is wanted.
//! - [`service`]: does what the plugins ask.
//! - [`sound`]: what the computer plays, for a shared screen.
//! - [`probe`]: a page opened from the command line, to try a site.
//!
//! On Windows this is a library that CEF's own program loads (`zeux_web.exe` is a copy of CEF's
//! `bootstrapc.exe`), as only that way the browser's processes run in Chromium's sandbox. On Linux
//! it's a program (`main.rs`).

pub mod engine;
pub mod gate;
#[cfg(target_os = "linux")]
mod linux;
pub mod probe;
pub mod service;
pub mod sound;

use engine::Started;

/// The program, in whichever way it was started. Returns its exit code.
pub fn start(s: Started) -> i32 {
    // the browser's other processes begin here too
    if let Some(code) = engine::child(&s) {
        return code;
    }
    let args: Vec<String> = std::env::args().collect();
    if let Some(p) = probe::asked(&args) {
        return probe::run(p, &s);
    }
    let Some(root) = zeux_plugin::part::folder() else {
        eprintln!("This is a part of Zeux (web): Zeux starts it. Put its folder, with plugin.toml, in plugins/ in Zeux's folder.");
        return 2;
    };
    let out = match own_stdout() {
        Ok(f) => f,
        Err(e) => {
            eprintln!("no stdout: {e}");
            return 1;
        }
    };
    // CEF wants the main thread; what serves the plugins has one of its own
    let (gate, keeper) = gate::gate();
    let plugin = std::thread::spawn(move || {
        let r = zeux_plugin::part::serve_part(service::Browser::new(gate.clone(), root), tokio::fs::File::from_std(out));
        if gate.close() {
            engine::quit();
        }
        i32::from(r.is_err())
    });
    if let Some(root) = keeper.wait() {
        let switches = engine::SWITCHES.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
        if let Err(e) = own_folder(&root).map_err(|e| e.to_string()).and_then(|_| engine::run(&s, &root, switches, keeper.up())) {
            eprintln!("{e}");
            keeper.failed(e);
        }
    }
    plugin.join().unwrap_or(1)
}

/// A folder only the user can look into: the sign-ins are in it.
fn own_folder(dir: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Stdout, for the plugin alone. What anything else in the browser prints there (drivers of
/// virtual cameras do) would garble what Zeux reads: that goes to stderr, Zeux's log.
fn own_stdout() -> std::io::Result<std::fs::File> {
    #[cfg(windows)]
    let own = {
        use std::os::windows::io::AsHandle;
        std::fs::File::from(std::io::stdout().as_handle().try_clone_to_owned()?)
    };
    #[cfg(unix)]
    let own = {
        use std::os::fd::AsFd;
        std::fs::File::from(std::io::stdout().as_fd().try_clone_to_owned()?)
    };
    // SAFETY: both are open; the C library's own numbers for stderr and stdout
    if unsafe { libc::dup2(2, 1) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle};
        // SAFETY: plain calls on this process's own handles
        unsafe { SetStdHandle(STD_OUTPUT_HANDLE, GetStdHandle(STD_ERROR_HANDLE)) };
    }
    Ok(own)
}

/// What CEF's `bootstrapc.exe` calls.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RunConsoleMain(_argc: i32, _argv: *mut *mut std::ffi::c_char, sandbox: *mut u8, _version: *mut std::ffi::c_void) -> i32 {
    start(Started { args: cef::args::Args::new(), sandbox })
}
