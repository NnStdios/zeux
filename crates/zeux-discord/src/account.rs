//! A signed-in account while Zeux runs: the gateway connection, what it says turned into
//! Zeux's model, and the user's commands (docs/PLAN.md §7.3, phases 2 and 3: reading).
//!
//! Only what the user does starts a request: opening a channel loads its latest 50 messages
//! (`GET /channels/{id}/messages?limit=50`) and marks it read while it's on screen; scrolling
//! up loads older ones; "Mark as read" acks. No history for channels that aren't opened, no
//! member scraping, op 37 only for the channel on screen.
//!
//! Writing (Phase 4) only when the user has turned it on (Settings → Write to Discord, after
//! the read-only trial) and only what they do: sending with a nonce, replies, edits, deletes,
//! reactions, typing while they type, files through the attachments upload flow. Everything
//! is checked here first (permissions, Discord's limits) so a request Discord would refuse
//! doesn't go out.

use crate::cdn;
use crate::gateway::{ConnectError, Ended, Gateway, Incoming, REVOKED, after_close, required_action, subscribe};
use crate::model::{self, ADD_REACTIONS, ATTACH_FILES, MANAGE_MESSAGES, READ_MESSAGE_HISTORY, State, Timeline, days_since_epoch};
use crate::profile::ORIGIN;
use crate::rest::{Rest, RestError, jitter_ms};
use crate::safety::SafetyLog;
use crate::store::{self, SavedUser};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Semaphore, mpsc};
use tokio::time::{Instant, sleep_until};
use crate::gateway::Message;
use zeux_core::split::{Limit, split};
use zeux_core::{AccountCommand, AfterSave, Ctx, Event, Secret, Status};

/// Messages per page, as the client asks.
const PAGE: usize = 50;

/// A finished REST call, back on the account's loop.
enum Done {
    Messages { channel: String, older: bool, result: Result<Value, RestError> },
    /// An ack or another call whose answer only matters if it stopped the account.
    Other(Result<Value, RestError>),
    /// A message we sent (`nonce`: its copy on screen meanwhile).
    Sent { channel: String, nonce: String, result: Result<Value, RestError> },
    /// A write whose failure the user should hear about (`what`: "edit", "delete", ...).
    Wrote { what: &'static str, result: Result<Value, RestError> },
    /// The pinned messages of a channel (`room`: the key the app asked with).
    Pins { channel: String, room: String, result: Result<Value, RestError> },
}

/// Discord's limit for a message's text without Nitro.
const MAX_TEXT: usize = 2000;
/// The upload limit without Nitro (bigger files: the Discord app).
const MAX_FILE: u64 = 10 * 1024 * 1024;
/// A link card's picture, at most this wide or tall (the card is 532 px at most).
const CARD_SIDE: u32 = 560;
/// How often the client repeats "typing" while you type.
const TYPING_EVERY: Duration = Duration::from_millis(9_500);

struct Online {
    ctx: Ctx,
    rest: Arc<Rest>,
    log: Arc<SafetyLog>,
    token: Secret,
    me: SavedUser,
    gw: Gateway,
    st: Option<State>,
    /// The channel on screen, and whether Zeux has the focus with it there.
    open: Option<String>,
    focused: bool,
    subscribed: Option<(String, String)>,
    loading: Option<String>,
    done_tx: mpsc::UnboundedSender<Done>,
    /// The sidebar changed and goes out at `flush_at`.
    flush_at: Option<Instant>,
    ack_at: Option<Instant>,
    /// Who is typing in the open channel, until when.
    typing: HashMap<String, Instant>,
    fetches: Arc<Semaphore>,
    /// Our last "typing" (channel, when), so it goes out once every ~10 s at most.
    typed: Option<(String, Instant)>,
    /// The last message on its way to each channel: it's done when this is dropped.
    sends: HashMap<String, tokio::sync::oneshot::Receiver<()>>,
    /// Links the app asked a card for before Discord sent one (it unfurls a link a moment
    /// after the message): the card goes out when it comes.
    asked: HashSet<String>,
    /// The thread on screen: its channel and the app's key for it ("{room}\u{1e}{thread}").
    thread_key: Option<(String, String)>,
    /// The friends without a DM, as the app has them.
    friends: Option<Vec<zeux_core::FriendInfo>>,
}

/// How long a connection must last before its reconnect counter starts over.
const STABLE: Duration = Duration::from_secs(60);

fn backoff(failures: u32) -> Duration {
    let base = 1u64 << failures.min(8);
    Duration::from_millis((base * 1000).min(300_000) + jitter_ms(2000))
}

/// Seconds for the user: "45 s", "12 min", "3 h".
fn span(secs: u64) -> String {
    match secs {
        0..=99 => format!("{secs} s"),
        100..=5999 => format!("{} min", secs.div_ceil(60)),
        6000..=172_799 => format!("{} h", secs.div_ceil(3600)),
        _ => format!("{} days", secs.div_ceil(86_400)),
    }
}

fn far() -> Instant {
    Instant::now() + Duration::from_secs(365 * 24 * 3600)
}

pub async fn run(ctx: Ctx, rest: Arc<Rest>, token: Secret, me: SavedUser, mut rx: mpsc::UnboundedReceiver<AccountCommand>, log: Arc<SafetyLog>) {
    rest.set_token(Some(token.clone()));
    if rest.installation().is_none() {
        rest.set_installation(store::load_installation(&ctx.dir));
    }
    let (done_tx, mut done_rx) = mpsc::unbounded_channel();
    let mut o = Online {
        ctx,
        rest,
        log,
        token,
        me,
        gw: Gateway::default(),
        st: None,
        open: None,
        focused: false,
        subscribed: None,
        loading: None,
        done_tx,
        flush_at: None,
        ack_at: None,
        typing: HashMap::new(),
        fetches: Arc::new(Semaphore::new(4)),
        typed: None,
        sends: HashMap::new(),
        asked: HashSet::new(),
        thread_key: None,
        friends: None,
    };
    let mut failures = 0u32;
    let mut resume = false;
    loop {
        o.status(Status::Connecting);
        match o.gw.connect(o.rest.client(), o.rest.profile(), resume).await {
            Ok(()) => o.log.gateway(if resume { "connect (resume)" } else { "connect" }),
            Err(ConnectError::Refused(code)) => {
                o.log.gateway(&format!("connect refused: HTTP {code}; not trying again"));
                o.status(Status::Offline(format!(
                    "Discord's network refused the connection (HTTP {code}). Zeux stopped trying so it doesn't look like a bot; restart Zeux to try once more."
                )));
                o.stopped(&mut rx).await;
                return;
            }
            Err(e) => {
                o.log.gateway(&format!("connect failed: {e}"));
                failures += 1;
                o.status(Status::Offline(format!("Can't reach Discord ({e}). Trying again…")));
                if !o.wait(backoff(failures), &mut rx, &mut done_rx).await {
                    return;
                }
                continue;
            }
        }
        let started = Instant::now();
        let Some(ended) = o.session(&mut rx, &mut done_rx).await else { return };
        o.gw.drop_connection();
        o.subscribed = None;
        if started.elapsed() > STABLE {
            failures = 0;
        }
        failures += 1;
        match ended {
            Ended::Stop(why) => {
                o.log.note(&format!("stopped: {why}"));
                o.status(Status::Offline(why));
                o.stopped(&mut rx).await;
                return;
            }
            Ended::Revoked => {
                // gone from the disk too, so a restart doesn't send it once more
                store::delete_token(&o.ctx.dir);
                o.log.note("stopped: Discord ended this sign-in; its token is deleted");
                o.status(Status::Offline(REVOKED.into()));
                o.stopped(&mut rx).await;
                return;
            }
            Ended::Identify => {
                o.gw.forget_session();
                resume = false;
            }
            Ended::Slow => {
                failures += 3;
                resume = o.gw.session_id.is_some();
            }
            Ended::Resume => resume = o.gw.session_id.is_some(),
        }
        // the first retry soon (a dropped connection), later ones further apart
        let wait = if failures <= 1 { Duration::from_millis(500 + jitter_ms(4500)) } else { backoff(failures) };
        o.status(Status::Connecting);
        if !o.wait(wait, &mut rx, &mut done_rx).await {
            return;
        }
    }
}

impl Online {
    fn status(&self, status: Status) {
        self.ctx.send(Event::Account(crate::account_info(&self.ctx, Some(&self.me), status)));
    }

