//! The build script of the other zeux-ui crates: tells them where zeux-ui-base put their share.

fn main() {
    println!("cargo:rerun-if-env-changed=DEP_ZEUX_UI_PARTS");
    println!("cargo:rustc-env=ZEUX_UI_PARTS={}", std::env::var("DEP_ZEUX_UI_PARTS").unwrap());
}
