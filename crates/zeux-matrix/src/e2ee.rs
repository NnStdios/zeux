//! Encryption onboarding: recovery key, verifying this device (recovery key or emoji with
//! another session), and exporting / importing room keys.

use futures_util::StreamExt;
use matrix_sdk::Client;
use matrix_sdk::encryption::recovery::RecoveryState;
use matrix_sdk::encryption::verification::{SasState, SasVerification, Verification, VerificationRequest, VerificationRequestState};
use std::time::Duration;
use tokio::sync::mpsc;
use zeux_core::{E2eeStatus, E2eeStep, Event, Events};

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
    let status = status(client).await;
    events.send(Event::E2ee { account: account.to_string(), status, step });
}

pub enum VerifyCmd {
    Confirm,
    Mismatch,
    Cancel,
}

fn sas_emojis(sas: &SasVerification) -> Option<Vec<String>> {
    sas.emoji().map(|e| e.iter().map(|x| format!("{} {}", x.symbol, x.description)).collect())
}

/// Runs one verification from request to done. `we_started`: we asked; else we accept.
pub async fn flow(client: Client, events: Events, account: String, request: VerificationRequest, mut cmds: mpsc::UnboundedReceiver<VerifyCmd>) {
    let step = |s: E2eeStep| {
        let (c, e, a) = (client.clone(), events.clone(), account.clone());
        async move { send(&c, &e, &a, s).await }
    };
    if !request.we_started() {
        if let Err(e) = request.accept().await {
            step(E2eeStep::Error(format!("Couldn't accept: {e}"))).await;
            return;
        }
    }
    step(E2eeStep::Waiting("Waiting for the other session…".into())).await;
    let mut changes = request.changes();
    let mut started_sas = false;
    // phase 1: the request, until it turns into an emoji verification
    let sas = loop {
        if let VerificationRequestState::Transitioned { verification: Verification::SasV1(s) } = request.state() {
            break s;
        }
        tokio::select! {
            st = changes.next() => match st {
                Some(VerificationRequestState::Ready { .. }) if request.we_started() && !started_sas => {
                    started_sas = true;
                    match request.start_sas().await {
                        Ok(Some(s)) => break s,
                        Ok(None) => {}
                        Err(e) => { step(E2eeStep::Error(format!("Couldn't start: {e}"))).await; return; }
                    }
                }
                Some(VerificationRequestState::Transitioned { verification: Verification::SasV1(s) }) => break s,
                Some(VerificationRequestState::Transitioned { .. }) => {
                    step(E2eeStep::Error("The other session chose a method Zeux doesn't have yet (QR code). Pick emoji there.".into())).await;
                }
                Some(VerificationRequestState::Done) => { step(E2eeStep::Done("Verified".into())).await; return; }
                Some(VerificationRequestState::Cancelled(c)) => { step(E2eeStep::Error(format!("Cancelled: {}", c.reason()))).await; return; }
                Some(_) => {}
                None => return,
            },
            c = cmds.recv() => {
                if matches!(c, Some(VerifyCmd::Cancel) | None) {
                    let _ = request.cancel().await;
                    step(E2eeStep::Idle).await;
                    return;
                }
            }
        }
    };
    // phase 2: the emojis
    if !sas.we_started() {
        if let Err(e) = sas.accept().await {
            step(E2eeStep::Error(format!("Couldn't accept: {e}"))).await;
            return;
        }
    }
    let mut changes = sas.changes();
    let mut shown = false;
    if let Some(em) = sas_emojis(&sas) {
        step(E2eeStep::Sas(em)).await;
        shown = true;
    }
    loop {
        tokio::select! {
            st = changes.next() => match st {
                Some(SasState::KeysExchanged { .. }) if !shown => {
                    if let Some(em) = sas_emojis(&sas) {
                        step(E2eeStep::Sas(em)).await;
                        shown = true;
                    }
                }
                Some(SasState::Done { .. }) => {
                    // the cross-signing state follows a moment later
                    tokio::time::sleep(Duration::from_millis(600)).await;
                    step(E2eeStep::Done("This session is verified".into())).await;
                    return;
                }
                Some(SasState::Cancelled(c)) => { step(E2eeStep::Error(format!("Cancelled: {}", c.reason()))).await; return; }
                Some(SasState::Confirmed) => step(E2eeStep::Waiting("Waiting for the other session to confirm…".into())).await,
                Some(_) => {}
                None => return,
            },
            c = cmds.recv() => match c {
                Some(VerifyCmd::Confirm) => { let _ = sas.confirm().await; }
                Some(VerifyCmd::Mismatch) => {
                    let _ = sas.mismatch().await;
                    step(E2eeStep::Error("The emojis didn't match: verification cancelled".into())).await;
                    return;
                }
                Some(VerifyCmd::Cancel) | None => { let _ = sas.cancel().await; step(E2eeStep::Idle).await; return; }
            }
        }
    }
}
