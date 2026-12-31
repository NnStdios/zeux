//! Encryption onboarding: recovery key, verifying this device (recovery key or emoji with
//! another session), verifying other people (emoji), and exporting / importing room keys.

use futures_util::{Stream, StreamExt};
use matrix_sdk::Client;
use matrix_sdk::encryption::recovery::RecoveryState;
use matrix_sdk::encryption::verification::{SasState, SasVerification, Verification, VerificationRequest, VerificationRequestState};
use std::time::Duration;
use tokio::sync::mpsc;
use matrix_sdk::ruma::UserId;
use zeux_core::{E2eeStatus, E2eeStep, Event, Events, Trust};

pub async fn status(client: &Client) -> E2eeStatus {
    let enc = client.encryption();
    let verified = enc.get_own_device().await.ok().flatten().is_some_and(|d| d.is_cross_signed_by_owner());
    let identity = match client.user_id() {
        Some(me) => enc.get_user_identity(me).await.ok().flatten().is_some(),
        None => false,
    };
    E2eeStatus { verified, recovery: enc.recovery().state() == RecoveryState::Enabled, identity }
}

pub async fn send(client: &Client, events: &Events, account: &str, step: E2eeStep) {
    send_with(client, events, account, "", step).await;
}

/// The same while somebody else is verified (`with`: their name).
pub async fn send_with(client: &Client, events: &Events, account: &str, with: &str, step: E2eeStep) {
    let status = status(client).await;
    events.send(Event::E2ee { account: account.to_string(), status, step, with: with.to_string() });
}

/// Whether somebody is verified. Their keys are asked for if nothing is known of them yet.
pub async fn trust_of(client: &Client, user: &UserId) -> Trust {
    let enc = client.encryption();
    let known = enc.get_user_identity(user).await.ok().flatten();
    let identity = match known {
        Some(i) => Some(i),
        None => enc.request_user_identity(user).await.ok().flatten(),
    };
    match identity {
        None => Trust::Unknown,
        Some(i) if i.is_verified() => Trust::Verified,
        Some(i) if i.has_verification_violation() => Trust::Changed,
        Some(_) => Trust::New,
    }
}

/// Asks somebody to compare emojis, in the direct chat with them (which is made if there is none).
pub async fn ask(client: &Client, user: &UserId) -> Result<VerificationRequest, String> {
    let enc = client.encryption();
    // (verifying somebody is signing their key, with one that only a verified session has)
    if !enc.cross_signing_status().await.is_some_and(|s| s.has_user_signing) {
        return Err("Verify this session first: only then can it vouch for others.".into());
    }
    let identity = enc.request_user_identity(user).await.map_err(|e| format!("Couldn't get their keys: {e}"))?;
    let identity = identity.ok_or("They haven't set up encryption, so there is nothing to verify yet.")?;
    let methods = vec![matrix_sdk::ruma::events::key::verification::VerificationMethod::SasV1];
    identity.request_verification_with_methods(methods).await.map_err(|e| format!("Couldn't ask: {e}"))
}

/// What somebody is called: in the direct chat with them, else on the server.
async fn name_of(client: &Client, user: &UserId) -> String {
    if let Some(room) = client.get_dm_room(user)
        && let Ok(Some(m)) = room.get_member_no_sync(user).await
    {
        return m.name().to_string();
    }
    let profile = client.account().fetch_user_profile_of(user).await.ok();
    let name = profile.and_then(|p| p.get_static::<matrix_sdk::ruma::api::client::profile::DisplayName>().ok().flatten());
    name.filter(|n| !n.trim().is_empty()).unwrap_or_else(|| user.to_string())
}

pub enum VerifyCmd {
    Accept,
    Confirm,
    Mismatch,
    Cancel,
}

fn sas_emojis(sas: &SasVerification) -> Option<Vec<String>> {
    sas.emoji().map(|e| e.iter().map(|x| format!("{} {}", x.symbol, x.description)).collect())
}

/// How long the other session has to start the emojis itself, when it asked: then we do.
const THEIR_TURN: Duration = Duration::from_secs(2);

