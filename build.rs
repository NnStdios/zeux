fn main() {
    let config = slint_build::CompilerConfiguration::new().with_style("fluent-dark".into());
    slint_build::compile_with_config("ui/app.slint", config).expect("Slint UI compile failed");
    font();
    tachytome();
    if std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "android") {
        // what is missing (an NDK too old for Skia's libc++) fails here, not at the app's start;
        // and phones with memory pages of 16 KB
        println!("cargo:rustc-cdylib-link-arg=-Wl,--no-undefined");
        println!("cargo:rustc-cdylib-link-arg=-Wl,-z,max-page-size=16384");
    }
    release();
}

/// Built for a release on GitHub (.github/workflows/release.yml sets ZEUX_RELEASE to its tag):
/// that is its version, whatever Cargo.toml says, and when it was built is kept too, as a release
/// can be made anew with the same tag (src/update.rs).
fn release() {
    println!("cargo:rerun-if-env-changed=ZEUX_RELEASE");
    let tag = std::env::var("ZEUX_RELEASE").unwrap_or_default();
    let tag = tag.trim().trim_start_matches('v');
    println!("cargo:rustc-env=ZEUX_VERSION={}", if tag.is_empty() { env!("CARGO_PKG_VERSION") } else { tag });
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    println!("cargo:rustc-env=ZEUX_RELEASED={}", if tag.is_empty() { 0 } else { now });
}

/// The default font (Maple Mono) isn't kept in git: the first build makes it with
/// scripts/build-font.sh (build-font.ps1 on Windows), which needs git and Python 3.10+ and
/// takes a few minutes. If that fails, Zeux draws with the system font; the error is kept in
/// fonts/build-font.log and the build doesn't try again until that file is deleted (or the
/// script is run by hand). ZEUX_NO_FONT_BUILD=1 skips it.
fn font() {
    use std::path::Path;
    let family = Path::new("fonts/bundled/family.txt");
    let log = Path::new("fonts/build-font.log");
    println!("cargo:rerun-if-changed=fonts/bundled/family.txt");
    println!("cargo:rerun-if-env-changed=ZEUX_NO_FONT_BUILD");
    // Cargo counts a watched file that doesn't exist as changed, so every build would run
    // this script again and rebuild Zeux: watch the log only once there is one
    if log.is_file() {
        println!("cargo:rerun-if-changed=fonts/build-font.log");
    }
    if family.is_file() {
        return;
    }
    let fallback = "Zeux will use the system font. Run scripts/build-font.sh (Linux) or scripts\\build-font.ps1 (Windows) once.";
    if std::env::var_os("ZEUX_NO_FONT_BUILD").is_some() {
        println!("cargo:warning=The bundled font isn't built (ZEUX_NO_FONT_BUILD is set), {fallback}");
        return;
    }
    if log.is_file() {
        println!("cargo:warning=The bundled font couldn't be built (see fonts/build-font.log; delete it to try again), {fallback}");
        return;
    }
    let mut cmd = if cfg!(windows) {
        let mut c = std::process::Command::new("powershell");
        c.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", "scripts\\build-font.ps1"]);
        c
    } else {
        let mut c = std::process::Command::new("bash");
        c.arg("scripts/build-font.sh");
        c
    };
    // its output goes to the log, not to Cargo (which would read lines starting with "cargo:")
    let out = cmd.stdin(std::process::Stdio::null()).output();
    let ok = matches!(&out, Ok(o) if o.status.success()) && family.is_file();
    if ok {
        println!("cargo:warning=Built the bundled font (Maple Mono) into fonts/bundled.");
        return;
    }
    let text = match out {
        Ok(o) => format!("{}\n{}\n{}", o.status, String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)),
        Err(e) => format!("couldn't start the font script: {e}"),
    };
    let _ = std::fs::write(log, text);
    println!("cargo:rerun-if-changed=fonts/build-font.log");
    println!("cargo:warning=The bundled font couldn't be built (see fonts/build-font.log), {fallback}");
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
