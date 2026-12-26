//! The plugin as Zeux runs it, on a made-up Fluxer server: signed in to with a code, talked
//! through, thrown off and taken up again, there again after a restart, and signed out of.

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

const ME: &str = "100";
const ANA: &str = "200";
const GUILD: &str = "1000";
const DEN: &str = "2000";
const OLD: &str = "1300000000000000001";
const NEW: &str = "1300000000000000002";
const MINE: &str = "1300000000000000003";
const LATER: &str = "1300000000000000004";
const FILE: &str = "1300000000000000005";
const TOKEN: &str = "flx_s3ss10n";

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
fn answer(mut s: TcpStream, port: u16, seen: &Sender<Asked>, left: &Mutex<(bool, u32)>) {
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
    let head = String::from_utf8_lossy(&all[..head_end]).to_string();
    let length: usize = head.lines().find_map(|l| l.to_lowercase().strip_prefix("content-length:").map(str::to_string)).and_then(|l| l.trim().parse().ok()).unwrap_or(0);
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
    let signed = a.head.contains(&format!("authorization: {TOKEN}\r\n"));
    let path = what.split(['?']).next().unwrap_or("");
    let here = format!("http://127.0.0.1:{port}");
    let (status, out) = match path {
        // told by another address
        "GET /.well-known/fluxer" => (308, Value::Null),
        "GET /found" => (200, json!({"endpoints": {"api_public": format!("{here}/api"), "gateway": format!("ws://127.0.0.1:{port}/ws"), "media": format!("{here}/media")}, "features": {"presigned_attachment_uploads": true}})),
        // (it takes no session: an upload's address is its key)
        "PUT /up/1" => (200, Value::Null),
        "POST /api/v1/auth/handoff/initiate" => (200, json!({"code": "ABCDEF123456", "poll_secret": "sesame", "expires_at": "2099-01-01T00:00:00.000Z"})),
        // the second time it's asked, someone has entered the code; and before, turned it down
        "POST /api/v1/auth/handoff/ABCDEF123456/status" if v["poll_secret"] == "sesame" => {
            let mut left = left.lock().unwrap();
            left.1 += 1;
            match left.1 {
                1 => (200, json!({"status": "denied"})),
                2 => (200, json!({"status": "pending"})),
                _ => (200, json!({"status": "completed", "token": TOKEN, "user_id": ME})),
            }
        }
        _ if !signed => (401, json!({"code": "UNAUTHORIZED", "message": "Unauthorized."})),
        p if p == format!("GET /api/v1/channels/{DEN}/messages") => (200, json!([msg(OLD, ANA, "welcome")])),
        // the first one comes too soon
        p if p == format!("POST /api/v1/channels/{DEN}/messages") => {
            if std::mem::take(&mut left.lock().unwrap().0) {
                (429, json!({"code": "RATE_LIMITED", "retry_after": 0.05, "global": false}))
            } else {
                let mut m = msg(if v["attachments"].is_array() { FILE } else { MINE }, ME, v["content"].as_str().unwrap_or(""));
                m["nonce"] = v["nonce"].clone();
                if v["attachments"].is_array() {
                    m["attachments"] = json!([{"id": "7", "filename": v["attachments"][0]["filename"], "content_type": "text/plain", "size": 4, "url": format!("{here}/media/attachments/7")}]);
                }
                (200, m)
            }
        }
        p if p == format!("POST /api/v1/channels/{DEN}/attachments") => (200, json!({"attachments": [{"id": 0, "filename": "x", "upload_filename": "key-1", "file_size": 4, "content_type": "text/plain", "upload_mode": "singlepart", "upload_url": format!("{here}/up/1")}]})),
        "POST /api/v1/search/messages" => (200, json!({"messages": [msg(OLD, ANA, "welcome")], "total": 1})),
        _ => (204, Value::Null),
    };
    let body = if out.is_null() { String::new() } else { out.to_string() };
    let _ = seen.send(a);
    let _ = s.write_all(format!("HTTP/1.1 {status} x\r\ncontent-type: application/json\r\nlocation: /found\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len()).as_bytes());
}

fn msg(id: &str, author: &str, content: &str) -> Value {
    json!({"id": id, "channel_id": DEN, "author": {"id": author, "username": if author == ME { "nn" } else { "ana" }, "discriminator": if author == ME { "0001" } else { "0002" }, "global_name": null}, "type": 0, "content": content, "edited_timestamp": null})
}

/// What the plugin says next with this number.
#[track_caller]
fn told(p: &mut Peer, op: u64) -> Value {
    loop {
        if let Frame::Text(t) = p.read().expect("it says something") {
            let v: Value = serde_json::from_str(&t).unwrap();
            if v["op"] == op {
                return v["d"].clone();
            }
        }
    }
}

fn say(p: &mut Peer, v: Value) {
    p.send(Frame::text(v.to_string())).unwrap();
}

fn event(p: &mut Peer, s: u64, name: &str, d: Value) {
    say(p, json!({"op": 0, "s": s, "t": name, "d": d}));
}

#[track_caller]
fn hello(peers: &Receiver<Peer>) -> Peer {
    let mut p = peers.recv_timeout(Duration::from_secs(20)).expect("it connects");
    say(&mut p, json!({"op": 10, "d": {"heartbeat_interval": 4000}}));
    p
}

/// The server's side of a connection, up to where everything there is has been told.
#[track_caller]
fn welcome(peers: &Receiver<Peer>) -> Peer {
    let mut p = hello(peers);
    let me = told(&mut p, 2);
    assert_eq!((me["token"].as_str(), me["properties"]["browser"].as_str()), (Some(TOKEN), Some("Zeux")));
    event(&mut p, 1, "READY", json!({"session_id": "s1", "user": {"id": ME, "username": "nn", "discriminator": "0001", "global_name": null},
        "guilds": [{"id": GUILD, "properties": {"id": GUILD, "name": "Den", "owner_id": ANA}, "roles": [{"id": GUILD, "name": "@everyone", "permissions": "66560"}],
            "channels": [{"id": DEN, "type": 0, "name": "general", "topic": null, "last_message_id": OLD}], "emojis": [],
            "members": [{"user": {"id": ME}, "nick": null, "roles": [], "joined_at": "2020-01-01T00:00:00Z"}], "member_count": 2}],
        "private_channels": [], "relationships": [], "users": [], "read_states": [], "user_settings": null, "user_guild_settings": [], "presences": []}));
    p
}

/// Up to a request that starts so (`$` at its end: and has no more).
#[track_caller]
fn asked(seen: &Receiver<Asked>, start: &str) -> Asked {
    let mut before = Vec::new();
    loop {
        match seen.recv_timeout(Duration::from_secs(20)) {
            Ok(a) if (a.what.starts_with(start) || start.strip_suffix('$') == Some(&a.what)) => return a,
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
    let left = Arc::new(Mutex::new((true, 0)));
    std::thread::spawn(move || {
        for s in listen.incoming().flatten() {
            let (seen, peers, left) = (seen_tx.clone(), peer_tx.clone(), left.clone());
            std::thread::spawn(move || {
                s.set_read_timeout(Some(Duration::from_secs(25))).unwrap();
                let mut first = [0u8; 7];
                while s.peek(&mut first).unwrap_or(7) < 7 {}
                if &first == b"GET /ws" {
                    if let Ok(p) = accept(s) {
                        let _ = peers.send(p);
                    }
                } else {
                    answer(s, port, &seen, &left);
                }
            });
        }
    });

    let data = std::env::temp_dir().join(format!("zeux-fluxer-test-{}", std::process::id()));
    let dir = manifest::plugins_dir(&data).join("fluxer");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("plugin.toml"), include_str!("../plugin.toml")).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_zeux-fluxer"), dir.join(format!("zeux-fluxer{}", std::env::consts::EXE_SUFFIX))).unwrap();
    let (found, bad) = manifest::find(&data);
    assert!(bad.is_empty(), "{bad:?}");
    let hub = || Zeux(Hub::start(Some(data.clone()), vec![Box::new(ProcessConnector::new(found[0].plugin(&data)))], vec![], || {}), VecDeque::new());
    let mut z = hub();

    // a sign-in that's turned down leaves nothing behind
    let login = || Command::Login(found[0].login(0, &[format!("http://127.0.0.1:{port}")]).unwrap());
    let code = |e: Event| matches!(e, Event::LoginProgress { step: LoginStep::Code { code, .. }, .. } if code == "ABCDEF123456").then_some(());
    z.0.send(login());
    wait(&mut z, code);
    wait(&mut z, |e| matches!(e, Event::LoginFailed { error, .. } if error.contains("turned down")).then_some(()));
    wait(&mut z, |e| matches!(e, Event::AccountGone(_)).then_some(()));
    assert!(saved_accounts(&data, "fluxer").is_empty());

    z.0.send(login());
    wait(&mut z, code);
    let mut p = welcome(&peers);
    let account = wait(&mut z, connected);
    let folder = saved_accounts(&data, "fluxer")[0].1.clone();
    wait(&mut z, |e| matches!(e, Event::Servers { servers, .. } if servers[0].channels[0].unread).then_some(()));

    let send = |z: &Zeux, cmd| z.0.send(Command::Account { account: account.clone(), cmd });
    send(&z, AccountCommand::Open { room: DEN.into(), read: true });
    wait(&mut z, |e| texts(e, &[("ana", "welcome")]));
    asked(&seen, &format!("POST /api/v1/channels/{DEN}/messages/{OLD}/ack"));
    // its server is followed from now on, and her name in it is asked for
    assert_eq!(told(&mut p, 14)["subscriptions"][GUILD], json!({"active": true, "typing": true, "member_list_channels": {DEN: [[0, 99]]}}));
    assert_eq!(told(&mut p, 8), json!({"guild_id": GUILD, "user_ids": [ANA]}));
    event(&mut p, 2, "GUILD_MEMBERS_CHUNK", json!({"guild_id": GUILD, "members": [{"user": {"id": ANA, "username": "ana", "discriminator": "0002"}, "nick": "Ana M", "roles": []}], "chunk_index": 0, "chunk_count": 1}));
    wait(&mut z, |e| texts(e, &[("Ana M", "welcome")]));

    let mut new = msg(NEW, ANA, &format!("hi <@{ME}>"));
    new["mentions"] = json!([{"id": ME, "username": "nn", "discriminator": "0001"}]);
    event(&mut p, 3, "MESSAGE_CREATE", new);
    wait(&mut z, |e| texts(e, &[("Ana M", "welcome"), ("Ana M", "hi @nn")]));
    asked(&seen, &format!("POST /api/v1/channels/{DEN}/messages/{NEW}/ack"));

    // sent once though the server first says it's too soon
    let posts = format!("POST /api/v1/channels/{DEN}/messages$");
    send(&z, AccountCommand::Send { room: DEN.into(), text: "hello @Ana M".into(), reply_to: Some(NEW.into()) });
    let (first, again) = (asked(&seen, &posts), asked(&seen, &posts));
    assert_eq!(first.body, again.body);
    let body = again.json();
    assert_eq!((body["content"].as_str(), body["message_reference"]["message_id"].as_str()), (Some(format!("hello <@{ANA}>").as_str()), Some(NEW)));
    wait(&mut z, |e| texts(e, &[("Ana M", "welcome"), ("Ana M", "hi @nn"), ("nn", "hello @Ana M")]));

    // a file goes up first, without the session, and then by its key in a message
    // (Windows has no quotes in names)
    let file = data.join(if cfg!(windows) { "cat 1.txt" } else { "cat \"1\".txt" });
    std::fs::write(&file, "meow").unwrap();
    send(&z, AccountCommand::SendFile { room: DEN.into(), path: file.to_string_lossy().into(), reply_to: None });
    let up = asked(&seen, "PUT /up/1");
    assert!(up.body == b"meow" && !up.head.contains(TOKEN), "{}", up.head);
    let sent = asked(&seen, &posts).json();
    assert_eq!((&sent["attachments"][0]["upload_filename"], &sent["attachments"][0]["file_size"]), (&json!("key-1"), &json!(4)));
    wait(&mut z, |e| matches!(e, Event::Timeline { messages, .. } if messages.last().is_some_and(|m| m.id == FILE && !m.pending)).then_some(()));

    // a voice message, with how long it is and its shape
    send(&z, AccountCommand::SendVoice { room: DEN.into(), file: b"OggS".to_vec(), duration_ms: 1500, waveform: vec![0.0, 1.0], reply_to: None });
    assert_eq!(asked(&seen, "PUT /up/1").body, b"OggS");
    let sent = asked(&seen, &posts).json();
    assert_eq!((&sent["flags"], &sent["attachments"][0]["duration"], &sent["attachments"][0]["waveform"]), (&json!(8192), &json!(2), &json!("AP8=")));

    let query = search::Search::parse("welcome from:ana").unwrap();
    send(&z, AccountCommand::Search { room: DEN.into(), query, id: 7, from: String::new() });
    wait(&mut z, |e| matches!(e, Event::Found { id: 7, messages, done: true, .. } if messages.len() == 1).then_some(()));
    let body = asked(&seen, "POST /api/v1/search/messages").json();
    assert_eq!((&body["content"], &body["context_channel_id"]), (&json!("welcome"), &json!(DEN)));

    send(&z, AccountCommand::Typing { room: DEN.into(), typing: true });
    asked(&seen, &format!("POST /api/v1/channels/{DEN}/typing"));
    // it says that it's here, and what it has seen
    while told(&mut p, 1) != json!(3) {}
    say(&mut p, json!({"op": 11}));

    // the connection drops: the session is taken up again, and what was missed comes
    drop(p);
    wait(&mut z, |e| matches!(e, Event::Account(a) if matches!(a.status, Status::Offline(_))).then_some(()));
    let mut p = hello(&peers);
    assert_eq!(told(&mut p, 6), json!({"token": TOKEN, "session_id": "s1", "seq": 3}));
    event(&mut p, 4, "MESSAGE_CREATE", msg(LATER, ANA, "missed me?"));
    event(&mut p, 4, "RESUMED", json!({}));
    wait(&mut z, connected);
    wait(&mut z, |e| matches!(e, Event::Timeline { messages, .. } if messages.iter().any(|m| m.text == "missed me?") && messages.len() == 5).then_some(()));

    // it can't be: everything from the start
    say(&mut p, json!({"op": 9, "d": false}));
    let p = welcome(&peers);
    wait(&mut z, connected);

    // Zeux is closed and started again
    drop(z);
    drop(p);
    let mut z = hub();
    let mut p = welcome(&peers);
    assert_eq!(wait(&mut z, connected), account);

    // the session is ended elsewhere: it says so, and doesn't try again
    use tokio_tungstenite::tungstenite::protocol::CloseFrame;
    p.close(Some(CloseFrame { code: 4004.into(), reason: "Invalid token".into() })).unwrap();
    wait(&mut z, |e| matches!(e, Event::Account(a) if matches!(&a.status, Status::Offline(w) if w.contains("signed out"))).then_some(()));
    assert!(peers.recv_timeout(Duration::from_secs(4)).is_err());

    z.0.send(Command::Account { account: account.clone(), cmd: AccountCommand::Logout });
    wait(&mut z, |e| matches!(e, Event::AccountGone(_)).then_some(()));
    asked(&seen, "POST /api/v1/auth/logout");
    assert!(!folder.exists());
    drop(z);
    let _ = std::fs::remove_dir_all(&data);
}