    /// Waits before connecting again, still following the user. false: the account is gone.
    async fn wait(&mut self, d: Duration, rx: &mut mpsc::UnboundedReceiver<AccountCommand>, done: &mut mpsc::UnboundedReceiver<Done>) -> bool {
        let until = Instant::now() + d;
        loop {
            tokio::select! {
                _ = sleep_until(until) => return true,
                cmd = rx.recv() => match cmd {
                    None => return false,
                    Some(c) => if !self.command(c).await { return false },
                },
                Some(_) = done.recv() => {}
            }
        }
    }

    /// After a stop: only signing out is left.
    async fn stopped(&mut self, rx: &mut mpsc::UnboundedReceiver<AccountCommand>) {
        while let Some(cmd) = rx.recv().await {
            if let AccountCommand::Logout = cmd {
                self.logout().await;
                return;
            }
        }
    }

    async fn logout(&mut self) {
        self.gw.close_for_logout().await;
        crate::logout(&self.ctx, Some(self.rest.clone()), &self.log).await;
    }

    /// One connection, to its end. None: the account is gone (signed out).
    async fn session(&mut self, rx: &mut mpsc::UnboundedReceiver<AccountCommand>, done: &mut mpsc::UnboundedReceiver<Done>) -> Option<Ended> {
        loop {
            let flush_at = self.flush_at.unwrap_or_else(far);
            let ack_at = self.ack_at.unwrap_or_else(far);
            let typing_at = self.typing.values().min().copied().unwrap_or_else(far);
            let beat_at = self.gw.beat_at;
            tokio::select! {
                m = self.gw.recv() => {
                    let msg = match m {
                        None => {
                            self.log.gateway("lost");
                            return Some(Ended::Resume);
                        }
                        Some(Err(e)) => {
                            self.log.gateway(&format!("lost: {e}"));
                            return Some(Ended::Resume);
                        }
                        Some(Ok(Message::Close(frame))) => {
                            let code = frame.as_ref().map(|f| u16::from(f.code)).unwrap_or(1005);
                            self.log.gateway(&format!("closed {code}"));
                            return Some(after_close(code));
                        }
                        Some(Ok(m)) => m,
                    };
                    match self.gw.decode(msg) {
                        Err(e) => {
                            self.log.gateway(&format!("bad payload: {e}"));
                            return Some(Ended::Resume);
                        }
                        Ok(Incoming::Hello) => {
                            let (resuming, v) = self.gw.hello_reply(&self.token.0, self.rest.profile(), &self.rest.heartbeat_session());
                            self.log.gateway(if resuming { "resume" } else { "identify" });
                            if self.gw.send(&v).await.is_err() {
                                return Some(Ended::Resume);
                            }
                        }
                        Ok(Incoming::BeatNow) => {
                            if self.gw.beat_now().await.is_err() {
                                return Some(Ended::Resume);
                            }
                        }
                        Ok(Incoming::Reconnect) => {
                            self.log.gateway("reconnect asked");
                            return Some(Ended::Resume);
                        }
                        Ok(Incoming::InvalidSession(resumable)) => {
                            self.log.gateway(&format!("invalid session (resumable: {resumable})"));
                            return Some(if resumable { Ended::Resume } else { Ended::Identify });
                        }
                        Ok(Incoming::Dispatch(t, d)) => {
                            if let Some(action) = required_action(&t, &d) {
                                self.log.note(&format!("Discord asks for {action}"));
                                return Some(Ended::Stop(format!("Discord wants something done on this account first ({action}). Zeux stopped: do it in the official Discord app, then restart Zeux.")));
                            }
                            self.dispatch(&t, d).await
                        }
                        Ok(Incoming::Nothing) => {}
                    }
                }
                _ = sleep_until(beat_at) => {
                    if let Err(e) = self.gw.beat().await {
                        self.log.gateway(&format!("heartbeat: {e}"));
                        return Some(Ended::Resume);
                    }
                }
                cmd = rx.recv() => match cmd {
                    None => return None,
                    Some(c) => if !self.command(c).await { return None },
                },
                Some(d) = done.recv() => {
                    if let Some(why) = self.finished(d).await {
                        return Some(Ended::Stop(why));
                    }
                }
                _ = sleep_until(flush_at) => self.flush(),
                _ = sleep_until(ack_at) => self.ack_now(),
                _ = sleep_until(typing_at) => {
                    let now = Instant::now();
                    self.typing.retain(|_, t| *t > now);
                    self.send_typing();
                }
            }
        }
    }

    fn dirty(&mut self) {
        if self.flush_at.is_none() {
            self.flush_at = Some(Instant::now() + Duration::from_millis(400));
        }
    }

    fn flush(&mut self) {
        self.flush_at = None;
        let Some(st) = &self.st else { return };
        self.ctx.send(Event::Servers { account: self.ctx.id.clone(), servers: st.servers(), dms: st.dm_list() });
        let friends = st.friends_without_dm();
        if self.friends.as_ref() != Some(&friends) {
            self.ctx.send(Event::Friends { account: self.ctx.id.clone(), friends: friends.clone() });
            self.friends = Some(friends);
        }
    }

