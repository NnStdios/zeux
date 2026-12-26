//! A platform with a page in the browser that plugins share, as Zeux runs the two: examples/web is
//! both, and its browser is made up.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use zeux_core::parts::Parts;
use zeux_core::process::{Plugin, ProcessConnector};
use zeux_core::{AccountCommand, Capabilities, Command, Connector, Event, Hub, PlatformChange, ProgramState};

/// Cargo builds the examples for the tests, beside them.
fn plugin(data: &Path, protocol: &str, needs: &[&str]) -> Plugin {
    let deps = std::env::current_exe().unwrap();
    let program: PathBuf = deps.parent().and_then(Path::parent).unwrap().join("examples").join(format!("zeux-web-example{}", std::env::consts::EXE_SUFFIX));
    Plugin {
        protocol: protocol.into(),
        program,
        args: vec![if protocol == "web" { "browser".into() } else { "platform".into() }],
        dir: None,
        needs: needs.iter().map(|n| n.to_string()).collect(),
        keeps: Some(data.join("kept")),
        capabilities: Capabilities::default(),
        log: Some(data.join(format!("{protocol}.log"))),
        patience: Duration::from_secs(1),
        ping: Duration::from_millis(400),
    }
}

/// What came in: the platform's notices, and how the programs do.
struct Zeux(Hub, Vec<String>);

impl Zeux {
    fn start(data: &Path, needs: &[&str], browser: bool) -> Zeux {
        std::fs::create_dir_all(zeux_core::accounts_dir(data).join("page/a1")).unwrap();
        let parts = Arc::new(Parts::default());
        let mut all: Vec<Box<dyn Connector>> = vec![Box::new(ProcessConnector::new(plugin(data, "page", needs)).with(&parts))];
        if browser {
            all.push(parts.add(plugin(data, "web", &[])));
        }
        Zeux(Hub::start(Some(data.to_path_buf()), all, vec![], || {}), vec![])
    }

    /// Until something with `what` in it comes; what came with it and before.
    #[track_caller]
    fn until(&mut self, what: &str) -> Vec<String> {
        for _ in 0..600 {
            for e in self.0.drain() {
                match e {
                    Event::Notice { text, .. } => self.1.push(text),
                    Event::Platform { protocol: "web", state } => self.1.push(format!("browser {state:?}")),
                    Event::Platform { state: ProgramState::Stopped { why, .. }, .. } => panic!("the platform stopped: {why}"),
                    _ => {}
                }
            }
            if let Some(i) = self.1.iter().position(|s| s.contains(what)) {
                return self.1.drain(..=i).collect();
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!("no {what:?} in {:#?}", self.1);
    }

    fn write(&self, text: &str) {
        self.0.send(Command::Account { account: "page/a1".into(), cmd: AccountCommand::Send { room: "r".into(), text: text.into(), reply_to: None } });
    }
}

fn data(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("zeux-web-{name}-{}", std::process::id()))
}

#[test]
fn a_page_in_a_browser_that_crashes_hangs_and_is_restarted() {
    let data = data("example");
    let mut z = Zeux::start(&data, &["web"], true);
    // the browser starts with the first page
    let opened = "Title(\"https://example.org/ for page-a1\")";
    assert_eq!(z.until(opened), ["browser Running", opened]);
    z.write("four");
    assert_eq!(z.until("four"), ["four: Ok(Number(4))"]);

    // who waits for an answer is told, and so is the page; then it's opened in the next one
    z.write("crash");
    // (how the browser does comes on its own, before that or after)
    assert_eq!(z.until("crash").last().unwrap(), "crash: Err(\"the browser is gone\")");
    let s = z.until(opened);
    assert!(s.iter().any(|s| s.starts_with("no browser: web stopped: exit") && s.contains('7')), "{s:?}");
    assert!(s.contains(&"browser Running".to_string()), "{s:?}");
    z.write("again");
    z.until("again: Ok(Number(5))");

    z.write("hang");
    let s = [z.until("hang"), z.until(opened)].concat();
    assert!(s.iter().any(|s| s.starts_with("no browser: web stopped: no answer for")), "{s:?}");

    z.0.send(Command::Platform { protocol: "web".into(), change: PlatformChange::Restart });
    let s = z.until(opened);
    assert!(s.contains(&"no browser: restarted".to_string()), "{s:?}");
    z.write("four");
    z.until("four: Ok(Number(4))");

    // nobody needs it any more
    z.0.send(Command::Account { account: "page/a1".into(), cmd: AccountCommand::Logout });
    z.until("browser Idle");
    let log = std::fs::read_to_string(data.join("web.log")).unwrap();
    assert!(log.contains("page is gone"), "{log}");
    drop(z);
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn a_browser_that_isnt_there() {
    let data = data("none");
    let mut z = Zeux::start(&data, &["web"], false);
    z.until("no browser: the plugin “web” isn't installed");
    drop(z);
    // one it doesn't say it needs isn't there for it either
    let mut z = Zeux::start(&data, &[], true);
    z.until("no browser: the plugin “web” isn't installed");
    drop(z);
    let _ = std::fs::remove_dir_all(&data);
}
