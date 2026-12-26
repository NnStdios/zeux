//! The plugin as Zeux runs it, on a made-up IRC server: signed in to, talked through, thrown
//! off and back, killed and back, and there again after a restart.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use zeux_plugin::process::ProcessConnector;
use zeux_plugin::*;

/// The server's side of a connection, which the test speaks itself.
struct Peer(TcpStream, BufReader<TcpStream>);

impl Peer {
    fn say(&mut self, l: &str) {
        self.0.write_all(format!("{l}\r\n").as_bytes()).unwrap();
    }

    /// Reads up to a line that starts so.
    #[track_caller]
    fn hear(&mut self, start: &str) -> String {
        let mut seen = Vec::new();
        loop {
            let mut l = String::new();
            match self.1.read_line(&mut l) {
                Ok(n) if n > 0 => {}
                e => panic!("no {start:?} ({e:?}) in {seen:?}"),
            }
            if l.starts_with(start) {
                return l.trim_end().into();
            }
            seen.push(l);
        }
    }

    fn welcome(&mut self) {
        self.hear("NICK nn");
        self.say(":s CAP * LS :server-time");
        self.hear("CAP REQ");
        self.say(":s CAP nn ACK :server-time");
        self.hear("CAP END");
        self.say(":s 001 nn :hi");
        self.say(":s 005 nn NETWORK=Testnet :are supported");
        self.say(":s 422 nn :no motd");
        self.hear("JOIN #den");
        self.say(":nn!nn@h JOIN #den");
        self.say(":s 353 nn = #den :@ana nn");
        self.say(":s 366 nn #den :end");
    }
}

fn next(peers: &Receiver<Peer>) -> Peer {
    peers.recv_timeout(Duration::from_secs(20)).expect("it connects")
}

struct Zeux(Hub, VecDeque<Event>);

#[track_caller]
fn wait<T>(z: &mut Zeux, mut f: impl FnMut(Event) -> Option<T>) -> T {
    let mut seen = Vec::new();
    for _ in 0..800 {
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

fn connected(e: Event) -> Option<String> {
    match e {
        Event::Account(a) if a.status == Status::Connected => Some(a.id),
        _ => None,
    }
}

fn says(e: Event, what: &str) -> Option<()> {
    match e {
        Event::Timeline { messages, .. } => messages.iter().any(|m| m.text == what && !m.pending).then_some(()),
        _ => None,
    }
}

#[test]
fn on_a_network() {
    let listen = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listen.local_addr().unwrap().port();
    let (tx, peers) = channel();
    std::thread::spawn(move || {
        for s in listen.incoming().flatten() {
            s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
            if tx.send(Peer(s.try_clone().unwrap(), BufReader::new(s))).is_err() {
                return;
            }
        }
    });

    let data = std::env::temp_dir().join(format!("zeux-irc-test-{}", std::process::id()));
    let dir = manifest::plugins_dir(&data).join("irc");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("plugin.toml"), include_str!("../plugin.toml")).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_zeux-irc"), dir.join(format!("zeux-irc{}", std::env::consts::EXE_SUFFIX))).unwrap();
    let (found, bad) = manifest::find(&data);
    assert!(bad.is_empty(), "{bad:?}");
    let hub = || Zeux(Hub::start(Some(data.clone()), vec![Box::new(ProcessConnector::new(found[0].plugin(&data)))], vec![], || {}), VecDeque::new());
    let mut z = hub();

    // a sign-in the server turns down leaves nothing behind
    let login = || Command::Login(found[0].login(0, &[format!("irc://127.0.0.1:{port}"), "nn".into(), "".into(), "".into(), "#den".into()]).unwrap());
    z.0.send(login());
    let mut p = next(&peers);
    p.hear("NICK nn");
    p.say(":s 465 nn :go away");
    wait(&mut z, |e| matches!(e, Event::LoginFailed { error, .. } if error.contains("go away")).then_some(()));
    wait(&mut z, |e| matches!(e, Event::AccountGone(_)).then_some(()));
    assert!(saved_accounts(&data, "irc").is_empty());

    // nor does one given up while the server says nothing
    z.0.send(login());
    let mut p = next(&peers);
    p.hear("NICK nn");
    let account = wait(&mut z, |e| if let Event::LoginStarted { account } = e { Some(account) } else { None });
    z.0.send(Command::Account { account: account.clone(), cmd: AccountCommand::Logout });
    wait(&mut z, |e| match e {
        Event::LoggedIn { .. } | Event::Account(_) => panic!("it went on: {e:?}"),
        Event::AccountGone(a) => (a == account).then_some(()),
        _ => None,
    });
    assert!(saved_accounts(&data, "irc").is_empty());

    z.0.send(login());
    let mut p = next(&peers);
    p.welcome();
    let account = wait(&mut z, connected);
    let send = |z: &Zeux, cmd| z.0.send(Command::Account { account: account.clone(), cmd });
    send(&z, AccountCommand::Open { room: "#den".into(), read: true });
    send(&z, AccountCommand::Send { room: "#den".into(), text: "hello".into(), reply_to: None });
    assert_eq!(p.hear("PRIVMSG"), "PRIVMSG #den :hello");
    p.say(":ana!a@h PRIVMSG #den :hi nn");
    wait(&mut z, |e| says(e, "hi nn"));

    // the server goes: back by itself, in the channel, with what was said still there
    drop(p);
    let mut p = next(&peers);
    p.welcome();
    wait(&mut z, connected);
    p.say(":ana!a@h PRIVMSG #den :welcome back");
    wait(&mut z, |e| match e {
        Event::Timeline { messages, .. } => (messages.first()?.text == "hello" && messages.last()?.text == "welcome back").then_some(()),
        _ => None,
    });

    // the plugin itself is killed: started again, and signed in without asking
    #[cfg(unix)]
    {
        let me = std::process::id().to_string();
        assert!(std::process::Command::new("pkill").args(["-KILL", "-P", &me, "zeux-irc"]).status().unwrap().success());
        let mut p = next(&peers);
        p.welcome();
        assert_eq!(wait(&mut z, connected), account);
        drop(z);
        // Zeux closing says goodbye
        p.hear("QUIT");
        z = hub();
    }
    #[cfg(not(unix))]
    {
        drop(z);
        z = hub();
    }

    let mut p = next(&peers);
    p.welcome();
    assert_eq!(wait(&mut z, connected), account);
    z.0.send(Command::Account { account: account.clone(), cmd: AccountCommand::Logout });
    wait(&mut z, |e| matches!(e, Event::AccountGone(a) if a == account).then_some(()));
    assert!(saved_accounts(&data, "irc").is_empty());
    drop(z);
    let _ = std::fs::remove_dir_all(&data);
}