    async fn dispatch(&mut self, t: &str, d: Value) {
        match t {
            "READY" => {
                let st = State::from_ready(&d);
                // a new token for the next calls (AUTH_TOKEN_REFRESH)
                if let Some(new) = d.get("auth_token").and_then(Value::as_str).filter(|t| !t.is_empty() && *t != self.token.0) {
                    let new = Secret(new.to_string());
                    if store::save_token(&self.ctx.dir, &new).is_ok() {
                        self.rest.set_token(Some(new.clone()));
                        self.token = new;
                        self.log.note("token refreshed by Discord");
                    }
                }
                // the installation id, kept like the client keeps it: the first one stays
                if self.rest.installation().is_none() {
                    if let Some(id) = d.pointer("/apex_experiments/installation").and_then(Value::as_str).filter(|i| store::installation_ok(i)) {
                        if store::save_installation(&self.ctx.dir, id).is_ok() {
                            self.rest.set_installation(Some(id.to_string()));
                            self.log.note("Discord gave an installation id; it goes with each call from now on");
                        }
                    }
                }
                self.log.gateway(&format!("ready ({} servers, {} DMs)", st.guilds.len(), st.dms.len()));
                self.set_me(&st.me);
                let order = st.order.clone();
                self.st = Some(st);
                self.status(Status::Connected);
                self.flush();
                if !order.is_empty() {
                    self.ctx.send(Event::ServerOrder { account: self.ctx.id.clone(), items: order });
                }
                // the channel on screen, again (a new session knows nothing of the old one)
                if let Some(room) = self.open.clone() {
                    self.open_room(&room, true, self.focused).await;
                }
            }
            "RESUMED" => {
                self.log.gateway("resumed");
                self.status(Status::Connected);
            }
            "READY_SUPPLEMENTAL" => {
                if let Some(st) = self.st.as_mut() {
                    st.supplemental(&d);
                    self.dirty();
                }
            }
            _ => {
                let Some(st) = self.st.as_mut() else { return };
                let c = st.apply(t, &d);
                let me = c.me.then(|| st.me.clone());
                if c.sidebar {
                    self.dirty();
                }
                if let Some(me) = me {
                    self.set_me(&me);
                    self.status(Status::Connected);
                }
                if let Some(ch) = c.timeline {
                    if self.open.as_deref() == Some(ch.as_str()) {
                        self.send_timeline(&ch);
                        self.want_ack();
                    }
                }
                if c.members {
                    if let Some(room) = self.open.clone() {
                        self.send_members(&room);
                    }
                }
                for url in c.embeds {
                    if self.asked.remove(&url) {
                        let card = self.st.as_ref().and_then(|s| s.embeds.get(&url).cloned());
                        if let Some(card) = card {
                            self.send_card(url, card);
                        }
                    }
                }
                if let Some((ch, name)) = c.typing {
                    if self.open.as_deref() == Some(ch.as_str()) {
                        self.typing.insert(name, Instant::now() + Duration::from_secs(10));
                        self.send_typing();
                    }
                }
                if t == "MESSAGE_CREATE" {
                    // someone who wrote stopped typing
                    let author = d.pointer("/author/id").and_then(Value::as_str).unwrap_or("");
                    if let Some(st) = &self.st {
                        let name = st.user_name(author);
                        if self.typing.remove(&name).is_some() {
                            self.send_typing();
                        }
                    }
                }
            }
        }
    }

    fn set_me(&mut self, u: &model::User) {
        let me = SavedUser { id: u.id.clone(), username: u.username.clone(), global_name: u.global_name.clone(), avatar: u.avatar.clone(), discriminator: u.discriminator.clone() };
        if me != self.me && !me.id.is_empty() {
            let _ = store::save_user(&self.ctx.dir, &me);
            self.me = me;
        }
    }

    /// The app's key for a channel: a thread's is its room's and its own.
    fn key_of(&self, channel: &str) -> String {
        match &self.thread_key {
            Some((c, key)) if c == channel => key.clone(),
            _ => channel.to_string(),
        }
    }

    /// The channel an app key names (a thread's own id for a thread's key).
    fn channel_of(room: &str) -> String {
        zeux_core::split_thread(room).1.unwrap_or(room).to_string()
    }

    fn send_timeline(&self, room: &str) {
        let Some(tl) = self.st.as_ref().and_then(|s| s.timelines.get(room)) else { return };
        self.ctx.send(Event::Timeline { account: self.ctx.id.clone(), room: self.key_of(room), messages: tl.msgs.iter().map(|m| m.info.clone()).collect(), at_start: tl.at_start });
    }

    /// A link's card from Discord's embed, its picture through Discord's proxy at the card's
    /// size, as the client loads it (only when the app shows the message and previews are on).
    ///
    /// The text goes at once, the picture after it (it waits its turn behind the avatars).
    fn send_card(&self, url: String, card: model::Embed) {
        let text = |image| zeux_core::LinkPreview { site: card.site.clone(), title: card.title.clone(), description: card.description.clone(), image };
        self.ctx.send(Event::Preview { account: self.ctx.id.clone(), url: url.clone(), preview: Some(text(None)) });
        let Some((proxy, w, h)) = card.image.clone() else { return };
        let preview = text(None);
        let (client, p, ev, id, sem, log) = (self.rest.client().clone(), self.rest.profile().clone(), self.ctx.events.clone(), self.ctx.id.clone(), self.fetches.clone(), self.log.clone());
        tokio::spawn(async move {
            let _turn = sem.acquire().await;
            let image = match cdn::get(&client, &p, &cdn::thumbnail(&proxy, w, h, CARD_SIDE)).await {
                Ok(bytes) => tokio::task::spawn_blocking(move || zeux_core::media::decode(&bytes, CARD_SIDE).ok()).await.unwrap_or(None),
                Err(e) => {
                    // the host only: the path names the link
                    let host = proxy.split("://").nth(1).and_then(|r| r.split('/').next()).unwrap_or("");
                    log.note(&format!("link card picture from {host}: {e}"));
                    None
                }
            };
            if image.is_some() {
                ev.send(Event::Preview { account: id, url, preview: Some(zeux_core::LinkPreview { image, ..preview }) });
            }
        });
    }

    fn send_members(&self, room: &str) {
        let Some(st) = &self.st else { return };
        // a thread shows its channel's member list
        let list = st.chan(room).filter(|(_, c)| c.is_thread()).and_then(|(_, c)| c.parent.clone()).unwrap_or_else(|| room.to_string());
        self.ctx.send(Event::Members { account: self.ctx.id.clone(), room: self.key_of(room), members: st.members(&list), groups: st.mention_groups(room) });
    }

    fn send_typing(&self) {
        let Some(room) = &self.open else { return };
        let mut names: Vec<String> = self.typing.keys().cloned().collect();
        names.sort();
        self.ctx.send(Event::Typing { account: self.ctx.id.clone(), room: self.key_of(room), names });
    }

    /// The page the client would be on for a channel (the requests' Referer).
    fn referer(&self, room: &str) -> String {
        match self.st.as_ref().and_then(|s| s.guild_of(room)) {
            Some(g) => format!("{ORIGIN}/channels/{}/{room}", g.id),
            None => format!("{ORIGIN}/channels/@me/{room}"),
        }
    }

    fn spawn_rest(&self, f: impl FnOnce(Arc<Rest>) -> tokio::task::JoinHandle<()>) {
        f(self.rest.clone());
    }

    fn fetch_messages(&mut self, room: &str, before: Option<String>) {
        if self.loading.as_deref() == Some(room) {
            return;
        }
        self.loading = Some(room.to_string());
        let path = match &before {
            Some(b) => format!("/channels/{room}/messages?before={b}&limit={PAGE}"),
            None => format!("/channels/{room}/messages?limit={PAGE}"),
        };
        let referer = self.referer(room);
        let (tx, channel, older) = (self.done_tx.clone(), room.to_string(), before.is_some());
        self.spawn_rest(|rest| {
            tokio::spawn(async move {
                let result = rest.get(&path, &referer).await;
                let _ = tx.send(Done::Messages { channel, older, result });
            })
        });
    }

