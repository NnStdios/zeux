//! Zeux: Discord in "low-risk mode" (docs/PLAN.md §7.3).
//!
//! Zeux behaves on the wire exactly like the official Discord desktop client and only does
//! what the user does by hand. Not getting the user's account banned comes first: when in
//! doubt, the more conservative choice.
//!
//! - [`profile`]: who Zeux says it is (User-Agent, super properties, headers).
//! - [`http`]: the HTTP/WebSocket client with Chrome's TLS and HTTP/2 fingerprint.
//! - [`build_number`]: the web app's current build number, read from discord.com.
//! - [`rest`]: the one way to the REST API (rate limits, stops, the safety log).
//! - [`remote_auth`]: signing in with a QR code.
//! - [`store`]: the token and the account's names in its folder.
//! - [`safety`]: the local safety log in the account folder.
//! - [`gateway`]: the gateway connection (zlib stream, Identify/Resume, heartbeats).
//! - [`model`]: READY and the events after it → servers, channels, DMs, messages.
//! - [`cdn`]: avatars, server icons and attachments from Discord's CDN.
//! - [`account`]: a signed-in account at work: the gateway and the user's commands.
//!
//! Signing in (QR code, or a token the user pastes) and out, reading (phases 1–3), and
//! writing (Phase 4), which stays off until the user turns it on in Settings after the
//! read-only trial (Gate B): [`set_writing`].

use std::sync::{Arc, OnceLock};
use tokio::sync::mpsc;
use zeux_core::{AccountCommand, AccountInfo, BoxFuture, Connector, Ctx, Event, LoginRequest, Secret, Start, Status};

pub mod account;
pub mod build_number;
pub mod cdn;
pub mod gateway;
pub mod http;
pub mod model;
pub mod profile;
pub mod remote_auth;
pub mod rest;
pub mod safety;
pub mod store;

use profile::{Build, Host, ORIGIN, Profile};
use rest::{Rest, RestError};
use safety::SafetyLog;
use store::SavedUser;

/// Whether the user allows writing from Zeux (Settings → Write to Discord). Off by default.
static WRITING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The user turned writing on or off (and at start, from the saved setting).
pub fn set_writing(on: bool) {
    WRITING.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub(crate) fn writing() -> bool {
    WRITING.load(std::sync::atomic::Ordering::Relaxed)
}

pub struct DiscordConnector;

impl Connector for DiscordConnector {
    fn protocol(&self) -> &'static str {
        "discord"
    }
    fn run(&self, ctx: Ctx, start: Start, rx: mpsc::UnboundedReceiver<AccountCommand>) -> BoxFuture {
        Box::pin(run(ctx, start, rx))
    }
}

async fn run(ctx: Ctx, start: Start, mut rx: mpsc::UnboundedReceiver<AccountCommand>) {
    let log = Arc::new(SafetyLog::new(&ctx.dir));
    match start {
        Start::Login(LoginRequest::DiscordQr) => login(ctx, None, rx, log).await,
        Start::Login(LoginRequest::DiscordToken { token }) => login(ctx, Some(token), rx, log).await,
        Start::Login(_) => {
            ctx.send(Event::LoginFailed { protocol: "discord", error: "not a Discord sign-in".into() });
            ctx.forget();
        }
        Start::Restore => {
            let user = store::load_user(&ctx.dir);
            let (Some(me), Some(token)) = (user.clone(), store::load_token(&ctx.dir)) else {
                let status = Status::Offline("This account's sign-in is missing. Remove it and add it again.".into());
                ctx.send(Event::Account(account_info(&ctx, user.as_ref(), status)));
                return idle(&ctx, None, &mut rx, &log).await;
            };
            ctx.send(Event::Account(account_info(&ctx, Some(&me), Status::Connecting)));
            match connect_rest(&ctx, &log).await {
                Ok(rest) => account::run(ctx, Arc::new(rest), token, me, rx, log).await,
                Err(e) => {
                    ctx.send(Event::Account(account_info(&ctx, Some(&me), Status::Offline(e))));
                    idle(&ctx, None, &mut rx, &log).await;
                }
            }
        }
    }
}

/// One Zeux start is one launch of the client: the same launch id for every account.
fn launch_profile(build: Build, host: Host) -> Profile {
    static LAUNCH: OnceLock<(String, String)> = OnceLock::new();
    let mut p = Profile::new(build, host);
    let (id, sig) = LAUNCH.get_or_init(|| (p.launch_id.clone(), p.launch_signature.clone()));
    p.launch_id = id.clone();
    p.launch_signature = sig.clone();
    p
}

/// The REST side of an account, with the current build number (read from discord.com once
/// per start). Err: why it can't, for the user.
async fn connect_rest(ctx: &Ctx, log: &Arc<SafetyLog>) -> Result<Rest, String> {
    let host = Host::detect();
    let probe = launch_profile(Build::stable(0), host);
    let client = http::client(&probe).map_err(|e| format!("couldn't set up the connection ({e})"))?;
    let cache = ctx.dir.parent().unwrap_or(&ctx.dir).to_path_buf();
    let n = build_number::current(&client, &probe, &cache, log)
        .await
        .ok_or("Couldn't read Discord's current version from discord.com, and none is saved yet. Check the connection and restart Zeux to try again.")?;
    let mut profile = probe;
    profile.build.client_build_number = n;
    Ok(Rest::new(client, profile, log.clone()))
}

fn fail(ctx: &Ctx, error: String) {
    ctx.send(Event::LoginFailed { protocol: "discord", error });
    store::delete_token(&ctx.dir);
    ctx.forget();
}

