//! The program, on systems where it is one (Linux). On Windows CEF's bootstrap program loads the
//! library instead (see lib.rs).

fn main() {
    #[cfg(not(windows))]
    std::process::exit(zeux_web::start(zeux_web::engine::Started { args: cef::args::Args::new(), sandbox: std::ptr::null_mut() }));
    #[cfg(windows)]
    {
        eprintln!("On Windows zeux_web.exe is CEF's bootstrapc.exe beside zeux_web.dll (scripts/build-web.ps1).");
        std::process::exit(2);
    }
}
