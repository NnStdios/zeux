//! Memory given back to the system once it's not needed.
//!
//! Decoding pictures and reading a room's history take a lot of it for a moment. Linux's
//! allocator (glibc) keeps what was freed, for the thread that had it, and most of it never went
//! back: a Matrix account held 790 MB, of which it used 255.

/// Sets the allocator up to give memory back, and looks after it from then on. Called once, as
/// the program starts, before it has other threads.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub fn give_back() {
    /// How much more is free than before for it to be worth giving back.
    const WORTH: u32 = 16 << 20;
    // SAFETY: these only set the allocator's own numbers. Large blocks get pages of their own,
    // which go back as they're freed (setting it keeps glibc from raising it to 32 MB by
    // itself); few arenas, not eight for each core.
    unsafe {
        libc::mallopt(libc::M_MMAP_THRESHOLD, 256 << 10);
        libc::mallopt(libc::M_TRIM_THRESHOLD, 1 << 20);
        libc::mallopt(libc::M_ARENA_MAX, 4);
    }
    let look = || {
        // SAFETY: reads the allocator's counts (they wrap at 4 GB; compared as they are).
        let free = || unsafe { libc::mallinfo() }.fordblks as u32;
        // the least that was free since the last time: what is free beyond it was used and let go
        let mut least = free();
        loop {
            std::thread::sleep(std::time::Duration::from_secs(10));
            let now = free();
            if now.saturating_sub(least) > WORTH {
                // SAFETY: gives back whole free pages of every arena; allowed at any time.
                unsafe { libc::malloc_trim(0) };
                least = free();
            }
            least = least.min(now);
        }
    };
    let _ = std::thread::Builder::new().name("zeux-memory".into()).stack_size(64 << 10).spawn(look);
}

/// Windows' heap, and macOS', give it back by themselves.
#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
pub fn give_back() {}
