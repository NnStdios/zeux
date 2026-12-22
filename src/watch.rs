//! The watcher: a crash of Zeux's own part (the window, the sound) opens the window again,
//! with what was open in it (src/back.rs). The platforms have processes of their own
//! (src/platforms.rs).
//!
//! Linux: Zeux splits in two before it does anything (`start`): the first half only waits, the
//! second is the app. Windows: once its window is up, the app starts `zeux.exe --watch`, which
//! waits for it; the start is no slower for it.
//!
//! Only a crash counts: closed, killed or ended with the session, Zeux stays closed, and so it
//! does if it crashes while it closes (`closing`). One that keeps crashing right away is opened
//! `TRIES` times, from the second time on without the chat and call that may be why.
//! `ZEUX_ONE_PROCESS=1`: no watcher (for a debugger).
//!
//! This file is compiled into both the launcher and the UI library; each uses its own part.
#![allow(dead_code)]

use std::time::Duration;

/// How often in a row it's opened again.
const TRIES: u32 = 3;
/// One that ran this long before it crashed starts the count anew.
const SETTLED: Duration = Duration::from_secs(60);

/// Whether this start is one after a crash.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Crashed {
    /// Crashes in a row, each soon after the start (0: a start like any other).
    pub times: u32,
    /// How the last one ended: a signal's number, or Windows' exit code.
    pub code: u32,
}

impl Crashed {
    /// It has crashed (again) after running for `ran`. False: enough is enough.
    fn again(&mut self, ran: Duration, code: u32) -> bool {
        self.times = if ran >= SETTLED { 1 } else { self.times + 1 };
        self.code = code;
        self.times <= TRIES
    }

    /// What ended it, for people.
    pub fn why(&self) -> String {
        if cfg!(windows) {
            return match self.code {
                0xC000_0409 => "an error it couldn't go on from (0xC0000409)".into(),
                0xC000_0005 => "a wrong memory access (0xC0000005)".into(),
                0xC000_00FD => "it ran out of stack (0xC00000FD)".into(),
                c => format!("0x{c:08X}"),
            };
        }
        match self.code {
            6 => "an error it couldn't go on from (SIGABRT)".into(),
            11 => "a wrong memory access (SIGSEGV)".into(),
            7 => "a wrong memory access (SIGBUS)".into(),
            4 => "an instruction the processor doesn't have (SIGILL)".into(),
            8 => "a wrong calculation (SIGFPE)".into(),
            c => format!("signal {c}"),
        }
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::Crashed;
    use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering::SeqCst};
    use std::time::Instant;

    /// In the app: a byte the watcher sees too.
    static CLOSING: AtomicPtr<AtomicBool> = AtomicPtr::new(std::ptr::null_mut());

    /// Splits the process; returns in the half that is the app, each time there is a new one.
    /// `gave_up`: it won't be opened again. Before any thread is started.
    pub fn start(gave_up: fn(&Crashed)) -> Crashed {
        let mut crashed = Crashed::default();
        if std::env::var_os("ZEUX_ONE_PROCESS").is_some() {
            return crashed;
        }
        // SAFETY: new memory of our own, shared with the processes made below; zeroed, which
        // is `false`, and never given back
        let shared = unsafe {
            libc::mmap(std::ptr::null_mut(), 1, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED | libc::MAP_ANONYMOUS, -1, 0)
        };
        if shared == libc::MAP_FAILED {
            return crashed;
        }
        // SAFETY: it is one byte and more, see above
        let closing = unsafe { &*(shared as *const AtomicBool) };
        loop {
            closing.store(false, SeqCst);
            let since = Instant::now();
            // SAFETY: there is only this thread, so the copy is as good as the original
            let (watcher, app) = unsafe { (libc::getpid(), libc::fork()) };
            match app {
                // it goes without
                -1 => return crashed,
                0 => {
                    // SAFETY: plain calls on this process. It ends with its watcher: a signal
                    // to the process Zeux was started as is one to Zeux
                    unsafe {
                        libc::prctl(libc::PR_SET_NAME, c"zeux".as_ptr());
                        libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                        if libc::getppid() != watcher {
                            libc::_exit(0);
                        }
                    }
                    CLOSING.store(shared as *mut AtomicBool, SeqCst);
                    return crashed;
                }
                _ => {}
            }
            let mut status = 0;
            // SAFETY: waits for the process made above
            unsafe {
                libc::prctl(libc::PR_SET_NAME, c"zeux-watch".as_ptr());
                while libc::waitpid(app, &mut status, 0) == -1 {
                    if *libc::__errno_location() != libc::EINTR {
                        libc::_exit(1);
                    }
                }
            }
            let code = match ended(status) {
                Ended::Crash(_) if closing.load(SeqCst) => 0,
                Ended::Crash(signal) if crashed.again(since.elapsed(), signal) => continue,
                Ended::Crash(signal) => {
                    gave_up(&crashed);
                    128 + signal as i32
                }
                Ended::Done(code) => code,
            };
            std::process::exit(code);
        }
    }

    enum Ended {
        Crash(u32),
        Done(i32),
    }

    fn ended(status: i32) -> Ended {
        if !libc::WIFSIGNALED(status) {
            return Ended::Done(libc::WEXITSTATUS(status));
        }
        match libc::WTERMSIG(status) {
            s @ (libc::SIGABRT | libc::SIGSEGV | libc::SIGBUS | libc::SIGILL | libc::SIGFPE | libc::SIGTRAP | libc::SIGSYS) => Ended::Crash(s as u32),
            // closed by someone (or out of memory: opening it again would fill it again)
            s => Ended::Done(128 + s),
        }
    }

