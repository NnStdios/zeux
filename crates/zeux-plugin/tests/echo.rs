//! A plugin as Zeux runs it: examples/echo, found in a `plugins/` folder, started by the hub,
//! signed in to, written to, and back after a restart.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::Duration;

use zeux_core::process::ProcessConnector;
#[cfg(unix)]
use zeux_core::ProgramState;
use zeux_core::{AccountCommand, Command, Event, Hub, Status, manifest};

/// Cargo builds the examples for the tests, beside them.
fn built() -> PathBuf {
    let deps = std::env::current_exe().unwrap();
    deps.parent().and_then(Path::parent).unwrap().join("examples").join(format!("zeux-echo{}", std::env::consts::EXE_SUFFIX))
}

/// Zeux's side, with the events that came in and weren't looked at yet.
struct Zeux(Hub, VecDeque<Event>);

impl Zeux {
    fn send(&self, c: Command) {
        self.0.send(c);
    }
}

/// Waits for an event `f` takes something from.
#[track_caller]
fn wait<T>(z: &mut Zeux, mut f: impl FnMut(Event) -> Option<T>) -> T {
    let mut seen = Vec::new();
    for _ in 0..400 {
        z.1.extend(z.0.drain());
        while let Some(e) = z.1.pop_front() {
            seen.push(format!("{e:?}"));
            if let Some(t) = f(e) {
                return t;
            }
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    panic!("it didn't come; there was {seen:#?}");
}

#[test]
fn a_plugin_from_its_folder_to_a_chat() {
    let data = std::env::temp_dir().join(format!("zeux-echo-test-{}", std::process::id()));
    let dir = manifest::plugins_dir(&data).join("echo");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("plugin.toml"), include_str!("../examples/echo/plugin.toml")).unwrap();
    std::fs::copy(built(), dir.join(format!("zeux-echo{}", std::env::consts::EXE_SUFFIX))).unwrap();

    let (found, bad) = manifest::find(&data);
    assert!(bad.is_empty(), "{bad:?}");
    let m = &found[0];
    let hub = || Zeux(Hub::start(Some(data.clone()), vec![Box::new(ProcessConnector::new(m.plugin(&data)))], vec![], || {}), VecDeque::new());

    let mut h = hub();
    h.send(Command::Login(m.login(0, &["ana".into()]).unwrap()));
    let account = wait(&mut h, |e| match e {
        Event::LoggedIn { account } => Some(account),
        _ => None,
    });
    assert!(account.starts_with("echo/"), "{account}");
    let room = wait(&mut h, |e| match e {
        Event::Servers { servers, .. } => Some(servers[0].channels[0].id.clone()),
        _ => None,
    });
    h.send(Command::Account { account: account.clone(), cmd: AccountCommand::Send { room, text: "hello".into(), reply_to: None } });
    let said = wait(&mut h, |e| match e {
        Event::Timeline { messages, .. } => Some(messages.iter().map(|m| format!("{}: {}", m.sender, m.text)).collect::<Vec<_>>()),
        _ => None,
    });
    assert_eq!(said, ["ana: hello", "Echo: hello"]);
    drop(h);

    // Zeux starts again: the account is as it was, without signing in; then it signs out
    let mut h = hub();
    let (id, name) = wait(&mut h, |e| match e {
        Event::Account(a) if a.status == Status::Connected => Some((a.id, a.handle)),
        _ => None,
    });
    assert_eq!((id.as_str(), name.as_str()), (account.as_str(), "ana"));
    h.send(Command::Account { account: account.clone(), cmd: AccountCommand::Logout });
    wait(&mut h, |e| matches!(e, Event::AccountGone(a) if a == account).then_some(()));
    assert!(zeux_core::saved_accounts(&data, "echo").is_empty());
    drop(h);
    let _ = std::fs::remove_dir_all(&data);
}

/// Frozen from outside, as one that waits for something that never comes: Zeux notices, and what
/// you wrote to it meanwhile is said once it's back.
#[cfg(unix)]
#[test]
fn a_frozen_plugin_is_started_again() {
    let data = std::env::temp_dir().join(format!("zeux-frozen-test-{}", std::process::id()));
    let dir = manifest::plugins_dir(&data).join("echo");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("plugin.toml"), include_str!("../examples/echo/plugin.toml")).unwrap();
    let program = dir.join("zeux-echo");
    std::fs::copy(built(), &program).unwrap();
    let account = zeux_core::accounts_dir(&data).join("echo/a1");
    std::fs::create_dir_all(&account).unwrap();
    std::fs::write(account.join("name.txt"), "ana").unwrap();

    let mut plugin = manifest::find(&data).0[0].plugin(&data);
    plugin.ping = Duration::from_millis(300);
    let mut h = Zeux(Hub::start(Some(data.clone()), vec![Box::new(ProcessConnector::new(plugin))], vec![], || {}), VecDeque::new());
    let room = wait(&mut h, |e| match e {
        Event::Servers { servers, .. } => Some(servers[0].channels[0].id.clone()),
        _ => None,
    });
    let stop = std::process::Command::new("pkill").args(["-STOP", "-f"]).arg(&program).status().unwrap();
    assert!(stop.success());
    std::thread::sleep(Duration::from_millis(700));
    h.send(Command::Account { account: "echo/a1".into(), cmd: AccountCommand::Send { room, text: "hello".into(), reply_to: None } });
    let why = wait(&mut h, |e| match e {
        Event::Platform { state: ProgramState::Stopped { why, .. }, .. } => Some(why),
        _ => None,
    });
    assert!(why.contains("no answer"), "{why}");
    let said = wait(&mut h, |e| match e {
        Event::Timeline { messages, .. } => Some(messages.iter().map(|m| m.text.clone()).collect::<Vec<_>>()),
        _ => None,
    });
    assert_eq!(said, ["hello", "hello"]);
    drop(h);
    let _ = std::fs::remove_dir_all(&data);
}
