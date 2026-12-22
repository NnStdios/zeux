//! The smallest whole plugin: an account is a name, with one server, a room that says back what
//! you write, and a voice channel where you hear yourself a second later. `cargo build --example zeux-echo -p zeux-plugin`, then see plugin.toml.

use std::collections::VecDeque;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::time::Instant;
use zeux_plugin::*;

const ROOM: &str = "echo";
const BOOTH: &str = "booth";
/// How much later you hear yourself.
const LATER: Duration = Duration::from_secs(1);

struct Echo;

impl Connector for Echo {
    fn protocol(&self) -> &'static str {
        "echo"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities { name: "Echo".into(), replies: true, voice: true, ..Default::default() }
    }

    fn run(&self, ctx: Ctx, start: Start, rx: Commands) -> BoxFuture {
        Box::pin(run(ctx, start, rx))
    }
}

async fn run(ctx: Ctx, start: Start, mut rx: Commands) {
    let file = ctx.dir.join("name.txt");
    let name = match start {
        Start::Restore => std::fs::read_to_string(&file).unwrap_or_default(),
        Start::Login(LoginRequest::Plugin { fields, .. }) => {
            let name = fields.get("name").map(|s| s.0.clone()).unwrap_or_default();
            if let Err(e) = std::fs::write(&file, &name) {
                ctx.send(Event::LoginFailed { protocol: "echo", error: e.to_string() });
                return ctx.forget();
            }
            ctx.send(Event::LoggedIn { account: ctx.id.clone() });
            name
        }
        Start::Login(_) => {
            ctx.send(Event::LoginFailed { protocol: "echo", error: "not an Echo sign-in".into() });
            return ctx.forget();
        }
    };
    let account = |on: bool| {
        ctx.send(Event::Account(AccountInfo {
            id: ctx.id.clone(),
            protocol: "echo",
            handle: name.clone(),
            display_name: name.clone(),
            avatar: String::new(),
            server: "here".into(),
            status: if on { Status::Connected } else { Status::Offline("turned off".into()) },
            note: String::new(),
            off: !on,
        }))
    };
    account(true);
    let room = ChannelInfo { id: ROOM.into(), name: "echo".into(), topic: "Says back what you write".into(), ..Default::default() };
    // who is in the voice channel: the echo, and you once you've joined
    let show_rooms = |me: Option<(bool, bool)>| {
        let mut users = vec![VoiceUserInfo { id: "echo".into(), name: "Echo".into(), ..Default::default() }];
        users.extend(me.map(|(muted, deafened)| VoiceUserInfo { id: "me".into(), name: name.clone(), muted, deafened, is_me: true, ..Default::default() }));
        let booth = ChannelInfo { id: BOOTH.into(), name: "Hear yourself".into(), kind: ChannelKind::Voice, users, ..Default::default() };
        ctx.send(Event::Servers {
            account: ctx.id.clone(),
            servers: vec![ServerInfo { id: "here".into(), name: "Echo".into(), channels: vec![room.clone(), booth], ..Default::default() }],
            dms: vec![],
        });
    };
    let voice = |on: bool, error: &str| ctx.send(Event::Voice { account: ctx.id.clone(), status: VoiceStatus { on, error: error.into(), ..Default::default() } });
    show_rooms(None);

    let mut messages: Vec<MessageInfo> = Vec::new();
    let show = |messages: &[MessageInfo]| ctx.send(Event::Timeline { account: ctx.id.clone(), room: ROOM.into(), messages: messages.to_vec(), at_start: true });
    let mut call: Option<voice::Call> = None;
    let mut state = (false, false);
    // what you said, waiting to be said back: when, its place in time, the packet
    let mut tape: VecDeque<(Instant, u64, Vec<u8>, bool)> = VecDeque::new();
    let mut seq = 0;
    loop {
        let due = tape.front().map(|t| t.0);
        let cmd = tokio::select! {
            cmd = rx.recv() => cmd,
            mic = async { call.as_mut().unwrap().next().await }, if call.is_some() => {
                if let Some((opus, last)) = mic {
                    tape.push_back((Instant::now() + LATER, seq, opus, last));
                    seq += 2; // 20 ms
                } else if let Some(c) = call.take() {
                    voice(false, c.why());
                    show_rooms(None);
                }
                continue;
            }
            _ = tokio::time::sleep_until(due.unwrap_or_else(Instant::now)), if due.is_some() => {
                if let (Some((_, seq, opus, last)), Some(c)) = (tape.pop_front(), &call) {
                    c.hear("echo", seq, &opus, last);
                }
                continue;
            }
        };
        let Some(cmd) = cmd else { return };
        match cmd {
            AccountCommand::Voice { on: true } if call.is_none() => match ctx.call(48_000).await {
                Ok(mut c) => {
                    // (their volume is kept by their name)
                    c.person("echo", "Echo");
                    call = Some(c);
                    voice(true, "");
                    show_rooms(Some(state));
                }
                Err(e) => voice(false, &e),
            },
            AccountCommand::Voice { on: false } => {
                call = None;
                tape.clear();
                voice(false, "");
                show_rooms(None);
            }
            // (Zeux mutes you by itself: this is for others to see)
            AccountCommand::SelfState { mute, deaf } => {
                state = (mute, deaf);
                if call.is_some() {
                    show_rooms(Some(state));
                }
            }
            AccountCommand::Open { room, .. } if room == ROOM => show(&messages),
            AccountCommand::Send { room, text, .. } if room == ROOM => {
                let id = messages.len();
                let ts_ms = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or(Duration::ZERO).as_millis() as u64;
                let mine = MessageInfo { id: id.to_string(), sender: name.clone(), sender_id: name.clone(), text: text.clone(), ts_ms, own: true, ..Default::default() };
                let back = MessageInfo { id: (id + 1).to_string(), sender: "Echo".into(), sender_id: "echo".into(), text, ts_ms, ..Default::default() };
                messages.extend([mine, back]);
                show(&messages);
            }
            AccountCommand::Connect { on, .. } => account(on),
            AccountCommand::Logout => return ctx.forget(),
            _ => {}
        }
    }
}

fn main() {
    serve(Echo)
}
