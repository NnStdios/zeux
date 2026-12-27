//! The program Zeux starts (see lib.rs). The browser itself is in `browser/` beside it.

fn main() {
    std::process::exit(zeux_web::start());
}
