fn main() {
    let config = slint_build::CompilerConfiguration::new().with_style("fluent-dark".into());
    slint_build::compile_with_config("ui/app.slint", config).expect("Slint UI compile failed");
    // the default font (Maple Mono) is built by a script, not kept in git: say so, or Zeux
    // quietly draws with the system font
    if !std::path::Path::new("fonts/bundled/family.txt").is_file() {
        println!(
            "cargo:warning=The bundled font isn't built, Zeux will use the system font. Run scripts/build-font.sh (Linux) or scripts\\build-font.ps1 (Windows) once."
        );
    }
    tachytome();
}

/// Tachytome (vendor/tachytome, see scripts/update-tachytome.sh), the mpv clip cutter the
/// player ships with: its files go into the binary, src/player.rs writes them out once.
fn tachytome() {
    use std::fmt::Write;
    let root = std::path::Path::new("vendor/tachytome");
    println!("cargo:rerun-if-changed=vendor/tachytome.version");
    println!("cargo:rerun-if-changed=vendor/tachytome");
    let version = std::fs::read_to_string("vendor/tachytome.version").unwrap_or_default().trim().to_string();
    let mut files = Vec::new();
    fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                println!("cargo:rerun-if-changed={}", p.display());
                walk(&p, out);
            } else {
                out.push(p);
            }
        }
    }
    walk(root, &mut files);
    files.sort();
    let mut code = format!("pub const VERSION: &str = {version:?};\npub const FILES: &[(&str, &[u8])] = &[\n");
    for f in &files {
        let rel = f.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
        let abs = std::path::Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join(f);
        let _ = writeln!(code, "    ({rel:?}, include_bytes!({:?})),", abs.to_string_lossy());
    }
    code.push_str("];\n");
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("tachytome.rs");
    std::fs::write(out, code).unwrap();
}
