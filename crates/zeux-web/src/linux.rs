//! What only Linux needs.

use std::ffi::CStr;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

/// Whether Chromium's sandbox can work here, asked as Chromium itself asks: it would end the
/// whole program with a line in the log, and this says what to do about it. The sandbox takes a
/// namespace of its own, which some systems let no program make (Ubuntu since 23.10), or the
/// helper beside this program, once root has given it its rights.
pub fn sandbox() -> Result<(), String> {
    let helper = std::env::current_exe().map_err(|e| e.to_string())?.with_file_name("chrome-sandbox");
    if own_namespace() || has_rights(&helper) {
        return Ok(());
    }
    let h = helper.display();
    Err(format!(
        "this system doesn't let the browser make its sandbox by itself. Give its helper the rights for it, once, in a terminal, and try again (Restart in Settings → Plugins): sudo chown root:root \"{h}\" && sudo chmod 4755 \"{h}\""
    ))
}

/// It's root's, and runs as root for anyone.
fn has_rights(helper: &Path) -> bool {
    std::fs::metadata(helper).is_ok_and(|m| m.is_file() && m.uid() == 0 && m.mode() & 0o4001 == 0o4001)
}

/// A process can go to a user namespace of its own and be itself there. (Tried in a child that
/// ends right after.)
fn own_namespace() -> bool {
    // SAFETY: plain calls
    let (uid, gid) = unsafe { (libc::getuid(), libc::getgid()) };
    let files = [(c"/proc/self/setgroups", "deny".to_string()), (c"/proc/self/gid_map", format!("{gid} {gid} 1")), (c"/proc/self/uid_map", format!("{uid} {uid} 1"))];
    // SAFETY: this program has other threads, so its child calls nothing but the system, with
    // memory from before the fork, and ends with _exit
    unsafe {
        let pid = libc::fork();
        if pid == 0 {
            let ok = libc::unshare(libc::CLONE_NEWUSER) == 0 && files.iter().all(|(f, text)| put(f, text.as_bytes()));
            libc::_exit(i32::from(!ok));
        }
        let mut status = 0;
        while pid > 0 && libc::waitpid(pid, &mut status, 0) < 0 {
            if *libc::__errno_location() != libc::EINTR {
                return false;
            }
        }
        pid > 0 && libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0
    }
}

/// # Safety
/// Nothing but system calls: also for the child of a fork.
unsafe fn put(file: &CStr, text: &[u8]) -> bool {
    unsafe {
        let f = libc::open(file.as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC);
        f >= 0 && libc::write(f, text.as_ptr().cast(), text.len()) == text.len() as isize && libc::close(f) == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_helper_needs_its_rights() {
        // (a file of the user's own, and one that isn't there)
        assert!(!has_rights(&std::env::current_exe().unwrap()));
        assert!(!has_rights(Path::new("/nowhere/chrome-sandbox")));
    }
}
