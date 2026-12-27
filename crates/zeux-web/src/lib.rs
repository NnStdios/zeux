//! Zeux: the hidden browser that platforms without an API of their own share (docs/PLAN.md §9.2).
//! It's a part (plugin.toml): it runs while a platform's plugin has a page open in it.
//!
//! - [`engine`]: the browser (Chromium as Electron has it, a program of its own) and its pages.
//! - [`service`]: does what the plugins ask.
//! - [`sound`]: what the computer plays, for a shared screen.
//! - [`probe`]: a page opened from the command line, to try a site.

pub mod engine;
#[cfg(target_os = "linux")]
mod linux;
pub mod probe;
pub mod service;
pub mod sound;

/// The program, in whichever way it was started. Returns its exit code.
pub fn start() -> i32 {
    let args: Vec<String> = std::env::args().collect();
    if let Some(p) = probe::asked(&args) {
        return probe::run(p);
    }
    let Some(root) = zeux_plugin::part::folder() else {
        eprintln!("This is a part of Zeux (web): Zeux starts it. Put its folder, with plugin.toml, in plugins/ in Zeux's folder.");
        return 2;
    };
    let r = zeux_plugin::part::serve_part(service::Browser::new(root), tokio::io::stdout());
    // (it writes down what the pages saved)
    engine::quit();
    i32::from(r.is_err())
}