    /// The user opened a channel (`again`: the same one after reconnecting).
    async fn open_room(&mut self, room: &str, again: bool, read: bool) {
        let changed = self.open.as_deref() != Some(room);
        self.open = Some(room.to_string());
        self.focused = read;
        if changed {
            self.typing.clear();
            self.ack_at = None;
        }
        let Some(st) = &self.st else { return };
        // a guild channel: what the client subscribes to for the channel on screen
        let mut can_read = true;
        let mut kind = model::GUILD_TEXT;
        if let Some((g, c)) = st.chan(room) {
            kind = c.kind;
            can_read = g.permissions(&st.me.id, c) & READ_MESSAGE_HISTORY != 0;
            // a thread: the subscription of the channel it's in (as when it's opened from there)
            let sub = if c.is_thread() { c.parent.clone().unwrap_or_else(|| c.id.clone()) } else { c.id.clone() };
            let key = (g.id.clone(), sub);
            if self.subscribed.as_ref() != Some(&key) && !c.is_voice() {
                let v = subscribe(&key.0, &key.1);
                if self.gw.send(&v).await.is_ok() {
                    self.subscribed = Some(key);
                }
            }
        } else if st.dm(room).is_none() {
            return;
        }
        self.send_members(room);
        if matches!(kind, model::GUILD_VOICE | model::GUILD_STAGE | model::GUILD_FORUM | model::GUILD_MEDIA) || !can_read {
            let st = self.st.as_mut().unwrap();
            st.timelines.entry(room.to_string()).or_insert(Timeline { msgs: Vec::new(), at_start: true });
            self.send_timeline(room);
            if matches!(kind, model::GUILD_FORUM | model::GUILD_MEDIA) && changed {
                self.ctx.notice("Forum channels open in Discord for now.");
            }
            return;
        }
        // the cached messages when they're up to date, else the latest page
        let st = self.st.as_ref().unwrap();
        let last = st.chan(room).map(|(_, c)| c.last).or_else(|| st.dm(room).map(|d| d.last)).unwrap_or(0);
        let fresh = st.timelines.get(room).is_some_and(|tl| tl.msgs.last().map(|m| m.info.id.parse::<u64>().unwrap_or(0)).unwrap_or(0) >= last);
        if fresh && !again {
            self.send_timeline(room);
            self.want_ack();
        } else {
            self.fetch_messages(room, None);
        }
    }

    /// Marks the open channel read soon, if it has something unread and Zeux has the focus.
    fn want_ack(&mut self) {
        let (Some(room), true) = (&self.open, self.focused) else { return };
        let Some(st) = &self.st else { return };
        let newest = st.timelines.get(room).and_then(|tl| tl.msgs.last()).map(|m| m.info.id.parse::<u64>().unwrap_or(0)).unwrap_or(0);
        let read = st.read.get(room).map(|r| r.last_read).unwrap_or(0);
        if newest > read && self.ack_at.is_none() {
            self.ack_at = Some(Instant::now() + Duration::from_millis(1000 + jitter_ms(1500)));
        }
    }

    fn ack_now(&mut self) {
        self.ack_at = None;
        let (Some(room), true) = (self.open.clone(), self.focused) else { return };
        let Some(st) = self.st.as_mut() else { return };
        let Some(newest) = st.timelines.get(&room).and_then(|tl| tl.msgs.last()).map(|m| m.info.id.clone()) else { return };
        let id = newest.parse::<u64>().unwrap_or(0);
        let r = st.read.entry(room.clone()).or_default();
        if id <= r.last_read {
            return;
        }
        r.last_read = id;
        r.mentions = 0;
        self.dirty();
        let now = chrono::Utc::now().timestamp_millis().max(0) as u64;
        let body = json!({"token": null, "last_viewed": days_since_epoch(now)});
        let (path, referer, tx) = (format!("/channels/{room}/messages/{newest}/ack"), self.referer(&room), self.done_tx.clone());
        self.spawn_rest(|rest| {
            tokio::spawn(async move {
                let _ = tx.send(Done::Other(rest.post(&path, &body, &referer).await));
            })
        });
    }

    /// A REST call came back. Some: the account must stop (why).
    async fn finished(&mut self, d: Done) -> Option<String> {
        match d {
            Done::Other(Err(RestError::Stop(why))) | Done::Wrote { result: Err(RestError::Stop(why)), .. } | Done::Sent { result: Err(RestError::Stop(why)), .. } => Some(why),
            Done::Other(_) | Done::Wrote { result: Ok(_), .. } => None,
            Done::Wrote { what, result: Err(e) } => {
                self.ctx.notice(&format!("Couldn't {what} on Discord: {e}"));
                None
            }
            Done::Sent { result: Ok(v), .. } => {
                // Discord's copy, in case the gateway's is late
                if v.get("id").is_some() {
                    self.dispatch("MESSAGE_CREATE", v).await;
                }
                None
            }
            Done::Sent { channel, nonce, result: Err(e) } => {
                if self.st.as_mut().is_some_and(|st| st.failed(&channel, &nonce)) && self.open.as_deref() == Some(channel.as_str()) {
                    self.send_timeline(&channel);
                }
                self.ctx.notice(&format!("Discord didn't take the message: {e}"));
                None
            }
            Done::Pins { channel, room, result } => {
                let v = match result {
                    Ok(v) => v,
                    Err(RestError::Stop(why)) => return Some(why),
                    Err(e) => {
                        self.ctx.notice(&format!("Couldn't load the pinned messages: {e}"));
                        Value::Null
                    }
                };
                let st = self.st.as_mut()?;
                let messages = v.get("items").and_then(Value::as_array).map(|items| items.iter().filter_map(|i| i.get("message")).map(|m| st.message(m).info).collect()).unwrap_or_default();
                let _ = channel; // a pin's message is kept with the others, not in the timeline
                self.ctx.send(Event::Pins { account: self.ctx.id.clone(), room, messages, loading: false });
                None
            }
            Done::Messages { channel, older, result } => {
                if self.loading.as_deref() == Some(channel.as_str()) {
                    self.loading = None;
                }
                let list = match result {
                    Ok(v) => v,
                    Err(RestError::Stop(why)) => return Some(why),
                    Err(e) => {
                        self.ctx.notice(&format!("Couldn't load the messages: {e}"));
                        return None;
                    }
                };
                let st = self.st.as_mut()?;
                let raw = list.as_array().cloned().unwrap_or_default();
                let at_start = raw.len() < PAGE;
                // newest first from the API
                let mut page: Vec<model::Msg> = raw.iter().rev().map(|m| st.message(m)).collect();
                let tl = st.timelines.entry(channel.clone()).or_default();
                if older {
                    page.retain(|m| !tl.msgs.iter().any(|x| x.info.id == m.info.id));
                    page.append(&mut tl.msgs);
                    tl.msgs = page;
                    tl.at_start = at_start;
                } else {
                    *tl = Timeline { msgs: page, at_start };
                }
                if let Some(newest) = tl.msgs.last().map(|m| m.info.id.parse::<u64>().unwrap_or(0)) {
                    let newest = newest;
                    if let Some(c) = st.guilds.iter_mut().find_map(|g| g.channels.iter_mut().find(|c| c.id == channel)) {
                        c.last = c.last.max(newest);
                    }
                }
                if self.open.as_deref() == Some(channel.as_str()) {
                    self.send_timeline(&channel);
                    self.want_ack();
                }
                None
            }
        }
    }

