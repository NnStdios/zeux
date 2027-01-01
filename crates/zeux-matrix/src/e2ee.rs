//! Encryption onboarding: recovery key, verifying this device (recovery key or emoji with
//! another session), verifying other people (emoji), and exporting / importing room keys.

use futures_util::{Stream, StreamExt};
use matrix_sdk::Client;
use matrix_sdk::encryption::recovery::RecoveryState;
use matrix_sdk::encryption::verification::{SasState, SasVerification, Verification, VerificationRequest, VerificationRequestState};
use std::collections::HashMap;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use matrix_sdk::Room;
use matrix_sdk::ruma::events::key::verification::cancel::{CancelCode, KeyVerificationCancelEventContent};
use matrix_sdk::ruma::events::relation::Reference;
use matrix_sdk::ruma::{OwnedEventId, OwnedUserId, UserId};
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
    send_of(client, events, account, Of::default(), step).await;
}

/// The check a step is of: its id, with whom (by name if it's somebody else, and their id), and
/// which session, if it's one of ours.
#[derive(Clone, Default)]
pub struct Of {
    pub check: String,
    pub with: String,
    pub who: String,
    pub session: String,
}

impl Of {
    /// One that is being asked for: it has no id of its own yet.
    pub fn asking(who: &UserId, with: &str) -> Of {
        Of { check: format!("ask:{who}"), with: with.into(), who: who.to_string(), session: String::new() }
    }
}

/// The same of one check.
pub async fn send_of(client: &Client, events: &Events, account: &str, of: Of, step: E2eeStep) {
    let status = status(client).await;
    let Of { check, with, who, session } = of;
    events.send(Event::E2ee { account: account.to_string(), status, step, with, check, who, session });
}

