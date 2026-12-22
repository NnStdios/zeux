//! The smallest whole plugin: an account is a name, with one server and one room, which says
//! back what you write. `cargo build --example zeux-echo -p zeux-plugin`, then see plugin.toml.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use zeux_plugin::*;

const ROOM: &str = "echo";

struct Echo;

impl Connector for Echo {
    fn protocol(&self) -> &'static str {
        "echo"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities { name: "Echo".into(), replies: true, ..Default::default() }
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
    ctx.send(Event::Servers {
        account: ctx.id.clone(),
        servers: vec![ServerInfo { id: "here".into(), name: "Echo".into(), channels: vec![room], ..Default::default() }],
        dms: vec![],
    });

    let mut messages: Vec<MessageInfo> = Vec::new();
    let show = |messages: &[MessageInfo]| ctx.send(Event::Timeline { account: ctx.id.clone(), room: ROOM.into(), messages: messages.to_vec(), at_start: true });
    while let Some(cmd) = rx.recv().await {
        match cmd {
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