    /// A command from the UI. false: the account is gone.
    async fn command(&mut self, cmd: AccountCommand) -> bool {
        let cmd = self.to_channels(cmd);
        match cmd {
            AccountCommand::Logout => {
                self.logout().await;
                return false;
            }
            AccountCommand::Open { room, read } => self.open_key(&room, read).await,
            // (only what Discord sent by itself: asking for chats nobody opened isn't what its
            // own client does)
            AccountCommand::News { room, most } => {
                let Some(st) = &self.st else { return true };
                let messages = st.news(&Self::channel_of(&room), most as usize);
                if !messages.is_empty() {
                    self.ctx.send(Event::News { account: self.ctx.id.clone(), room, messages });
                }
            }
            AccountCommand::Close => {
                self.focused = false;
                self.ack_at = None;
            }
            AccountCommand::LoadOlder { room } => {
                let oldest = self.st.as_ref().and_then(|s| s.timelines.get(&room)).filter(|tl| !tl.at_start).and_then(|tl| tl.msgs.first()).map(|m| m.info.id.clone());
                if let Some(before) = oldest {
                    self.fetch_messages(&room, Some(before));
                }
            }
            AccountCommand::MarkRead { rooms } => self.mark_read(rooms),
            AccountCommand::Avatar { url } => {
                let (client, p, ev, id, sem) = (self.rest.client().clone(), self.rest.profile().clone(), self.ctx.events.clone(), self.ctx.id.clone(), self.fetches.clone());
                tokio::spawn(async move {
                    let _turn = sem.acquire().await;
                    let (picture, animation) = match cdn::get(&client, &p, &url).await {
                        Ok(bytes) => tokio::task::spawn_blocking(move || {
                            let anim = zeux_core::media::decode_animation(&bytes, 128).filter(|a| a.frames.len() > 1);
                            (zeux_core::media::decode(&bytes, 128).ok(), anim)
                        })
                        .await
                        .unwrap_or((None, None)),
                        Err(_) => (None, None),
                    };
                    ev.send(Event::Avatar { account: id, url, picture, animation });
                });
            }
            AccountCommand::Media { room, event, full, max_side } => {
                let attach = self.st.as_ref().and_then(|s| s.timelines.get(&room)).and_then(|tl| tl.msgs.iter().find(|m| m.info.id == event)).and_then(|m| m.attach.clone());
                let Some(a) = attach else {
                    self.ctx.send(Event::Media { account: self.ctx.id.clone(), event, full, picture: None, animation: None, more: false, error: "not in the open channel".into() });
                    return true;
                };
                let url = if full || a.proxy_url.is_empty() { a.url.clone() } else { cdn::thumbnail(&a.proxy_url, a.width, a.height, max_side) };
                let (client, p, ev, id, sem) = (self.rest.client().clone(), self.rest.profile().clone(), self.ctx.events.clone(), self.ctx.id.clone(), self.fetches.clone());
                tokio::spawn(async move {
                    let _turn = sem.acquire().await;
                    let side = if full { 4096 } else { max_side.max(64) };
                    // the still, then the frames when it moves
                    let error = match cdn::get(&client, &p, &url).await {
                        Ok(bytes) => {
                            let (ev, id, event) = (ev.clone(), id.clone(), event.clone());
                            let send = move |picture, animation, more| ev.send(Event::Media { account: id.clone(), event: event.clone(), full, picture, animation, more, error: String::new() });
                            tokio::task::spawn_blocking(move || zeux_core::media::in_steps(&bytes, side, full, send).err()).await.unwrap_or_else(|_| Some("couldn't decode".into()))
                        }
                        Err(e) => Some(e),
                    };
                    if let Some(error) = error {
                        ev.send(Event::Media { account: id, event, full, picture: None, animation: None, more: false, error });
                    }
                });
            }
            AccountCommand::SaveMedia { room, event, path, then } => {
                let url = self.st.as_ref().and_then(|s| s.timelines.get(&room)).and_then(|tl| tl.msgs.iter().find(|m| m.info.id == event)).and_then(|m| m.attach.as_ref().map(|a| a.url.clone()));
                match url {
                    Some(u) => self.save(u, path, then),
                    None => self.ctx.notice("Open the channel again to save that"),
                }
            }
            AccountCommand::SaveAvatar { url, path, then } => self.save(url.replace("?size=80", "?size=4096").replace("?size=96", "?size=4096"), path, then),
            AccountCommand::StreamUrl { room, event, .. } => {
                let url = self.st.as_ref().and_then(|s| s.timelines.get(&room)).and_then(|tl| tl.msgs.iter().find(|m| m.info.id == event)).and_then(|m| m.attach.as_ref().map(|a| a.url.clone())).unwrap_or_default();
                self.ctx.send(Event::StreamUrl { account: self.ctx.id.clone(), event, url, header: String::new() });
            }
            AccountCommand::Preview { url } => {
                let card = self.st.as_ref().and_then(|s| s.embeds.get(&url).cloned());
                match card {
                    Some(card) => self.send_card(url, card),
                    None => {
                        if self.asked.len() > 500 {
                            self.asked.clear();
                        }
                        self.asked.insert(url.clone());
                        self.ctx.send(Event::Preview { account: self.ctx.id.clone(), url, preview: None });
                    }
                }
            }
            AccountCommand::Pins { room } => self.pins(&room),
            AccountCommand::Threads { room } => {
                // the active threads Discord already sent (READY, THREAD_* events): nothing is asked
                let messages = self.st.as_ref().map(|s| s.threads_of(&room).into_iter().map(|c| s.thread_row(c)).collect()).unwrap_or_default();
                self.ctx.send(Event::Threads { account: self.ctx.id.clone(), room: self.key_of(&room), messages, loading: false });
            }
            AccountCommand::Typing { room, typing } => self.typing_now(&room, typing),
            AccountCommand::Send { room, text, reply_to } => self.send_text(&room, &text, reply_to.as_deref()),
            AccountCommand::SendFile { room, path, reply_to } => self.send_file(&room, &path, reply_to.as_deref()),
            AccountCommand::React { room, event, key } => self.react(&room, &event, &key),
            AccountCommand::Edit { room, event, text } => self.edit(&room, &event, &text),
            AccountCommand::Redact { room, event } => self.delete(&room, &event),
            AccountCommand::Forward { .. } | AccountCommand::Pin { .. } => self.ctx.notice("Forwarding and pinning open in Discord for now (low-risk mode)."),
            AccountCommand::StartChat { .. } | AccountCommand::AnswerInvite { .. } => self.ctx.notice("New conversations and invites open in Discord (low-risk mode)."),
            AccountCommand::Mute { .. } | AccountCommand::Notify { .. } => self.ctx.notice("Change notifications in the Discord app for now (low-risk mode)."),
            _ => {}
        }
        true
    }

    /// The app's room keys made channel ids (a thread's key names its own channel).
    fn to_channels(&self, cmd: AccountCommand) -> AccountCommand {
        use AccountCommand as C;
        let ch = |r: String| Self::channel_of(&r);
        // the message a thread started from lives in the thread's channel: what's done to it
        // goes there
        let parent = |room: String, event: &str| {
            let c = Self::channel_of(&room);
            self.st.as_ref().and_then(|s| s.chan(&c)).filter(|(_, t)| t.is_thread() && t.id == event).and_then(|(_, t)| t.parent.clone()).unwrap_or(c)
        };
        match cmd {
            C::React { room, event, key } => C::React { room: parent(room, &event), event, key },
            C::Edit { room, event, text } => C::Edit { room: parent(room, &event), event, text },
            C::Redact { room, event } => C::Redact { room: parent(room, &event), event },
            C::LoadOlder { room } => C::LoadOlder { room: ch(room) },
            C::Media { room, event, full, max_side } => C::Media { room: ch(room), event, full, max_side },
            C::SaveMedia { room, event, path, then } => C::SaveMedia { room: ch(room), event, path, then },
            C::StreamUrl { room, event, path } => C::StreamUrl { room: ch(room), event, path },
            C::Pins { room } => C::Pins { room: ch(room) },
            C::Typing { room, typing } => C::Typing { room: ch(room), typing },
            C::Send { room, text, reply_to } => C::Send { room: ch(room), text, reply_to },
            C::SendFile { room, path, reply_to } => C::SendFile { room: ch(room), path, reply_to },
            other => other,
        }
    }

