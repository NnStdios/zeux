//! A signed-in account while Zeux runs: the gateway connection, what it says turned into
//! Zeux's model, and the user's commands (docs/PLAN.md §7.3, phases 2 and 3: reading).
//!
//! Only what the user does starts a request: opening a channel loads its latest 50 messages
//! (`GET /channels/{id}/messages?limit=50`) and marks it read while it's on screen; scrolling
//! up loads older ones; "Mark as read" acks. No history for channels that aren't opened, no
//! member scraping, op 37 only for the channel on screen. Writing (sending, reactions, edits)
//! comes after Gate B.

use crate::cdn;
use crate::gateway::{ConnectError, Ended, Gateway, Incoming, after_close, subscribe};
use crate::model::{self, READ_MESSAGE_HISTORY, State, Timeline, days_since_epoch};
use crate::profile::ORIGIN;
use crate::rest::{Rest, RestError, jitter_ms};
use crate::safety::SafetyLog;
use crate::store::{self, SavedUser};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Semaphore, mpsc};
use tokio::time::{Instant, sleep_until};
use wreq::ws::message::Message;
use zeux_core::{AccountCommand, AfterSave, Ctx, Event, Secret, Status};

/// Messages per page, as the client asks.
const PAGE: usize = 50;

/// A finished REST call, back on the account's loop.
enum Done {
    Messages { channel: String, older: bool, result: Result<Value, RestError> },
    /// An ack or another call whose answer only matters if it stopped the account.
    Other(Result<Value, RestError>),
}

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
}

/// How long a connection must last before its reconnect counter starts over.
const STABLE: Duration = Duration::from_secs(60);

fn backoff(failures: u32) -> Duration {
    let base = 1u64 << failures.min(8);
    Duration::from_millis((base * 1000).min(300_000) + jitter_ms(2000))
}

fn far() -> Instant {
    Instant::now() + Duration::from_secs(365 * 24 * 3600)
}

pub async fn run(ctx: Ctx, rest: Arc<Rest>, token: Secret, me: SavedUser, mut rx: mpsc::UnboundedReceiver<AccountCommand>, log: Arc<SafetyLog>) {
    rest.set_token(Some(token.clone()));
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
                            self.log.gateway(&format!("lost: {}", crate::rest::short_error(&e)));
                            return Some(Ended::Resume);
                        }
                        Some(Ok(Message::Close(frame))) => {
                            let code = frame.as_ref().map(|f| u16::from(f.code.clone())).unwrap_or(1005);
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
                        Ok(Incoming::Dispatch(t, d)) => self.dispatch(&t, d).await,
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
                    if let Some(why) = self.finished(d) {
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
                    self.open_room(&room, true).await;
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

    fn send_timeline(&self, room: &str) {
        let Some(tl) = self.st.as_ref().and_then(|s| s.timelines.get(room)) else { return };
        self.ctx.send(Event::Timeline { account: self.ctx.id.clone(), room: room.to_string(), messages: tl.msgs.iter().map(|m| m.info.clone()).collect(), at_start: tl.at_start });
    }

    fn send_members(&self, room: &str) {
        let Some(st) = &self.st else { return };
        self.ctx.send(Event::Members { account: self.ctx.id.clone(), room: room.to_string(), members: st.members(room) });
    }

    fn send_typing(&self) {
        let Some(room) = &self.open else { return };
        let mut names: Vec<String> = self.typing.keys().cloned().collect();
        names.sort();
        self.ctx.send(Event::Typing { account: self.ctx.id.clone(), room: room.clone(), names });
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
    async fn open_room(&mut self, room: &str, again: bool) {
        let changed = self.open.as_deref() != Some(room);
        self.open = Some(room.to_string());
        self.focused = true;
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
            let key = (g.id.clone(), c.id.clone());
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
    fn finished(&mut self, d: Done) -> Option<String> {
        match d {
            Done::Other(Err(RestError::Stop(why))) => Some(why),
            Done::Other(_) => None,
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
        match cmd {
            AccountCommand::Logout => {
                self.logout().await;
                return false;
            }
            AccountCommand::Open { room } => self.open_room(&room, false).await,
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
                    self.ctx.send(Event::Media { account: self.ctx.id.clone(), event, full, picture: None, animation: None, error: "not in the open channel".into() });
                    return true;
                };
                let url = if full || a.proxy_url.is_empty() { a.url.clone() } else { cdn::thumbnail(&a.proxy_url, a.width, a.height, max_side) };
                let (client, p, ev, id, sem) = (self.rest.client().clone(), self.rest.profile().clone(), self.ctx.events.clone(), self.ctx.id.clone(), self.fetches.clone());
                tokio::spawn(async move {
                    let _turn = sem.acquire().await;
                    let side = if full { 4096 } else { max_side.max(64) };
                    let (picture, animation, error) = match cdn::get(&client, &p, &url).await {
                        Ok(bytes) => tokio::task::spawn_blocking(move || {
                            let anim = zeux_core::media::decode_animation(&bytes, side).filter(|a| a.frames.len() > 1);
                            match zeux_core::media::decode(&bytes, side) {
                                Ok(pic) => (Some(pic), anim, String::new()),
                                Err(e) => (None, None, e),
                            }
                        })
                        .await
                        .unwrap_or((None, None, "couldn't decode".into())),
                        Err(e) => (None, None, e),
                    };
                    ev.send(Event::Media { account: id, event, full, picture, animation, error });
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
            AccountCommand::Preview { url } => self.ctx.send(Event::Preview { account: self.ctx.id.clone(), url, preview: None }),
            AccountCommand::Pins { room } => self.ctx.send(Event::Pins { account: self.ctx.id.clone(), room, messages: Vec::new(), loading: false }),
            AccountCommand::Threads { room } => self.ctx.send(Event::Threads { account: self.ctx.id.clone(), room, messages: Vec::new(), loading: false }),
            // typing goes with sending (Phase 4): nothing goes out yet
            AccountCommand::Typing { .. } => {}
            AccountCommand::Send { .. }
            | AccountCommand::SendFile { .. }
            | AccountCommand::React { .. }
            | AccountCommand::Edit { .. }
            | AccountCommand::Redact { .. }
            | AccountCommand::Forward { .. }
            | AccountCommand::Pin { .. } => self.ctx.notice("Zeux only reads Discord for now (low-risk mode, the read-only trial). Write in the Discord app."),
            AccountCommand::StartChat { .. } | AccountCommand::AnswerInvite { .. } => self.ctx.notice("New conversations and invites open in Discord (low-risk mode)."),
            AccountCommand::Mute { .. } | AccountCommand::Notify { .. } => self.ctx.notice("Change notifications in the Discord app for now (low-risk mode)."),
            _ => {}
        }
        true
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

fn open_file(path: &str) -> Result<(), String> {
    #[cfg(windows)]
    let r = std::process::Command::new("explorer").arg(path).spawn();
    #[cfg(target_os = "macos")]
    let r = std::process::Command::new("open").arg(path).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let r = std::process::Command::new("xdg-open").arg(path).spawn();
    r.map(|_| ()).map_err(|e| e.to_string())
}
