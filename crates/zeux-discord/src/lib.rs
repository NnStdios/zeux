//! Zeux: Discord in "low-risk mode" (docs/PLAN.md §7.3).
//!
//! Zeux behaves on the wire exactly like the official Discord desktop client and only does
//! what the user does by hand. Not getting the user's account banned comes first: when in
//! doubt, the more conservative choice.
//!
//! - [`profile`]: who Zeux says it is (User-Agent, super properties, headers).
//! - [`http`]: the HTTP/WebSocket client with Chrome's TLS and HTTP/2 fingerprint.
//! - [`safety`]: the local safety log in the account folder.
//!
//! Phase 0: nothing here connects to Discord yet. The first connection waits for the user's
//! go-ahead (Gate A: an alt account, a scratch profile).

use tokio::sync::mpsc;
use zeux_core::{AccountCommand, BoxFuture, Connector, Ctx, Event, Start};

pub mod http;
pub mod profile;
pub mod safety;

pub struct DiscordConnector;

impl Connector for DiscordConnector {
    fn protocol(&self) -> &'static str {
        "discord"
    }
    fn run(&self, ctx: Ctx, start: Start, rx: mpsc::UnboundedReceiver<AccountCommand>) -> BoxFuture {
        Box::pin(run(ctx, start, rx))
    }
}

async fn run(ctx: Ctx, start: Start, _rx: mpsc::UnboundedReceiver<AccountCommand>) {
    match start {
        Start::Login(_) => {
            ctx.send(Event::LoginFailed { protocol: "discord", error: "Discord sign-in isn't switched on in this build yet.".into() });
            ctx.forget();
        }
        // An account folder from a later build: leave it as it is, untouched and offline.
        Start::Restore => {}
    }
}