/// What the session on the other side calls itself, once that's known.
fn session_of(request: &VerificationRequest) -> String {
    let name = |d: &matrix_sdk_crypto::DeviceData| d.display_name().unwrap_or(d.device_id().as_str()).to_string();
    match request.state() {
        VerificationRequestState::Requested { other_device_data, .. } | VerificationRequestState::Ready { other_device_data, .. } => name(&other_device_data),
        VerificationRequestState::Transitioned { verification: Verification::SasV1(s) } => name(s.other_device()),
        _ => String::new(),
    }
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

const FIRST: &str = "Verify this session first: only then can it vouch for others.";

/// Verifying somebody is signing their key, with one that only a verified session has.
async fn can_vouch(client: &Client) -> bool {
    client.encryption().cross_signing_status().await.is_some_and(|s| s.has_user_signing)
}

/// Asks somebody to compare emojis, in the direct chat with them (which is made if there is none).
pub async fn ask(client: &Client, user: &UserId) -> Result<VerificationRequest, String> {
    let enc = client.encryption();
    if !can_vouch(client).await {
        return Err(FIRST.into());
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
    /// It was answered or ended elsewhere (only [`late`] has to be told).
    Over,
}

/// What came about checks.
pub enum News {
    /// Somebody, or another session, asks.
    Asked(VerificationRequest),
    /// The same, but matrix-sdk dropped it: it does that while it doesn't know the device that
    /// asks, as in a chat that isn't encrypted.
    Dropped { room: Room, id: OwnedEventId, from: OwnedUserId },
    /// One in a chat was answered or ended.
    Over(OwnedEventId),
    /// The user said yes to a dropped one: they're asked back.
    AskBack(OwnedUserId),
    /// Our request was dropped there, and they ask back.
    AsksBack(OwnedUserId),
}

/// Why a dropped request is ended: the other way round follows.
const BACK: &str = "com.nnstdios.zeux.ask_back";

/// The checks that are under way, by their ids.
#[derive(Default)]
pub struct Checks {
    all: HashMap<String, Check>,
    /// Who asks back what the user asked them: that needs no second yes.
    back: HashMap<OwnedUserId, Instant>,
}

struct Check {
    with: OwnedUserId,
    /// They asked.
    theirs: bool,
    cmds: mpsc::UnboundedSender<VerifyCmd>,
}

impl Checks {
    /// One more: what the user says to it. None: it's known.
    pub fn add(&mut self, id: &str, with: &UserId, theirs: bool) -> Option<mpsc::UnboundedReceiver<VerifyCmd>> {
        // (those that ended don't listen any more)
        self.all.retain(|_, c| !c.cmds.is_closed());
        if self.all.contains_key(id) {
            return None;
        }
        let (cmds, rx) = mpsc::unbounded_channel();
        self.all.insert(id.to_string(), Check { with: with.to_owned(), theirs, cmds });
        Some(rx)
    }

    pub fn tell(&self, id: &str, cmd: VerifyCmd) {
        if let Some(c) = self.all.get(id) {
            let _ = c.cmds.send(cmd);
        }
    }

    /// They will ask back, or have already: that's a yes then.
    pub fn asks_back(&mut self, who: OwnedUserId) {
        match self.all.values().find(|c| c.theirs && c.with == who && !c.cmds.is_closed()) {
            Some(c) => drop(c.cmds.send(VerifyCmd::Accept)),
            None => drop(self.back.insert(who, Instant::now())),
        }
    }

    /// Whether a request of theirs is what the user asked them before.
    pub fn is_back(&mut self, who: &UserId) -> bool {
        self.back.remove(who).is_some_and(|t| t.elapsed() < Duration::from_secs(120))
    }

    /// The user wants to verify somebody, with whom a check may be under way already. A second one
    /// would end both (matrix-sdk allows one with each), so if they asked, that's the yes to
    /// it: `true`, and nothing is left to do. One of ours is given up for the new one.
    pub async fn settle(&mut self, with: &UserId) -> bool {
        let mut answered = false;
        for c in self.all.values().filter(|c| c.with == with && !c.cmds.is_closed()) {
            if c.theirs {
                answered |= c.cmds.send(VerifyCmd::Accept).is_ok();
            } else if c.cmds.send(VerifyCmd::Cancel).is_ok() {
                let _ = tokio::time::timeout(Duration::from_secs(10), c.cmds.closed()).await;
            }
        }
        answered
    }
}

fn sas_emojis(sas: &SasVerification) -> Option<Vec<String>> {
    sas.emoji().map(|e| e.iter().map(|x| format!("{} {}", x.symbol, x.description)).collect())
}

/// How long the other session has to start the emojis itself, when it asked: then we do.
const THEIR_TURN: Duration = Duration::from_secs(2);

/// A request that matrix-sdk dropped ([`News::Dropped`]), until the user says something to it. Yes:
/// it's ended, and they are asked instead, which also gets the keys that were missing.
#[allow(clippy::too_many_arguments)]
pub async fn late(client: Client, events: Events, account: String, room: Room, id: OwnedEventId, from: OwnedUserId, news: mpsc::UnboundedSender<News>, mut cmds: mpsc::UnboundedReceiver<VerifyCmd>) {
    let with = name_of(&client, &from).await;
    let asking = Of::asking(&from, &with);
    let asked = Of { check: id.to_string(), ..asking.clone() };
    let step = |of: &Of, s: E2eeStep| {
        let (c, e, a, of) = (client.clone(), events.clone(), account.clone(), of.clone());
        async move { send_of(&c, &e, &a, of, s).await }
    };
    step(&asked, E2eeStep::Incoming(format!("{with} ({from}) wants to verify that you are you."))).await;
    let yes = loop {
        match cmds.recv().await {
            Some(VerifyCmd::Accept) if can_vouch(&client).await => break true,
            // (the question stays: it can be accepted after that)
            Some(VerifyCmd::Accept) => events.send(Event::Notice { account: account.clone(), text: FIRST.into() }),
            Some(VerifyCmd::Cancel) => break false,
            Some(VerifyCmd::Over) => return step(&asked, E2eeStep::Idle).await,
            None => return,
            Some(_) => {}
        }
    };
    if yes {
        step(&asking, E2eeStep::Waiting(format!("Asking {with}…"))).await;
    }
    let (why, code) = if yes { ("Asking the other way round", CancelCode::from(BACK)) } else { ("Declined", CancelCode::User) };
    let sent = room.send(KeyVerificationCancelEventContent::new(why.into(), code, Reference::new(id.clone()))).await;
    step(&asked, E2eeStep::Idle).await;
    match sent {
        Ok(_) if yes => drop(news.send(News::AskBack(from))),
        Err(e) if yes => step(&asking, E2eeStep::Error(format!("Couldn't answer: {e}"))).await,
        _ => {}
    }
}

/// Runs one verification from request to done. One that somebody else asked for waits for
/// `Accept` first, unless the user wanted it before (`wanted`). When either side cancels, at any
/// step, it's over on both.
pub async fn flow(client: Client, events: Events, account: String, request: VerificationRequest, wanted: bool, news: mpsc::UnboundedSender<News>, mut cmds: mpsc::UnboundedReceiver<VerifyCmd>) {
    // (somebody else, by name; the other side, as the texts have it)
    let with = if request.is_self_verification() { String::new() } else { name_of(&client, request.other_user_id()).await };
    let other = if with.is_empty() { "the other session" } else { with.as_str() };
    let their = if with.is_empty() { "The other session" } else { with.as_str() };
    let step = |s: E2eeStep| {
        let (c, e, a) = (client.clone(), events.clone(), account.clone());
        let session = if request.is_self_verification() { session_of(&request) } else { String::new() };
        let of = Of { check: request.flow_id().to_string(), with: with.clone(), who: request.other_user_id().to_string(), session };
        async move { send_of(&c, &e, &a, of, s).await }
    };
    // (listened to before anything is sent: the answer may come at once)
    let mut changes = request.changes();
    if !request.we_started() {
        // (over before it was shown)
        if request.is_cancelled() || request.is_done() {
            return;
        }
        if !wanted {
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
                        Some(VerifyCmd::Accept) if !with.is_empty() && !can_vouch(&client).await => {
                            events.send(Event::Notice { account: account.clone(), text: FIRST.into() });
                        }
                        Some(VerifyCmd::Accept) => break,
                        Some(VerifyCmd::Cancel) => { let _ = request.cancel().await; step(E2eeStep::Idle).await; return; }
                        None => { let _ = request.cancel().await; return; }
                        Some(_) => {}
                    }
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
            VerificationRequestState::Cancelled(c) if c.cancel_code().as_str() == BACK => {
                // (their request comes: the user goes on waiting)
                let of = Of::asking(request.other_user_id(), &with);
                send_of(&client, &events, &account, of, E2eeStep::Waiting(format!("Waiting for {with}…"))).await;
                let _ = news.send(News::AsksBack(request.other_user_id().to_owned()));
                step(E2eeStep::Idle).await;
                return;
            }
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
                    step(E2eeStep::Done(if request.is_self_verification() { "The two sessions are verified with each other".into() } else { format!("{other} is verified") })).await;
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
                Some(VerifyCmd::Accept | VerifyCmd::Over) => {}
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

#[cfg(test)]
mod tests {
    use super::*;
    use matrix_sdk::ruma::user_id;

    #[tokio::test]
    async fn checks_beside_each_other() {
        let (ana, bo) = (user_id!("@ana:example.org"), user_id!("@bo:example.org"));
        let mut all = Checks::default();
        let mut with_ana = all.add("1", ana, true).unwrap();
        let mut with_bo = all.add("2", bo, false).unwrap();
        assert!(all.add("1", ana, true).is_none());
        // an answer is for one of them, and another check ends none
        all.tell("2", VerifyCmd::Confirm);
        all.tell("3", VerifyCmd::Cancel);
        assert!(matches!(with_bo.try_recv(), Ok(VerifyCmd::Confirm)));
        assert!(matches!(with_ana.try_recv(), Err(mpsc::error::TryRecvError::Empty)));
        // she asked: to want the same is a yes
        assert!(all.settle(ana).await);
        assert!(matches!(with_ana.try_recv(), Ok(VerifyCmd::Accept)));
        // he was asked already: that is given up first
        let given_up = tokio::spawn(async move { matches!(with_bo.recv().await, Some(VerifyCmd::Cancel)) });
        assert!(!all.settle(bo).await);
        assert!(given_up.await.unwrap());
        assert!(all.add("4", bo, false).is_some());
        assert_eq!(all.all.len(), 2);
        // what the user asked comes back the other way round: once, and only from them
        all.asks_back(bo.to_owned());
        assert!(!all.is_back(ana));
        assert!(all.is_back(bo) && !all.is_back(bo));
        // or it was there already
        let mut again = all.add("5", bo, true).unwrap();
        all.asks_back(bo.to_owned());
        assert!(matches!(again.try_recv(), Ok(VerifyCmd::Accept)) && !all.is_back(bo));
    }
}
