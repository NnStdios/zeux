//! The plugin as Zeux runs it, on a made-up Stoat server: signed in to, talked through, thrown
//! off and back, there again after a restart, and signed out of.

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::{Message as Frame, WebSocket, accept};
use zeux_plugin::process::ProcessConnector;
use zeux_plugin::*;

const ME: &str = "01AAAAAAAAAAAAAAAAAAAAAAAA";
const ANA: &str = "01BBBBBBBBBBBBBBBBBBBBBBBB";
const DEN: &str = "01DDDDDDDDDDDDDDDDDDDDDDDD";
const OLD: &str = "01M0000000000000000000000A";
const NEW: &str = "01M0000000000000000000000B";
const MINE: &str = "01M0000000000000000000000C";
const TOKEN: &str = "s3ss10n-t0ken";

struct Asked {
    what: String,
    head: String,
    body: Vec<u8>,
}

impl Asked {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_default()
    }
}

type Peer = WebSocket<TcpStream>;

/// One request, answered; what was asked goes to the test.
fn answer(mut s: TcpStream, port: u16, seen: &Sender<Asked>, slow: &Mutex<bool>) {
    let (mut all, mut buf) = (Vec::new(), [0u8; 8192]);
    let head_end = loop {
        let n = s.read(&mut buf).unwrap_or(0);
        if n == 0 {
            return;
        }
        all.extend_from_slice(&buf[..n]);
        if let Some(i) = all.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
    };
    let head = String::from_utf8_lossy(&all[..head_end]).to_lowercase();
    let length: usize = head.lines().find_map(|l| l.strip_prefix("content-length:")).and_then(|l| l.trim().parse().ok()).unwrap_or(0);
    while all.len() < head_end + length {
        let n = s.read(&mut buf).unwrap_or(0);
        if n == 0 {
            return;
        }
        all.extend_from_slice(&buf[..n]);
    }
    let first = String::from_utf8_lossy(&all[..head_end]).lines().next().unwrap_or("").to_string();
    let what = first.trim_end_matches(" HTTP/1.1").to_string();
    let a = Asked { what: what.clone(), head, body: all[head_end..].to_vec() };
    let v = a.json();
    let signed = a.head.contains(&format!("x-session-token: {TOKEN}"));
    let path = what.split(['?']).next().unwrap_or("");
    let msg = |id: &str, author: &str, content: &str| json!({"_id": id, "channel": DEN, "author": author, "content": content, "edited": null});
    let (status, out) = match path {
        "GET /" => (200, json!({"stoat": "0", "ws": format!("ws://127.0.0.1:{port}/ws"), "features": {"autumn": {"url": format!("http://127.0.0.1:{port}/files")}, "january": {"url": format!("http://127.0.0.1:{port}/proxy")}}})),
        "POST /auth/session/login" if v["password"] == "right" => (200, json!({"result": "MFA", "ticket": "t", "allowed_methods": ["Totp"]})),
        "POST /auth/session/login" if v["mfa_ticket"] == "t" && v["mfa_response"]["totp_code"] == "123456" => (200, json!({"result": "Success", "token": TOKEN})),
        "POST /auth/session/login" => (401, json!({"type": "InvalidCredentials"})),
        _ if !signed => (401, json!({"type": "InvalidSession"})),
        "GET /users/@me" => (200, json!({"_id": ME, "username": "nn"})),
        p if p == format!("GET /channels/{DEN}/messages") => (200, json!({"messages": [msg(OLD, ANA, "welcome")], "users": [{"_id": ANA, "username": "ana", "discriminator": "0002", "online": true}]})),
        // the first one comes too soon
        p if p == format!("POST /channels/{DEN}/messages") => {
            if std::mem::take(&mut *slow.lock().unwrap()) {
                (429, json!({"retry_after": 50}))
            } else {
                let key = a.head.lines().find_map(|l| l.strip_prefix("idempotency-key: ")).unwrap_or("").to_uppercase();
                let mut m = msg(MINE, ME, v["content"].as_str().unwrap_or(""));
                m["nonce"] = json!(key);
                (200, m)
            }
        }
        p if p == format!("POST /channels/{DEN}/search") => (200, json!([msg(OLD, ANA, "welcome")])),
        "POST /files/attachments" => (200, json!({"id": "f1"})),
        p if p.contains("/members") => (200, json!({"members": [{"_id": {"server": "s", "user": ANA}, "nickname": "Ana M"}], "users": []})),
        _ => (204, Value::Null),
    };
    let body = if out.is_null() { String::new() } else { out.to_string() };
    let _ = seen.send(a);
    let _ = s.write_all(format!("HTTP/1.1 {status} x\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len()).as_bytes());
}

/// The server's side of a connection, up to where everything there is has been told.
#[track_caller]
fn welcome(peers: &Receiver<Peer>) -> Peer {
    let mut p = peers.recv_timeout(Duration::from_secs(20)).expect("it connects");
    let hello: Value = loop {
        if let Frame::Text(t) = p.read().unwrap() {
            break serde_json::from_str(&t).unwrap();
        }
    };
    assert_eq!((hello["type"].as_str(), hello["token"].as_str()), (Some("Authenticate"), Some(TOKEN)));
    say(&mut p, json!({"type": "Authenticated"}));
    say(&mut p, json!({"type": "Ready",
        "users": [{"_id": ME, "username": "nn", "discriminator": "0001", "relationship": "User", "online": true}],
        "servers": [{"_id": "s", "owner": ANA, "name": "Den", "channels": [DEN], "default_permissions": 7340032}],
        "channels": [{"_id": DEN, "channel_type": "TextChannel", "server": "s", "name": "general", "last_message_id": OLD, "description": null}],
        "members": [{"_id": {"server": "s", "user": ME}, "joined_at": "2020-01-01T00:00:00Z"}],
        "emojis": [], "channel_unreads": []}));
    p
}

fn say(p: &mut Peer, v: Value) {
    p.send(Frame::text(v.to_string())).unwrap();
}

/// Up to a request that starts so.
#[track_caller]
fn asked(seen: &Receiver<Asked>, start: &str) -> Asked {
    let mut before = Vec::new();
    loop {
        match seen.recv_timeout(Duration::from_secs(20)) {
            Ok(a) if a.what.starts_with(start) => return a,
            Ok(a) => before.push(a.what),
            Err(_) => panic!("no {start:?} in {before:#?}"),
        }
    }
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
        Event::Account(a) if a.status == Status::Connected && a.handle == "nn#0001" => Some(a.id),
        _ => None,
    }
}

/// The texts in the open chat, once these are what there is and none is on its way.
fn texts(e: Event, want: &[(&str, &str)]) -> Option<()> {
    match e {
        Event::Timeline { messages, .. } => {
            let have: Vec<(&str, &str)> = messages.iter().filter(|m| !m.pending).map(|m| (m.sender.as_str(), m.text.as_str())).collect();
            (have == want && messages.len() == want.len()).then_some(())
        }
        _ => None,
    }
}

#[test]
fn on_a_server() {
    let listen = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listen.local_addr().unwrap().port();
    let ((seen_tx, seen), (peer_tx, peers)) = (channel(), channel());
    let slow = Arc::new(Mutex::new(true));
    std::thread::spawn(move || {
        for s in listen.incoming().flatten() {
            let (seen, peers, slow) = (seen_tx.clone(), peer_tx.clone(), slow.clone());
            std::thread::spawn(move || {
                s.set_read_timeout(Some(Duration::from_secs(25))).unwrap();
                let mut first = [0u8; 7];
                while s.peek(&mut first).unwrap_or(7) < 7 {}
                if &first == b"GET /ws" {
                    if let Ok(p) = accept(s) {
                        let _ = peers.send(p);
                    }
                } else {
                    answer(s, port, &seen, &slow);
                }
            });
        }
    });

    let data = std::env::temp_dir().join(format!("zeux-stoat-test-{}", std::process::id()));
    let dir = manifest::plugins_dir(&data).join("stoat");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("plugin.toml"), include_str!("../plugin.toml")).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_zeux-stoat"), dir.join(format!("zeux-stoat{}", std::env::consts::EXE_SUFFIX))).unwrap();
    let (found, bad) = manifest::find(&data);
    assert!(bad.is_empty(), "{bad:?}");
    let hub = || Zeux(Hub::start(Some(data.clone()), vec![Box::new(ProcessConnector::new(found[0].plugin(&data)))], vec![], || {}), VecDeque::new());
    let mut z = hub();

    // a sign-in the server turns down, and one without its code, leave nothing behind
    let login = |password: &str, code: &str| Command::Login(found[0].login(0, &[format!("http://127.0.0.1:{port}"), "nn@example.org".into(), password.into(), code.into()]).unwrap());
    for (password, why) in [("wrong", "is wrong"), ("right", "fill in the code")] {
        z.0.send(login(password, ""));
        wait(&mut z, |e| matches!(e, Event::LoginFailed { error, .. } if error.contains(why)).then_some(()));
        wait(&mut z, |e| matches!(e, Event::AccountGone(_)).then_some(()));
    }
    assert!(saved_accounts(&data, "stoat").is_empty());

    z.0.send(login("right", "123 456"));
    let mut p = welcome(&peers);
    let account = wait(&mut z, connected);
    let folder = saved_accounts(&data, "stoat")[0].1.clone();
    wait(&mut z, |e| matches!(e, Event::Servers { servers, .. } if servers[0].channels[0].unread).then_some(()));
    let kept = std::fs::read_to_string(folder.join("account.toml")).unwrap();
    assert!(kept.contains(TOKEN) && !kept.contains("right") && !kept.contains("nn@example.org"));

    let send = |z: &Zeux, cmd| z.0.send(Command::Account { account: account.clone(), cmd });
    send(&z, AccountCommand::Open { room: DEN.into(), read: true });
    wait(&mut z, |e| texts(e, &[("ana", "welcome")]));
    asked(&seen, &format!("PUT /channels/{DEN}/ack/{OLD}"));
    // who is there: her name in the server comes with them
    wait(&mut z, |e| texts(e, &[("Ana M", "welcome")]));

    say(&mut p, json!({"type": "Message", "_id": NEW, "channel": DEN, "author": ANA, "content": format!("hi <@{ME}>"), "mentions": [ME]}));
    wait(&mut z, |e| texts(e, &[("Ana M", "welcome"), ("Ana M", "hi @nn")]));
    asked(&seen, &format!("PUT /channels/{DEN}/ack/{NEW}"));

    // sent once though the server first says it's too soon
    send(&z, AccountCommand::Send { room: DEN.into(), text: "hello @Ana M".into(), reply_to: Some(NEW.into()) });
    let first = asked(&seen, &format!("POST /channels/{DEN}/messages"));
    let again = asked(&seen, &format!("POST /channels/{DEN}/messages"));
    assert_eq!(first.body, again.body);
    let body = again.json();
    assert_eq!((body["content"].as_str(), body["replies"][0]["id"].as_str()), (Some(format!("hello <@{ANA}>").as_str()), Some(NEW)));
    wait(&mut z, |e| texts(e, &[("Ana M", "welcome"), ("Ana M", "hi @nn"), ("nn", "hello @Ana M")]));

    // (Windows has no quotes in names)
    let (name, sent) = if cfg!(windows) { ("cat 1.txt", "cat 1.txt") } else { ("cat \"1\".txt", "cat %221%22.txt") };
    let file = data.join(name);
    std::fs::write(&file, "meow").unwrap();
    send(&z, AccountCommand::SendFile { room: DEN.into(), path: file.to_string_lossy().into(), reply_to: None });
    let up = asked(&seen, "POST /files/attachments");
    let form = String::from_utf8_lossy(&up.body).to_string();
    assert!(form.contains("\r\n\r\nmeow\r\n--") && form.contains(&format!("filename=\"{sent}\"")), "{form}");
    assert_eq!(asked(&seen, &format!("POST /channels/{DEN}/messages")).json()["attachments"], json!(["f1"]));

    // a voice message is a sound file there
    send(&z, AccountCommand::SendVoice { room: DEN.into(), file: b"OggS".to_vec(), duration_ms: 1500, waveform: vec![0.5], reply_to: None });
    let form = String::from_utf8_lossy(&asked(&seen, "POST /files/attachments").body).to_string();
    assert!(form.contains("\r\n\r\nOggS\r\n--") && form.contains("filename=\"voice-message.ogg\"") && form.contains("audio/ogg"), "{form}");
    assert_eq!(asked(&seen, &format!("POST /channels/{DEN}/messages")).json()["attachments"], json!(["f1"]));

    let query = search::Search::parse("welcome from:ana").unwrap();
    send(&z, AccountCommand::Search { room: DEN.into(), query, id: 7, from: String::new() });
    wait(&mut z, |e| matches!(e, Event::Found { id: 7, messages, done: true, .. } if messages.len() == 1).then_some(()));
    assert_eq!(asked(&seen, &format!("POST /channels/{DEN}/search")).json()["query"], "\"welcome\"");

    send(&z, AccountCommand::Typing { room: DEN.into(), typing: true });
    loop {
        if let Frame::Text(t) = p.read().unwrap() {
            let v: Value = serde_json::from_str(&t).unwrap();
            if v["type"] == "BeginTyping" {
                assert_eq!(v["channel"], DEN);
                break;
            }
        }
    }

    // the connection drops: it comes back by itself, and the open chat with it
    drop(p);
    wait(&mut z, |e| matches!(e, Event::Account(a) if matches!(a.status, Status::Offline(_))).then_some(()));
    let p = welcome(&peers);
    wait(&mut z, connected);
    wait(&mut z, |e| texts(e, &[("Ana M", "welcome")]));

    // Zeux is closed and started again
    drop(z);
    drop(p);
    let mut z = hub();
    let mut p = welcome(&peers);
    assert_eq!(wait(&mut z, connected), account);

    // the session is ended elsewhere: it says so, and doesn't try again
    say(&mut p, json!({"type": "Logout"}));
    wait(&mut z, |e| matches!(e, Event::Account(a) if matches!(&a.status, Status::Offline(w) if w.contains("signed out"))).then_some(()));
    assert!(peers.recv_timeout(Duration::from_secs(4)).is_err());

    z.0.send(Command::Account { account: account.clone(), cmd: AccountCommand::Logout });
    wait(&mut z, |e| matches!(e, Event::AccountGone(_)).then_some(()));
    asked(&seen, "POST /auth/session/logout");
    assert!(!folder.exists());
    drop(z);
    let _ = std::fs::remove_dir_all(&data);
}