    /// The app opened a room, or a thread in it.
    async fn open_key(&mut self, key: &str, read: bool) {
        let Some(thread) = zeux_core::split_thread(key).1 else {
            self.thread_key = None;
            return self.open_room(key, false, read).await;
        };
        let known = self.st.as_ref().is_some_and(|s| s.chan(thread).is_some_and(|(_, c)| c.is_thread()));
        if !known {
            // a message without a thread: starting one is for the Discord app
            self.ctx.notice("Start threads in the Discord app for now (low-risk mode).");
            self.ctx.send(Event::Timeline { account: self.ctx.id.clone(), room: key.to_string(), messages: Vec::new(), at_start: true });
            return;
        }
        self.thread_key = Some((thread.to_string(), key.to_string()));
        self.open_room(thread, false, read).await;
    }

    /// The pins panel: the channel's pinned messages, asked when the panel opens (the newest
    /// pins first, one page of 50, Discord's default).
    fn pins(&mut self, channel: &str) {
        let Some(st) = &self.st else { return };
        if st.chan(channel).is_none() && st.dm(channel).is_none() {
            return;
        }
        if st.perms(channel) & READ_MESSAGE_HISTORY == 0 {
            self.ctx.send(Event::Pins { account: self.ctx.id.clone(), room: self.key_of(channel), messages: Vec::new(), loading: false });
            return;
        }
        let (path, referer, tx, room) = (format!("/channels/{channel}/messages/pins"), self.referer(channel), self.done_tx.clone(), self.key_of(channel));
        let channel = channel.to_string();
        self.spawn_rest(|rest| {
            tokio::spawn(async move {
                let result = rest.get(&path, &referer).await;
                let _ = tx.send(Done::Pins { channel, room, result });
            })
        });
    }

    fn save(&self, url: String, path: String, then: AfterSave) {
        let (client, p, ev, id) = (self.rest.client().clone(), self.rest.profile().clone(), self.ctx.events.clone(), self.ctx.id.clone());
        tokio::spawn(async move {
            let r = match cdn::get(&client, &p, &url).await {
                Ok(bytes) => {
                    let tmp = format!("{path}.tmp");
                    std::fs::write(&tmp, &bytes).and_then(|_| std::fs::rename(&tmp, &path)).map_err(|e| e.to_string())
                }
                Err(e) => Err(e),
            };
            let (text, then) = match (r, then) {
                (Ok(()), AfterSave::Toast) => (format!("Saved to {path}"), AfterSave::Toast),
                (Ok(()), AfterSave::Open) => match open_file(&path) {
                    Ok(()) => (String::new(), AfterSave::Open),
                    Err(e) => (format!("Saved to {path}, but couldn't open it: {e}"), AfterSave::Toast),
                },
                (Ok(()), t) => (String::new(), t),
                (Err(e), _) => (format!("Couldn't download it: {e}"), AfterSave::Toast),
            };
            ev.send(Event::Saved { account: id, text, path, then });
        });
    }

    /// "Mark as read" on channels: one bulk ack, as the client sends it.
    fn mark_read(&mut self, rooms: Vec<String>) {
        let Some(st) = self.st.as_mut() else { return };
        let mut states = Vec::new();
        for room in rooms {
            let last = st.chan(&room).map(|(_, c)| c.last).or_else(|| st.dm(&room).map(|d| d.last)).unwrap_or(0);
            let r = st.read.entry(room.clone()).or_default();
            if last == 0 || last <= r.last_read && r.mentions == 0 {
                continue;
            }
            r.last_read = last;
            r.mentions = 0;
            states.push(json!({"channel_id": room, "message_id": last.to_string(), "read_state_type": 0}));
        }
        if states.is_empty() {
            return;
        }
        self.dirty();
        // at most 100 per call, as the client sends them
        for chunk in states.chunks(100) {
            let body = json!({"read_states": chunk});
            let tx = self.done_tx.clone();
            self.spawn_rest(|rest| {
                tokio::spawn(async move {
                    let _ = tx.send(Done::Other(rest.post("/read-states/ack-bulk", &body, &format!("{ORIGIN}/channels/@me")).await));
                })
            });
        }
    }
}

/// Writing (Phase 4).
impl Online {
    /// Writing is on (Settings) and the account is up. Else tells the user why not.
    fn may_write(&self) -> bool {
        if !zeux_core::discord_writing() {
            self.ctx.notice("Zeux only reads Discord until you turn on Settings → Accounts → Write to Discord (after a few days of reading without trouble). Write in the Discord app meanwhile.");
            return false;
        }
        if self.st.is_none() {
            self.ctx.notice("Discord isn't connected yet");
            return false;
        }
        true
    }

    /// We may send in the channel (`also`: another permission that's needed).
    fn can_send(&self, room: &str, also: u64) -> bool {
        let Some(st) = &self.st else { return false };
        if let Some((_, c)) = st.chan(room) {
            if c.is_voice() || matches!(c.kind, model::GUILD_FORUM | model::GUILD_MEDIA | model::GUILD_CATEGORY) {
                self.ctx.notice("Send to this channel in the Discord app");
                return false;
            }
        } else {
            let Some(d) = st.dm(room) else { return false };
            if d.unstarted() {
                self.ctx.notice("Send this person the first message in the Discord app: Discord may take one from Zeux for spam");
                return false;
            }
        }
        if let Some((_, c)) = st.chan(room).filter(|(_, c)| c.is_thread()) {
            if c.archived || c.locked {
                self.ctx.notice("This thread is archived or locked: write in the Discord app");
                return false;
            }
        }
        if let Some(left) = st.timeout_left(room) {
            self.ctx.notice(&format!("You're timed out on this server for {} more", span(left)));
            return false;
        }
        let need = st.send_perm(room) | also;
        if st.perms(room) & need != need {
            self.ctx.notice("You can't send that in this channel");
            return false;
        }
        true
    }

    /// A message we can act on: Discord's, not our copy still sending.
    fn sent_msg(&self, room: &str, event: &str) -> Option<&model::Msg> {
        let m = self.st.as_ref()?.msg(room, event)?;
        if m.info.pending || m.info.failed {
            self.ctx.notice("That message isn't on Discord yet");
            return None;
        }
        Some(m)
    }

    fn typing_now(&mut self, room: &str, typing: bool) {
        // Discord has no "stopped typing": it ends by itself or with the message
        if !typing || !zeux_core::discord_writing() || !zeux_core::presence().typing || self.st.is_none() {
            return;
        }
        if self.typed.as_ref().is_some_and(|(r, at)| r == room && at.elapsed() < TYPING_EVERY) {
            return;
        }
        let st = self.st.as_ref().unwrap();
        let ok = match st.chan(room) {
            Some((_, c)) => !c.is_voice() && !c.archived && st.perms(room) & st.send_perm(room) != 0,
            None => st.dm(room).is_some_and(|d| !d.unstarted()),
        };
        if !ok {
            return;
        }
        self.typed = Some((room.to_string(), Instant::now()));
        let (path, referer, tx) = (format!("/channels/{room}/typing"), self.referer(room), self.done_tx.clone());
        self.spawn_rest(|rest| {
            tokio::spawn(async move {
                let _ = tx.send(Done::Other(rest.send(wreq::Method::POST, &path, None, &referer).await));
            })
        });
    }

