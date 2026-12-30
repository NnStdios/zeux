//! The platforms built into Zeux, each in a process of its own (docs/PLAN.md §9.1): Zeux starts
//! itself again as `zeux --platform matrix` and talks to it as to a plugin, so one that crashes
//! is started again and the rest goes on. The microphone and speakers are Zeux's own: a call's
//! packets go through the wire (`zeux_core::voice`).

use std::fs::File;
use std::path::{Path, PathBuf};
use zeux_core::process::{PATIENCE, PING, Plugin, ProcessConnector, log_path};
use zeux_core::{Connector, accounts_dir};

/// The built-in platforms, `data` being Zeux's folder. `ZEUX_ONE_PROCESS`: all of them in
/// Zeux itself (for a debugger).
pub fn connectors(data: Option<&Path>) -> Vec<Box<dyn Connector>> {
    // (Android has no program to start again, and ends an app's extra processes when it likes)
    #[cfg(target_os = "android")]
    let data = data.filter(|_| false);
    let apart = |c: Box<dyn Connector>| -> Box<dyn Connector> {
        let (Some(data), Some(program), None) = (data, program(), std::env::var_os("ZEUX_ONE_PROCESS")) else { return c };
        Box::new(ProcessConnector::new(Plugin {
            protocol: c.protocol().into(),
            program,
            args: vec!["--platform".into(), c.protocol().into(), data.to_string_lossy().into_owned()],
            dir: None,
            needs: vec![],
            keeps: None,
            capabilities: c.capabilities(),
            log: Some(log_path(data, c.protocol())),
            patience: PATIENCE,
            ping: PING,
        }))
    };
    vec![apart(Box::new(zeux_matrix::MatrixConnector)), apart(Box::new(zeux_mumble::MumbleConnector))]
}

/// One that comes with Zeux and is a program of its own on a computer, run in Zeux itself:
/// what it is like comes from its manifest, as for the program.
#[cfg(target_os = "android")]
pub fn inside(m: &zeux_core::manifest::Manifest) -> Option<Box<dyn Connector>> {
    struct Inside(Box<dyn Connector>, zeux_core::Capabilities);
    impl Connector for Inside {
        fn protocol(&self) -> &'static str {
            self.0.protocol()
        }
        fn capabilities(&self) -> zeux_core::Capabilities {
            self.1.clone()
        }
        fn run(&self, ctx: zeux_core::Ctx, start: zeux_core::Start, rx: zeux_core::Commands) -> zeux_core::BoxFuture {
            self.0.run(ctx, start, rx)
        }
        fn close(&self) -> zeux_core::BoxFuture {
            self.0.close()
        }
    }
    let c: Box<dyn Connector> = match m.protocol.as_str() {
        "irc" => Box::new(zeux_irc::Irc),
        "stoat" => Box::new(zeux_stoat::Stoat),
        "fluxer" => Box::new(zeux_fluxer::Fluxer),
        _ => return None,
    };
    Some(Box::new(Inside(c, m.capabilities.clone())))
}

/// This program. On Linux the very file that runs, also once an update has replaced it: the
/// two sides are always the same version.
fn program() -> Option<PathBuf> {
    if cfg!(target_os = "linux") { Some("/proc/self/exe".into()) } else { std::env::current_exe().ok() }
}

/// In a process started as a platform's: serves it, and never returns. False in any other.
pub fn serve() -> bool {
    let mut args = std::env::args_os().skip(1);
    if args.next().is_none_or(|a| a != "--platform") {
        return false;
    }
    let name = args.next().unwrap_or_default();
    // (else it's "exe" in a list of processes)
    #[cfg(target_os = "linux")]
    let _ = std::fs::write("/proc/self/comm", format!("zeux-{}", name.to_string_lossy()));
    let _lock = args.next().and_then(|data| only_one(Path::new(&data), &name.to_string_lossy()));
    // (Matrix's search index asks, in this process)
    zeux_core::set_metered_check(crate::metered::now);
    match name.to_str() {
        Some("matrix") => zeux_plugin::serve(zeux_matrix::MatrixConnector),
        Some("mumble") => zeux_plugin::serve(zeux_mumble::MumbleConnector),
        _ => {
            eprintln!("zeux --platform: there is no {}", name.to_string_lossy());
            std::process::exit(2);
        }
    }
}

/// Waits for the platform's process of a Zeux that just closed, or was killed, to be done with
/// the accounts' files, for as long as one is given to end. A second Zeux beside the first gets
/// them anyway, as it always did.
fn only_one(data: &Path, name: &str) -> Option<File> {
    let dir = accounts_dir(data);
    std::fs::create_dir_all(&dir).ok()?;
    let f = File::create(dir.join(format!(".{name}.lock"))).ok()?;
    for _ in 0..100 {
        if f.try_lock().is_ok() {
            return Some(f);
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    eprintln!("another Zeux has these accounts open");
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn the_platforms_keep_their_names_and_abilities_apart() {
        let here = connectors(None);
        let apart = connectors(Some(Path::new("/nowhere")));
        assert_eq!(here.len(), apart.len());
        for (h, a) in here.iter().zip(&apart) {
            assert_eq!((h.protocol(), h.capabilities()), (a.protocol(), a.capabilities()));
        }
    }

    #[test]
    fn one_process_at_a_time_has_the_accounts() {
        let data = std::env::temp_dir().join(format!("zeux-lock-test-{}", std::process::id()));
        let first = only_one(&data, "matrix").unwrap();
        let (d, t) = (data.clone(), std::time::Instant::now());
        let second = std::thread::spawn(move || only_one(&d, "matrix").is_some());
        std::thread::sleep(Duration::from_millis(200));
        drop(first);
        assert!(second.join().unwrap());
        assert!(t.elapsed() >= Duration::from_millis(200));
        let _ = std::fs::remove_dir_all(&data);
    }
}