/// Runs one verification from request to done. One that somebody else asked for waits for
/// `Accept` first. When either side cancels, at any step, it's over on both.
pub async fn flow(client: Client, events: Events, account: String, request: VerificationRequest, mut cmds: mpsc::UnboundedReceiver<VerifyCmd>) {
    // (somebody else, by name; the other side, as the texts have it)
    let with = if request.is_self_verification() { String::new() } else { name_of(&client, request.other_user_id()).await };
    let other = if with.is_empty() { "the other session" } else { with.as_str() };
    let their = if with.is_empty() { "The other session" } else { with.as_str() };
    let step = |s: E2eeStep| {
        let (c, e, a, w) = (client.clone(), events.clone(), account.clone(), with.clone());
        async move { send_with(&c, &e, &a, &w, s).await }
    };
    // (listened to before anything is sent: the answer may come at once)
    let mut changes = request.changes();
    if !request.we_started() {
        let who = if request.is_self_verification() { "Another of your sessions wants to verify this one.".to_string() } else { format!("{with} ({}) wants to verify that you are you.", request.other_user_id()) };
        step(E2eeStep::Incoming(who)).await;
        loop {
            tokio::select! {
                st = changes.next() => match st {
                    // they gave up, or another session of ours took it
                    Some(VerificationRequestState::Cancelled(_) | VerificationRequestState::Done) => { step(E2eeStep::Idle).await; return; }
                    Some(_) => {}
                    None => return,
                },
                c = cmds.recv() => match c {
                    Some(VerifyCmd::Accept) => break,
                    Some(VerifyCmd::Cancel) => { let _ = request.cancel().await; step(E2eeStep::Idle).await; return; }
                    None => { let _ = request.cancel().await; return; }
                    Some(_) => {}
                }
            }
        }
        if let Err(e) = request.accept().await {
            step(E2eeStep::Error(format!("Couldn't accept: {e}"))).await;
            return;
        }
    }
    step(E2eeStep::Waiting(format!("Waiting for {other}…"))).await;
    // phase 1: the request, until it turns into an emoji verification
    let mut sas = loop {
        let ready = match request.state() {
            VerificationRequestState::Transitioned { verification: Verification::SasV1(s) } => break s,
            VerificationRequestState::Ready { .. } => true,
            VerificationRequestState::Done => { step(E2eeStep::Done("Verified".into())).await; return; }
            VerificationRequestState::Cancelled(c) => { step(E2eeStep::Error(format!("Cancelled: {}", c.reason()))).await; return; }
            _ => false,
        };
        // whoever asked starts; most apps wait for a click there, which nobody knows to give
        let wait = if request.we_started() { Duration::ZERO } else { THEIR_TURN };
        tokio::select! {
            st = changes.next() => match st {
                Some(VerificationRequestState::Transitioned { verification }) if !matches!(verification, Verification::SasV1(_)) => {
                    step(E2eeStep::Error(format!("{their} chose a method Zeux doesn't have yet (QR code). Pick emoji there."))).await;
                }
                Some(_) => {}
                None => return,
            },
            () = tokio::time::sleep(wait), if ready => {
                match request.start_sas().await {
                    Ok(Some(s)) => break s,
                    Ok(None) => { let _ = request.cancel().await; step(E2eeStep::Error(format!("{their} can't compare emojis"))).await; return; }
                    Err(e) => { let _ = request.cancel().await; step(E2eeStep::Error(format!("Couldn't start: {e}"))).await; return; }
                }
            }
            c = cmds.recv() => match c {
                Some(VerifyCmd::Cancel) => { let _ = request.cancel().await; step(E2eeStep::Idle).await; return; }
                None => { let _ = request.cancel().await; return; }
                Some(_) => {}
            }
        }
    };
    // phase 2: the emojis
    loop {
        if !sas.we_started() {
            if let Err(e) = sas.accept().await {
                step(E2eeStep::Error(format!("Couldn't accept: {e}"))).await;
                return;
            }
        }
        match compare(&step, other, &request, &mut changes, &sas, &mut cmds).await {
            Some(theirs) => sas = theirs,
            None => break,
        }
    }
    // whoever it was about shows it at once
    if !with.is_empty() {
        let user = request.other_user_id();
        events.send(Event::Trust { account, user: user.to_string(), trust: trust_of(&client, user).await });
    }
}

/// The emojis of one started verification, until its end. Both sides may have started one at the
/// same time: the other's, when that is the one that counts.
async fn compare<F: Future<Output = ()>>(
    step: &impl Fn(E2eeStep) -> F,
    other: &str,
    request: &VerificationRequest,
    requests: &mut (impl Stream<Item = VerificationRequestState> + Unpin),
    sas: &SasVerification,
    cmds: &mut mpsc::UnboundedReceiver<VerifyCmd>,
) -> Option<SasVerification> {
    let mut changes = std::pin::pin!(sas.changes());
    let mut shown = false;
    if let Some(em) = sas_emojis(sas) {
        step(E2eeStep::Sas(em)).await;
        shown = true;
    }
    loop {
        if let VerificationRequestState::Transitioned { verification: Verification::SasV1(s) } = request.state() {
            if sas.we_started() && !s.we_started() {
                return Some(s);
            }
        }
        tokio::select! {
            st = changes.next() => match st {
                Some(SasState::KeysExchanged { .. }) if !shown => {
                    if let Some(em) = sas_emojis(sas) {
                        step(E2eeStep::Sas(em)).await;
                        shown = true;
                    }
                }
                Some(SasState::Done { .. }) => {
                    // the cross-signing state follows a moment later
                    tokio::time::sleep(Duration::from_millis(600)).await;
                    step(E2eeStep::Done(if request.is_self_verification() { "This session is verified".into() } else { format!("{other} is verified") })).await;
                    return None;
                }
                Some(SasState::Cancelled(c)) => { step(E2eeStep::Error(format!("Cancelled: {}", c.reason()))).await; return None; }
                Some(SasState::Confirmed) => step(E2eeStep::Waiting(format!("Waiting for {other} to confirm…"))).await,
                Some(_) => {}
                None => return None,
            },
            st = requests.next() => match st {
                // (a cancel that came for the request, not for the emojis)
                Some(VerificationRequestState::Cancelled(c)) if !sas.is_done() => {
                    step(E2eeStep::Error(format!("Cancelled: {}", c.reason()))).await;
                    return None;
                }
                Some(_) => {}
                None => return None,
            },
            c = cmds.recv() => match c {
                Some(VerifyCmd::Confirm) => {
                    if let Err(e) = sas.confirm().await {
                        step(E2eeStep::Error(format!("Couldn't confirm: {e}"))).await;
                        return None;
                    }
                }
                Some(VerifyCmd::Mismatch) => {
                    let _ = sas.mismatch().await;
                    step(E2eeStep::Error("The emojis didn't match: verification cancelled".into())).await;
                    return None;
                }
                Some(VerifyCmd::Accept) => {}
                Some(VerifyCmd::Cancel) => {
                    let _ = sas.cancel().await;
                    let _ = request.cancel().await;
                    step(E2eeStep::Idle).await;
                    return None;
                }
                None => {
                    let _ = sas.cancel().await;
                    let _ = request.cancel().await;
                    return None;
                }
            }
        }
    }
}