    fn send_text(&mut self, room: &str, text: &str, reply_to: Option<&str>) {
        let text = text.trim_end();
        if text.trim().is_empty() || !self.may_write() || !self.can_send(room, 0) {
            return;
        }
        // too long: as several (its mentions and emoji are longer as Discord writes them)
        let encoded = |t: &str| self.st.as_ref().map_or(t.chars().count(), |s| s.encode(room, t, "").chars().count());
        if encoded(text) > MAX_TEXT {
            let mut most = MAX_TEXT;
            let mut parts = split(text, Limit { chars: most, bytes: 0 });
            while most > 200 && parts.iter().any(|p| encoded(p) > MAX_TEXT) {
                most -= 100;
                parts = split(text, Limit { chars: most, bytes: 0 });
            }
            if parts.len() < 2 || parts.iter().any(|p| encoded(p) > MAX_TEXT) {
                self.ctx.notice(&format!("Discord takes up to {MAX_TEXT} characters in a message"));
                return;
            }
            let mut reply_to = reply_to;
            for p in parts {
                self.send_text(room, &p, reply_to.take());
            }
            return;
        }
        // a reply to a thread's first message is the thread itself: it goes without the
        // reference (that message lives in the thread's channel)
        let reply_to = reply_to.filter(|r| *r != room);
        let reply = match reply_to {
            Some(r) => match self.sent_msg(room, r) {
                Some(_) => Some(r.to_string()),
                None => return,
            },
            None => None,
        };
        let nonce = nonce();
        let content = self.st.as_ref().map(|s| s.encode(room, text, "")).unwrap_or_else(|| text.to_string());
        let mut body = json!({"mobile_network_type": "unknown", "content": content, "nonce": nonce, "tts": false});
        if let Some(r) = &reply {
            body["message_reference"] = self.reference(room, r);
        }
        body["flags"] = json!(0);
        // too soon for the channel's slow mode: Discord would refuse it, so it isn't sent. The
        // text stays in the chat, marked as not sent
        if let Some(left) = self.slow_left(room) {
            self.ctx.notice(&format!("Slow mode: you can write here again in {}", span(left)));
            let st = self.st.as_mut().unwrap();
            if st.pending(room, &nonce, text, "", reply.as_deref()) && st.failed(room, &nonce) && self.open.as_deref() == Some(room) {
                self.send_timeline(room);
            }
            return;
        }
        self.post_message(room, nonce, text, "", reply.as_deref(), body, None);
    }

    fn slow_left(&self, room: &str) -> Option<u64> {
        self.st.as_ref()?.slow_left(room, model::now_ms())
    }

    /// What a reply points at, as the client sends it.
    fn reference(&self, room: &str, msg: &str) -> Value {
        match self.st.as_ref().and_then(|s| s.guild_of(room)) {
            Some(g) => json!({"guild_id": g.id, "channel_id": room, "message_id": msg}),
            None => json!({"channel_id": room, "message_id": msg}),
        }
    }

    /// Shows our copy, then sends (after the upload, if there's a file).
    #[allow(clippy::too_many_arguments)]
    fn post_message(&mut self, room: &str, nonce: String, text: &str, file: &str, reply: Option<&str>, body: Value, upload: Option<Upload>) {
        let st = self.st.as_mut().unwrap();
        if st.pending(room, &nonce, text, file, reply) && self.open.as_deref() == Some(room) {
            self.send_timeline(room);
        }
        self.typed = None;
        let (path, referer, tx, channel, log) = (format!("/channels/{room}/messages"), self.referer(room), self.done_tx.clone(), room.to_string(), self.log.clone());
        // after the one before it in the channel, so they come in the order they were written
        let (done, next) = tokio::sync::oneshot::channel::<()>();
        let before = self.sends.insert(room.to_string(), next);
        self.spawn_rest(|rest| {
            tokio::spawn(async move {
                let _done = done;
                if let Some(b) = before {
                    let _ = b.await;
                }
                let mut body = body;
                if let Some(up) = upload {
                    match upload_file(&rest, &log, &channel, &referer, &up).await {
                        Ok(uploaded) => body["attachments"] = json!([{"id": "0", "filename": up.name, "uploaded_filename": uploaded}]),
                        Err(e) => {
                            let _ = tx.send(Done::Sent { channel, nonce, result: Err(e) });
                            return;
                        }
                    }
                }
                let result = rest.post_from(&path, &body, &referer, "chat_input").await;
                let _ = tx.send(Done::Sent { channel, nonce, result });
            })
        });
    }

    fn send_file(&mut self, room: &str, path: &str, reply_to: Option<&str>) {
        if !self.may_write() || !self.can_send(room, ATTACH_FILES) {
            return;
        }
        if let Some(left) = self.slow_left(room) {
            self.ctx.notice(&format!("Slow mode: you can send here again in {}", span(left)));
            return;
        }
        let file = std::path::Path::new(path);
        let size = match std::fs::metadata(file) {
            Ok(m) if m.is_file() => m.len(),
            _ => {
                self.ctx.notice("Couldn't read that file");
                return;
            }
        };
        if size == 0 || size > MAX_FILE {
            self.ctx.notice(&format!("Discord takes files up to {} MB here; send bigger ones in the Discord app", MAX_FILE / 1024 / 1024));
            return;
        }
        let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
        let reply_to = reply_to.filter(|r| *r != room);
        let reply = match reply_to {
            Some(r) => match self.sent_msg(room, r) {
                Some(_) => Some(r.to_string()),
                None => return,
            },
            None => None,
        };
        let nonce = nonce();
        // the client's body for a message with uploaded files
        let mut body = json!({"mobile_network_type": "unknown", "content": "", "nonce": nonce, "channel_id": room, "type": 0, "sticker_ids": []});
        if let Some(r) = &reply {
            body["message_reference"] = self.reference(room, r);
        }
        let up = Upload { path: path.to_string(), name: name.clone() };
        self.post_message(room, nonce, "", &name, reply.as_deref(), body, Some(up));
    }

    fn edit(&mut self, room: &str, event: &str, text: &str) {
        let text = text.trim_end();
        if !self.may_write() {
            return;
        }
        let Some(m) = self.sent_msg(room, event) else { return };
        if !m.info.own {
            return;
        }
        if text.trim().is_empty() && m.attach.is_none() {
            self.ctx.notice("An empty message can't be saved; delete it instead");
            return;
        }
        if text.chars().count() > MAX_TEXT {
            self.ctx.notice(&format!("Discord takes up to {MAX_TEXT} characters in a message"));
            return;
        }
        if m.info.text == text {
            return;
        }
        // its mentions, channels and emoji go back as tags where they're still written
        let content = self.st.as_ref().map(|s| s.encode(room, text, &m.raw)).unwrap_or_else(|| text.to_string());
        if content.chars().count() > MAX_TEXT {
            self.ctx.notice(&format!("Discord takes up to {MAX_TEXT} characters in a message"));
            return;
        }
        let body = json!({"content": content});
        let (path, referer, tx) = (format!("/channels/{room}/messages/{event}"), self.referer(room), self.done_tx.clone());
        self.spawn_rest(|rest| {
            tokio::spawn(async move {
                let _ = tx.send(Done::Wrote { what: "edit the message", result: rest.send(wreq::Method::PATCH, &path, Some(&body), &referer).await });
            })
        });
    }