async fn login(ctx: Ctx, pasted: Option<Secret>, mut rx: mpsc::UnboundedReceiver<AccountCommand>, log: Arc<SafetyLog>) {
    let pasted = match pasted.map(|t| clean_token(&t.0)) {
        Some(Err(e)) => return fail(&ctx, e.into()),
        Some(Ok(t)) => Some(t),
        None => None,
    };
    let rest = match connect_rest(&ctx, &log).await {
        Ok(r) => r,
        Err(e) => return fail(&ctx, e),
    };
    let from_qr = pasted.is_none();
    let token = match pasted {
        Some(t) => t,
        None => match remote_auth::sign_in(&ctx, &rest, &log, &mut rx).await {
            remote_auth::Outcome::Token(t) => t,
            remote_auth::Outcome::Failed(e) => return fail(&ctx, e),
            remote_auth::Outcome::Cancelled => {
                log.note("sign-in cancelled");
                return ctx.forget();
            }
        },
    };
    rest.set_token(Some(token.clone()));
    let me = match rest.get("/users/@me", &format!("{ORIGIN}/channels/@me")).await {
        Ok(v) => SavedUser::from_json(&v),
        Err(RestError::Stop(_)) if !from_qr && rest.stopped().is_some_and(|w| w.contains("(401)")) => {
            return fail(&ctx, "Discord didn't accept that token. Copy it again from your signed-in Discord, or use the QR code.".into());
        }
        Err(e) => return fail(&ctx, e.to_string()),
    };
    let Some(me) = me else { return fail(&ctx, "Discord's answer about the account couldn't be read.".into()) };
    if let Err(e) = store::save_token(&ctx.dir, &token).and_then(|_| store::save_user(&ctx.dir, &me)) {
        return fail(&ctx, format!("couldn't save the sign-in ({e})"));
    }
    log.note(if from_qr { "signed in (QR)" } else { "signed in (token)" });
    ctx.send(Event::Account(account_info(&ctx, Some(&me), Status::Connecting)));
    ctx.send(Event::LoggedIn { account: ctx.id.clone() });
    account::run(ctx, Arc::new(rest), token, me, rx, log).await;
}

/// Waits for the user's commands while the account can't connect: only signing out.
async fn idle(ctx: &Ctx, mut rest: Option<Arc<Rest>>, rx: &mut mpsc::UnboundedReceiver<AccountCommand>, log: &Arc<SafetyLog>) {
    while let Some(cmd) = rx.recv().await {
        if let AccountCommand::Logout = cmd {
            logout(ctx, rest.take(), log).await;
            return;
        }
    }
}

/// Signs out as the official client does (`POST /auth/logout`, which ends the token on
/// Discord's side too), then forgets the account. Without a saved token, only forgets.
pub(crate) async fn logout(ctx: &Ctx, rest: Option<Arc<Rest>>, log: &Arc<SafetyLog>) {
    if let Some(token) = store::load_token(&ctx.dir) {
        let rest = match rest {
            Some(r) => Some(r),
            None => connect_rest(ctx, log).await.ok().map(Arc::new),
        };
        if let Some(rest) = rest.filter(|r| r.stopped().is_none()) {
            rest.set_token(Some(token));
            if rest.installation().is_none() {
                rest.set_installation(store::load_installation(&ctx.dir));
            }
            let body = serde_json::json!({"provider": null, "voip_provider": null});
            if let Err(e) = rest.post("/auth/logout", &body, &format!("{ORIGIN}/channels/@me")).await {
                log.note(&format!("logout: {e}"));
            }
        }
    }
    log.note("signed out");
    store::delete_token(&ctx.dir);
    ctx.forget();
}

pub(crate) fn account_info(ctx: &Ctx, user: Option<&SavedUser>, status: Status) -> AccountInfo {
    AccountInfo {
        id: ctx.id.clone(),
        protocol: "discord",
        handle: user.map(|u| u.handle()).unwrap_or_default(),
        display_name: user.map(|u| u.display_name()).unwrap_or_else(|| "Discord".into()),
        avatar: user.map(|u| model::avatar_url(&u.id, u.avatar.as_deref(), u.discriminator.as_deref())).unwrap_or_default(),
        server: "discord.com".into(),
        status,
        note: "low-risk mode".into(),
        off: false,
    }
}

/// A pasted token without the quotes and spaces copying tends to bring along.
fn clean_token(t: &str) -> Result<Secret, &'static str> {
    let t = t.trim().trim_matches(['"', '\'']).trim();
    if t.is_empty() {
        return Err("Paste a token, or leave the field empty to use the QR code.");
    }
    if t.starts_with("Bot ") || t.starts_with("Bearer ") {
        return Err("That's not a user token. Zeux signs in as you, not as a bot or an app.");
    }
    if t.len() < 50 || t.contains(char::is_whitespace) || t.matches('.').count() != 2 {
        return Err("That doesn't look like a Discord token.");
    }
    Ok(Secret(t.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_cleaned() {
        let good = "MTIzNDU2Nzg5MDEyMzQ1Njc4OQ.GaBcDe.abcdefghijklmnopqrstuvwxyz0123456789AB";
        assert_eq!(clean_token(&format!("  \"{good}\"\n")).unwrap().0, good);
        assert!(clean_token("Bot abc.def.ghi").is_err());
        assert!(clean_token("hello").is_err());
        assert!(clean_token("").is_err());
    }

    #[test]
    fn one_launch_id_per_start() {
        let a = launch_profile(Build::stable(1), Host::detect());
        let b = launch_profile(Build::stable(2), Host::detect());
        assert_eq!(a.launch_id, b.launch_id);
        assert_eq!(a.launch_signature, b.launch_signature);
    }
}
