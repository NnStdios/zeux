//! Turns ui/app.slint into Rust, once, and shares it out over the zeux-ui crates (split.rs).

mod split;

use std::path::Path;

/// How many zeux-ui-part crates there are.
const PARTS: usize = 4;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=split.rs");
    let live = std::env::var_os("CARGO_FEATURE_LIVE").is_some();
    if live {
        // SAFETY: nothing else runs in this program yet
        unsafe { std::env::set_var("SLINT_LIVE_PREVIEW", "1") };
    }
    // Slint goes deep into ui/: more than the 1 MB of stack a program's first thread has on Windows
    std::thread::Builder::new().stack_size(64 << 20).spawn(move || share(live)).unwrap().join().expect("the UI couldn't be built");
}

fn share(live: bool) {
    let config = slint_build::CompilerConfiguration::new().with_style("fluent-dark".into());
    slint_build::compile_with_config("../../ui/app.slint", config).expect("Slint UI compile failed");

    let out = std::env::var("OUT_DIR").unwrap();
    let out = Path::new(&out);
    let code = std::fs::read_to_string(out.join("app.rs")).unwrap();
    let shares = if live {
        // (little of it, and in another form)
        split::Shares { base: code, parts: vec![String::new(); PARTS], window: "pub use zeux_ui_base::*;\n".into() }
    } else {
        split::split(&code, PARTS)
    };
    std::fs::write(out.join("base.rs"), shares.base).unwrap();
    for (i, part) in shares.parts.iter().enumerate() {
        std::fs::write(out.join(format!("part{}.rs", i + 1)), part).unwrap();
    }
    std::fs::write(out.join("window.rs"), shares.window).unwrap();
    println!("cargo:rustc-env=ZEUX_UI_PARTS={}", out.display());
    println!("cargo:parts={}", out.display());
}