    fn delete(&mut self, room: &str, event: &str) {
        // our copy of a message that never went: only here
        let Some(st) = self.st.as_mut() else { return };
        if let Some(tl) = st.timelines.get_mut(room) {
            let before = tl.msgs.len();
            tl.msgs.retain(|m| !(m.info.id == event && m.info.failed));
            if tl.msgs.len() != before {
                self.send_timeline(room);
                return;
            }
        }
        if !self.may_write() {
            return;
        }
        let Some(m) = self.sent_msg(room, event) else { return };
        let st = self.st.as_ref().unwrap();
        if !m.info.own && st.perms(room) & MANAGE_MESSAGES == 0 {
            self.ctx.notice("You can only delete your own messages here");
            return;
        }
        let (path, referer, tx) = (format!("/channels/{room}/messages/{event}"), self.referer(room), self.done_tx.clone());
        self.spawn_rest(|rest| {
            tokio::spawn(async move {
                let _ = tx.send(Done::Wrote { what: "delete the message", result: rest.send(wreq::Method::DELETE, &path, None, &referer).await });
            })
        });
    }

    /// Adds our reaction, or takes it back if it's there.
    fn react(&mut self, room: &str, event: &str, key: &str) {
        if key.is_empty() || !self.may_write() {
            return;
        }
        let Some(m) = self.sent_msg(room, event) else { return };
        let st = self.st.as_ref().unwrap();
        let existing = m.info.reactions.iter().find(|r| r.key == key);
        let mine = existing.is_some_and(|r| r.mine);
        // a custom emoji goes as name:id; one Zeux hasn't seen can't be named
        let api = if key.starts_with(':') && key.ends_with(':') && key.len() > 2 {
            match st.emoji_ids.get(key) {
                Some(a) => a.clone(),
                None => {
                    self.ctx.notice("React with that emoji in the Discord app");
                    return;
                }
            }
        } else {
            key.to_string()
        };
        if !mine && existing.is_none() && st.perms(room) & ADD_REACTIONS == 0 {
            self.ctx.notice("You can't add new reactions in this channel");
            return;
        }
        if !mine && existing.is_none() && m.info.reactions.len() >= 20 {
            self.ctx.notice("This message has as many different reactions as Discord allows");
            return;
        }
        let e = percent_encode(&api);
        let (method, path) = if mine {
            (wreq::Method::DELETE, format!("/channels/{room}/messages/{event}/reactions/{e}/0/@me?location=Message&burst=false"))
        } else {
            let location = if existing.is_some() { "Message" } else { "Message%20Reaction%20Picker" };
            (wreq::Method::PUT, format!("/channels/{room}/messages/{event}/reactions/{e}/@me?location={location}&type=0"))
        };
        let (referer, tx) = (self.referer(room), self.done_tx.clone());
        self.spawn_rest(|rest| {
            tokio::spawn(async move {
                let _ = tx.send(Done::Wrote { what: "react", result: rest.send(method, &path, None, &referer).await });
            })
        });
    }
}

/// A file to upload before its message goes.
struct Upload {
    path: String,
    name: String,
}

/// The client's attachments flow: ask Discord where to put the file, put it there (Google
/// Cloud Storage), and return the name to send the message with.
async fn upload_file(rest: &Rest, log: &SafetyLog, channel: &str, referer: &str, up: &Upload) -> Result<String, RestError> {
    let bytes = zeux_core::details::read(&up.path).await.map_err(|e| RestError::Network(format!("couldn't read the file: {e}")))?;
    // the client's file id is lodash's uniqueId (a page-wide count from 1), its type the
    // browser's (empty when it doesn't know it)
    let id = UPLOAD_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed).to_string();
    let kind = match mime_of(&up.name) {
        "application/octet-stream" => "",
        m => m,
    };
    let body = json!({"files": [{"filename": up.name, "file_size": bytes.len(), "id": id, "is_clip": false, "original_content_type": kind}]});
    let v = rest.post(&format!("/channels/{channel}/attachments"), &body, referer).await?;
    let a = v.pointer("/attachments/0").ok_or_else(|| RestError::Network("Discord gave no upload address".into()))?;
    let (url, uploaded) = (a.get("upload_url").and_then(Value::as_str).unwrap_or(""), a.get("upload_filename").and_then(Value::as_str).unwrap_or(""));
    if !upload_allowed(url) || uploaded.is_empty() {
        return Err(RestError::Network("Discord's upload address isn't one Zeux expects".into()));
    }
    let p = rest.profile();
    let resp = rest
        .client()
        .put(url)
        .header("content-length", bytes.len().to_string())
        .header("sec-ch-ua-platform", format!("\"{}\"", p.host.os))
        .header("user-agent", p.user_agent())
        .header("sec-ch-ua", p.sec_ch_ua())
        .header("content-type", mime_of(&up.name))
        .header("sec-ch-ua-mobile", "?0")
        .header("accept", "*/*")
        .header("origin", ORIGIN)
        .header("sec-fetch-site", "cross-site")
        .header("sec-fetch-mode", "cors")
        .header("sec-fetch-dest", "empty")
        .header("referer", format!("{ORIGIN}/"))
        .header("accept-encoding", "gzip, deflate, br, zstd")
        .header("accept-language", p.host.locale.clone())
        .header("priority", "u=1, i")
        .body(bytes)
        .timeout(Duration::from_secs(600))
        .send()
        .await
        .map_err(|e| RestError::Network(crate::rest::short_error(&e)))?;
    let status = resp.status().as_u16();
    log.rest("PUT", url, status, "upload");
    if !(200..300).contains(&status) {
        return Err(RestError::Network(format!("the upload failed (HTTP {status})")));
    }
    Ok(uploaded.to_string())
}

/// Only Discord's upload bucket on Google Cloud Storage gets the file.
fn upload_allowed(url: &str) -> bool {
    url.strip_prefix("https://").and_then(|r| r.split(['/', '?', '#']).next()).is_some_and(|host| host == "discord-attachments-uploads-prd.storage.googleapis.com")
}

/// The next file id for an upload; it starts where a page that has been open a while might be.
static UPLOAD_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(37);

/// The type Chromium gives a file by its extension.
fn mime_of(name: &str) -> &'static str {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "mp3" => "audio/mpeg",
        "ogg" => "audio/ogg",
        "wav" => "audio/wav",
        "flac" => "audio/flac",
        "txt" => "text/plain",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "json" => "application/json",
        _ => "application/octet-stream",
    }
}

/// A nonce as the client makes one: a snowflake of now.
fn nonce() -> String {
    let now = chrono::Utc::now().timestamp_millis().max(0) as u64;
    (now.saturating_sub(model::EPOCH_MS) << 22).to_string()
}

/// An emoji for a reaction's path (encodeURIComponent).
fn percent_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn open_file(path: &str) -> Result<(), String> {
    #[cfg(windows)]
    let r = std::process::Command::new("explorer").arg(path).spawn();
    #[cfg(target_os = "macos")]
    let r = std::process::Command::new("open").arg(path).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let r = std::process::Command::new("xdg-open").arg(path).spawn();
    r.map(|_| ()).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reactions_and_uploads() {
        assert_eq!(percent_encode("👍"), "%F0%9F%91%8D");
        assert_eq!(percent_encode("blob:123"), "blob%3A123");
        assert!(upload_allowed("https://discord-attachments-uploads-prd.storage.googleapis.com/abc/cat.png?upload_id=x"));
        assert!(!upload_allowed("https://discord-attachments-uploads-prd.storage.googleapis.com.evil.example/x"));
        assert!(!upload_allowed("http://discord-attachments-uploads-prd.storage.googleapis.com/x"));
        assert!(!upload_allowed("https://example.com/x"));
        assert_eq!(mime_of("Cat.PNG"), "image/png");
        assert_eq!(mime_of("notes"), "application/octet-stream");
        let n: u64 = nonce().parse().unwrap();
        assert!(model::ts_of(n) > 1_700_000_000_000);
    }
}