    /// Zeux is closing: whatever happens from here on, it stays closed.
    pub fn closing() {
        // SAFETY: null, or the byte `start` made, which is never given back
        if let Some(c) = unsafe { CLOSING.load(SeqCst).as_ref() } {
            c.store(true, SeqCst);
        }
    }

    pub fn window_up(_: &Crashed) {}
}

#[cfg(windows)]
mod imp {
    use super::Crashed;
    use std::os::windows::io::AsRawHandle;
    use std::process::{Child, Command};
    use std::time::Instant;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{
        CreateEventW, GetExitCodeProcess, INFINITE, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, SetEvent, WaitForSingleObject,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;

    /// In the launcher, `zeux.exe --crashed <times> <code>`.
    pub fn from_args() -> Crashed {
        let a: Vec<String> = std::env::args().skip(1).collect();
        match a.as_slice() {
            [f, times, code] if f == "--crashed" => Crashed { times: times.parse().unwrap_or(1), code: code.parse().unwrap_or(0) },
            _ => Crashed::default(),
        }
    }

    /// Set by the app `pid` as it closes. Whichever side asks first makes it.
    fn closing_event(pid: u32) -> HANDLE {
        let name: Vec<u16> = format!("Local\\zeux-closing-{pid}").encode_utf16().chain(Some(0)).collect();
        // SAFETY: the name ends with a zero; it stays until it's set and never by itself
        unsafe { CreateEventW(std::ptr::null(), 1, 0, name.as_ptr()) }
    }

    /// In the app: its window is up, so it's worth watching (one opened after a crash is
    /// watched already).
    pub fn window_up(crashed: &Crashed) {
        if crashed.times > 0 || std::env::var_os("ZEUX_ONE_PROCESS").is_some() {
            return;
        }
        if let Ok(exe) = std::env::current_exe() {
            let _ = Command::new(exe).arg("--watch").arg(std::process::id().to_string()).spawn();
        }
    }

    /// Zeux is closing: whatever happens from here on, it stays closed.
    pub fn closing() {
        let e = closing_event(std::process::id());
        if !e.is_null() {
            // SAFETY: an event of ours; left open, as it's gone when nobody has it open
            unsafe { SetEvent(e) };
        }
    }

    /// In the launcher: is this `zeux.exe --watch <pid>`? Then it waits for that one, opens
    /// it again as often as it takes, and returns true once there's nothing left to do.
    pub fn watch(gave_up: impl Fn(&Crashed)) -> bool {
        let mut a = std::env::args().skip(1);
        if a.next().is_none_or(|x| x != "--watch") {
            return false;
        }
        let Some(pid) = a.next().and_then(|p| p.parse::<u32>().ok()) else { return true };
        // SAFETY: a handle of our own, closed below
        let first = unsafe { OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if first.is_null() {
            return true;
        }
        let (mut crashed, mut pid) = (Crashed::default(), pid);
        // (later ones are children of this one)
        let mut child: Option<Child> = None;
        loop {
            let app = child.as_ref().map_or(first, |c| c.as_raw_handle() as HANDLE);
            let since = Instant::now();
            let closing = closing_event(pid);
            let mut code = 0;
            // SAFETY: both handles are open until after this
            let closed = unsafe {
                WaitForSingleObject(app, INFINITE);
                GetExitCodeProcess(app, &mut code);
                let closed = !closing.is_null() && WaitForSingleObject(closing, 0) == WAIT_OBJECT_0;
                if !closing.is_null() {
                    CloseHandle(closing);
                }
                if child.is_none() {
                    CloseHandle(first);
                }
                closed
            };
            if closed || !is_crash(code) {
                return true;
            }
            if !crashed.again(since.elapsed(), code) {
                gave_up(&crashed);
                return true;
            }
            let Ok(exe) = std::env::current_exe() else { return true };
            let Ok(c) = Command::new(exe).args(["--crashed", &crashed.times.to_string(), &code.to_string()]).spawn() else { return true };
            pid = c.id();
            // SAFETY: a plain call: the new window may come to the front
            unsafe { AllowSetForegroundWindow(pid) };
            child = Some(c);
        }
    }

    /// An exception nobody caught. Not Ctrl+C, nor a start the end of the session cut short.
    fn is_crash(code: u32) -> bool {
        code >= 0xC000_0000 && !matches!(code, 0xC000_013A | 0xC000_0142)
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod imp {
    use super::Crashed;
    pub fn start(_: fn(&Crashed)) -> Crashed {
        Crashed::default()
    }
    pub fn closing() {}
    pub fn window_up(_: &Crashed) {}
}

pub use imp::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_that_keeps_crashing_is_left_closed() {
        let mut c = Crashed::default();
        let quick = Duration::from_secs(1);
        assert!(c.again(SETTLED * 100, 11));
        assert_eq!(c, Crashed { times: 1, code: 11 });
        assert!(c.again(quick, 6) && c.again(quick, 6));
        assert_eq!(c.times, 3);
        // it ran for a while: a crash like the first
        assert!(c.again(SETTLED, 6));
        assert_eq!(c.times, 1);
        assert!(c.again(quick, 6) && c.again(quick, 6) && !c.again(quick, 6));
    }
}
