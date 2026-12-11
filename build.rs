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
}
