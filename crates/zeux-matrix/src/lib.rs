//! Matrix for Zeux, on matrix-rust-sdk.
//!
//! One task per account. It signs in (password) or restores the saved session, then runs the
//! classic `/sync` loop and, for the room on screen, a `matrix-sdk-ui` [`Timeline`]. Everything
//! is cached in the SDK's SQLite store (state, event cache, E2EE keys), encrypted with a random
//! passphrase kept next to the session.
//!
//! Account folder: `session.json` (homeserver, user, device, access token, store passphrase)
//! and `store/`.

#![recursion_limit = "256"]

mod e2ee;
mod first;
mod index;
mod order;
mod media;
mod pill;
mod room;
mod search;
mod seek;

use futures_util::StreamExt;
use matrix_sdk::authentication::matrix::MatrixSession;
use matrix_sdk::config::SyncSettings;
use matrix_sdk::ruma::api::client::receipt::create_receipt::v3::ReceiptType;
use matrix_sdk::ruma::events::room::message::{MessageType, RoomMessageEventContent, RoomMessageEventContentWithoutRelation};
use matrix_sdk::ruma::events::space::child::SpaceChildEventContent;
use matrix_sdk::ruma::events::space::parent::SpaceParentEventContent;
use matrix_sdk::ruma::events::{Mentions, StateEventType};
use matrix_sdk::ruma::{EventId, OwnedEventId, OwnedRoomId, OwnedTransactionId, OwnedUserId, RoomId, UserId};
use matrix_sdk::notification_settings::{IsEncrypted, IsOneToOne, NotificationSettings, RoomNotificationMode};
use matrix_sdk::ruma::presence::PresenceState;
use matrix_sdk::store::RoomLoadSettings;
use matrix_sdk::encryption::recovery::RecoveryState;
use matrix_sdk::room::edit::EditedContent;
use matrix_sdk::{Client, Room, RoomMemberships, SessionChange};
use matrix_sdk_ui::eyeball_im::{Vector, VectorDiff};
use matrix_sdk_ui::timeline::{
    AnyOtherStateEventContentChange, EventSendState, EventTimelineItem, MembershipChange, MsgLikeKind, RoomExt, RoomPinnedEventsChange, SendTarget, Timeline,
    TimelineDetails, TimelineEventFocusThreadMode, TimelineEventItemId, TimelineFocus, TimelineItem, TimelineItemContent, VirtualTimelineItem,
};
use matrix_sdk_ui::timeline::TimelineReadReceiptTracking;
use matrix_sdk_ui::timeline::thread_list_service::{ThreadListItem, ThreadListPaginationState, ThreadListService};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use zeux_core::split::{Limit, split};
use zeux_core::*;

/// The longest text of one message: an event is 64 KiB at most, with the text in it twice (as
/// written and as HTML), and a third more once encrypted.
const LONGEST: Limit = Limit { chars: 0, bytes: 16_000 };

/// How many of the newest timeline items are sent to the UI.
const SHOWN: usize = 400;

pub struct MatrixConnector;

impl Connector for MatrixConnector {
    fn protocol(&self) -> &'static str {
        "matrix"
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            name: "Matrix".into(),
            reactions: true,
            replies: true,
            edits: true,
            redactions: true,
            resend: true,
            pins: true,
            pinning: true,
            threads: true,
            new_threads: true,
            forward: true,
            search: true,
            uploads: Uploads::Any,
            voice_messages: true,
            receipts: true,
            polls: true,
            spoilers: true,
            moderation: true,
            mentions_only: true,
            profile: true,
            start_chat: true,
            e2ee: true,
            readable_ids: true,
            ..Default::default()
        }
    }
    fn run(&self, ctx: Ctx, start: Start, rx: mpsc::UnboundedReceiver<AccountCommand>) -> BoxFuture {
        Box::pin(run(ctx, start, rx))
    }
}

#[derive(Serialize, Deserialize)]
struct Saved {
    homeserver: String,
    passphrase: String,
    session: MatrixSession,
}

fn session_path(dir: &Path) -> std::path::PathBuf {
    dir.join("session.json")
}

fn save(dir: &Path, s: &Saved) -> std::io::Result<()> {
    let tmp = dir.join("session.json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(s)?)?;
    std::fs::rename(tmp, session_path(dir))
}

fn random_hex(bytes: usize) -> String {
    let mut b = vec![0u8; bytes];
    getrandom::fill(&mut b).expect("OS random numbers");
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// `@nnra:example.org` → `example.org`.
fn server_of(user: &str) -> Option<&str> {
    user.strip_prefix('@').and_then(|u| u.split_once(':')).map(|(_, s)| s).filter(|s| !s.is_empty())
}

fn certificates(roots: &[Vec<u8>]) -> Vec<matrix_sdk::reqwest::Certificate> {
    roots.iter().filter_map(|c| matrix_sdk::reqwest::Certificate::from_der(c).ok()).collect()
}

/// A client for a request the SDK has no call for.
pub(crate) fn plain_client() -> Result<matrix_sdk::reqwest::Client, matrix_sdk::reqwest::Error> {
    let b = matrix_sdk::reqwest::Client::builder();
    match zeux_core::tls::roots() {
        Some(r) => b.tls_certs_only(certificates(r)),
        None => b,
    }
    .build()
}

async fn build_client(dir: &Path, homeserver: &str, passphrase: &str, discover: bool) -> matrix_sdk::Result<Client, matrix_sdk::ClientBuildError> {
    use matrix_sdk::encryption::{BackupDownloadStrategy, EncryptionSettings};
    // (each of its four databases has up to a connection per core, each with a cache of its own:
    // 2 MB by default, a quarter of that here)
    let store = matrix_sdk::SqliteStoreConfig::with_low_memory_config(dir.join("store")).passphrase(Some(passphrase));
    let b = Client::builder()
        .sqlite_store_with_config_and_cache_path(store, None::<&Path>)
        .handle_refresh_tokens()
        // a password login sets up cross-signing and key backup on a fresh account
        .with_encryption_settings(EncryptionSettings {
            auto_enable_cross_signing: true,
            backup_download_strategy: BackupDownloadStrategy::AfterDecryptionFailure,
            auto_enable_backups: true,
        });
    let b = match zeux_core::tls::roots() {
        Some(r) => b.add_root_certificates(certificates(r)).disable_built_in_root_certificates(),
        None => b,
    };
    let b = if discover { b.server_name_or_homeserver_url(homeserver) } else { b.homeserver_url(homeserver) };
    b.build().await
}

async fn login(ctx: &Ctx, homeserver: String, user: String, password: String) -> Result<Client, String> {
    let hs = if homeserver.trim().is_empty() { server_of(user.trim()).unwrap_or("matrix.org").to_string() } else { homeserver.trim().to_string() };
    let passphrase = random_hex(32);
    let client = build_client(&ctx.dir, &hs, &passphrase, true).await.map_err(|e| format!("{hs}: {e}"))?;
    client
        .matrix_auth()
        .login_username(user.trim(), &password)
        .initial_device_display_name("Zeux")
        .await
        .map_err(|e| e.to_string())?;
    let session = client.matrix_auth().session().ok_or("no session after login")?;
    save(&ctx.dir, &Saved { homeserver: client.homeserver().to_string(), passphrase, session }).map_err(|e| format!("can't save the session: {e}"))?;
    Ok(client)
}

async fn restore(ctx: &Ctx) -> Result<Client, String> {
    let raw = std::fs::read(session_path(&ctx.dir)).map_err(|e| format!("no saved session: {e}"))?;
    let saved: Saved = serde_json::from_slice(&raw).map_err(|e| format!("bad session file: {e}"))?;
    let client = build_client(&ctx.dir, &saved.homeserver, &saved.passphrase, false).await.map_err(|e| e.to_string())?;
    client.matrix_auth().restore_session(saved.session, RoomLoadSettings::default()).await.map_err(|e| e.to_string())?;
    Ok(client)
}

/// Changes your own name or picture; what is it now, as the account's loop takes it
/// ("name:…", "avatar:…").
async fn change_profile(client: &Client, change: ProfileChange) -> Result<String, String> {
    let err = |e: matrix_sdk::Error| short_err(&e.to_string());
    let account = client.account();
    match change {
        ProfileChange::Name(n) => {
            let n = n.trim();
            account.set_display_name((!n.is_empty()).then_some(n)).await.map_err(err)?;
            Ok(format!("name:{n}"))
        }
        ProfileChange::Picture(None) => {
            account.set_avatar_url(None).await.map_err(err)?;
            Ok("avatar:".into())
        }
        ProfileChange::Picture(Some(path)) => {
            let file = tokio::fs::read(&path).await.map_err(|e| e.to_string())?;
            let (data, mime) = tokio::task::spawn_blocking(move || zeux_core::media::profile_picture(&file, 1024)).await.map_err(|e| e.to_string())??;
            // (a server that doesn't say its limit still answers for itself)
            if let Ok(max) = client.load_or_fetch_max_upload_size().await.map(u64::from) {
                if data.len() as u64 > max {
                    let size = |n| zeux_core::media::size_text(n);
                    return Err(format!("the picture is {}, and your server takes up to {}", size(data.len() as u64), size(max)));
                }
            }
            let mime: mime::Mime = mime.parse().map_err(|_| "picture type")?;
            Ok(format!("avatar:{}", account.upload_avatar(&mime, data).await.map_err(err)?))
        }
    }
}

fn info(ctx: &Ctx, client: &Client, status: Status, display_name: &str, note: &str) -> AccountInfo {
    AccountInfo {
        id: ctx.id.clone(),
        protocol: "matrix",
        handle: client.user_id().map(|u| u.to_string()).unwrap_or_default(),
        display_name: display_name.to_string(),
        avatar: String::new(),
        server: client.homeserver().host_str().unwrap_or_default().to_string(),
        status,
        note: note.to_string(),
        off: false,
    }
}

async fn run(ctx: Ctx, start: Start, mut rx: mpsc::UnboundedReceiver<AccountCommand>) {
    let mut recovery_key = String::new();
    let fresh = matches!(start, Start::Login(_));
    let client = match start {
        Start::Login(LoginRequest::Matrix { homeserver, user, password, recovery_key: rk }) => {
            recovery_key = rk;
            match login(&ctx, homeserver, user, password).await {
                Ok(c) => c,
                Err(e) => {
                    ctx.send(Event::LoginFailed { protocol: "matrix", error: e });
                    ctx.forget_soon().await;
                    return;
                }
            }
        }
        Start::Login(_) => return,
        // a login that never finished (no session saved): nothing to keep
        Start::Restore if !session_path(&ctx.dir).exists() => {
            ctx.forget_soon().await;
            return;
        }
        Start::Restore => loop {
            match restore(&ctx).await {
                Ok(c) => break c,
                Err(e) => {
                    // keep the folder: the user can sign out of it in Settings, or switch it
                    // off (kept) and on again (tries again)
                    let failed = |off: bool| {
                        Event::Account(AccountInfo {
                            id: ctx.id.clone(),
                            protocol: "matrix",
                            handle: ctx.id.clone(),
                            display_name: String::new(),
                            avatar: String::new(),
                            server: String::new(),
                            status: Status::Offline(if off { "turned off".into() } else { e.clone() }),
                            note: String::new(),
                            off,
                        })
                    };
                    ctx.send(failed(off_path(&ctx.dir).exists()));
                    loop {
                        match rx.recv().await {
                            None => return,
                            Some(AccountCommand::Logout) => {
                                ctx.forget();
                                return;
                            }
                            Some(AccountCommand::Connect { on: false, .. }) => {
                                let _ = std::fs::write(off_path(&ctx.dir), b"");
                                ctx.send(failed(true));
                            }
                            Some(AccountCommand::Connect { on: true, .. }) => {
                                let _ = std::fs::remove_file(off_path(&ctx.dir));
                                break;
                            }
                            Some(_) => {}
                        }
                    }
                }
            }
        },
    };
    if fresh {
        ctx.send(Event::LoggedIn { account: ctx.id.clone() });
    }
    let mut a = Account::new(ctx, client);
    a.onboarding = fresh;
    a.run(rx, recovery_key).await;
}

type DiffStream = Pin<Box<dyn futures_util::Stream<Item = Vec<VectorDiff<Arc<TimelineItem>>>> + Send>>;

struct Open {
    /// what the UI calls it: the room's id, or for a thread the room's and its root's
    /// ([`THREAD`])
    key: String,
    room: OwnedRoomId,
    timeline: Arc<Timeline>,
    items: Vector<Arc<TimelineItem>>,
    /// in a mutex only to make `Account` Sync; never locked (`get_mut`)
    stream: std::sync::Mutex<DiffStream>,
    shown: Vec<MessageInfo>,
    /// How many of the newest items go to the UI: [`SHOWN`], and more each time older ones
    /// are asked for (scrolled up).
    limit: usize,
    /// Megolm sessions of unreadable messages we already asked about (key backup, retry).
    retried: HashSet<String>,
    /// who is typing here, as it changes (stops with the room)
    _typing: Option<Typing>,
    /// on screen, in front of you: what comes in is read at once. Off after `Close` (left for
    /// another chat or page, or Zeux lost the focus), so it stays unread.
    seen: bool,
    /// Replies to messages that weren't loaded, already asked for (who wrote those: a reply to
    /// you mentions you).
    asked_replies: HashSet<OwnedEventId>,
    /// Shown around an older message (`AccountCommand::OpenAt`), not at its latest ones.
    at: bool,
    /// Your role lets you delete what others write.
    may_delete: bool,
    /// The last message read when it was opened (until it's found among the loaded ones), and
    /// when that was: what came later you're there for.
    read_to: Option<(OwnedEventId, u64)>,
    /// The first message after it.
    first_new: Option<OwnedEventId>,
}

/// Who "you" are to a message: what a mention of you looks like.
struct Me<'a> {
    id: &'a UserId,
    /// your display name: named as a word, as Element's push rule has it
    name: &'a str,
    /// your messages in the loaded timeline: a reply to one of them mentions you
    own: HashSet<&'a EventId>,
}

impl Me<'_> {
    /// Whether a message's text names you: your ID, a link to you (a pill), or your display
    /// name as a word of its own.
    fn named_in(&self, body: &str, formatted: Option<&str>) -> bool {
        let id = self.id.as_str();
        let link = format!("matrix.to/#/{}", id.replace('@', "%40").replace(':', "%3A"));
        let in_html = |h: &str| h.contains(id) || h.contains(&link);
        body.contains(id) || formatted.is_some_and(in_html) || (self.name.chars().count() >= 2 && has_word(body, self.name))
    }
}

/// `word` in `text` as a word of its own (not part of a longer one), letter case ignored.
fn has_word(text: &str, word: &str) -> bool {
    let (text, word) = (text.to_lowercase(), word.to_lowercase());
    let part = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    text.match_indices(word.as_str()).any(|(i, _)| !part(text[..i].chars().next_back()) && !part(text[i + word.len()..].chars().next()))
}

/// The open room's typing notices, passed on as names; stops when dropped.
struct Typing {
    task: tokio::task::AbortHandle,
    _guard: matrix_sdk::event_handler::EventHandlerDropGuard,
}

impl Drop for Typing {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn watch_typing(ctx: &Ctx, r: &Room) -> Typing {
    let (guard, mut rx) = r.subscribe_to_typing_notifications();
    let (ev, id, room) = (ctx.events.clone(), ctx.id.clone(), r.clone());
    let me = r.own_user_id().to_owned();
    let task = tokio::spawn(async move {
        while let Ok(users) = rx.recv().await {
            let mut names = Vec::new();
            for u in users.iter().filter(|u| **u != me) {
                let name = match room.get_member_no_sync(u).await {
                    Ok(Some(m)) => m.display_name().map(str::to_string).unwrap_or_else(|| u.localpart().to_string()),
                    _ => u.localpart().to_string(),
                };
                names.push(name);
            }
            ev.send(Event::Typing { account: id.clone(), room: room.room_id().to_string(), names });
        }
    })
    .abort_handle();
    Typing { task, _guard: guard }
}

/// The megolm sessions of the timeline's unreadable messages.
fn utd_sessions(items: &Vector<Arc<TimelineItem>>) -> Vec<String> {
    use matrix_sdk_ui::timeline::EncryptedMessage;
    let mut v: Vec<String> = items
        .iter()
        .filter_map(|i| i.as_event())
        .filter_map(|e| match e.content() {
            TimelineItemContent::MsgLike(ml) => match &ml.kind {
                MsgLikeKind::UnableToDecrypt(EncryptedMessage::MegolmV1AesSha2 { session_id, .. }) => Some(session_id.clone()),
                _ => None,
            },
            _ => None,
        })
        .collect();
    v.sort();
    v.dedup();
    v
}

struct Account {
    ctx: Ctx,
    client: Client,
    me: OwnedUserId,
    name: String,
    avatar: String,
    note: String,
    status: Status,
    open: Option<Open>,
    last_servers: Option<(Vec<ServerInfo>, Vec<DmInfo>)>,
    /// The order last told (Cinny's or Element's): told again only when it changes.
    last_order: Option<Vec<zeux_core::OrderItem>>,
    last_rail: Option<String>,
    marks: Marks,
    /// Rooms already checked by `repair_dms`.
    dm_checked: HashSet<OwnedRoomId>,
    /// DMs started in this run that the account's `m.direct` doesn't list yet.
    starting: Starting,
    last_invites: Option<Vec<InviteInfo>>,
    /// Who you blocked: the server sends nothing of theirs, what came before is left out here.
    blocked: HashSet<OwnedUserId>,
    /// just signed in: walk the user through encryption after the first sync
    onboarding: bool,
    verify: e2ee::Checks,
    /// What its checks say to the account.
    checks: Option<mpsc::UnboundedSender<e2ee::News>>,
    /// Pictures fetched at once (the rest wait their turn).
    fetches: Arc<tokio::sync::Semaphore>,
    /// The last message or file handed to the send queue: the next one waits for it, so they
    /// go out in the order they were sent (text, then its files), not in whichever order their
    /// tasks happen to run.
    sends: Option<tokio::sync::oneshot::Receiver<()>>,
    notif: Option<NotificationSettings>,
    /// Turned off in Settings: no syncing (a file in its folder keeps it so).
    off: bool,
    /// Rooms whose latest event matrix-sdk keeps up to date (it computes it only for rooms
    /// it is asked to follow; the rest never get a time, and the chat list can't order them).
    followed: HashSet<OwnedRoomId>,
    /// When each room last got a message, from the syncs this run: the chat list moves a
    /// room up the moment its message arrives, not once matrix-sdk has worked it out.
    last_msg: HashMap<OwnedRoomId, u64>,
    /// Rooms with messages a notification shows (`AccountCommand::Watch`): their timeline,
    /// which messages, and the task that tells what they are as they change.
    watched: HashMap<String, Watching>,
    /// What's new in rooms that aren't open is looked up for a few at a time.
    newsing: Arc<tokio::sync::Semaphore>,
    /// The search going on (one at a time).
    search: Option<tokio::task::JoinHandle<()>>,
    /// The encrypted rooms' search index, while it's on.
    index: index::Shared,
}

/// A room followed for a notification's messages.
struct Watching {
    /// Built in the task, not in the account's loop (it can ask the server things).
    timeline: Arc<std::sync::OnceLock<Arc<Timeline>>>,
    events: tokio::sync::watch::Sender<Vec<String>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Watching {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Where "turned off" is kept.
fn off_path(dir: &Path) -> PathBuf {
    dir.join("off")
}

impl Account {
    fn new(ctx: Ctx, client: Client) -> Self {
        let me = client.user_id().map(|u| u.to_owned()).expect("signed in");
        let device = client.device_id().map(|d| d.to_string()).unwrap_or_default();
        Account { ctx, client, name: me.localpart().to_string(), avatar: String::new(), me, note: format!("E2EE · device {device}"), status: Status::Connecting, open: None, last_servers: None, last_order: None, last_rail: None, marks: Marks::default(), dm_checked: HashSet::new(), starting: Starting::default(), last_invites: None, blocked: HashSet::new(), onboarding: false, verify: Default::default(), checks: None, fetches: Arc::new(tokio::sync::Semaphore::new(4)), sends: None, notif: None, off: false, followed: HashSet::new(), last_msg: HashMap::new(), watched: HashMap::new(), newsing: Arc::new(tokio::sync::Semaphore::new(3)), search: None, index: index::Shared::default() }
    }

    /// A place in the send order: wait on the first until the one before is queued, drop the
    /// second once this one is.
    fn send_turn(&mut self) -> (Option<tokio::sync::oneshot::Receiver<()>>, tokio::sync::oneshot::Sender<()>) {
        let (done, next) = tokio::sync::oneshot::channel();
        (self.sends.replace(next), done)
    }

    fn announce(&self) {
        let mut i = info(&self.ctx, &self.client, self.status.clone(), &self.name, &self.note);
        i.avatar = self.avatar.clone();
        i.off = self.off;
        self.ctx.send(Event::Account(i));
    }

    fn set_status(&mut self, s: Status) {
        if self.status != s {
            self.status = s;
            self.announce();
        }
    }

    async fn run(mut self, mut rx: mpsc::UnboundedReceiver<AccountCommand>, recovery_key: String) {
        self.off = off_path(&self.ctx.dir).exists();
        if self.off {
            self.status = Status::Offline("turned off".into());
        }
        self.announce();
        // how much of a file is up, on its message while it goes (matrix.org takes a while)
        self.client.send_queue().enable_upload_progress(true);
        if self.off {
            // (a room opened now would send what was left in its queue)
            self.client.send_queue().set_enabled(false).await;
        }
        // A room's queue stops at an error of the network's or the server's: it's started
        // again when the server answers, or after a while, longer each time.
        let mut send_errors = self.client.send_queue().subscribe_errors();
        let mut resend: Option<Pin<Box<tokio::time::Sleep>>> = None;
        let mut resend_wait = Backoff::default();
        // what the store has, before the network answers
        self.publish_rooms().await;
        let mut sessions = self.client.subscribe_to_session_changes();
        let client = self.client.clone();
        // what others are told: synced with it from the first request, so nobody sees an
        // "online" you didn't want
        let mut pres_rx = zeux_core::watch_presence();
        let mut pres = pres_rx.borrow_and_update().of(&self.ctx.id);
        tokio::spawn(push_presence(self.client.clone(), pres.clone()));
        // the search index takes what the syncs bring
        let fill = |a: &Account| index::Filling::start(&a.client, &a.me, &a.ctx.dir, a.ctx.events.clone(), &a.ctx.id, &a.index);
        let mut filling = (!self.off).then(|| fill(&self));
        // a first sync brings every room at once, maybe minutes from now: they come in pieces
        // beside it until then
        let mut first_rooms = None;
        if first::is_first(&client).await {
            self.ctx.send(Event::FirstRooms { account: self.ctx.id.clone(), coming: true });
            first_rooms = (!self.off).then(|| first::First::start(&client));
        }
        let mut sync = (!self.off).then(|| Syncing::start(&client, &pres));
        let mut first = true;
        // a room's latest message, unread count or read state changed after the sync that
        // brought it (matrix-sdk works those out in the background, after `sync.next()`):
        // the room list goes out again a moment later. Without this the list (previews, the
        // inbox, notifications) was a message behind, until the next sync.
        let mut room_info = self.client.room_info_notable_update_receiver();
        let mut room_info_open = true;
        let mut republish: Option<Pin<Box<tokio::time::Sleep>>> = None;
        // verification requests from the account's other sessions
        let (req_tx, mut req_rx) = mpsc::unbounded_channel();
        self.checks = Some(req_tx.clone());
        let tx = req_tx.clone();
        self.client.add_event_handler(move |ev: matrix_sdk::ruma::events::key::verification::request::ToDeviceKeyVerificationRequestEvent, client: Client| {
            let tx = tx.clone();
            async move {
                if let Some(r) = client.encryption().get_verification_request(&ev.sender, &ev.content.transaction_id).await {
                    let _ = tx.send(e2ee::News::Asked(r));
                }
            }
        });
        // and from other people, which come as messages of a chat with them
        let (tx, me) = (req_tx.clone(), self.me.clone());
        self.client.add_event_handler(move |ev: matrix_sdk::ruma::events::room::message::OriginalSyncRoomMessageEvent, room: Room, client: Client| {
            let (tx, me) = (tx.clone(), me.clone());
            async move {
                let MessageType::VerificationRequest(r) = &ev.content.msgtype else { return };
                if ev.sender == me || r.to != me {
                    return;
                }
                match client.encryption().get_verification_request(&ev.sender, &ev.event_id).await {
                    // (one that was answered or given up)
                    Some(r) if r.is_done() || r.is_cancelled() || r.is_ready() => {}
                    Some(r) => drop(tx.send(e2ee::News::Asked(r))),
                    // (a request is good for ten minutes)
                    None if ev.origin_server_ts.to_system_time().and_then(|t| t.elapsed().ok()).is_none_or(|t| t < Duration::from_secs(600)) => {
                        let _ = tx.send(e2ee::News::Dropped { room, id: ev.event_id, from: ev.sender });
                    }
                    None => {}
                }
            }
        });
        // those matrix-sdk doesn't have: what ends them has to be heard here
        let tx = req_tx.clone();
        self.client.add_event_handler(move |ev: matrix_sdk::ruma::events::key::verification::cancel::OriginalSyncKeyVerificationCancelEvent| {
            let tx = tx.clone();
            async move { drop(tx.send(e2ee::News::Over(ev.content.relates_to.event_id))) }
        });
        self.client.add_event_handler(move |ev: matrix_sdk::ruma::events::key::verification::ready::OriginalSyncKeyVerificationReadyEvent| {
            let tx = req_tx.clone();
            async move { drop(tx.send(e2ee::News::Over(ev.content.relates_to.event_id))) }
        });
        // keys may have become reachable: verified, recovery on, backup on
        let enc = self.client.encryption();
        let mut verified_st = enc.verification_state();
        let mut recovery_st = Box::pin(enc.recovery().state_stream());
        let mut backup_st = Box::pin(enc.backups().state_stream());
        let (fetched_tx, mut fetched_rx) = mpsc::unbounded_channel::<String>();
        let mut blocked = self.client.subscribe_to_ignore_user_list_changes();
        if let Ok(Some(c)) = self.client.account().account_data::<matrix_sdk::ruma::events::ignored_user_list::IgnoredUserListEventContent>().await {
            if let Ok(c) = c.deserialize() {
                self.now_blocked(c.ignored_users.into_keys().collect());
            }
        }
        {
            // the display name and key recovery don't hold up the first sync
            let (c, tx) = (self.client.clone(), fetched_tx.clone());
            tokio::spawn(async move {
                if let Ok(Some(n)) = c.account().get_display_name().await {
                    let _ = tx.send(format!("name:{n}"));
                }
                if let Ok(Some(u)) = c.account().get_avatar_url().await {
                    let _ = tx.send(format!("avatar:{u}"));
                }
            });
        }
        if !recovery_key.trim().is_empty() {
            let (c, tx) = (self.client.clone(), fetched_tx.clone());
            let key = recovery_key.trim().to_string();
            tokio::spawn(async move {
                c.encryption().wait_for_e2ee_initialization_tasks().await;
                let r = c.encryption().recovery().recover(&key).await;
                let _ = tx.send(match r {
                    Ok(()) => "recovered".to_string(),
                    Err(e) => format!("notice:Recovery key didn't work: {e}"),
                });
            });
        }
        // just signed in: whether this session is to be verified, asked right away. An account's
        // first sync can take minutes, and nothing in it is needed to ask (nor for the recovery
        // key; another session's answer comes with the sync after).
        let mut asked = false;
        if self.onboarding && recovery_key.trim().is_empty() {
            let (c, tx) = (self.client.clone(), fetched_tx.clone());
            tokio::spawn(async move {
                c.encryption().wait_for_e2ee_initialization_tasks().await;
                if let Some(me) = c.user_id() {
                    let _ = c.encryption().request_user_identity(me).await;
                }
                let st = e2ee::status(&c).await;
                if st.identity && !st.verified {
                    let _ = tx.send("e2ee:verify".to_string());
                }
            });
        }
        loop {
            tokio::select! {
                Ok(()) = pres_rx.changed() => {
                    let p = pres_rx.borrow_and_update().of(&self.ctx.id);
                    if p != pres {
                        let restart = p.state != pres.state;
                        if p.state != pres.state || p.status != pres.status {
                            tokio::spawn(push_presence(self.client.clone(), p.clone()));
                        }
                        pres = p;
                        // the sync says it too, on every request: a new one says the new state
                        if restart && sync.is_some() {
                            sync = Some(Syncing::start(&client, &pres));
                        }
                    }
                }
                r = async { sync.as_mut().expect("sync").rx.recv().await }, if sync.is_some() => {
                    match r {
                        Some(Ok(resp)) => {
                            if self.status != Status::Connected {
                                // what waited for the server goes out, from the last run too
                                resend = None;
                                let c = self.client.clone();
                                tokio::spawn(async move { c.send_queue().set_enabled(true).await });
                            }
                            self.set_status(Status::Connected);
                            self.note_messages(&resp);
                            self.publish_rooms().await;
                            self.tell_put_out(&resp).await;
                            // someone came online, went away or set a status: the open room's list
                            // (the same when someone in it joined, left or got a role)
                            let people = self.open.as_ref().and_then(|o| resp.rooms.joined.get(&o.room)).is_some_and(changes_people);
                            if people || !resp.presence.is_empty() {
                                if let Some(r) = self.open.as_ref().and_then(|o| self.client.get_room(&o.room)) {
                                    self.publish_members(&r).await;
                                    // (your own role may have changed with it)
                                    let may = r.power_levels_or_default().await.user_can_redact_event_of_other(&self.me);
                                    if let Some(mut o) = self.open.take_if(|o| o.may_delete != may) {
                                        o.may_delete = may;
                                        self.publish_timeline(&mut o);
                                        self.open = Some(o);
                                    }
                                }
                            }
                            if first {
                                first = false;
                                first_rooms = None;
                                self.ctx.send(Event::FirstRooms { account: self.ctx.id.clone(), coming: false });
                                let (c, tx, onboarding) = (self.client.clone(), fetched_tx.clone(), self.onboarding);
                                tokio::spawn(async move {
                                    c.encryption().wait_for_e2ee_initialization_tasks().await;
                                    let st = e2ee::status(&c).await;
                                    // not verified: ask on every start, not only right after signing in,
                                    // or the history stays unreadable with no way to fix it
                                    let what = if st.identity && !st.verified {
                                        "e2ee:verify"
                                    } else if onboarding && st.verified && !st.recovery {
                                        "e2ee:setup"
                                    } else {
                                        "e2ee:idle"
                                    };
                                    let _ = tx.send(what.to_string());
                                });
                            }
                        }
                        Some(Err(e)) => {
                            if signed_out(&e) {
                                self.set_status(Status::Offline("signed out by the server".into()));
                                break;
                            }
                            self.set_status(Status::Offline(short_err(&e.to_string())));
                        }
                        None => break,
                    }
                }
                Some(()) = async { first_rooms.as_mut().expect("rooms").rx.recv().await }, if first_rooms.is_some() => {
                    self.publish_rooms().await;
                }
                Ok(change) = sessions.recv() => {
                    match change {
                        SessionChange::TokensRefreshed => self.save_session(),
                        SessionChange::UnknownToken(_) => {
                            self.set_status(Status::Offline("signed out by the server".into()));
                        }
                    }
                }
                Some(msg) = fetched_rx.recv() => {
                    if let Some(n) = msg.strip_prefix("name:") {
                        self.name = n.to_string();
                        self.announce();
                    } else if let Some(u) = msg.strip_prefix("avatar:") {
                        self.avatar = u.to_string();
                        self.announce();
                    } else if msg == "recovered" {
                        self.note = format!("{} · keys recovered", self.note);
                        self.announce();
                        self.ctx.notice("Matrix: encryption keys recovered");
                        self.retry_all();
                    } else if msg == "reopen" {
                        if let Some(key) = self.open.as_ref().filter(|o| !o.at).map(|o| o.key.clone()) {
                            let seen = self.open.take().is_some_and(|o| o.seen);
                            self.open_room(&key, None, seen).await;
                        }
                    } else if let Some(n) = msg.strip_prefix("notice:") {
                        self.ctx.notice(n);
                    } else if let Some(w) = msg.strip_prefix("e2ee:") {
                        if w == "verify" && std::mem::replace(&mut asked, true) {
                            // (once is enough: it may be under way, or put off)
                            self.keys_changed().await;
                            continue;
                        }
                        if w == "verify" {
                            // (most old messages can't be read before that)
                            self.index_keys(false);
                        }
                        let step = match w { "verify" => E2eeStep::Verify, "setup" => E2eeStep::Setup, _ => E2eeStep::Idle };
                        self.note_e2ee().await;
                        e2ee::send(&self.client, &self.ctx.events, &self.ctx.id, step).await;
                    }
                }
                Some(users) = blocked.next() => {
                    self.now_blocked(users);
                    // matrix-sdk drops what it kept of every room then: the open one is read again,
                    // once that is done
                    let tx = fetched_tx.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_millis(400)).await;
                        let _ = tx.send("reopen".to_string());
                    });
                }
                Some(_) = verified_st.next() => self.keys_changed().await,
                Some(_) = recovery_st.next() => self.keys_changed().await,
                Some(Ok(_)) = backup_st.next() => self.keys_changed().await,
                Some(n) = req_rx.recv() => self.check_news(n).await,
                u = room_info.recv(), if room_info_open => {
                    let again = match u {
                        Ok(u) => u.reasons.bits() & ROOM_LIST_REASONS != 0,
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => true,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                            room_info_open = false;
                            false
                        }
                    };
                    if again && republish.is_none() {
                        republish = Some(Box::pin(tokio::time::sleep(Duration::from_millis(120))));
                    }
                }
                () = async { republish.as_mut().expect("republish").await }, if republish.is_some() => {
                    republish = None;
                    self.publish_rooms().await;
                }
                e = send_errors.recv() => {
                    use tokio::sync::broadcast::error::RecvError;
                    match e {
                        Ok(e) if !e.is_recoverable => {
                            tokio::spawn(let_go(self.client.clone(), e.room_id, refusal(&e.error.to_string()), self.ctx.events.clone(), self.ctx.id.clone()));
                        }
                        Ok(_) | Err(RecvError::Lagged(_)) => {
                            if resend.is_none() {
                                resend = Some(Box::pin(tokio::time::sleep(resend_wait.next(std::time::Instant::now()))));
                            }
                        }
                        // (it lasts as long as the client)
                        Err(RecvError::Closed) => break,
                    }
                }
                () = async { resend.as_mut().expect("resend").await }, if resend.is_some() => {
                    resend = None;
                    if !self.off {
                        let c = self.client.clone();
                        tokio::spawn(async move { c.send_queue().set_enabled(true).await });
                    }
                }
                diffs = next_diffs(&mut self.open) => {
                    if let Some(diffs) = diffs {
                        self.apply_diffs(diffs);
                    }
                }
                cmd = rx.recv() => {
                    let Some(cmd) = cmd else { break };
                    if let AccountCommand::Logout = cmd {
                        drop(filling);
                        self.logout().await;
                        return;
                    }
                    if let AccountCommand::Connect { on, .. } = cmd {
                        if on == self.off {
                            self.off = !on;
                            if on {
                                let _ = std::fs::remove_file(off_path(&self.ctx.dir));
                                filling = Some(fill(&self));
                                sync = Some(Syncing::start(&client, &pres));
                                self.set_status(Status::Connecting);
                            } else {
                                let _ = std::fs::write(off_path(&self.ctx.dir), b"");
                                sync = None;
                                filling = None;
                                self.client.send_queue().set_enabled(false).await;
                                self.set_status(Status::Offline("turned off".into()));
                            }
                            self.announce();
                        }
                        continue;
                    }
                    // turned off: nothing goes out
                    if self.off {
                        continue;
                    }
                    if let AccountCommand::Profile(change) = cmd {
                        let (c, tx) = (self.client.clone(), fetched_tx.clone());
                        tokio::spawn(async move {
                            let _ = tx.send(match change_profile(&c, change).await {
                                Ok(done) => done,
                                Err(e) => format!("notice:Couldn't change your profile: {e}"),
                            });
                        });
                        continue;
                    }
                    if let AccountCommand::TellOrder { items } = cmd {
                        let (c, tx) = (self.client.clone(), fetched_tx.clone());
                        tokio::spawn(async move {
                            if let Err(e) = order::tell(&c, &items).await {
                                let _ = tx.send(format!("notice:Couldn't tell your other clients the order of the servers: {}", short_err(&e.to_string())));
                            }
                        });
                        continue;
                    }
                    if let AccountCommand::TellRail { doc, first } = cmd {
                        let (c, tx) = (self.client.clone(), fetched_tx.clone());
                        tokio::spawn(async move {
                            if let Err(e) = order::tell_rail(&c, &doc, first).await {
                                let _ = tx.send(format!("notice:Couldn't tell your other devices the order of the servers: {}", short_err(&e.to_string())));
                            }
                        });
                        continue;
                    }
                    self.command(cmd).await;
                }
            }
        }
        // the sync loop ended (signed out by the server): wait for the user to sign out here
        while let Some(cmd) = rx.recv().await {
            if let AccountCommand::Logout = cmd {
                self.logout().await;
                return;
            }
        }
    }

    fn save_session(&self) {
        let path = session_path(&self.ctx.dir);
        let Ok(raw) = std::fs::read(&path) else { return };
        let Ok(mut saved) = serde_json::from_slice::<Saved>(&raw) else { return };
        if let Some(s) = self.client.matrix_auth().session() {
            saved.session = s;
            let _ = save(&self.ctx.dir, &saved);
        }
    }

    async fn logout(self) {
        let _ = self.client.matrix_auth().logout().await;
        let Account { ctx, client, open, .. } = self;
        drop(open);
        drop(client);
        // the store's files close a moment after the client is gone
        ctx.forget_soon().await;
    }

    async fn command(&mut self, cmd: AccountCommand) {
        match cmd {
            AccountCommand::Open { room, read } => self.open_room(&room, None, read).await,
            AccountCommand::OpenAt { room, event } => self.open_room(&room, Some(&event), false).await,
            AccountCommand::AtDate { room, ts_ms } => {
                let Some(r) = OwnedRoomId::try_from(split_thread(&room).0).ok().and_then(|id| self.client.get_room(&id)) else { return };
                let (ev, account) = (self.ctx.events.clone(), self.ctx.id.clone());
                tokio::spawn(async move {
                    ev.send(match first_message_from(&r, ts_ms).await {
                        Ok(Some(event)) => Event::Dated { account, room, event },
                        Ok(None) => Event::Notice { account, text: "No messages here from that day on".into() },
                        Err(e) => Event::Notice { account, text: format!("Can't go to that day: {}", short_err(&e)) },
                    });
                });
            }
            AccountCommand::Close => {
                if let Some(o) = self.open.as_mut() {
                    // (left: what comes from now on is new when you're back)
                    if o.seen {
                        let last = o.items.iter().rev().filter_map(|i| i.as_event()).find_map(|e| e.event_id());
                        (o.read_to, o.first_new) = (last.map(|e| (e.to_owned(), u64::MAX)), None);
                    }
                    o.seen = false;
                }
            }
            AccountCommand::Typing { room, typing } => {
                // off in Settings → Privacy: nobody hears about it (it runs out by itself)
                if zeux_core::presence().typing {
                    if let Some(r) = OwnedRoomId::try_from(split_thread(&room).0).ok().and_then(|id| self.client.get_room(&id)) {
                        tokio::spawn(async move {
                            let _ = r.typing_notice(typing).await;
                        });
                    }
                }
            }
            AccountCommand::Send { room, text, reply_to } if !LONGEST.fits(&text) => {
                let mut reply_to = reply_to;
                for text in split(&text, LONGEST) {
                    Box::pin(self.command(AccountCommand::Send { room: room.clone(), text, reply_to: reply_to.take() })).await;
                }
            }
            AccountCommand::Send { room, text, reply_to } => {
                let Some(t) = self.timeline_for(&room).await else { return };
                let named = self.mentions_of(&room, &text, &[]).await;
                let ctx_events = self.ctx.events.clone();
                let id = self.ctx.id.clone();
                let (before, done) = self.send_turn();
                tokio::spawn(async move {
                    // in turn with the files sent with it (the text goes first, and the send
                    // queue keeps that order)
                    if let Some(b) = before {
                        let _ = b.await;
                    }
                    let _done = done;
                    let content = content_with(&text, named);
                    let r = match reply_to.and_then(|e| OwnedEventId::try_from(e).ok()) {
                        Some(ev) => t.send_reply(content, ev).await.map(|_| ()),
                        None => t.send(content.with_relation(None).into()).await.map(|_| ()),
                    };
                    if let Err(e) = r {
                        ctx_events.send(Event::Notice { account: id, text: format!("Not sent: {e}") });
                    }
                });
            }
            AccountCommand::React { room, event, key } => {
                let Some(t) = self.timeline_for(&room).await else { return };
                let Some(item) = item_id(&event) else { return };
                tokio::spawn(async move {
                    let _ = t.toggle_reaction(&item, &key).await;
                });
            }
            AccountCommand::Vote { room, event, answers } => {
                use matrix_sdk::ruma::events::poll::unstable_response::UnstablePollResponseEventContent;
                let Ok(poll) = EventId::parse(&event) else { return };
                self.answer_poll(&room, UnstablePollResponseEventContent::new(answers, poll).into(), "Your vote wasn't sent").await;
            }
            AccountCommand::NewPoll { room, question, answers, max, hidden } => {
                use matrix_sdk::ruma::events::poll::unstable_start::{NewUnstablePollStartEventContent, UnstablePollStartEventContent};
                let Some((text, poll)) = poll_start(&question, &answers, max, hidden) else { return };
                let content = UnstablePollStartEventContent::New(NewUnstablePollStartEventContent::plain_text(text, poll));
                self.answer_poll(&room, content.into(), "Your poll wasn't sent").await;
            }
            AccountCommand::EndPoll { room, event } => {
                use matrix_sdk::ruma::events::poll::unstable_end::UnstablePollEndEventContent;
                let Ok(poll) = EventId::parse(&event) else { return };
                self.answer_poll(&room, UnstablePollEndEventContent::new("The poll has ended.", poll).into(), "Couldn't end the poll").await;
            }
            AccountCommand::Redact { room, event } => {
                let Some(t) = self.timeline_for(&room).await else { return };
                let Some(item) = item_id(&event) else { return };
                let (ev, id) = (self.ctx.events.clone(), self.ctx.id.clone());
                tokio::spawn(async move {
                    // (not sent yet: it's taken out of the queue, and what waits behind it goes)
                    if matches!(item, TimelineEventItemId::TransactionId(_)) {
                        if !matches!(t.abort_send(&item, SendTarget::Event).await, Ok(true)) {
                            ev.send(Event::Notice { account: id, text: "It was sent in the meantime".into() });
                        }
                    } else if let Err(e) = t.redact(&item, None).await {
                        ev.send(Event::Notice { account: id, text: format!("Couldn't delete the message: {e}") });
                    }
                });
            }
            AccountCommand::Report { room, event, reason } => {
                let Some(r) = OwnedRoomId::try_from(split_thread(&room).0).ok().and_then(|id| self.client.get_room(&id)) else { return };
                let Ok(event) = OwnedEventId::try_from(event) else { return };
                let (ev, id) = (self.ctx.events.clone(), self.ctx.id.clone());
                tokio::spawn(async move {
                    let text = match r.report_content(event, Some(reason).filter(|r| !r.is_empty())).await {
                        Ok(_) => "Reported to your server's admins".to_string(),
                        Err(e) => format!("Couldn't report the message: {}", refusal(&e.to_string())),
                    };
                    ev.send(Event::Notice { account: id, text });
                });
            }
            AccountCommand::Resend { room, event } => {
                let Some(t) = self.timeline_for(&room).await else { return };
                let Some(item) = item_id(&event) else { return };
                let (ev, id) = (self.ctx.events.clone(), self.ctx.id.clone());
                tokio::spawn(async move {
                    if let Err(e) = t.retry_send(&item, SendTarget::Event).await {
                        ev.send(Event::Notice { account: id, text: format!("Not sent: {}", short_err(&e.to_string())) });
                    }
                    t.room().send_queue().set_enabled(true);
                });
            }
            AccountCommand::Edit { room, event, text } => {
                let Some(t) = self.timeline_for(&room).await else { return };
                let Some(item) = item_id(&event) else { return };
                let before = self.open.as_ref().filter(|o| o.key == room).and_then(|o| o.shown.iter().find(|m| m.id == event)).map(|m| m.mentions.clone()).unwrap_or_default();
                let named = self.mentions_of(&room, &text, &before).await;
                let (ev, id) = (self.ctx.events.clone(), self.ctx.id.clone());
                tokio::spawn(async move {
                    // (only those it newly names are notified: the SDK leaves out the old ones)
                    let content = EditedContent::RoomMessage(content_with(&text, named));
                    if let Err(e) = t.edit(&item, content).await {
                        ev.send(Event::Notice { account: id, text: format!("Couldn't edit the message: {}", short_err(&e.to_string())) });
                    }
                });
            }
            AccountCommand::Edits { room, event } => {
                let Some(r) = OwnedRoomId::try_from(split_thread(&room).0).ok().and_then(|id| self.client.get_room(&id)) else { return };
                let Ok(event) = OwnedEventId::try_from(event) else { return };
                let (ev, account) = (self.ctx.events.clone(), self.ctx.id.clone());
                tokio::spawn(async move {
                    let messages = versions(&r, event).await.unwrap_or_else(|e| {
                        ev.send(Event::Notice { account: account.clone(), text: format!("Couldn't load the earlier versions: {}", refusal(&e)) });
                        vec![]
                    });
                    ev.send(Event::Edits { account, room, messages });
                });
            }
            AccountCommand::Pin { room, event, pin } => {
                let Some(r) = OwnedRoomId::try_from(split_thread(&room).0).ok().and_then(|id| self.client.get_room(&id)) else { return };
                let Ok(ev_id) = OwnedEventId::try_from(event) else { return };
                let (ev, id, me) = (self.ctx.events.clone(), self.ctx.id.clone(), self.me.clone());
                tokio::spawn(async move {
                    let what = if pin { "pin" } else { "unpin" };
                    if !r.power_levels_or_default().await.user_can_send_state(&me, StateEventType::RoomPinnedEvents) {
                        ev.send(Event::Notice { account: id, text: format!("You can't {what} messages in this room") });
                        return;
                    }
                    let res = if pin { r.pin_event(&ev_id).await } else { r.unpin_event(&ev_id).await };
                    if let Err(e) = res {
                        ev.send(Event::Notice { account: id, text: format!("Couldn't {what} the message: {}", short_err(&e.to_string())) });
                    }
                });
            }
            AccountCommand::Forward { room, event, to, comment } => {
                let Some(content) = self.content_of(&room, &event) else {
                    self.ctx.send(Event::Notice { account: self.ctx.id.clone(), text: "Couldn't forward: the message isn't loaded".into() });
                    return;
                };
                let rooms: Vec<Room> =
                    to.iter().filter_map(|r| OwnedRoomId::try_from(r.as_str()).ok()).filter_map(|id| self.client.get_room(&id)).collect();
                let (ev, id) = (self.ctx.events.clone(), self.ctx.id.clone());
                tokio::spawn(async move {
                    let mut failed = Vec::new();
                    for r in rooms {
                        let sent = match &content {
                            media::Content::Msg(m) => r.send(RoomMessageEventContent::new(m.clone())).await.map(|_| ()),
                            media::Content::Sticker(s) => r.send(s.clone()).await.map(|_| ()),
                        };
                        match sent {
                            Ok(()) if !comment.is_empty() => {
                                let _ = r.send(RoomMessageEventContent::text_markdown(&comment)).await;
                            }
                            Ok(()) => {}
                            Err(e) => failed.push(format!("{}: {}", r.name().unwrap_or_else(|| r.room_id().to_string()), short_err(&e.to_string()))),
                        }
                    }
                    if !failed.is_empty() {
                        ev.send(Event::Notice { account: id, text: format!("Couldn't forward to {}", failed.join(", ")) });
                    }
                });
            }
            AccountCommand::Pins { room } => {
                let Some(r) = OwnedRoomId::try_from(split_thread(&room).0).ok().and_then(|id| self.client.get_room(&id)) else {
                    self.ctx.send(Event::Pins { account: self.ctx.id.clone(), room, messages: vec![], loading: false });
                    return;
                };
                let (ev, id, me) = (self.ctx.events.clone(), self.ctx.id.clone(), self.me.clone());
                tokio::spawn(pinned(r, room, ev, id, me));
            }
            AccountCommand::News { room, most } => {
                let Some(r) = OwnedRoomId::try_from(split_thread(&room).0).ok().and_then(|id| self.client.get_room(&id)) else { return };
                let (ev, account, me, turns) = (self.ctx.events.clone(), self.ctx.id.clone(), self.me.clone(), self.newsing.clone());
                tokio::spawn(async move {
                    let _turn = turns.acquire_owned().await;
                    if let Some(messages) = news(&r, &me, most as usize).await {
                        ev.send(Event::News { account, room, messages });
                    }
                });
            }
            AccountCommand::Watch { room, events } => {
                if events.is_empty() {
                    self.watched.remove(&room);
                    return;
                }
                if let Some(w) = self.watched.get(&room) {
                    w.events.send_replace(events);
                    return;
                }
                let Some(r) = OwnedRoomId::try_from(split_thread(&room).0).ok().and_then(|id| self.client.get_room(&id)) else { return };
                let (tx, rx) = tokio::sync::watch::channel(events);
                let cell = Arc::new(std::sync::OnceLock::new());
                let (c, key, ev, id, me) = (cell.clone(), room.clone(), self.ctx.events.clone(), self.ctx.id.clone(), self.me.clone());
                let task = tokio::spawn(async move {
                    let Ok(t) = build_timeline(&r, split_thread(&key).1).await else { return };
                    let t = c.get_or_init(|| Arc::new(t)).clone();
                    watch_messages(t, key, rx, ev, id, me).await;
                });
                self.watched.insert(room, Watching { timeline: cell, events: tx, task });
            }
            AccountCommand::Block { user, on } => {
                let Ok(who) = UserId::parse(&user) else { return };
                let (client, ev, account) = (self.client.clone(), self.ctx.events.clone(), self.ctx.id.clone());
                tokio::spawn(async move {
                    // (the list comes back with the next sync, from another client's change too)
                    let r = if on { client.account().ignore_user(&who).await } else { client.account().unignore_user(&who).await };
                    if let Err(e) = r {
                        ev.send(Event::Notice { account, text: format!("Couldn't {} {who}: {}", if on { "block" } else { "unblock" }, short_err(&e.to_string())) });
                    }
                });
            }
            AccountCommand::Common { user } => {
                let Ok(who) = matrix_sdk::ruma::UserId::parse(&user) else { return };
                let (client, ev, account) = (self.client.clone(), self.ctx.events.clone(), self.ctx.id.clone());
                tokio::spawn(async move {
                    let mut rooms = Vec::new();
                    for r in client.joined_rooms().into_iter().filter(|r| !r.is_space()) {
                        // (what the syncs brought: asking the server for every room's members
                        // would be a request each)
                        if let Ok(Some(m)) = r.get_member_no_sync(&who).await {
                            if *m.membership() == matrix_sdk::ruma::events::room::member::MembershipState::Join {
                                rooms.push(r.room_id().to_string());
                            }
                        }
                    }
                    ev.send(Event::Common { account, user, rooms });
                });
            }
            AccountCommand::Threads { room } => {
                let Some(r) = OwnedRoomId::try_from(split_thread(&room).0).ok().and_then(|id| self.client.get_room(&id)) else {
                    self.ctx.send(Event::Threads { account: self.ctx.id.clone(), room, messages: vec![], loading: false });
                    return;
                };
                let (ev, id) = (self.ctx.events.clone(), self.ctx.id.clone());
                tokio::spawn(threads(r, room, ev, id));
            }
            AccountCommand::LoadOlder { room } => {
                // the open room scrolled up: show more of what is loaded, and fetch more when
                // all of it is shown already
                if let Some(mut o) = self.open.take() {
                    let mut fetch = true;
                    if o.key == room {
                        o.limit = o.limit.saturating_add(60);
                        fetch = o.items.len() <= o.limit;
                        o.shown.clear(); // sent again even if nothing new came
                        self.publish_timeline(&mut o);
                    }
                    self.open = Some(o);
                    if !fetch {
                        return;
                    }
                }
                if let Some(t) = self.timeline_for(&room).await {
                    tokio::spawn(async move {
                        let _ = t.paginate_backwards(50).await;
                    });
                }
            }
            AccountCommand::LoadNewer { room } => {
                let Some(o) = self.open.as_ref().filter(|o| o.key == room && o.at) else { return };
                let (t, ev, id) = (o.timeline.clone(), self.ctx.events.clone(), self.ctx.id.clone());
                tokio::spawn(async move {
                    if t.paginate_forwards(50).await.unwrap_or(false) {
                        ev.send(Event::AtLatest { account: id, room });
                    }
                });
            }
            AccountCommand::Search { room, query, id, from } => {
                if let Some(t) = self.search.take() {
                    t.abort();
                }
                if room.is_empty() {
                    let s = search::Everywhere { client: self.client.clone(), query, id, me: self.me.clone(), events: self.ctx.events.clone(), account: self.ctx.id.clone(), index: self.index.clone(), left_out: index::skipped(&self.ctx.dir) };
                    self.search = Some(tokio::spawn(s.run(from)));
                    return;
                }
                let Some(r) = OwnedRoomId::try_from(split_thread(&room).0).ok().and_then(|id| self.client.get_room(&id)) else {
                    self.ctx.send(Event::Found { account: self.ctx.id.clone(), room, id, messages: vec![], rooms: vec![], note: String::new(), more: String::new(), done: true });
                    return;
                };
                let s = search::Searching { room: r, key: room, query, id, me: self.me.clone(), events: self.ctx.events.clone(), account: self.ctx.id.clone(), index: self.index.clone() };
                self.search = Some(tokio::spawn(s.run(from)));
            }
            AccountCommand::StopSearch => {
                if let Some(t) = self.search.take() {
                    t.abort();
                }
            }
            AccountCommand::E2ee(a) => self.e2ee(a).await,
            AccountCommand::StartChat { target } => {
                let (c, ev, id, starting) = (self.client.clone(), self.ctx.events.clone(), self.ctx.id.clone(), self.starting.clone());
                tokio::spawn(async move {
                    let r = start_chat(&c, target.trim(), &starting).await;
                    ev.send(match r {
                        Ok(room) => Event::ChatReady { account: id, room },
                        Err(error) => Event::ChatFailed { account: id, error },
                    });
                });
            }
            AccountCommand::RoomSettings { room } => {
                let Some(r) = OwnedRoomId::try_from(room.as_str()).ok().and_then(|id| self.client.get_room(&id)) else { return };
                let (ev, id, me) = (self.ctx.events.clone(), self.ctx.id.clone(), self.me.clone());
                let indexed = !index::skipped(&self.ctx.dir).contains(&room);
                tokio::spawn(async move {
                    ev.send(Event::RoomSettings { account: id, settings: RoomSettings { indexed, ..room::settings(&r, &me).await } });
                });
            }
            AccountCommand::ChangeRoom { room, change } => {
                let Some(r) = OwnedRoomId::try_from(room.as_str()).ok().and_then(|id| self.client.get_room(&id)) else { return };
                let (ev, id) = (self.ctx.events.clone(), self.ctx.id.clone());
                if let RoomChange::Indexed(on) = change {
                    let (dir, shared) = (self.ctx.dir.clone(), self.index.clone());
                    let latest = r.latest_event_timestamp().map_or(0, |t| t.get().into());
                    tokio::task::spawn_blocking(move || {
                        let error = index::skip(&dir, &shared, &room, latest, !on).err();
                        ev.send(Event::RoomChanged { account: id, room, change, error, person: None });
                    });
                    return;
                }
                tokio::spawn(async move {
                    let (person, error) = match room::change(&r, change.clone()).await {
                        Ok(p) => (p, None),
                        Err(e) => (None, Some(e)),
                    };
                    ev.send(Event::RoomChanged { account: id, room, change, error, person });
                });
            }
            AccountCommand::CreateRoom(new) => {
                let (c, ev, id) = (self.client.clone(), self.ctx.events.clone(), self.ctx.id.clone());
                tokio::spawn(async move {
                    ev.send(match room::create(&c, new).await {
                        Ok(room) => Event::ChatReady { account: id, room },
                        Err(error) => Event::ChatFailed { account: id, error },
                    });
                });
            }
            AccountCommand::Directory { query, server } => {
                let (c, ev, account) = (self.client.clone(), self.ctx.events.clone(), self.ctx.id.clone());
                tokio::spawn(async move {
                    let (people, rooms) = tokio::join!(c.search_users(&query, 8), public_rooms(&c, &query, &server));
                    let people = people.map(|r| r.results).unwrap_or_default();
                    let people = people
                        .into_iter()
                        .filter(|u| c.user_id() != Some(&u.user_id))
                        .map(|u| core_person(u.user_id.to_string(), u.display_name, u.avatar_url.map(|a| a.to_string())))
                        .collect();
                    let (rooms, error) = match rooms {
                        Ok(r) => (r, String::new()),
                        Err(e) => (vec![], format!("The public rooms couldn't be searched: {}", refusal(&e))),
                    };
                    ev.send(Event::Directory { account, query, people, rooms, error });
                });
            }
            AccountCommand::Sessions => {
                let (c, ev, account) = (self.client.clone(), self.ctx.events.clone(), self.ctx.id.clone());
                tokio::spawn(async move { ev.send(sessions(&c, account, String::new()).await) });
            }
            AccountCommand::EndSession { id, password } => {
                let (c, ev, account) = (self.client.clone(), self.ctx.events.clone(), self.ctx.id.clone());
                tokio::spawn(async move {
                    let error = end_session(&c, &id, password).await.err().unwrap_or_default();
                    ev.send(sessions(&c, account, error).await);
                });
            }
            AccountCommand::Browse { server } => {
                let Ok(space) = OwnedRoomId::try_from(server.as_str()) else { return };
                let (c, ev, id) = (self.client.clone(), self.ctx.events.clone(), self.ctx.id.clone());
                tokio::spawn(async move {
                    let rooms = joinable(&c, &space).await;
                    ev.send(Event::Joinable { account: id, server, rooms });
                });
            }
            AccountCommand::JoinRoom { room, via, ask } => {
                use matrix_sdk::ruma::{OwnedRoomOrAliasId, OwnedServerName};
                let Ok(target) = OwnedRoomOrAliasId::try_from(room.as_str()) else { return };
                let via: Vec<OwnedServerName> = via.iter().filter_map(|v| OwnedServerName::try_from(v.as_str()).ok()).collect();
                let (c, ev, id) = (self.client.clone(), self.ctx.events.clone(), self.ctx.id.clone());
                tokio::spawn(async move {
                    let res = if ask { c.knock(target, None, via).await } else { c.join_room_by_id_or_alias(&target, &via).await };
                    ev.send(match res {
                        Ok(_) if ask => Event::JoinAnswer { account: id, room, text: "Asked to join: you're in once someone there lets you in".into() },
                        Ok(_) => Event::ChatReady { account: id, room },
                        Err(e) => Event::JoinAnswer { account: id, room, text: format!("Couldn't join: {}", short_err(&e.to_string())) },
                    });
                });
            }
            AccountCommand::AnswerInvite { room, accept } => {
                let Some(r) = OwnedRoomId::try_from(room.as_str()).ok().and_then(|id| self.client.get_room(&id)) else {
                    self.ctx.send(Event::Notice { account: self.ctx.id.clone(), text: "That invite is gone.".into() });
                    self.last_invites = None; // resend the list, so the UI drops it
                    self.publish_invites().await;
                    return;
                };
                let (ev, id) = (self.ctx.events.clone(), self.ctx.id.clone());
                tokio::spawn(async move {
                    // joining an invite marked as a DM also files it under the account's DMs
                    let res = if accept { r.join().await } else { r.leave().await };
                    match res {
                        Ok(()) if accept => ev.send(Event::ChatReady { account: id, room }),
                        Ok(()) => {}
                        Err(e) => ev.send(Event::Notice {
                            account: id,
                            text: format!("Couldn't {} the invite: {}", if accept { "accept" } else { "decline" }, short_err(&e.to_string())),
                        }),
                    }
                });
            }
            AccountCommand::Avatar { url } => {
                let (client, ev, id, sem) = (self.client.clone(), self.ctx.events.clone(), self.ctx.id.clone(), self.fetches.clone());
                tokio::spawn(async move {
                    let _turn = sem.acquire().await;
                    let (picture, animation) = media::avatar(&client, &url).await;
                    ev.send(Event::Avatar { account: id, url, picture, animation });
                });
            }
            AccountCommand::SaveAvatar { url, path, then } => {
                let (client, ev, id) = (self.client.clone(), self.ctx.events.clone(), self.ctx.id.clone());
                tokio::spawn(async move {
                    let (text, ok) = match media::save_avatar(&client, &url, &path).await {
                        Ok(()) => match then {
                            AfterSave::Open => match open_file(&path) {
                                Ok(()) => (String::new(), true),
                                Err(e) => (format!("Saved to {path}, but couldn't open it: {e}"), true),
                            },
                            AfterSave::Toast => (format!("Saved to {path}"), true),
                            AfterSave::Copy | AfterSave::Play | AfterSave::View => (String::new(), true),
                        },
                        Err(e) => (format!("Couldn't download the picture: {e}"), false),
                    };
                    let then = if ok { then } else { AfterSave::Toast };
                    ev.send(Event::Saved { account: id, text, path, then });
                });
            }
            AccountCommand::Media { room, event, full, max_side } => {
                let Some(c) = self.content_of(&room, &event) else {
                    self.ctx.send(Event::Media { account: self.ctx.id.clone(), event, full, picture: None, animation: None, more: false, error: "not in the open room".into() });
                    return;
                };
                let (client, ev, id, sem) = (self.client.clone(), self.ctx.events.clone(), self.ctx.id.clone(), self.fetches.clone());
                tokio::spawn(async move {
                    let _turn = sem.acquire().await;
                    // the still, then the frames when it moves
                    let (ev2, id2, event2) = (ev.clone(), id.clone(), event.clone());
                    let send = move |picture, animation, more| ev2.send(Event::Media { account: id2.clone(), event: event2.clone(), full, picture, animation, more, error: String::new() });
                    let error = match media::picture(&client, &c, max_side, full, send).await {
                        Ok(true) => return,
                        Ok(false) => String::new(),
                        Err(e) => short_err(&e),
                    };
                    ev.send(Event::Media { account: id, event, full, picture: None, animation: None, more: false, error });
                });
            }
            AccountCommand::SaveMedia { room, event, path, then } => {
                let Some(c) = self.content_of(&room, &event) else {
                    self.ctx.send(Event::Saved { account: self.ctx.id.clone(), text: "Open the room again to save that".into(), path, then: AfterSave::Toast });
                    return;
                };
                let (client, ev, id) = (self.client.clone(), self.ctx.events.clone(), self.ctx.id.clone());
                tokio::spawn(async move {
                    let (text, ok) = match media::save(&client, &c, &path).await {
                        Ok(()) => match then {
                            AfterSave::Open => match open_file(&path) {
                                Ok(()) => (String::new(), true),
                                Err(e) => (format!("Saved to {path}, but couldn't open it: {e}"), true),
                            },
                            AfterSave::Toast => (format!("Saved to {path}"), true),
                            AfterSave::Copy | AfterSave::Play | AfterSave::View => (String::new(), true),
                        },
                        Err(e) => (format!("Couldn't download it: {}", short_err(&e)), false),
                    };
                    let then = if ok { then } else { AfterSave::Toast };
                    ev.send(Event::Saved { account: id, text, path, then });
                });
            }
            what @ (AccountCommand::SendFile { .. } | AccountCommand::SendVoice { .. }) => {
                let (room, reply_to) = match &what {
                    AccountCommand::SendFile { room, reply_to, .. } | AccountCommand::SendVoice { room, reply_to, .. } => (room.clone(), reply_to.clone()),
                    _ => return,
                };
                let Some(t) = self.timeline_for(&room).await else { return };
                let (ev, id) = (self.ctx.events.clone(), self.ctx.id.clone());
                let (before, done) = self.send_turn();
                tokio::spawn(async move {
                    // after the text and the files before it are queued
                    if let Some(b) = before {
                        let _ = b.await;
                    }
                    let _done = done;
                    let reply = reply_to.and_then(|e| OwnedEventId::try_from(e).ok());
                    let sent = match what {
                        AccountCommand::SendVoice { file, duration_ms, waveform, .. } => media::send_voice(&t, file, duration_ms, waveform, reply).await,
                        AccountCommand::SendFile { path, .. } => media::send_file(&t, &path, reply).await,
                        _ => Ok(()),
                    };
                    if let Err(e) = sent {
                        ev.send(Event::Notice { account: id, text: format!("Not sent: {}", short_err(&e)) });
                    }
                });
            }
            AccountCommand::Preview { url } => {
                let (client, ev, id, sem) = (self.client.clone(), self.ctx.events.clone(), self.ctx.id.clone(), self.fetches.clone());
                tokio::spawn(async move {
                    let _turn = sem.acquire().await;
                    let preview = media::link_preview(&client, &url).await.unwrap_or(None);
                    ev.send(Event::Preview { account: id, url, preview });
                });
            }
            AccountCommand::StreamUrl { room, event, path } => {
                let c = self.content_of(&room, &event);
                let (client, ev, id) = (self.client.clone(), self.ctx.events.clone(), self.ctx.id.clone());
                tokio::spawn(async move {
                    let Some(c) = c else {
                        ev.send(Event::StreamUrl { account: id, event, url: String::new(), header: String::new() });
                        return;
                    };
                    if let Some((url, header)) = media::stream_url(&client, &c).await {
                        ev.send(Event::StreamUrl { account: id, event, url, header });
                        return;
                    }
                    // encrypted: decrypted into the cache as it comes, played while it does
                    let (tx, rx) = tokio::sync::oneshot::channel();
                    let (ev2, id2) = (ev.clone(), id.clone());
                    tokio::spawn(async move {
                        if let Err(e) = media::fetch_progressive(&client, &c, &path, tx).await {
                            ev2.send(Event::Notice { account: id2, text: format!("Couldn't download it: {}", short_err(&e)) });
                        }
                    });
                    let url = match rx.await {
                        Ok(url) if url.starts_with("http:") => url,
                        Ok(part) => format!("appending://{part}"),
                        Err(_) => String::new(),
                    };
                    ev.send(Event::StreamUrl { account: id, event, url, header: String::new() });
                });
            }
            AccountCommand::Join { .. }
            | AccountCommand::Logout
            | AccountCommand::ExportIdentity { .. }
            | AccountCommand::ImportIdentity { .. }
            | AccountCommand::AddServer { .. }
            | AccountCommand::Connect { .. }
            | AccountCommand::TrustCert { .. }
            | AccountCommand::RemoveServer { .. }
            | AccountCommand::KeepChat { .. }
            | AccountCommand::MuteServer { .. }
            | AccountCommand::MoreMembers { .. }
            | AccountCommand::PersonVolume { .. }
            | AccountCommand::OwnPage { .. }
            | AccountCommand::Profile(_)
            | AccountCommand::TellOrder { .. }
            | AccountCommand::TellRail { .. }
            | AccountCommand::Voice { .. }
            | AccountCommand::SelfState { .. }
            | AccountCommand::Decline { .. }
            | AccountCommand::Share { .. }
            | AccountCommand::Camera { .. }
            | AccountCommand::Cameras
            | AccountCommand::Gifs { .. }
            | AccountCommand::See { .. }
            | AccountCommand::Ptt(_)
            | AccountCommand::VoiceConfig(_) => {}
            AccountCommand::MarkRead { rooms } => {
                let c = self.client.clone();
                let open = self.open.as_ref().map(|o| o.room.to_string());
                let rooms: Vec<_> = rooms.iter().filter_map(|r| OwnedRoomId::try_from(r.as_str()).ok()).filter_map(|id| c.get_room(&id)).collect();
                // the open room's timeline knows its latest event: mark it the usual way
                if let Some(o) = self.open.as_ref().filter(|o| rooms.iter().any(|r| r.room_id() == o.room)) {
                    let _ = o.timeline.mark_as_read(receipt_type()).await;
                }
                tokio::spawn(async move {
                    for r in rooms.into_iter().filter(|r| Some(r.room_id().as_str()) != open.as_deref()) {
                        mark_read(&r).await;
                    }
                });
            }
            AccountCommand::MarkUnread { rooms } => {
                let (ev, id, c) = (self.ctx.events.clone(), self.ctx.id.clone(), self.client.clone());
                tokio::spawn(async move {
                    for r in rooms.iter().filter_map(|r| OwnedRoomId::try_from(r.as_str()).ok()).filter_map(|id| c.get_room(&id)) {
                        if let Err(e) = r.set_unread_flag(true).await {
                            ev.send(Event::Notice { account: id.clone(), text: format!("Couldn't mark it as unread: {}", refusal(&e.to_string())) });
                        }
                    }
                });
            }
            AccountCommand::Mute { rooms, muted } => {
                let s = self.notifications().await;
                let (ev, id) = (self.ctx.events.clone(), self.ctx.id.clone());
                let c = self.client.clone();
                tokio::spawn(async move {
                    let mut failed = 0;
                    for r in rooms.iter().filter_map(|r| OwnedRoomId::try_from(r.as_str()).ok()).filter_map(|id| c.get_room(&id)) {
                        let res = if muted {
                            s.set_room_notification_mode(r.room_id(), RoomNotificationMode::Mute).await
                        } else {
                            let enc = r.latest_encryption_state().await.map(|e| e.is_encrypted()).unwrap_or(false);
                            let one = r.joined_members_count() == 2;
                            s.unmute_room(r.room_id(), IsEncrypted::from(enc), IsOneToOne::from(one)).await
                        };
                        if res.is_err() {
                            failed += 1;
                        }
                    }
                    if failed > 0 {
                        ev.send(Event::Notice { account: id, text: format!("Couldn't {} {failed} room{}", if muted { "mute" } else { "unmute" }, if failed == 1 { "" } else { "s" }) });
                    }
                });
            }
            AccountCommand::Notify { rooms, mentions_only } => {
                let s = self.notifications().await;
                let (ev, id) = (self.ctx.events.clone(), self.ctx.id.clone());
                tokio::spawn(async move {
                    let mode = if mentions_only { RoomNotificationMode::MentionsAndKeywordsOnly } else { RoomNotificationMode::AllMessages };
                    let mut failed = 0;
                    for r in rooms.iter().filter_map(|r| OwnedRoomId::try_from(r.as_str()).ok()) {
                        if s.set_room_notification_mode(&r, mode.clone()).await.is_err() {
                            failed += 1;
                        }
                    }
                    if failed > 0 {
                        ev.send(Event::Notice { account: id, text: "Couldn't change the notification setting".into() });
                    }
                });
            }
        }
    }

    /// Verification, recovery or the key backup changed: tell the UI, read what's readable now.
    async fn keys_changed(&mut self) {
        self.note_e2ee().await;
        let st = e2ee::status(&self.client).await;
        if st.verified && st.recovery {
            self.index_keys(true);
        }
        self.ctx.send(Event::E2ee { account: self.ctx.id.clone(), status: st, step: E2eeStep::Status, with: String::new(), check: String::new(), who: String::new(), session: String::new() });
        self.retry_all();
    }

    /// Whether old messages' keys can be had, for the search index.
    fn index_keys(&self, have: bool) {
        if let Some(i) = self.index.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            if let Err(e) = i.keys(have) {
                eprintln!("zeux: search index: {e}");
            }
        }
    }

    /// "E2EE · device X · verified · recovery on" in Settings → Accounts.
    async fn note_e2ee(&mut self) {
        let st = e2ee::status(&self.client).await;
        let device = self.client.device_id().map(|d| d.to_string()).unwrap_or_default();
        // (one that isn't verified can't tell whether the account has a recovery key)
        let how = match (st.verified, st.recovery) {
            (true, true) => "verified · recovery on",
            (true, false) => "verified · no recovery key",
            (false, _) => "not verified",
        };
        self.note = format!("E2EE · device {device} · {how}");
        self.announce();
    }

    fn start_flow(&mut self, req: matrix_sdk::encryption::verification::VerificationRequest) {
        let Some(rx) = self.verify.add(req.flow_id(), req.other_user_id(), !req.we_started()) else { return };
        let Some(news) = self.checks.clone() else { return };
        // (else it waits for the user's yes)
        let wanted = !req.we_started() && self.verify.is_back(req.other_user_id());
        let (c, ev, id) = (self.client.clone(), self.ctx.events.clone(), self.ctx.id.clone());
        let ev2 = ev.clone();
        tokio::spawn(async move {
            e2ee::flow(c, ev, id.clone(), req, wanted, news, rx).await;
            // the note in Settings follows
            ev2.send(Event::Notice { account: id, text: String::new() });
        });
    }

    async fn check_news(&mut self, n: e2ee::News) {
        use e2ee::News;
        match n {
            News::Asked(req) => self.start_flow(req),
            News::Over(id) => self.verify.tell(id.as_str(), e2ee::VerifyCmd::Over),
            News::AsksBack(who) => self.verify.asks_back(who),
            News::AskBack(who) => self.ask_to_verify(&who).await,
            News::Dropped { room, id, from } => {
                let Some(rx) = self.verify.add(id.as_str(), &from, true) else { return };
                let Some(news) = self.checks.clone() else { return };
                tokio::spawn(e2ee::late(self.client.clone(), self.ctx.events.clone(), self.ctx.id.clone(), room, id, from, news, rx));
            }
        }
    }

    async fn ask_to_verify(&mut self, who: &UserId) {
        match e2ee::ask(&self.client, who).await {
            Ok(req) => self.start_flow(req),
            Err(e) => e2ee::send_of(&self.client, &self.ctx.events, &self.ctx.id, e2ee::Of::asking(who, ""), E2eeStep::Error(e)).await,
        }
    }

    async fn e2ee(&mut self, a: E2eeAction) {
        let (cl, evs, aid) = (self.client.clone(), self.ctx.events.clone(), self.ctx.id.clone());
        let step = move |s: E2eeStep| (cl.clone(), evs.clone(), aid.clone(), s);
        let spawn_step = |(c, ev, id, s): (Client, Events, String, E2eeStep)| async move { e2ee::send(&c, &ev, &id, s).await };
        match a {
            E2eeAction::Status => {
                self.note_e2ee().await;
                // (what the dialog shows stays: it may be a key to save)
                spawn_step(step(E2eeStep::Status)).await;
            }
            E2eeAction::SetupRecovery | E2eeAction::NewRecoveryKey => {
                let fresh = matches!(a, E2eeAction::SetupRecovery);
                spawn_step(step(E2eeStep::Waiting("Making a recovery key…".into()))).await;
                let (c, ev, id) = (self.client.clone(), self.ctx.events.clone(), self.ctx.id.clone());
                tokio::spawn(async move {
                    let r = if fresh && c.encryption().recovery().state() != RecoveryState::Enabled {
                        c.encryption().recovery().enable().await
                    } else {
                        c.encryption().recovery().reset_key().await
                    };
                    let s = match r {
                        Ok(key) => E2eeStep::Key(key),
                        Err(e) => E2eeStep::Error(format!("Couldn't make a recovery key: {e}")),
                    };
                    e2ee::send(&c, &ev, &id, s).await;
                });
            }
            E2eeAction::Recover(key) => {
                spawn_step(step(E2eeStep::Waiting("Checking the recovery key…".into()))).await;
                let (c, ev, id) = (self.client.clone(), self.ctx.events.clone(), self.ctx.id.clone());
                tokio::spawn(async move {
                    let s = match c.encryption().recovery().recover(key.trim()).await {
                        // the recovery state stream retries the unreadable messages
                        Ok(()) => {
                            E2eeStep::Done("Recovered: this session is verified and can read your history".into())
                        }
                        Err(e) => E2eeStep::Error(format!("That recovery key didn't work: {e}")),
                    };
                    e2ee::send(&c, &ev, &id, s).await;
                });
            }
            E2eeAction::VerifyWithDevice => {
                let me = self.me.clone();
                let asking = async |s| e2ee::send_of(&self.client, &self.ctx.events, &self.ctx.id, e2ee::Of::asking(&me, ""), s).await;
                if self.verify.settle(&me).await {
                    return asking(E2eeStep::Idle).await;
                }
                let identity = self.client.encryption().get_user_identity(&me).await.ok().flatten();
                let Some(identity) = identity else {
                    return asking(E2eeStep::Error("This account has no other verified session yet.".into())).await;
                };
                match identity.request_verification().await {
                    Ok(req) => self.start_flow(req),
                    Err(e) => asking(E2eeStep::Error(format!("Couldn't ask: {e}"))).await,
                }
            }
            E2eeAction::VerifyUser(user) => {
                let Ok(user) = OwnedUserId::try_from(user) else { return };
                if self.verify.settle(&user).await {
                    e2ee::send_of(&self.client, &self.ctx.events, &self.ctx.id, e2ee::Of::asking(&user, ""), E2eeStep::Idle).await;
                    return;
                }
                self.ask_to_verify(&user).await;
            }
            E2eeAction::TrustOf(user) => {
                let Ok(user) = OwnedUserId::try_from(user) else { return };
                let (c, ev, account) = (self.client.clone(), self.ctx.events.clone(), self.ctx.id.clone());
                tokio::spawn(async move {
                    let trust = e2ee::trust_of(&c, &user).await;
                    ev.send(Event::Trust { account, user: user.to_string(), trust });
                });
            }
            E2eeAction::AcceptIncoming(check) => self.verify.tell(&check, e2ee::VerifyCmd::Accept),
            E2eeAction::SasConfirm(check) => self.verify.tell(&check, e2ee::VerifyCmd::Confirm),
            E2eeAction::SasMismatch(check) => self.verify.tell(&check, e2ee::VerifyCmd::Mismatch),
            E2eeAction::Cancel(check) => self.verify.tell(&check, e2ee::VerifyCmd::Cancel),
            E2eeAction::ExportKeys { path, passphrase } => {
                let (c, ev, id) = (self.client.clone(), self.ctx.events.clone(), self.ctx.id.clone());
                tokio::spawn(async move {
                    let s = match c.encryption().export_room_keys(std::path::PathBuf::from(&path), &passphrase, |_| true).await {
                        Ok(()) => E2eeStep::Done(format!("Room keys saved to {path}")),
                        Err(e) => E2eeStep::Error(format!("Export failed: {e}")),
                    };
                    e2ee::send(&c, &ev, &id, s).await;
                });
            }
            E2eeAction::ImportKeys { path, passphrase } => {
                let (c, ev, id) = (self.client.clone(), self.ctx.events.clone(), self.ctx.id.clone());
                tokio::spawn(async move {
                    // imported keys reach the timeline on their own (the SDK redecrypts)
                    let s = match c.encryption().import_room_keys(std::path::PathBuf::from(&path), &passphrase).await {
                        Ok(r) => {
                            E2eeStep::Done(format!("Imported {} of {} room keys", r.imported_count, r.total_count))
                        }
                        Err(e) => E2eeStep::Error(format!("Import failed: {e}")),
                    };
                    e2ee::send(&c, &ev, &id, s).await;
                });
            }
        }
    }

    /// An attachment of the open room's timeline.
    fn content_of(&self, room: &str, event: &str) -> Option<media::Content> {
        let o = self.open.as_ref().filter(|o| o.key == room)?;
        let want = item_id(event)?;
        let e = o.items.iter().filter_map(|i| i.as_event()).find(|e| e.identifier() == want)?;
        match e.content() {
            TimelineItemContent::MsgLike(ml) => match &ml.kind {
                MsgLikeKind::Message(m) => Some(media::Content::Msg(m.msgtype().clone())),
                MsgLikeKind::Sticker(s) => Some(media::Content::Sticker(s.content().clone())),
                _ => None,
            },
            _ => None,
        }
    }

    /// The open room's timeline, or a new one for a room that isn't open.
    async fn timeline_for(&self, room: &str) -> Option<Arc<Timeline>> {
        if let Some(o) = self.open.as_ref().filter(|o| o.key == room) {
            return Some(o.timeline.clone());
        }
        if let Some(t) = self.watched.get(room).and_then(|w| w.timeline.get()) {
            return Some(t.clone());
        }
        let (id, thread) = split_thread(room);
        let r = self.client.get_room(&OwnedRoomId::try_from(id).ok()?)?;
        build_timeline(&r, thread).await.ok().map(Arc::new)
    }

    /// Opens a room at its latest messages, or around one of them (`at`).
    async fn open_room(&mut self, room: &str, at: Option<&str>, read: bool) {
        if at.is_none() && self.open.as_ref().is_some_and(|o| o.key == room && !o.at) {
            // shown again: send what we have (the UI may have dropped it)
            if let Some(mut o) = self.open.take() {
                o.seen = read;
                // (with where what came meanwhile starts)
                if o.read_to.is_some() {
                    self.publish_timeline(&mut o);
                }
                self.open = Some(o);
            }
            if let Some(o) = &self.open {
                let at_start = o.items.iter().any(|i| matches!(i.as_virtual(), Some(VirtualTimelineItem::TimelineStart)));
                self.ctx.send(Event::Timeline { account: self.ctx.id.clone(), room: room.to_string(), messages: o.shown.clone(), at_start });
                // looked at again: what came in meanwhile is read now
                if let Some(r) = self.client.get_room(&o.room).filter(|_| read) {
                    let t = o.timeline.clone();
                    tokio::spawn(async move { read_up(&t, &r).await });
                }
            }
            return;
        }
        self.open = None;
        let (id, thread) = split_thread(room);
        let Ok(room_id) = OwnedRoomId::try_from(id) else { return };
        let Some(r) = self.client.get_room(&room_id) else { return };
        let built = match at {
            Some(event) => build_timeline_at(&r, event).await,
            None => build_timeline(&r, thread).await,
        };
        let timeline = match built {
            Ok(t) => Arc::new(t),
            Err(e) if at.is_some() => {
                self.ctx.notice(format!("Can't go to that message: {}", short_err(&e)));
                self.ctx.send(Event::AtLatest { account: self.ctx.id.clone(), room: room.to_string() });
                return;
            }
            Err(e) => {
                self.ctx.notice(format!("Can't open the {}: {}", if thread.is_some() { "thread" } else { "room" }, short_err(&e)));
                return;
            }
        };
        let (items, stream) = timeline.subscribe().await;
        let typing = Some(watch_typing(&self.ctx, &r));
        let may_delete = r.power_levels_or_default().await.user_can_redact_event_of_other(&self.me);
        let mut o = Open { key: room.to_string(), room: room_id, timeline: timeline.clone(), items, stream: std::sync::Mutex::new(Box::pin(stream)), shown: vec![], limit: if at.is_some() { usize::MAX } else { SHOWN }, retried: HashSet::new(), _typing: typing, seen: read, asked_replies: HashSet::new(), at: at.is_some(), may_delete, read_to: read_to(&r, thread).await.filter(|_| at.is_none()).map(|e| (e, zeux_core::time::now_ms())), first_new: None };
        self.publish_timeline(&mut o);
        let n = o.items.iter().filter(|i| i.as_event().is_some()).count();
        self.open = Some(o);
        self.publish_members(&r).await;
        // (older messages looked at: nothing of the room is read by that)
        if at.is_some() {
            return;
        }
        tokio::spawn(async move {
            if n < 40 {
                let _ = timeline.paginate_backwards(60).await;
            }
            if read {
                read_up(&timeline, &r).await;
            }
        });
    }

    fn apply_diffs(&mut self, diffs: Vec<VectorDiff<Arc<TimelineItem>>>) {
        let Some(mut o) = self.open.take() else { return };
        for d in diffs {
            d.apply(&mut o.items);
        }
        let before = o.shown.last().map(|m| m.id.clone());
        self.publish_timeline(&mut o);
        // read at once only while it's in front of you: a room left for another chat or page
        // (or with Zeux in the background) stayed "open" here, and everything that came into it
        // flashed in the inbox and was gone, marked read by nobody
        if o.seen && o.shown.last().map(|m| m.id.clone()) != before {
            let t = o.timeline.clone();
            tokio::spawn(async move {
                let _ = t.mark_as_read(receipt_type()).await;
            });
        }
        self.open = Some(o);
    }

    fn publish_timeline(&self, o: &mut Open) {
        let at_start = o.items.iter().any(|i| matches!(i.as_virtual(), Some(VirtualTimelineItem::TimelineStart)));
        let skip = o.items.len().saturating_sub(o.limit);
        let me = Me {
            id: &self.me,
            name: &self.name,
            own: o.items.iter().filter_map(|i| i.as_event()).filter(|e| e.is_own()).filter_map(|e| e.event_id()).collect(),
        };
        // (not while you're away from it: then it's still being added to)
        if let Some((read, before)) = o.read_to.as_ref().filter(|_| o.seen) {
            let mut after = o.items.iter().filter_map(|i| i.as_event()).skip_while(|e| e.event_id() != Some(read)).peekable();
            if after.peek().is_some() {
                let new = after.skip(1).filter(|e| !e.is_own() && u64::from(e.timestamp().0) <= *before && !self.blocked.contains(e.sender()));
                o.first_new = new.filter(|e| message(e, &me).is_some_and(|m| m.kind != MsgKind::System)).find_map(|e| e.event_id().map(|e| e.to_owned()));
                o.read_to = None;
            }
        }
        let mut messages: Vec<MessageInfo> = o.items.iter().skip(skip).filter_map(|i| i.as_event()).filter(|e| !self.blocked.contains(e.sender())).filter_map(|e| message(e, &me)).collect();
        for m in &mut messages {
            m.seen.retain(|u| !self.blocked.iter().any(|b| b.as_str() == u));
            m.first_new = o.first_new.as_ref().is_some_and(|e| e.as_str() == m.id);
            m.may_delete = o.may_delete && !m.own && m.kind != MsgKind::System;
        }
        if let Some(pins) = self.client.get_room(&o.room).and_then(|r| r.pinned_event_ids()).filter(|p| !p.is_empty()) {
            for m in &mut messages {
                m.pinned = pins.iter().any(|p| p.as_str() == m.id);
            }
        }
        // replies to messages that aren't loaded: what they answer is fetched, so who that is
        // (you?) shows. By the reply's own ID, which is what the timeline finds it by.
        let missing: Vec<OwnedEventId> = o
            .items
            .iter()
            .skip(skip)
            .filter_map(|i| i.as_event())
            .filter(|e| e.content().in_reply_to().is_some_and(|r| matches!(r.event, TimelineDetails::Unavailable | TimelineDetails::Error(_))))
            .filter_map(|e| e.event_id().map(|id| id.to_owned()))
            .filter(|id| !o.asked_replies.contains(id))
            .collect();
        drop(me);
        if !missing.is_empty() {
            o.asked_replies.extend(missing.iter().cloned());
            let t = o.timeline.clone();
            tokio::spawn(async move {
                for id in missing {
                    let _ = t.fetch_details_for_event(&id).await;
                }
            });
        }
        if messages == o.shown && !messages.is_empty() {
            return;
        }
        o.shown = messages.clone();
        self.ctx.send(Event::Timeline { account: self.ctx.id.clone(), room: o.key.clone(), messages, at_start });
        // unreadable messages: try again, which also asks the key backup for their keys
        // (a key that arrives later is used by the SDK on its own)
        let fresh: Vec<String> = utd_sessions(&o.items).into_iter().filter(|s| !o.retried.contains(s)).collect();
        if !fresh.is_empty() {
            o.retried.extend(fresh.iter().cloned());
            let t = o.timeline.clone();
            tokio::spawn(async move { t.retry_decryption(fresh).await });
        }
    }

    /// The keys may be there now (recovery, verification, backup): try every unreadable
    /// message of the open room again.
    fn retry_all(&mut self) {
        let Some(mut o) = self.open.take() else { return };
        o.retried.clear();
        let ids = utd_sessions(&o.items);
        if !ids.is_empty() {
            o.retried.extend(ids.iter().cloned());
            let t = o.timeline.clone();
            tokio::spawn(async move { t.retry_decryption(ids).await });
        }
        self.open = Some(o);
    }

    /// Who a message names: the room's members it writes as `@name` (their display name or their
    /// ID), and `@room`. With `m.mentions` set the servers notify only those (a reply's already
    /// names who it answers), so it has to name them all. `before`: whom the message named, when
    /// it's one being changed (two may have the name it has them by).
    async fn mentions_of(&self, room: &str, text: &str, before: &[Mention]) -> Named {
        if !text.contains('@') {
            return Named::default();
        }
        let Some(r) = OwnedRoomId::try_from(split_thread(room).0).ok().and_then(|id| self.client.get_room(&id)) else { return Named::default() };
        // (asked for if they aren't all here yet: a name nobody here has is only text)
        let members = match tokio::time::timeout(Duration::from_secs(5), r.members(RoomMemberships::JOIN)).await {
            Ok(Ok(m)) => m,
            _ => r.members_no_sync(RoomMemberships::JOIN).await.unwrap_or_default(),
        };
        let all: Vec<(String, String)> = members.iter().map(|m| (m.user_id().to_string(), m.name().to_string())).collect();
        named(text, &all, self.me.as_str(), before)
    }

    async fn publish_members(&self, room: &Room) {
        let Ok(members) = room.members_no_sync(RoomMemberships::JOIN).await else { return };
        let levels = room.power_levels_or_default().await;
        let mut v: Vec<(i64, MemberInfo)> = members
            .iter()
            .map(|m| {
                let pl = match m.power_level() {
                    matrix_sdk::ruma::events::room::power_levels::UserPowerLevel::Infinite => i64::MAX,
                    matrix_sdk::ruma::events::room::power_levels::UserPowerLevel::Int(i) => i64::from(i),
                    _ => 0,
                };
                (pl, MemberInfo { id: m.user_id().to_string(), name: m.name().to_string(), avatar: m.avatar_url().map(|u| u.to_string()).unwrap_or_default(), admin: pl >= 50, may_remove: levels.user_can_kick_user(&self.me, m.user_id()), may_ban: levels.user_can_ban_user(&self.me, m.user_id()), ..Default::default() })
            })
            .collect();
        // presence, as the server last sent it (some servers don't send any)
        let ids: Vec<OwnedUserId> = members.iter().map(|m| m.user_id().to_owned()).collect();
        let mut by = presence_of(&self.client, &ids).await;
        for (_, m) in &mut v {
            if let Some((p, s)) = by.remove(&m.id) {
                m.presence = p;
                m.status = s;
            }
        }
        v.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.to_lowercase().cmp(&b.1.name.to_lowercase())));
        let many = zeux_core::MemberCount { all: v.len() as u32, online: 0 };
        v.truncate(500);
        // `@room`, for those its power levels let notify the whole room
        let mut groups = Vec::new();
        if levels.user_can_trigger_room_notification(&self.me) {
            groups.push(zeux_core::GroupMention { name: "room".into(), about: "Notifies everyone in the room".into() });
        }
        self.ctx.send(Event::Members { account: self.ctx.id.clone(), room: room.room_id().to_string(), members: v.into_iter().map(|x| x.1).collect(), groups, many });
    }

    /// Some clients (Commet among them) accept a DM invite without adding the room to
    /// the account's `m.direct` list, so every client then shows the DM as a group.
    /// The invite said it was a DM: our join event keeps it in `unsigned.prev_content`.
    /// Each room is checked once per run; only rooms whose invite had `is_direct` change.
    async fn repair_dms(&mut self) {
        let Some(me) = self.client.user_id().map(|u| u.to_owned()) else { return };
        for room in self.client.joined_rooms() {
            if !self.dm_checked.insert(room.room_id().to_owned()) || room.is_space() || room.is_direct().await.unwrap_or(true) {
                continue;
            }
            let Ok(Some(raw)) = room.get_state_event(StateEventType::RoomMember, me.as_str()).await else { continue };
            let json = match &raw {
                matrix_sdk::deserialized_responses::RawAnySyncOrStrippedState::Sync(r) => r.json().get().to_string(),
                matrix_sdk::deserialized_responses::RawAnySyncOrStrippedState::Stripped(r) => r.json().get().to_string(),
            };
            let Ok(val) = serde_json::from_str::<serde_json::Value>(&json) else { continue };
            let prev = val.pointer("/unsigned/prev_content");
            let was_dm_invite = prev.and_then(|p| p.get("membership")).and_then(|m| m.as_str()) == Some("invite")
                && prev.and_then(|p| p.get("is_direct")).and_then(|d| d.as_bool()) == Some(true);
            if was_dm_invite {
                if let Err(e) = room.set_is_direct(true).await {
                    eprintln!("zeux-matrix: couldn't mark {} as a DM: {e}", room.room_id());
                    self.dm_checked.remove(room.room_id()); // try again next time
                }
            }
        }
    }

    /// A poll, a vote in one, or its end (`failed`: what to say when it can't go out).
    async fn answer_poll(&mut self, room: &str, content: matrix_sdk::ruma::events::AnyMessageLikeEventContent, failed: &'static str) {
        let Some(t) = self.timeline_for(room).await else { return };
        let (ev, id) = (self.ctx.events.clone(), self.ctx.id.clone());
        tokio::spawn(async move {
            if let Err(e) = t.send(content).await {
                ev.send(Event::Notice { account: id, text: format!("{failed}: {e}") });
            }
        });
    }

    fn now_blocked(&mut self, users: Vec<OwnedUserId>) {
        self.blocked = users.into_iter().collect();
        let mut users: Vec<String> = self.blocked.iter().map(|u| u.to_string()).collect();
        users.sort();
        self.ctx.send(Event::Blocked { account: self.ctx.id.clone(), users });
    }

    async fn publish_invites(&mut self) {
        let mut v = Vec::new();
        for room in self.client.invited_rooms() {
            let (inviter, inviter_name) = match room.invite_details().await {
                Ok(d) => {
                    let name = d.inviter.as_ref().map(|m| m.name().to_string()).unwrap_or_else(|| d.inviter_id.localpart().to_string());
                    (d.inviter_id.to_string(), name)
                }
                Err(_) => (String::new(), String::new()),
            };
            let is_direct = room.is_direct().await.unwrap_or(false);
            let name = match room.name() {
                Some(n) if !n.is_empty() => n,
                _ if is_direct && !inviter_name.is_empty() => inviter_name.clone(),
                _ => room.display_name().await.map(|n| n.to_string()).unwrap_or_else(|_| room.room_id().to_string()),
            };
            v.push(InviteInfo { room: room.room_id().to_string(), name, inviter, inviter_name, is_direct });
        }
        v.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        if self.last_invites.as_ref() == Some(&v) {
            return;
        }
        self.last_invites = Some(v.clone());
        self.ctx.send(Event::Invites { account: self.ctx.id.clone(), invites: v });
    }

    /// The account's push rules (kept up to date by sync).
    async fn notifications(&mut self) -> NotificationSettings {
        if self.notif.is_none() {
            self.notif = Some(self.client.notification_settings().await);
        }
        self.notif.clone().unwrap()
    }

    /// Asks matrix-sdk to keep the latest event of every joined room, so each has a time to
    /// order the chat list by (kept in its store, so known at the next start too).
    async fn follow_rooms(&mut self) {
        let Some(latest) = self.client.latest_events().await else { return };
        for r in self.client.joined_rooms() {
            if !self.followed.contains(r.room_id()) && latest.listen_to_room(r.room_id()).await.unwrap_or(false) {
                self.followed.insert(r.room_id().to_owned());
            }
        }
    }

    /// Notes when each room in a sync got its last message.
    fn note_messages(&mut self, resp: &matrix_sdk::sync::SyncResponse) {
        for (id, up) in &resp.rooms.joined {
            if let Some(ts) = up.timeline.events.iter().filter(|e| counts_as_message(e)).filter_map(|e| e.timestamp()).map(|t| u64::from(t.0)).max() {
                let t = self.last_msg.entry(id.clone()).or_default();
                *t = (*t).max(ts);
            }
        }
    }

    /// Says who took you out of a room, and why: it's gone from the lists.
    async fn tell_put_out(&self, resp: &matrix_sdk::sync::SyncResponse) {
        use matrix_sdk::sync::State;
        for (id, up) in &resp.rooms.left {
            let state = match &up.state {
                State::Before(v) | State::After(v) => v,
            };
            let events = state.iter().map(|e| e.json().get()).chain(up.timeline.events.iter().map(|e| e.raw().json().get()));
            let Some(out) = put_out(events, self.me.as_str()) else { continue };
            let Some(room) = self.client.get_room(id) else { continue };
            let by = match OwnedUserId::try_from(out.by.as_str()) {
                Ok(u) => room.get_member_no_sync(&u).await.ok().flatten().map(|m| m.name().to_string()),
                Err(_) => None,
            };
            let name = room.display_name().await.map(|n| n.to_string()).unwrap_or_else(|_| "a room".into());
            self.ctx.notice(out.says(by.as_deref().unwrap_or(&out.by), &name));
        }
    }

    async fn publish_rooms(&mut self) {
        self.repair_dms().await;
        self.publish_invites().await;
        let notif = self.notifications().await;
        self.follow_rooms().await;
        let (servers, dms) = rooms_snapshot(&self.client, &notif, &self.last_msg, &self.starting, &self.marks).await;
        if self.last_servers.is_none() && std::env::var_os("ZEUX_DEBUG_ROOMS").is_some() {
            debug_rooms(&self.client, &self.ctx.dir.join("rooms.log")).await;
        }
        if self.last_servers.as_ref().is_some_and(|(s, d)| *s == servers && *d == dms) {
            return self.publish_rail().await;
        }
        self.last_servers = Some((servers.clone(), dms.clone()));
        self.ctx.send(Event::Servers { account: self.ctx.id.clone(), servers, dms });
        let items = space_order(&self.client).await;
        if self.last_order.as_ref() != Some(&items) {
            self.last_order = Some(items.clone());
            if !items.is_empty() {
                self.ctx.send(Event::ServerOrder { account: self.ctx.id.clone(), items });
            }
        }
        self.publish_rail().await;
    }

    /// The rail as another device left it, when that changed (none there: said once in step with
    /// the server).
    async fn publish_rail(&mut self) {
        let doc = match order::rail(&self.client).await {
            Some(d) => d,
            None if self.status == Status::Connected => String::new(),
            None => return,
        };
        if self.last_rail.as_ref() != Some(&doc) {
            self.last_rail = Some(doc.clone());
            self.ctx.send(Event::RailOrder { account: self.ctx.id.clone(), doc });
        }
    }
}

/// How the user's other clients order their spaces: Cinny's sidebar (`in.cinny.spaces`:
/// space ids and folders `{id, name, content}`, or the older `shortcut` list), else Element's
/// `space_order` (MSC3230: a string per space, sorted; spaces without one go after, by id).
async fn space_order(client: &Client) -> Vec<zeux_core::OrderItem> {
    use matrix_sdk::ruma::events::GlobalAccountDataEventType;
    use zeux_core::OrderItem;
    let cinny = client.account().account_data_raw(GlobalAccountDataEventType::from("in.cinny.spaces")).await.ok().flatten();
    if let Some(v) = cinny.and_then(|raw| raw.deserialize_as::<serde_json::Value>().ok()) {
        let list = v.get("sidebar").and_then(|s| s.as_array()).or_else(|| v.get("shortcut").and_then(|s| s.as_array()));
        let items: Vec<OrderItem> = list
            .into_iter()
            .flatten()
            .filter_map(|e| match e {
                serde_json::Value::String(id) => Some(OrderItem::Server(id.clone())),
                serde_json::Value::Object(f) => {
                    let servers: Vec<String> = f.get("content")?.as_array()?.iter().filter_map(|s| s.as_str().map(str::to_string)).collect();
                    Some(OrderItem::Folder { name: f.get("name").and_then(|n| n.as_str()).unwrap_or_default().to_string(), servers })
                }
                _ => None,
            })
            .collect();
        if !items.is_empty() {
            return items;
        }
    }
    element_order(client).await.into_iter().map(|(_, id)| OrderItem::Server(id)).collect()
}

/// The spaces Element has an order for: its string and the space, in that order.
async fn element_order(client: &Client) -> Vec<(String, String)> {
    use matrix_sdk::ruma::events::RoomAccountDataEventType;
    let mut ordered: Vec<(String, String)> = Vec::new();
    for room in client.joined_rooms().into_iter().filter(|r| r.is_space()) {
        for t in ["m.space_order", "org.matrix.msc3230.space_order"] {
            let Some(raw) = room.account_data(RoomAccountDataEventType::from(t)).await.ok().flatten() else { continue };
            let Ok(v) = raw.deserialize_as::<serde_json::Value>() else { continue };
            // MSC3230: at most 50 characters, printable ASCII
            if let Some(o) = v.get("content").and_then(|c| c.get("order")).and_then(|o| o.as_str()).filter(|o| o.len() <= 50 && o.chars().all(|c| (' '..='~').contains(&c))) {
                ordered.push((o.to_string(), room.room_id().to_string()));
                break;
            }
        }
    }
    ordered.sort();
    ordered
}

/// Someone else ended your being in a room.
#[derive(Debug, PartialEq)]
struct PutOut {
    by: String,
    ban: bool,
    /// What you were there: "join", "invite" or "knock".
    was: String,
    reason: String,
}

/// Who put you out, from the events (their JSON) of a room you're no longer in; None: you left.
fn put_out<'a>(events: impl Iterator<Item = &'a str>, me: &str) -> Option<PutOut> {
    let text = |v: &serde_json::Value, at: &str| v.pointer(at).and_then(|t| t.as_str()).unwrap_or_default().trim().to_string();
    // the last word on you
    let e = events.filter_map(|e| serde_json::from_str::<serde_json::Value>(e).ok()).filter(|e| text(e, "/type") == "m.room.member" && text(e, "/state_key") == me).last()?;
    let (by, now) = (text(&e, "/sender"), text(&e, "/content/membership"));
    if by == me || !matches!(now.as_str(), "leave" | "ban") {
        return None;
    }
    let was = [text(&e, "/unsigned/prev_content/membership"), text(&e, "/prev_content/membership")].into_iter().find(|w| !w.is_empty()).unwrap_or_else(|| "join".into());
    // (banned after you had left: you weren't there)
    if was == "leave" || was == "ban" {
        return None;
    }
    Some(PutOut { by, ban: now == "ban", was, reason: text(&e, "/content/reason") })
}

impl PutOut {
    fn says(&self, by: &str, room: &str) -> String {
        let what = match (self.ban, self.was.as_str()) {
            (true, _) => format!("{by} banned you from {room}"),
            (_, "invite") => format!("{by} took back the invitation to {room}"),
            (_, "knock") => format!("{by} didn't let you into {room}"),
            _ => format!("{by} removed you from {room}"),
        };
        if self.reason.is_empty() { what } else { format!("{what}: {}", short_err(&self.reason)) }
    }
}

/// A sync's news for a room is about who is in it, or what they may do.
fn changes_people(up: &matrix_sdk::sync::JoinedRoomUpdate) -> bool {
    use matrix_sdk::sync::State;
    let about = |t: Option<String>| matches!(t.as_deref(), Some("m.room.member" | "m.room.power_levels"));
    let state = match &up.state {
        State::Before(v) | State::After(v) => v,
    };
    state.iter().any(|e| about(e.get_field("type").ok().flatten())) || up.timeline.events.iter().any(|e| about(e.raw().get_field("type").ok().flatten()))
}

/// A DM being started: with whom, and its room once the server has made it.
struct Started {
    with: OwnedUserId,
    room: Option<OwnedRoomId>,
}

/// The DMs being started. A sync brings the new room before the account's `m.direct` lists it:
/// until then it would be a group in "Other rooms", and be opened there, only to move away.
type Starting = Arc<std::sync::Mutex<Vec<Started>>>;

fn lock<T>(s: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    s.lock().unwrap_or_else(|e| e.into_inner())
}

/// Who a DM that is being started is with, when `room` is its room.
async fn started_with(room: &Room, starting: &Starting) -> Option<OwnedUserId> {
    // (its room isn't known while the server is still answering: the invitation says it's one)
    let unknown: Vec<OwnedUserId> = {
        let s = lock(starting);
        if let Some(s) = s.iter().find(|s| s.room.as_deref() == Some(room.room_id())) {
            return Some(s.with.clone());
        }
        s.iter().filter(|s| s.room.is_none()).map(|s| s.with.clone()).collect()
    };
    for with in unknown {
        let Ok(Some(raw)) = room.get_state_event(StateEventType::RoomMember, with.as_str()).await else { continue };
        let json = match &raw {
            matrix_sdk::deserialized_responses::RawAnySyncOrStrippedState::Sync(r) => r.json().get(),
            matrix_sdk::deserialized_responses::RawAnySyncOrStrippedState::Stripped(r) => r.json().get(),
        };
        if invites_to_dm(json, room.own_user_id().as_str()) {
            return Some(with);
        }
    }
    None
}

/// A member event (JSON) in which `me` invited someone to a DM.
fn invites_to_dm(event: &str, me: &str) -> bool {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(event) else { return false };
    v.get("sender").and_then(|s| s.as_str()) == Some(me) && v.pointer("/content/is_direct").and_then(|d| d.as_bool()) == Some(true)
}

/// How long the account's list of DMs has to say a new one is in it, before it's told again.
const DM_LISTED: Duration = Duration::from_secs(30);

/// Makes a DM; from before the server has it, `starting` says what it is.
async fn new_dm(client: &Client, user: OwnedUserId, starting: &Starting) -> Result<String, String> {
    lock(starting).push(Started { with: user.clone(), room: None });
    let made = client.create_dm(&user).await;
    let mut all = lock(starting);
    let i = all.iter().position(|s| s.with == user && s.room.is_none());
    match made {
        Ok(room) => {
            if let Some(i) = i {
                all[i].room = Some(room.room_id().to_owned());
            }
            drop(all);
            let id = room.room_id().to_string();
            // (the SDK only logs that the list couldn't be changed)
            tokio::spawn(async move {
                tokio::time::sleep(DM_LISTED).await;
                if room.direct_targets().is_empty() {
                    if let Err(e) = room.client().account().mark_as_dm(room.room_id(), &[user]).await {
                        eprintln!("zeux-matrix: couldn't mark {} as a DM: {e}", room.room_id());
                    }
                }
            });
            Ok(id)
        }
        Err(e) => {
            if let Some(i) = i {
                all.remove(i);
            }
            Err(short_err(&e.to_string()))
        }
    }
}

/// A DM with a user (the existing one, else a new one), or a room joined by alias or id.
async fn start_chat(client: &Client, target: &str, starting: &Starting) -> Result<String, String> {
    use matrix_sdk::ruma::OwnedRoomOrAliasId;
    // (without a server it's somebody, or a room, on ours)
    let server = client.user_id().map(|u| u.server_name().to_string()).unwrap_or_default();
    if !target.starts_with(['#', '!']) {
        let user = room::full_user(target, &server)?;
        if Some(user.as_ref()) == client.user_id() {
            return Err("That's you.".into());
        }
        if let Some(room) = client.get_dm_room(&user) {
            return Ok(room.room_id().to_string());
        }
        if let Some(room) = lock(starting).iter().filter(|s| s.with == user).find_map(|s| s.room.clone()) {
            return Ok(room.to_string());
        }
        // check the user exists before making a room for them
        client.account().fetch_user_profile_of(&user).await.map_err(|e| format!("{user}: {}", short_err(&e.to_string())))?;
        new_dm(client, user, starting).await
    } else {
        let whole = if target.starts_with('#') { room::full_address(target, &server)?.map(|a| a.to_string()).unwrap_or_default() } else { target.to_string() };
        let id = OwnedRoomOrAliasId::try_from(whole).map_err(|_| format!("{target} isn't a room (#room:server or !id:server)"))?;
        let room = client.join_room_by_id_or_alias(&id, &[]).await.map_err(|e| short_err(&e.to_string()))?;
        Ok(room.room_id().to_string())
    }
}

async fn next_diffs(open: &mut Option<Open>) -> Option<Vec<VectorDiff<Arc<TimelineItem>>>> {
    match open {
        Some(o) => o.stream.get_mut().unwrap_or_else(|e| e.into_inner()).next().await,
        None => std::future::pending().await,
    }
}

/// Opens a file with the app the system has for it.
fn open_file(path: &str) -> std::io::Result<()> {
    if zeux_core::opened(path) {
        return Ok(());
    }
    #[cfg(windows)]
    let mut c = std::process::Command::new("explorer");
    #[cfg(target_os = "macos")]
    let mut c = std::process::Command::new("open");
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut c = std::process::Command::new("xdg-open");
    c.arg(path).spawn().map(|_| ())
}

/// How long to wait before a stopped send queue is tried again: 5 seconds, twice as long each
/// time up to a minute, and from the start once it has been quiet for a while.
#[derive(Default)]
struct Backoff {
    last: Option<(std::time::Instant, u64)>,
}

impl Backoff {
    fn next(&mut self, now: std::time::Instant) -> Duration {
        let s = match self.last {
            Some((at, s)) if now.duration_since(at) < Duration::from_secs(180) => (s * 2).min(60),
            _ => 5,
        };
        self.last = Some((now, s));
        Duration::from_secs(s)
    }
}

/// The server refused something in `room`'s send queue, and nothing behind it goes out until
/// it's gone. A message stays, for you to send again or delete; anything else (an edit, a
/// reaction, a deletion) isn't one you'd see, so it's taken out and you're told.
async fn let_go(client: Client, room: OwnedRoomId, why: String, ev: Events, account: String) {
    use matrix_sdk::send_queue::LocalEchoContent;
    let Some(room) = client.get_room(&room) else { return };
    let Ok((echoes, _)) = room.send_queue().subscribe().await else { return };
    for e in echoes {
        let (what, handle) = match e.content {
            LocalEchoContent::Redaction { send_handle, send_error: Some(_), .. } => ("delete the message", send_handle),
            LocalEchoContent::Event { serialized_event, send_handle, send_error: Some(_) } => {
                match serialized_event.deserialize().ok().as_ref().and_then(unseen) {
                    Some(what) => (what, send_handle),
                    None => continue,
                }
            }
            _ => continue,
        };
        if handle.abort().await.unwrap_or(false) {
            ev.send(Event::Notice { account: account.clone(), text: format!("Couldn't {what}: {why}") });
        }
    }
}

/// What an event in the send queue does, if it isn't a message of its own in the chat.
fn unseen(c: &matrix_sdk::ruma::events::AnyMessageLikeEventContent) -> Option<&'static str> {
    use matrix_sdk::ruma::events::room::message::Relation;
    use matrix_sdk::ruma::events::AnyMessageLikeEventContent as C;
    match c {
        C::RoomMessage(m) if matches!(m.relates_to, Some(Relation::Replacement(_))) => Some("edit the message"),
        C::Reaction(_) => Some("react"),
        _ => None,
    }
}

/// Why the server refused something, in its own words, without the codes around them.
fn refusal(e: &str) -> String {
    let own = e.split_once("the server returned an error: [").and_then(|(_, r)| r.split_once("] ")).map(|(_, w)| w.trim()).filter(|w| !w.is_empty());
    short_err(own.unwrap_or(e))
}

fn short_err(e: &str) -> String {
    let e = e.lines().next().unwrap_or(e);
    if e.chars().count() > 120 { format!("{}…", e.chars().take(120).collect::<String>()) } else { e.to_string() }
}

/// Who a message being sent names (`Account::mentions_of`).
#[derive(Default)]
struct Named {
    /// for its `m.mentions`; `None`: nobody, the text alone then says who is notified (the
    /// legacy push rules)
    mentions: Option<Mentions>,
    /// for the links in its HTML (`pill::write`)
    people: Vec<(String, String, String)>,
}

/// Who of `members` (id, name) `text` names. A name two of them share names neither (their
/// address does), but if you are one of the two it's the other's.
fn named(text: &str, members: &[(String, String)], me: &str, before: &[Mention]) -> Named {
    let shown = |id: &str| members.iter().find(|m| m.0 == id).map(|m| m.1.clone());
    let mut people: Vec<(String, String, String)> = before.iter().map(|m| (m.name.clone(), m.id.clone(), shown(&m.id).unwrap_or_else(|| m.name.clone()))).collect();
    let kept = people.len();
    let mut shared: HashSet<String> = HashSet::new();
    // (yours last: another's of the same name goes first)
    for (id, name) in members.iter().filter(|m| m.0 != me).chain(members.iter().filter(|m| m.0 == me)) {
        for typed in [name.as_str(), id.trim_start_matches('@')] {
            match people.iter().position(|p| p.0.to_lowercase() == typed.to_lowercase()) {
                None => people.push((typed.to_string(), id.clone(), name.clone())),
                Some(i) if i >= kept && people[i].1 != *id && id != me => {
                    shared.insert(typed.to_lowercase());
                }
                Some(_) => {}
            }
        }
    }
    let mut i = 0;
    people.retain(|p| {
        i += 1;
        i <= kept || !shared.contains(&p.0.to_lowercase())
    });
    let names: Vec<&str> = people.iter().map(|p| p.0.as_str()).chain(["room"]).collect();
    let spots = zeux_core::mention_spots(text, &names);
    let mut m = Mentions::with_user_ids(spots.iter().filter_map(|(_, i)| people.get(*i)).filter_map(|p| OwnedUserId::try_from(p.1.as_str()).ok()));
    m.room = spots.iter().any(|(_, i)| *i == people.len());
    let any = m.room || !m.user_ids.is_empty();
    // only those in it: `people` may be a whole big room's
    let used: HashSet<usize> = spots.iter().map(|s| s.1).collect();
    let people = people.into_iter().enumerate().filter(|(i, _)| used.contains(i)).map(|(_, p)| p).collect();
    Named { mentions: any.then_some(m), people }
}

/// A message to send, with whom it names.
fn content_with(text: &str, named: Named) -> RoomMessageEventContentWithoutRelation {
    let c = text_content(text, &named.people);
    match named.mentions {
        Some(m) => c.add_mentions(m),
        None => c,
    }
}

fn item_id(id: &str) -> Option<TimelineEventItemId> {
    match id.strip_prefix("txn:") {
        Some(t) => Some(TimelineEventItemId::TransactionId(OwnedTransactionId::from(t))),
        None => OwnedEventId::try_from(id).ok().map(TimelineEventItemId::EventId),
    }
}

fn name_of(profile: &TimelineDetails<matrix_sdk_ui::timeline::Profile>, user: &UserId) -> String {
    match profile {
        TimelineDetails::Ready(p) => p.display_name.clone().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| user.localpart().to_string()),
        _ => user.localpart().to_string(),
    }
}

use zeux_core::media::size_text;

/// A message's text, for a quote or a line in a list.
/// A text's HTML, if it has one.
fn html_of(t: &MessageType) -> Option<&str> {
    match t {
        MessageType::Text(t) => t.formatted.as_ref(),
        MessageType::Notice(t) => t.formatted.as_ref(),
        MessageType::Emote(t) => t.formatted.as_ref(),
        _ => None,
    }
    .map(|f| f.body.as_str())
}

/// A text to send: its Markdown as HTML, what is between `||` hidden there, and `people` as links.
fn text_content(text: &str, people: &[(String, String, String)]) -> RoomMessageEventContentWithoutRelation {
    use matrix_sdk::ruma::events::room::message::FormattedBody;
    // `/me waves`, and `/plain` for what isn't Markdown (src/commands.rs)
    if let Some(what) = text.strip_prefix("/me ") {
        let what = what.trim();
        return match FormattedBody::markdown(pill::write(what, people)) {
            Some(f) => RoomMessageEventContentWithoutRelation::emote_html(what, f.body),
            None => RoomMessageEventContentWithoutRelation::emote_plain(what),
        };
    }
    if let Some(what) = text.strip_prefix("/plain ") {
        return RoomMessageEventContentWithoutRelation::text_plain(what.trim());
    }
    let linked = pill::write(text, people);
    if spoiler::find(text).is_empty() {
        return match FormattedBody::markdown(&linked) {
            Some(f) => RoomMessageEventContentWithoutRelation::text_html(text, f.body),
            None => RoomMessageEventContentWithoutRelation::text_plain(text),
        };
    }
    let marked = spoiler::replace(&linked, |l| format!("<span data-mx-spoiler>{}</span>", l.trim()));
    let html = FormattedBody::markdown(&marked).map_or(marked, |f| f.body);
    RoomMessageEventContentWithoutRelation::text_html(text, html)
}

/// A text as Zeux shows it: what its HTML hides between bars, whom it names as `@name`.
fn shown_text(body: &str, html: Option<&str>) -> String {
    pill::read(spoiler::from_html(body, html), html, &[]).0
}

fn body_of(c: &TimelineItemContent) -> String {
    match c {
        TimelineItemContent::MsgLike(x) => match &x.kind {
            MsgLikeKind::Message(msg) => shown_text(msg.body(), html_of(msg.msgtype())),
            MsgLikeKind::Sticker(_) => "Sticker".into(),
            MsgLikeKind::Poll(p) => format!("📊 {}", p.results().question),
            MsgLikeKind::UnableToDecrypt(_) => "🔒 encrypted".into(),
            _ => String::new(),
        },
        _ => String::new(),
    }
}

/// A room's timeline (thread replies are left out: they show in their threads), or a
/// thread's: its first message and its replies.
async fn build_timeline(r: &Room, thread: Option<&str>) -> Result<Timeline, String> {
    let focus = match thread {
        Some(t) => TimelineFocus::Thread { thread_id: OwnedEventId::try_from(t).map_err(|e| e.to_string())? },
        None => TimelineFocus::Live { hide_threaded_events: true },
    };
    // (how far everyone has read; threads have none of their own there)
    let receipts = if thread.is_none() { TimelineReadReceiptTracking::MessageLikeEvents } else { TimelineReadReceiptTracking::Disabled };
    r.timeline_builder().with_focus(focus).track_read_marker_and_receipts(receipts).build().await.map_err(|e| e.to_string())
}

/// The room's messages around one of them.
async fn build_timeline_at(r: &Room, event: &str) -> Result<Timeline, String> {
    let target = OwnedEventId::try_from(event).map_err(|e| e.to_string())?;
    let thread_mode = TimelineEventFocusThreadMode::Automatic { hide_threaded_events: true };
    r.timeline_builder().with_focus(TimelineFocus::Event { target, num_context_events: 50, thread_mode }).build().await.map_err(|e| e.to_string())
}

/// The room's first message at or after a time (None: nothing was said since). The server gives
/// the first event of any kind; the message after it is looked for from there.
async fn first_message_from(r: &Room, ts_ms: u64) -> Result<Option<String>, String> {
    use matrix_sdk::ruma::api::{Direction, client::room::get_event_by_timestamp::v1::Request, error::ErrorKind};
    use matrix_sdk::ruma::{MilliSecondsSinceUnixEpoch, UInt};
    let said = |e: &matrix_sdk::deserialized_responses::TimelineEvent| {
        let thread = e.raw().get_field::<serde_json::Value>("content").ok().flatten().is_some_and(|c| c.pointer("/m.relates_to/rel_type").and_then(|v| v.as_str()) == Some("m.thread"));
        counts_as_message(e) && !thread
    };
    let mut ts = ts_ms;
    // (a stretch of joins or reactions longer than this is rare)
    for _ in 0..5 {
        let at = MilliSecondsSinceUnixEpoch(UInt::try_from(ts).map_err(|e| e.to_string())?);
        let id = match r.client().send(Request::new(r.room_id().to_owned(), at, Direction::Forward)).await {
            Ok(a) => a.event_id,
            Err(e) if matches!(e.client_api_error_kind(), Some(ErrorKind::NotFound)) => return Ok(None),
            Err(e) => return Err(e.to_string()),
        };
        let around = r.event_with_context(&id, true, UInt::from(60u32), None).await.map_err(|e| e.to_string())?;
        let after: Vec<_> = around.event.iter().chain(&around.events_after).collect();
        if let Some(e) = after.iter().find(|e| said(e)) {
            return Ok(e.event_id().map(|i| i.to_string()));
        }
        let last = after.iter().filter_map(|e| e.raw().get_field::<u64>("origin_server_ts").ok().flatten()).max().unwrap_or(0);
        if last < ts || around.next_batch_token.is_none() {
            return Ok(None);
        }
        ts = last + 1;
    }
    Ok(None)
}

/// A thread in the room's list: its first message, with the count and the latest reply.
fn thread_row(t: &ThreadListItem) -> MessageInfo {
    let e = &t.root_event;
    let mut m = MessageInfo {
        id: e.event_id.to_string(),
        sender_id: e.sender.to_string(),
        sender: name_of(&e.sender_profile, &e.sender),
        sender_avatar: match &e.sender_profile {
            TimelineDetails::Ready(p) => p.avatar_url.as_ref().map(|u| u.to_string()).unwrap_or_default(),
            _ => String::new(),
        },
        ts_ms: u64::from(e.timestamp.0),
        own: e.is_own,
        text: e.content.as_ref().map(body_of).unwrap_or_default(),
        thread_count: t.num_replies,
        ..Default::default()
    };
    if let Some(l) = &t.latest_event {
        m.thread_latest = format!("{}: {}", name_of(&l.sender_profile, &l.sender), l.content.as_ref().map(body_of).unwrap_or_default());
        m.thread_ts_ms = u64::from(l.timestamp.0);
    }
    m
}

/// The room's threads, the latest active first: a page, then up to two more as they come.
async fn threads(r: Room, room: String, ev: Events, account: String) {
    let list = ThreadListService::new(r);
    let rows = |list: &ThreadListService| {
        let mut v: Vec<MessageInfo> = list.items().iter().map(thread_row).collect();
        v.sort_by_key(|m| std::cmp::Reverse(m.thread_ts_ms.max(m.ts_ms)));
        v
    };
    for page in 0..3 {
        if let Err(e) = list.paginate().await {
            ev.send(Event::Threads { account: account.clone(), room: room.clone(), messages: rows(&list), loading: false });
            ev.send(Event::Notice { account, text: format!("Couldn't load the threads: {}", short_err(&e.to_string())) });
            return;
        }
        let end = page == 2 || matches!(list.pagination_state(), ThreadListPaginationState::Idle { end_reached: true });
        ev.send(Event::Threads { account: account.clone(), room: room.clone(), messages: rows(&list), loading: !end });
        if end {
            return;
        }
    }
}

const ASKS_TO_VERIFY: &str = "🛡️ Asked to verify each other by comparing emoji";

/// What a message of this type says: its text, or its file and caption.
fn fill_from(m: &mut MessageInfo, kind: &MessageType) {
    match kind {
        MessageType::Text(t) => {
            m.text = t.body.clone();
            m.link = preview_link(&t.body).unwrap_or_default();
        }
        MessageType::Emote(t) => {
            m.kind = MsgKind::Emote;
            m.text = t.body.clone();
        }
        MessageType::Notice(t) => {
            m.kind = MsgKind::Notice;
            m.text = t.body.clone();
            m.link = preview_link(&t.body).unwrap_or_default();
        }
        MessageType::Image(i) => {
            m.file_name = i.filename.clone().unwrap_or_else(|| i.body.clone());
            m.file_size = size_text(i.info.as_ref().and_then(|x| x.size).map(u64::from).unwrap_or(0));
            m.text = i.caption().map(str::to_string).unwrap_or_default();
            m.media = media::info_of(&media::Content::Msg(kind.clone()));
        }
        MessageType::File(f) => {
            m.file_name = f.filename.clone().unwrap_or_else(|| f.body.clone());
            m.file_size = size_text(f.info.as_ref().and_then(|x| x.size).map(u64::from).unwrap_or(0));
            m.text = f.caption().map(str::to_string).unwrap_or_default();
            m.media = media::info_of(&media::Content::Msg(kind.clone()));
        }
        MessageType::Video(f) => {
            m.file_name = f.filename.clone().unwrap_or_else(|| f.body.clone());
            m.file_size = size_text(f.info.as_ref().and_then(|x| x.size).map(u64::from).unwrap_or(0));
            m.text = f.caption().map(str::to_string).unwrap_or_default();
            m.media = media::info_of(&media::Content::Msg(kind.clone()));
        }
        MessageType::Audio(f) => {
            m.file_name = f.filename.clone().unwrap_or_else(|| f.body.clone());
            m.file_size = size_text(f.info.as_ref().and_then(|x| x.size).map(u64::from).unwrap_or(0));
            m.text = f.caption().map(str::to_string).unwrap_or_default();
            m.media = media::info_of(&media::Content::Msg(kind.clone()));
        }
        MessageType::Location(l) => m.text = location_text(&l.body, &l.geo_uri),
        // (its own text is for apps that don't know this)
        MessageType::VerificationRequest(_) => m.text = ASKS_TO_VERIFY.into(),
        other => m.text = other.body().to_string(),
    }
}

/// A `geo:` URI's latitude and longitude, as written there (`geo:51.5,-0.12;u=35`).
fn geo_point(geo: &str) -> Option<(&str, &str)> {
    let rest = geo.trim().strip_prefix("geo:")?;
    let point = rest.split(';').next()?;
    let mut parts = point.split(',');
    let (lat, lon) = (parts.next()?.trim(), parts.next()?.trim());
    let ok = |s: &str, max: f64| s.parse::<f64>().is_ok_and(|v| v.is_finite() && v.abs() <= max);
    (ok(lat, 90.0) && ok(lon, 180.0)).then_some((lat, lon))
}

/// A place someone sent: its description (clients that have none put the `geo:` URI in the
/// body), and a link to the point on OpenStreetMap. Nothing is fetched for it: a click opens it.
fn location_text(body: &str, geo: &str) -> String {
    let Some((lat, lon)) = geo_point(geo) else { return body.to_string() };
    let body = body.trim();
    let label = if body.is_empty() || body.contains("geo:") { "Location" } else { body };
    format!("📍 {label}\nhttps://www.openstreetmap.org/?mlat={lat}&mlon={lon}#map=16/{lat}/{lon}")
}

#[cfg(test)]
mod location_tests {
    use super::*;

    #[test]
    fn a_place_is_a_line_and_a_map_link() {
        assert_eq!(geo_point("geo:51.5008,-0.1247;u=35"), Some(("51.5008", "-0.1247")));
        assert_eq!(geo_point("geo:91,0"), None);
        assert_eq!(geo_point("geo:a,b"), None);
        assert_eq!(geo_point("https://example.org"), None);
        assert_eq!(
            location_text("Location geo:51.5008,-0.1247;u=35 at 2024-01-01", "geo:51.5008,-0.1247;u=35"),
            "📍 Location\nhttps://www.openstreetmap.org/?mlat=51.5008&mlon=-0.1247#map=16/51.5008/-0.1247"
        );
        assert!(location_text("Big Ben", "geo:51.5008,-0.1247").starts_with("📍 Big Ben\n"));
        // a URI that isn't a point: the body as it came
        assert_eq!(location_text("somewhere", "geo:x"), "somewhere");
    }
}

/// Who deleted a deleted message, when the server says.
fn deleted_by(e: &EventTimelineItem) -> Option<matrix_sdk::ruma::OwnedUserId> {
    #[derive(serde::Deserialize)]
    struct Because {
        sender: matrix_sdk::ruma::OwnedUserId,
    }
    #[derive(serde::Deserialize)]
    struct Unsigned {
        redacted_because: Option<Because>,
    }
    Some(e.original_json()?.get_field::<Unsigned>("unsigned").ok()??.redacted_because?.sender)
}

/// What the UI shows for one timeline event (`None`: nothing, e.g. most state events).
fn message(e: &EventTimelineItem, who: &Me) -> Option<MessageInfo> {
    let me = who.id;
    let sender = name_of(e.sender_profile(), e.sender());
    let mut m = MessageInfo {
        id: match e.identifier() {
            TimelineEventItemId::EventId(id) => id.to_string(),
            TimelineEventItemId::TransactionId(t) => format!("txn:{t}"),
        },
        sender_id: e.sender().to_string(),
        sender: sender.clone(),
        seen: e.read_receipts().keys().filter(|u| *u != me && *u != e.sender()).map(|u| u.to_string()).collect(),
        sender_avatar: match e.sender_profile() {
            TimelineDetails::Ready(p) => p.avatar_url.as_ref().map(|u| u.to_string()).unwrap_or_default(),
            _ => String::new(),
        },
        ts_ms: u64::from(e.timestamp().0),
        own: e.is_own(),
        mentions_me: e.is_highlighted(),
        ..Default::default()
    };
    match e.send_state() {
        Some(EventSendState::NotSentYet { progress }) => {
            m.pending = true;
            if let Some(p) = progress {
                m.uploaded = p.progress.current as f32 / p.progress.total.max(1) as f32;
            }
        }
        // (`run` starts the queue again)
        Some(EventSendState::SendingFailed { is_recoverable: true, .. }) => {
            m.pending = true;
            m.waiting = true;
        }
        Some(EventSendState::SendingFailed { error, .. }) => {
            m.failed = true;
            m.send_error = refusal(&error.to_string());
        }
        _ => {}
    }
    match e.content() {
        TimelineItemContent::MsgLike(ml) => {
            match &ml.kind {
                MsgLikeKind::Message(msg) => {
                    m.edited = msg.is_edited();
                    fill_from(&mut m, msg.msgtype());
                    // the message names you (its mentions, or your ID in the text): the SDK's own
                    // highlight is lost on a message decrypted after it came in, so it is
                    // worked out here too
                    let html = html_of(msg.msgtype());
                    let ids: Vec<String> = msg.mentions().map(|x| x.user_ids.iter().map(|u| u.to_string()).collect()).unwrap_or_default();
                    (m.text, m.mentions) = pill::read(spoiler::from_html(&m.text, html), html, &ids);
                    m.link = if m.link.is_empty() { String::new() } else { preview_link(&m.text).unwrap_or_default() };
                    if msg.mentions().is_some_and(|x| x.user_ids.contains(me)) || who.named_in(msg.body(), html) {
                        m.mentions_me = true;
                    }
                }
                MsgLikeKind::Sticker(s) => {
                    m.file_name = s.content().body.clone();
                    m.media = media::info_of(&media::Content::Sticker(s.content().clone()));
                }
                MsgLikeKind::Poll(p) => {
                    let p = p.results();
                    let ended = p.end_time.is_some();
                    let show = ended || p.kind == matrix_sdk::ruma::events::poll::start::PollKind::Disclosed;
                    let answers: Vec<_> = p.answers.iter().map(|a| (a.text.as_str(), p.votes.get(&a.id).map_or(0, |v| v.len()))).collect();
                    m.text = poll_text(&p.question, &answers, show, ended);
                    let voters: HashSet<_> = p.votes.values().flatten().collect();
                    m.poll = Some(zeux_core::PollInfo {
                        question: p.question.clone(),
                        max: (p.max_selections as u32).max(1),
                        voters: voters.len() as u32,
                        shown: show,
                        ended,
                        answers: p
                            .answers
                            .iter()
                            .map(|a| {
                                let by = p.votes.get(&a.id).map(Vec::as_slice).unwrap_or_default();
                                zeux_core::PollAnswer { id: a.id.clone(), text: a.text.clone(), votes: by.len() as u32, mine: by.iter().any(|u| u == me) }
                            })
                            .collect(),
                    });
                }
                MsgLikeKind::Redacted => {
                    m.kind = MsgKind::System;
                    m.text = match deleted_by(e) {
                        Some(who) if who == e.sender() => format!("{sender} deleted a message"),
                        _ => format!("A message by {sender} was deleted"),
                    };
                }
                MsgLikeKind::UnableToDecrypt(_) => {
                    m.kind = MsgKind::Undecryptable;
                    m.text = "🔒 Waiting for the key to decrypt this message".into();
                }
                _ => return None,
            }
            if let Some(r) = &ml.in_reply_to {
                m.reply_id = r.event_id.to_string();
                // an answer to one of yours mentions you, a picture or a file too: known from the
                // loaded timeline even before the reply's own details are
                if who.own.contains(&*r.event_id) {
                    m.mentions_me = true;
                }
                match &r.event {
                    TimelineDetails::Ready(ev) => {
                        // an answer to one of yours mentions you, a picture or a file too
                        if ev.sender == *me {
                            m.mentions_me = true;
                        }
                        m.reply_author = name_of(&ev.sender_profile, &ev.sender);
                        m.reply_text = body_of(&ev.content);
                    }
                    _ => {
                        m.reply_author = "…".into();
                    }
                }
            }
            // the start of a thread: its replies, under it
            if let Some(t) = &ml.thread_summary {
                m.thread_count = t.num_replies;
                if let TimelineDetails::Ready(l) = &t.latest_event {
                    m.thread_latest = format!("{}: {}", name_of(&l.sender_profile, &l.sender), body_of(&l.content));
                    m.thread_ts_ms = u64::from(l.timestamp.0);
                }
            }
            // yours never stands out as mentioning you
            if e.is_own() {
                m.mentions_me = false;
            }
            for (key, senders) in e.reactions().iter() {
                let mut who: Vec<_> = senders.iter().map(|(id, r)| (r.timestamp, id.to_string())).collect();
                who.sort();
                m.reactions.push(ReactionInfo {
                    key: key.clone(),
                    count: senders.len() as u32,
                    mine: senders.contains_key(me),
                    senders: who.into_iter().map(|w| w.1).collect(),
                    image: String::new(),
                });
            }
        }
        TimelineItemContent::MembershipChange(c) => {
            let who = c.display_name().unwrap_or_else(|| c.user_id().localpart().to_string());
            m.kind = MsgKind::System;
            let change = c.change()?;
            m.join_leave = matches!(change, MembershipChange::Joined | MembershipChange::InvitationAccepted | MembershipChange::Left);
            m.text = match change {
                MembershipChange::Joined | MembershipChange::InvitationAccepted => format!("{who} joined"),
                MembershipChange::Left => format!("{who} left"),
                MembershipChange::Banned | MembershipChange::KickedAndBanned => format!("{sender} banned {who}"),
                MembershipChange::Unbanned => format!("{sender} unbanned {who}"),
                MembershipChange::Kicked => format!("{sender} removed {who}"),
                MembershipChange::Invited => format!("{sender} invited {who}"),
                MembershipChange::InvitationRejected => format!("{who} declined the invitation"),
                MembershipChange::InvitationRevoked => format!("{sender} withdrew {who}'s invitation"),
                MembershipChange::Knocked => format!("{who} asked to join"),
                _ => return None,
            };
        }
        TimelineItemContent::ProfileChange(p) => {
            let Some(ch) = p.displayname_change() else { return None };
            m.kind = MsgKind::System;
            m.text = match (&ch.old, &ch.new) {
                (Some(o), Some(n)) => format!("{o} is now {n}"),
                (None, Some(n)) => format!("{} set their name to {n}", p.user_id().localpart()),
                (Some(o), None) => format!("{o} removed their name"),
                _ => return None,
            };
        }
        TimelineItemContent::OtherState(s) => match s.content() {
            AnyOtherStateEventContentChange::RoomPinnedEvents(c) => {
                m.kind = MsgKind::System;
                m.text = match RoomPinnedEventsChange::from(c) {
                    RoomPinnedEventsChange::Added => format!("{sender} pinned a message"),
                    RoomPinnedEventsChange::Removed => format!("{sender} unpinned a message"),
                    RoomPinnedEventsChange::Changed => format!("{sender} changed the pinned messages"),
                };
            }
            _ => return None,
        },
        _ => return None,
    }
    Some(m)
}

/// What a message says in one of its versions (the event's JSON): an edit's new text, or the
/// first one's own.
fn version_text(v: &serde_json::Value) -> Option<String> {
    let c = &v["content"];
    let c = c.get("m.new_content").unwrap_or(c);
    Some(shown_text(c["body"].as_str()?, c["formatted_body"].as_str()))
}

/// Every version of a message, the latest first: itself, and each edit its author made.
async fn versions(r: &Room, event: OwnedEventId) -> Result<Vec<MessageInfo>, String> {
    use matrix_sdk::room::{IncludeRelations, RelationsOptions};
    use matrix_sdk::ruma::events::relation::RelationType;
    let first = r.event(&event, None).await.map_err(|e| e.to_string())?;
    let mut o = RelationsOptions { include_relations: IncludeRelations::RelationsOfType(RelationType::Replacement), ..Default::default() };
    o.limit = Some(100u32.into());
    let edits = r.relations(event, o).await.map_err(|e| e.to_string())?.chunk;
    let all: Vec<serde_json::Value> = std::iter::once(&first).chain(&edits).filter_map(|e| serde_json::from_str(e.raw().json().get()).ok()).collect();
    let Some(sender) = all.first().and_then(|v| v["sender"].as_str()).map(str::to_string) else { return Ok(vec![]) };
    let member = match OwnedUserId::try_from(sender.as_str()) {
        Ok(u) => r.get_member_no_sync(&u).await.ok().flatten(),
        Err(_) => None,
    };
    let mut out: Vec<MessageInfo> = all
        .iter()
        // (nobody else's "edit" counts)
        .filter(|v| v["sender"].as_str() == Some(sender.as_str()))
        .filter_map(|v| {
            Some(MessageInfo {
                id: v["event_id"].as_str()?.to_string(),
                sender_id: sender.clone(),
                sender: member.as_ref().map_or_else(|| sender.clone(), |m| m.name().to_string()),
                sender_avatar: member.as_ref().and_then(|m| m.avatar_url()).map(|u| u.to_string()).unwrap_or_default(),
                ts_ms: v["origin_server_ts"].as_u64()?,
                text: version_text(v)?,
                ..Default::default()
            })
        })
        .collect();
    out.sort_by_key(|m| std::cmp::Reverse(m.ts_ms));
    Ok(out)
}

/// Sends a room's pinned messages, the latest first, as they load: those not in the store are
/// fetched one by one, and the list stops waiting for the rest after a few quiet seconds.
async fn pinned(r: Room, room: String, ev: Events, account: String, me: OwnedUserId) {
    let want = r.pinned_event_ids().map_or(0, |v| v.len());
    let send = |items: &Vector<Arc<TimelineItem>>, loading: bool| {
        // (who they mention doesn't show in the pins panel: your ID only)
        let who = Me { id: &me, name: "", own: HashSet::new() };
        let mut v: Vec<MessageInfo> = items.iter().filter_map(|i| i.as_event()).filter_map(|e| message(e, &who)).collect();
        for m in &mut v {
            m.pinned = true;
        }
        v.sort_by(|a, b| b.ts_ms.cmp(&a.ts_ms));
        ev.send(Event::Pins { account: account.clone(), room: room.clone(), messages: v, loading });
    };
    if want == 0 {
        send(&Vector::new(), false);
        return;
    }
    let t = match r.timeline_builder().with_focus(TimelineFocus::PinnedEvents).build().await {
        Ok(t) => t,
        Err(e) => {
            ev.send(Event::Notice { account: account.clone(), text: format!("Couldn't load the pinned messages: {}", short_err(&e.to_string())) });
            send(&Vector::new(), false);
            return;
        }
    };
    let (mut items, stream) = t.subscribe().await;
    let mut stream = std::pin::pin!(stream);
    let count = |items: &Vector<Arc<TimelineItem>>| items.iter().filter(|i| i.as_event().is_some()).count();
    send(&items, count(&items) < want);
    let end = tokio::time::Instant::now() + Duration::from_secs(20);
    while count(&items) < want {
        let quiet = (tokio::time::Instant::now() + Duration::from_secs(5)).min(end);
        match tokio::time::timeout_at(quiet, stream.next()).await {
            Ok(Some(diffs)) => {
                for d in diffs {
                    d.apply(&mut items);
                }
                send(&items, count(&items) < want);
            }
            _ => break,
        }
    }
    send(&items, false);
}

/// What's new to you in a room that isn't open (`AccountCommand::News`): from what is kept of
/// it, older ones asked for only while that doesn't reach what you've read. Sends no receipt.
async fn news(r: &Room, me: &OwnedUserId, most: usize) -> Option<Vec<MessageInfo>> {
    let t = build_timeline(r, None).await.ok()?;
    let marker = read_to(r, None).await.map(|e| e.to_string());
    let (mut asked, mut end) = (0, false);
    loop {
        let items = t.items().await;
        let who = Me { id: me, name: "", own: items.iter().filter_map(|i| i.as_event()).filter(|e| e.is_own()).filter_map(|e| e.event_id()).collect() };
        let msgs: Vec<MessageInfo> = items.iter().filter_map(|i| i.as_event()).filter_map(|e| message(e, &who)).collect();
        // (the receipt can be on something that isn't shown: this is the message it reaches)
        let receipt = t.latest_user_read_receipt_timeline_event_id(me).await.map(|e| e.to_string());
        let read = |m: &MessageInfo| Some(&m.id) == marker.as_ref() || Some(&m.id) == receipt.as_ref();
        let new = zeux_core::news(&msgs, most, read);
        if new.len() >= most || msgs.iter().any(|m| m.own || read(m)) {
            return Some(new);
        }
        if end {
            // where you were isn't known: as many as the room counts
            let count = (r.num_unread_messages() as usize).max(1);
            return Some(zeux_core::news(&msgs, most.min(count), read));
        }
        asked += 1;
        end = t.paginate_backwards(20).await.unwrap_or(true) || asked == 2;
    }
}

/// A notification's messages (`AccountCommand::Watch`): what they are, with their reactions,
/// sent as they change (an older one loaded if it isn't there), until it's told to stop or
/// half an hour has gone.
async fn watch_messages(t: Arc<Timeline>, room: String, mut want: tokio::sync::watch::Receiver<Vec<String>>, ev: Events, account: String, me: OwnedUserId) {
    let (mut items, stream) = t.subscribe().await;
    let mut stream = std::pin::pin!(stream);
    let end = tokio::time::Instant::now() + Duration::from_secs(30 * 60);
    let mut last: Option<Vec<MessageInfo>> = None;
    let mut paged = false;
    loop {
        let ids = want.borrow_and_update().clone();
        let found: Vec<MessageInfo> = {
            let who = Me { id: &me, name: "", own: items.iter().filter_map(|i| i.as_event()).filter(|e| e.is_own()).filter_map(|e| e.event_id()).collect() };
            items.iter().filter_map(|i| i.as_event()).filter(|e| e.event_id().is_some_and(|id| ids.iter().any(|w| w == id.as_str()))).filter_map(|e| message(e, &who)).collect()
        };
        if last.as_ref() != Some(&found) {
            ev.send(Event::Watched { account: account.clone(), room: room.clone(), messages: found.clone() });
            last = Some(found.clone());
        }
        if !paged && found.len() < ids.len() {
            paged = true;
            let t = t.clone();
            tokio::spawn(async move {
                let _ = t.paginate_backwards(20).await;
            });
        }
        tokio::select! {
            d = stream.next() => match d {
                Some(diffs) => {
                    for d in diffs {
                        d.apply(&mut items);
                    }
                }
                None => break,
            },
            r = want.changed() => {
                if r.is_err() {
                    break;
                }
                paged = false;
            }
            _ = tokio::time::sleep_until(end) => break,
        }
    }
}

// ------------------------------------------------------------------ room list

/// Presence and status message by user id, as the server last sent them (some send none).
async fn presence_of(client: &Client, ids: &[OwnedUserId]) -> HashMap<String, (String, String)> {
    let mut by = HashMap::new();
    if ids.is_empty() {
        return by;
    }
    let Ok(evs) = client.state_store().get_presence_events(ids).await else { return by };
    for ev in evs.iter().filter_map(|r| r.deserialize().ok()) {
        let c = &ev.content;
        let p = match c.presence {
            PresenceState::Online if c.currently_active != Some(false) => "online",
            PresenceState::Online | PresenceState::Unavailable => "idle",
            PresenceState::Offline => "offline",
            _ => "",
        };
        by.insert(ev.sender.to_string(), (p.to_string(), c.status_msg.clone().unwrap_or_default().trim().to_string()));
    }
    by
}

/// Who is in a room's call (MatrixRTC / Element Call), with their names.
async fn call_of(room: &Room) -> Vec<VoiceUserInfo> {
    let me = room.own_user_id().to_owned();
    let mut v = Vec::new();
    for uid in room.active_room_call_participants() {
        if v.iter().any(|u: &VoiceUserInfo| u.id == uid.as_str()) {
            continue;
        }
        let (name, avatar) = match room.get_member_no_sync(&uid).await {
            Ok(Some(m)) => (m.name().to_string(), m.avatar_url().map(|u| u.to_string()).unwrap_or_default()),
            _ => (uid.localpart().to_string(), String::new()),
        };
        v.push(VoiceUserInfo { id: uid.to_string(), name, avatar, muted: false, deafened: false, live: false, camera: false, is_me: uid == me });
    }
    v
}

struct RoomRow {
    call: Vec<VoiceUserInfo>,
    id: OwnedRoomId,
    name: String,
    avatar: String,
    topic: String,
    unread: bool,
    count: u32,
    mentions: u32,
    preview: String,
    last_event: String,
    ts_ms: u64,
    muted: bool,
    mentions_only: bool,
    encrypted: bool,
    is_space: bool,
    /// (child, order)
    children: Vec<(OwnedRoomId, Option<String>)>,
}

/// A space's rooms (m.space.child with `via`), and the rooms it took out (an m.space.child
/// left without `via`).
async fn space_children(room: &Room) -> (Vec<(OwnedRoomId, Option<String>)>, HashSet<OwnedRoomId>) {
    let Ok(events) = room.get_state_events_static::<SpaceChildEventContent>().await else { return (vec![], HashSet::new()) };
    let mut v = Vec::new();
    let mut removed = HashSet::new();
    for e in events {
        let json = match &e {
            matrix_sdk::deserialized_responses::RawSyncOrStrippedState::Sync(raw) => raw.json().get().to_string(),
            matrix_sdk::deserialized_responses::RawSyncOrStrippedState::Stripped(raw) => raw.json().get().to_string(),
        };
        let Ok(val) = serde_json::from_str::<serde_json::Value>(&json) else { continue };
        let Some(key) = val.get("state_key").and_then(|k| k.as_str()) else { continue };
        let content = val.get("content");
        let Ok(id) = OwnedRoomId::try_from(key) else { continue };
        // an m.space.child without `via` means the child was removed
        let via = content.and_then(|c| c.get("via")).and_then(|v| v.as_array()).is_some_and(|a| !a.is_empty());
        if !via {
            removed.insert(id);
            continue;
        }
        let order = content.and_then(|c| c.get("order")).and_then(|o| o.as_str()).map(str::to_string);
        v.push((id, order));
    }
    (v, removed)
}

/// A room a bridge made (`m.bridge`, or the name it had before).
async fn is_bridged(room: &Room) -> bool {
    for t in ["m.bridge", "uk.half-shot.bridge"] {
        if room.get_state_events(StateEventType::from(t)).await.is_ok_and(|e| !e.is_empty()) {
            return true;
        }
    }
    false
}

/// A space of a bridge's: it says so itself, or most of its first few rooms do.
async fn is_bridged_space(client: &Client, space: &RoomId, rooms: &[ChannelInfo]) -> bool {
    if let Some(s) = client.get_room(space) {
        if is_bridged(&s).await {
            return true;
        }
    }
    let (mut asked, mut yes) = (0, 0);
    for ch in rooms.iter().filter(|c| c.kind != ChannelKind::Category).take(5) {
        let Some(r) = <&RoomId>::try_from(ch.id.as_str()).ok().and_then(|id| client.get_room(id)) else { continue };
        asked += 1;
        yes += usize::from(is_bridged(&r).await);
    }
    yes * 2 > asked
}

/// How many pages (of 50 rooms) of a space's hierarchy are read at most.
const HIERARCHY_PAGES: usize = 10;

/// The rooms of a space (and of the spaces in it) that the account isn't in; None when the
/// server didn't say.
async fn joinable(client: &Client, space: &OwnedRoomId) -> Option<Vec<JoinableRoom>> {
    use matrix_sdk::ruma::api::client::space::get_hierarchy::v1::Request;
    let mut chunks = Vec::new();
    let mut from = None;
    for _ in 0..HIERARCHY_PAGES {
        let mut r = Request::new(space.clone());
        r.from = from.take();
        r.limit = Some(50u32.into());
        let page = client.send(r).await.ok()?;
        chunks.extend(page.rooms);
        from = page.next_batch;
        if from.is_none() {
            break;
        }
    }
    let joined: HashSet<OwnedRoomId> = client.joined_rooms().iter().map(|r| r.room_id().to_owned()).collect();
    Some(joinable_of(chunks, &joined))
}

/// The account's sessions, with what went wrong before (`error`) or here.
async fn sessions(c: &Client, account: String, error: String) -> Event {
    let list = match c.devices().await {
        Ok(r) => r.devices,
        Err(e) => return Event::Sessions { account, sessions: vec![], error: format!("The sessions couldn't be loaded: {}", refusal(&e.to_string())) },
    };
    let keys = match c.user_id() {
        Some(me) => c.encryption().get_user_devices(me).await.ok(),
        None => None,
    };
    let mut sessions: Vec<SessionInfo> = list
        .into_iter()
        .map(|d| SessionInfo {
            verified: keys.as_ref().and_then(|k| k.get(&d.device_id)).is_some_and(|k| k.is_verified_with_cross_signing()),
            this: c.device_id() == Some(&*d.device_id),
            name: d.display_name.filter(|n| !n.trim().is_empty()).unwrap_or_else(|| d.device_id.to_string()),
            ip: d.last_seen_ip.unwrap_or_default(),
            seen_ms: d.last_seen_ts.map_or(0, |t| t.get().into()),
            id: d.device_id.to_string(),
        })
        .collect();
    sessions.sort_by_key(|s| (!s.this, std::cmp::Reverse(s.seen_ms)));
    Event::Sessions { account, sessions, error }
}

/// Signs a session out. The server asks who's asking (user-interactive authentication): the
/// first try gets its question, the second answers with the password.
async fn end_session(c: &Client, id: &str, password: String) -> Result<(), String> {
    use matrix_sdk::ruma::api::client::uiaa;
    let ids = [matrix_sdk::ruma::OwnedDeviceId::from(id)];
    let Err(e) = c.delete_devices(&ids, None).await else { return Ok(()) };
    let Some(info) = e.as_uiaa_response() else { return Err(format!("It couldn't be signed out: {}", refusal(&e.to_string()))) };
    let me = c.user_id().ok_or("this account isn't signed in")?;
    let mut auth = uiaa::Password::new(uiaa::UserIdentifier::Matrix(uiaa::MatrixUserIdentifier::new(me.to_string())), password);
    auth.session = info.session.clone();
    match c.delete_devices(&ids, Some(uiaa::AuthData::Password(auth))).await {
        Ok(_) => Ok(()),
        Err(e) => Err(match e.as_uiaa_response() {
            // (asked again: the password wasn't it, or it isn't a password the server wants)
            Some(i) if i.auth_error.is_some() => "That password isn't right: the session is still signed in".into(),
            Some(_) => "The server wants more than the password for this: use its own account page".into(),
            None => format!("It couldn't be signed out: {}", refusal(&e.to_string())),
        }),
    }
}

fn core_person(id: String, name: Option<String>, avatar: Option<String>) -> FoundPerson {
    FoundPerson { name: name.filter(|n| !n.trim().is_empty()).unwrap_or_else(|| id.clone()), avatar: avatar.unwrap_or_default(), id }
}

/// The public rooms with `query` in their name, topic or address that the account isn't in, the
/// largest first (as servers list them).
async fn public_rooms(client: &Client, query: &str, server: &str) -> Result<Vec<JoinableRoom>, String> {
    use matrix_sdk::ruma::api::client::directory::get_public_rooms_filtered::v3::Request;
    use matrix_sdk::ruma::room::{JoinRuleKind, RoomType};
    let mut r = Request::new();
    r.filter.generic_search_term = Some(query.to_string());
    r.limit = Some(30u32.into());
    r.server = matrix_sdk::ruma::OwnedServerName::try_from(server).ok();
    let page = client.public_rooms_filtered(r).await.map_err(|e| e.to_string())?;
    let joined: HashSet<OwnedRoomId> = client.joined_rooms().iter().map(|r| r.room_id().to_owned()).collect();
    // joined through the server that listed it
    let via = if server.is_empty() { client.user_id().map(|u| u.server_name().to_string()).unwrap_or_default() } else { server.to_string() };
    Ok(page
        .chunk
        .into_iter()
        .filter(|r| r.room_type != Some(RoomType::Space) && !joined.contains(&r.room_id))
        .map(|r| JoinableRoom {
            name: r.name.filter(|n| !n.trim().is_empty()).or(r.canonical_alias.map(|a| a.to_string())).unwrap_or_else(|| r.room_id.to_string()),
            topic: r.topic.unwrap_or_default(),
            avatar: r.avatar_url.map(|u| u.to_string()).unwrap_or_default(),
            members: u64::from(r.num_joined_members) as u32,
            how: match r.join_rule {
                JoinRuleKind::Knock | JoinRuleKind::KnockRestricted => JoinHow::Ask,
                JoinRuleKind::Invite | JoinRuleKind::Private => JoinHow::Invite,
                _ => JoinHow::Open,
            },
            via: vec![via.clone()],
            id: r.room_id.to_string(),
        })
        .collect())
}

/// A hierarchy's rooms not in `joined`, in the server's order (each space's own).
fn joinable_of(chunks: Vec<matrix_sdk::ruma::api::client::space::SpaceHierarchyRoomsChunk>, joined: &HashSet<OwnedRoomId>) -> Vec<JoinableRoom> {
    use matrix_sdk::ruma::room::{JoinRuleSummary, RoomType};
    let mut via: HashMap<OwnedRoomId, Vec<String>> = HashMap::new();
    for e in chunks.iter().flat_map(|c| &c.children_state).filter_map(|e| e.deserialize().ok()) {
        via.entry(e.state_key).or_default().extend(e.content.via.iter().map(|s| s.to_string()));
    }
    let mut seen = HashSet::new();
    chunks
        .into_iter()
        .map(|c| c.summary)
        .filter(|r| r.room_type != Some(RoomType::Space) && !joined.contains(&r.room_id) && seen.insert(r.room_id.clone()))
        .map(|r| JoinableRoom {
            name: r.name.filter(|n| !n.trim().is_empty()).or(r.canonical_alias.map(|a| a.to_string())).unwrap_or_else(|| r.room_id.to_string()),
            topic: r.topic.unwrap_or_default(),
            avatar: r.avatar_url.map(|u| u.to_string()).unwrap_or_default(),
            members: u64::from(r.num_joined_members) as u32,
            how: match r.join_rule {
                // (a restricted room in this list is one its space lets you into)
                JoinRuleSummary::Public | JoinRuleSummary::Restricted(_) | JoinRuleSummary::KnockRestricted(_) => JoinHow::Open,
                JoinRuleSummary::Knock => JoinHow::Ask,
                _ => JoinHow::Invite,
            },
            via: via.remove(&r.room_id).unwrap_or_default(),
            id: r.room_id.to_string(),
        })
        .collect()
}

/// The spaces a room names as its parents (m.space.parent with `via`), each with who said so.
async fn space_parents(room: &Room) -> Vec<(OwnedRoomId, Option<OwnedUserId>)> {
    let Ok(events) = room.get_state_events_static::<SpaceParentEventContent>().await else { return vec![] };
    let mut v = Vec::new();
    for e in events {
        let json = match &e {
            matrix_sdk::deserialized_responses::RawSyncOrStrippedState::Sync(raw) => raw.json().get().to_string(),
            matrix_sdk::deserialized_responses::RawSyncOrStrippedState::Stripped(raw) => raw.json().get().to_string(),
        };
        let Ok(val) = serde_json::from_str::<serde_json::Value>(&json) else { continue };
        let via = val.get("content").and_then(|c| c.get("via")).and_then(|v| v.as_array()).is_some_and(|a| !a.is_empty());
        if let (true, Some(id)) = (via, val.get("state_key").and_then(|k| k.as_str()).and_then(|k| OwnedRoomId::try_from(k).ok())) {
            let sender = val.get("sender").and_then(|s| s.as_str()).and_then(|s| OwnedUserId::try_from(s).ok());
            v.push((id, sender));
        }
    }
    v
}

/// `ZEUX_DEBUG_ROOMS=1`: what the store says about each joined room, written once per run
/// to `rooms.log` in the account's folder (ids, names, space links; nothing secret).
async fn debug_rooms(client: &Client, path: &Path) {
    use std::fmt::Write;
    let mut out = String::new();
    for r in client.joined_rooms() {
        let name = r.display_name().await.map(|n| n.to_string()).unwrap_or_default();
        let create = r.create_content();
        let _ = writeln!(
            out,
            "{} {:?} space={} state={:?} direct={} joined={} invited={} creator={:?} predecessor={:?} tombstone={:?} last_ts={:?}",
            r.room_id(),
            name,
            r.is_space(),
            r.state(),
            r.is_direct().await.unwrap_or(false),
            r.joined_members_count(),
            r.invited_members_count(),
            create.as_ref().map(|c| c.creator.to_string()),
            create.as_ref().and_then(|c| c.predecessor.as_ref().map(|p| p.room_id.to_string())),
            r.successor_room().map(|s| s.room_id.to_string()),
            r.latest_event_timestamp().map(|t| u64::from(t.0)),
        );
        for (p, sender) in space_parents(&r).await {
            let _ = writeln!(out, "    parent {p} by {sender:?}");
        }
        if r.is_space() {
            let (kids, removed) = space_children(&r).await;
            for (c, _) in kids {
                let _ = writeln!(out, "    child {c}");
            }
            for c in removed {
                let _ = writeln!(out, "    removed child {c}");
            }
        }
    }
    let _ = std::fs::write(path, out);
}

/// A public read receipt, or one only your own sessions see (Settings → Privacy).
fn receipt_type() -> ReceiptType {
    if zeux_core::presence().private_receipts { ReceiptType::ReadPrivate } else { ReceiptType::Read }
}

fn presence_state(p: &zeux_core::Presence) -> PresenceState {
    match p.state.as_str() {
        "idle" => PresenceState::Unavailable,
        "invisible" => PresenceState::Offline,
        _ => PresenceState::Online,
    }
}

/// The sync, in a task of its own, its responses handed to the account's loop one at a time.
///
/// Not polled from the loop's `select!`: matrix-sdk holds the state store's and the event
/// cache's locks while it takes a response in, so a sync stopped halfway there (the loop
/// went to a command instead) kept them, and the command waited on them for ever when it
/// needed them (a timeline built for a notification or an open room, a member list). The
/// account stopped there: no chats, no syncs, the same unread messages again and again.
struct Syncing {
    rx: mpsc::Receiver<matrix_sdk::Result<matrix_sdk::sync::SyncResponse>>,
    task: tokio::task::JoinHandle<()>,
}

impl Syncing {
    fn start(client: &Client, p: &zeux_core::Presence) -> Syncing {
        let (tx, rx) = mpsc::channel(1);
        let (client, settings) = (client.clone(), sync_settings(p));
        let task = tokio::spawn(async move {
            let mut failures = 0u32;
            loop {
                // an account's first sync ever: a server can take minutes to put it together
                // (matrix-sdk gives a request its timeout and 30 seconds, and with no sync
                // before it the server answers when it's ready, not after the timeout)
                if first::is_first(&client).await {
                    let r = client.sync_once(settings.clone().timeout(Duration::from_secs(300))).await;
                    let (failed, out) = (r.is_err(), r.as_ref().is_err_and(signed_out));
                    if tx.send(r).await.is_err() || out {
                        return;
                    }
                    if failed {
                        failures += 1;
                        tokio::time::sleep(Duration::from_secs((2u64 << failures.min(5)).min(60))).await;
                        continue;
                    }
                }
                // (its first request is answered at once, news or not)
                let mut sync = std::pin::pin!(client.sync_stream(settings.clone()).await);
                while let Some(r) = sync.next().await {
                    let (failed, out) = match &r {
                        Ok(_) => (false, false),
                        Err(e) => (true, signed_out(e)),
                    };
                    if tx.send(r).await.is_err() || out {
                        return;
                    }
                    failures = if failed { failures + 1 } else { 0 };
                    if failed {
                        break;
                    }
                }
                // after a failed sync the next one waits a while
                tokio::time::sleep(Duration::from_secs((2u64 << failures.min(5)).min(60))).await;
            }
        });
        Syncing { rx, task }
    }
}

impl Drop for Syncing {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn signed_out(e: &matrix_sdk::Error) -> bool {
    matches!(e.client_api_error_kind(), Some(matrix_sdk::ruma::api::error::ErrorKind::UnknownToken(_)))
}

/// The server answers when there's news, or after 30 seconds; the first time at once, so an
/// account with nothing new doesn't stay "Connecting…" that long.
fn sync_settings(p: &zeux_core::Presence) -> SyncSettings {
    SyncSettings::default().timeout(Duration::from_secs(30)).ignore_timeout_on_first_sync(true).set_presence(presence_state(p))
}

/// Tells the homeserver the presence and status message right away (the sync only says the state).
async fn push_presence(client: Client, p: zeux_core::Presence) {
    use matrix_sdk::ruma::api::client::presence::set_presence::v3::Request;
    let Some(me) = client.user_id().map(|u| u.to_owned()) else { return };
    let mut req = Request::new(me, presence_state(&p));
    // invisible: no status either (it would show while you look offline)
    req.status_msg = (!p.status.trim().is_empty() && p.state != "invisible").then(|| p.status.trim().to_string());
    let _ = client.send(req).await;
}

/// What in a room's `RoomInfoNotableUpdate` changes the room list (`reasons.bits()`):
/// LATEST_EVENT (0b10, the preview and the time), READ_RECEIPT (0b100, its unread count),
/// UNREAD_MARKER (0b1000, "marked unread"), and NONE (0b1000_0000), which matrix-sdk still
/// sends for changes it hasn't named.
const ROOM_LIST_REASONS: u16 = 0b1000_1110;

/// An opened room is read: the timeline's receipt (it skips events already read), then the
/// read marker and receipt on the room's latest event, whatever kind it is, and the "marked
/// unread" flag another client may have set goes.
/// The room's last message you have read, on any device (a thread keeps none).
async fn read_to(r: &Room, thread: Option<&str>) -> Option<OwnedEventId> {
    use matrix_sdk::ruma::events::fully_read::FullyReadEventContent;
    if thread.is_some() {
        return None;
    }
    let raw = r.account_data_static::<FullyReadEventContent>().await.ok()??;
    Some(raw.deserialize().ok()?.content.event_id)
}

async fn read_up(t: &Timeline, r: &Room) {
    let _ = t.mark_as_read(receipt_type()).await;
    mark_read(r).await;
}

/// Sends a read receipt (and moves the read marker) to a room's latest event.
async fn mark_read(r: &Room) {
    use matrix_sdk::room::{MessagesOptions, Receipts};
    let mut o = MessagesOptions::backward();
    o.limit = 1u32.into();
    if let Ok(m) = r.messages(o).await {
        if let Some(id) = m.chunk.first().and_then(|e| e.event_id()) {
            let receipts = Receipts::new().fully_read_marker(id.to_owned());
            let receipts = if zeux_core::presence().private_receipts { receipts.private_read_receipt(id.to_owned()) } else { receipts.public_read_receipt(id.to_owned()) };
            let _ = r.send_multiple_receipts(receipts).await;
        }
    }
    if r.is_marked_unread() {
        let _ = r.set_unread_flag(false).await;
    }
}

/// The sidebar for one account: top-level spaces become servers (sub-spaces become
/// categories), rooms in no space go to "Other rooms", DMs go to Home. A DM that a space
/// holds (a bridge's portal, like a Telegram chat in the bridge's space) goes to that space.
/// Whether an event moves its room up the chat list: something said, not a reaction, an edit,
/// a receipt or a change to the room.
fn counts_as_message(e: &matrix_sdk::deserialized_responses::TimelineEvent) -> bool {
    let kind = e.raw().get_field::<String>("type").ok().flatten().unwrap_or_default();
    let edit = e.raw().get_field::<serde_json::Value>("content").ok().flatten().is_some_and(|c| c.pointer("/m.relates_to/rel_type").and_then(|v| v.as_str()) == Some("m.replace"));
    matches!(kind.as_str(), "m.room.message" | "m.room.encrypted" | "m.sticker" | "m.poll.start" | "org.matrix.msc3381.poll.start") && !edit
}

/// A chat's preview before it's opened: what its latest message says (a file's caption, else
/// what it is), from what matrix-sdk keeps of it. Empty for anything else, or one not decrypted.
fn latest_text(room: &Room) -> String {
    use matrix_sdk::latest_events::LatestEventValue;
    // the base room's (matrix-sdk-ui's RoomExt has an async one of the same name)
    let LatestEventValue::Remote(e) = std::ops::Deref::deref(room).latest_event() else { return String::new() };
    let Ok(Some(content)) = e.raw().get_field::<serde_json::Value>("content") else { return String::new() };
    if content.pointer("/m.relates_to/rel_type").and_then(|v| v.as_str()) == Some("m.replace") {
        return String::new();
    }
    if let Some(q) = content.pointer("/org.matrix.msc3381.poll.start/question").and_then(|q| q.get("org.matrix.msc1767.text").or(q.get("body"))).and_then(|v| v.as_str()) {
        return format!("📊 {q}");
    }
    if e.raw().get_field::<String>("type").ok().flatten().as_deref() == Some("m.sticker") {
        return zeux_core::attachment_line(zeux_core::MediaKind::Sticker, false, false, "");
    }
    let Ok(c) = serde_json::from_value::<RoomMessageEventContent>(content) else { return String::new() };
    preview_of(&c.msgtype)
}

/// A poll to read: what it asks, its answers, and how many chose each, unless whoever
/// started it keeps that to the end.
fn poll_text(question: &str, answers: &[(&str, usize)], show: bool, ended: bool) -> String {
    let mut s = format!("📊 **{question}**");
    for (text, votes) in answers {
        s.push_str(&format!("\n- {text}"));
        match votes {
            0 => {}
            _ if !show => {}
            1 => s.push_str(" · 1 vote"),
            n => s.push_str(&format!(" · {n} votes")),
        }
    }
    if ended {
        s.push_str("\n\nThe poll has ended.");
    }
    s
}

/// The ID of the message [`latest_text`] says ("" when it says nothing).
fn latest_id(room: &Room) -> String {
    use matrix_sdk::latest_events::LatestEventValue;
    match std::ops::Deref::deref(room).latest_event() {
        LatestEventValue::Remote(e) if !latest_text(room).is_empty() => e.event_id().map(|i| i.to_string()).unwrap_or_default(),
        _ => String::new(),
    }
}

/// A room's latest message as "Who: what" (its sender's name in the room), for the inbox
/// before the room is opened. Empty when [`latest_text`] has nothing.
async fn latest_line(room: &Room) -> String {
    use matrix_sdk::latest_events::LatestEventValue;
    let text = latest_text(room);
    if text.trim().is_empty() {
        return String::new();
    }
    let sender = match std::ops::Deref::deref(room).latest_event() {
        LatestEventValue::Remote(e) => e.raw().get_field::<OwnedUserId>("sender").ok().flatten(),
        _ => None,
    };
    let Some(sender) = sender else { return text };
    let name = match room.get_member_no_sync(&sender).await {
        Ok(Some(m)) => m.display_name().map(str::to_string).unwrap_or_else(|| sender.localpart().to_string()),
        _ => sender.localpart().to_string(),
    };
    format!("{name}: {text}")
}

fn preview_of(t: &MessageType) -> String {
    use zeux_core::{MediaKind, attachment_line};
    let media = |caption: Option<&str>, kind, gif, voice, name: &Option<String>, body: &str| caption.map(str::to_string).unwrap_or_else(|| attachment_line(kind, gif, voice, name.as_deref().unwrap_or(body)));
    let text = match t {
        MessageType::Image(i) => media(i.caption(), MediaKind::Image, i.info.as_ref().is_some_and(|x| x.mimetype.as_deref() == Some("image/gif")), false, &i.filename, &i.body),
        MessageType::File(f) => media(f.caption(), MediaKind::File, false, false, &f.filename, &f.body),
        MessageType::Video(f) => media(f.caption(), MediaKind::Video, false, false, &f.filename, &f.body),
        MessageType::Audio(f) => media(f.caption(), MediaKind::Audio, false, f.voice.is_some(), &f.filename, &f.body),
        MessageType::Location(_) => "📍 Location".into(),
        MessageType::VerificationRequest(_) => ASKS_TO_VERIFY.into(),
        other => shown_text(other.body(), html_of(other)),
    };
    strip_reply_fallback(&text).to_string()
}

/// A reply's body as older clients send it: the quoted message ("> <@who> …" lines and a
/// blank one) before the reply itself.
fn strip_reply_fallback(body: &str) -> &str {
    if !body.starts_with("> ") {
        return body;
    }
    match body.find("\n\n") {
        Some(i) if body[..i].lines().all(|l| l.starts_with('>')) => &body[i + 2..],
        _ => body,
    }
}

/// A room's time in the chat list: its latest event, or a later message seen in a sync.
fn room_ts(room: &Room, seen: &HashMap<OwnedRoomId, u64>) -> u64 {
    let latest = room.latest_event_timestamp().map(|t| u64::from(t.0)).unwrap_or(0);
    latest.max(seen.get(room.room_id()).copied().unwrap_or(0))
}

/// When the events you have read up to were sent, where the chat's cache doesn't have them (0:
/// being asked for).
type Marks = Arc<std::sync::Mutex<HashMap<OwnedEventId, u64>>>;

/// Whether a message makes a room unread: matrix-sdk's own rule.
fn counts_unread(e: &matrix_sdk::ruma::serde::Raw<matrix_sdk::ruma::events::AnySyncTimelineEvent>, me: &UserId) -> bool {
    if e.get_field::<OwnedUserId>("sender").ok().flatten().as_deref() == Some(me) {
        return false;
    }
    let kind = e.get_field::<String>("type").ok().flatten().unwrap_or_default();
    if !matches!(kind.as_str(), "m.room.message" | "m.room.encrypted" | "m.sticker" | "m.message" | "m.poll.start" | "org.matrix.msc3381.poll.start" | "m.poll.end" | "org.matrix.msc3381.poll.end") {
        return false;
    }
    let content = e.get_field::<serde_json::Value>("content").ok().flatten().unwrap_or_default();
    let taken_back = content.as_object().is_none_or(|c| c.is_empty());
    !taken_back && content.pointer("/m.relates_to/rel_type").and_then(|v| v.as_str()) != Some("m.replace")
}

/// A room matrix-sdk counts as unread that you have read on another device: a receipt or the read
/// marker there is at its last message, or after it. (It counts from the receipts that came while
/// it was looking, and only if it has their event: on a device you just signed in on, a chat read
/// long ago stayed unread, and reading it again there is no news to the server.)
async fn read_elsewhere(room: &Room, marks: &Marks) -> bool {
    use matrix_sdk::ruma::events::receipt::{ReceiptThread, ReceiptType};
    let me = room.own_user_id();
    let mut read: Vec<OwnedEventId> = read_to(room, None).await.into_iter().collect();
    for kind in [ReceiptType::Read, ReceiptType::ReadPrivate] {
        for thread in [ReceiptThread::Unthreaded, ReceiptThread::Main] {
            if let Ok(Some((id, _))) = room.load_user_receipt(kind.clone(), &thread, me).await {
                read.push(id);
            }
        }
    }
    if read.is_empty() {
        return false;
    }
    let client = room.client();
    let Some(caches) = client.event_cache() else { return false };
    let Ok((cache, _keep)) = caches.room(room.room_id()).await else { return false };
    // from the newest back: one you've read (`None`), or a message that would be unread
    let last = cache.rfind_map_event_in_memory_by(|e| {
        if e.event_id().is_some_and(|id| read.iter().any(|r| *r == id)) {
            return Some(None);
        }
        counts_unread(e.raw(), me).then(|| Some(e.raw().get_field::<u64>("origin_server_ts").ok().flatten().unwrap_or(u64::MAX)))
    });
    let at = match last.await {
        Ok(Some(None)) => return true,
        Ok(Some(Some(at))) => at,
        _ => return false,
    };
    for id in read {
        match lock(marks).get(&id) {
            Some(t) if *t >= at => return true,
            Some(_) => continue,
            None => {}
        }
        // (the list is made again with the next sync)
        lock(marks).insert(id.clone(), 0);
        let (room, marks) = (room.clone(), marks.clone());
        tokio::spawn(async move {
            if let Ok(e) = room.load_or_fetch_event(&id, None).await {
                let t = e.raw().get_field::<u64>("origin_server_ts").ok().flatten().unwrap_or(0);
                lock(&marks).insert(id, t);
            }
        });
    }
    false
}

async fn rooms_snapshot(client: &Client, notif: &NotificationSettings, seen: &HashMap<OwnedRoomId, u64>, starting: &Starting, marks: &Marks) -> (Vec<ServerInfo>, Vec<DmInfo>) {
    let mut rows: HashMap<OwnedRoomId, RoomRow> = HashMap::new();
    let mut dms = Vec::new();
    let mut joined = client.joined_rooms();
    // a room just made or joined, that no sync has said anything about yet: it has no name, and
    // whether it's a DM or a space isn't known
    joined.retain(|r| r.create_content().is_some() || r.joined_members_count() > 0);
    // a room that was upgraded, once you are in the room that replaced it: other clients
    // show only the new one
    let ids: HashSet<OwnedRoomId> = joined.iter().map(|r| r.room_id().to_owned()).collect();
    joined.retain(|r| !r.successor_room().is_some_and(|s| ids.contains(&s.room_id)));
    // what each space holds: its m.space.child, and the rooms naming it as their parent
    let mut kids: HashMap<OwnedRoomId, Vec<(OwnedRoomId, Option<String>)>> = HashMap::new();
    let mut taken_out: HashMap<OwnedRoomId, HashSet<OwnedRoomId>> = HashMap::new();
    for s in joined.iter().filter(|r| r.is_space()) {
        let (c, removed) = space_children(s).await;
        kids.insert(s.room_id().to_owned(), c);
        taken_out.insert(s.room_id().to_owned(), removed);
    }
    // a space that keeps its own list of rooms (m.space.child) is the one that says what's
    // in it, as in Commet and Cinny; a room's own claim (m.space.parent) only counts for a space
    // with no list at all (a bridge's, filled from the rooms' side)
    let listing: HashSet<OwnedRoomId> =
        kids.iter().filter(|(id, c)| !c.is_empty() || taken_out.get(*id).is_some_and(|t| !t.is_empty())).map(|(id, _)| id.clone()).collect();
    // rooms only claiming such a space: shown nowhere (other clients don't show them either;
    // typically empty leftovers of a room made in the space that never got into its list)
    let mut disowned: HashSet<OwnedRoomId> = HashSet::new();
    for r in joined.iter().filter(|r| !r.is_space()) {
        for (p, sender) in space_parents(r).await {
            if listing.contains(&p) {
                if !kids.get(&p).is_some_and(|c| c.iter().any(|x| x.0 == r.room_id())) {
                    disowned.insert(r.room_id().to_owned());
                }
                continue;
            }
            // and only when whoever made it may add rooms to that space (the spec's check)
            let Some(space) = joined.iter().find(|s| s.room_id() == p) else { continue };
            let allowed = match &sender {
                Some(u) => space.power_levels_or_default().await.user_can_send_state(u, StateEventType::SpaceChild),
                None => false,
            };
            if let (true, Some(c)) = (allowed, kids.get_mut(&p)) {
                c.push((r.room_id().to_owned(), None));
            }
        }
    }
    let spaced: HashSet<OwnedRoomId> = kids.values().flatten().map(|c| c.0.clone()).collect();
    // a room another space did take in isn't disowned
    disowned.retain(|r| !spaced.contains(r));
    joined.retain(|r| !disowned.contains(r.room_id()));
    for room in joined {
        let name = room.display_name().await.map(|n| n.to_string()).unwrap_or_else(|_| room.room_id().to_string());
        let mut counts = room.unread_notification_counts();
        let mut messages = room.num_unread_messages();
        if (counts.notification_count > 0 || messages > 0) && !room.is_marked_unread() && read_elsewhere(&room, marks).await {
            (counts, messages) = (Default::default(), 0);
        }
        let mode = notif.get_user_defined_room_notification_mode(room.room_id()).await;
        let muted = mode == Some(RoomNotificationMode::Mute);
        let mentions_only = mode == Some(RoomNotificationMode::MentionsAndKeywordsOnly);
        let unread = !muted && (counts.notification_count > 0 || messages > 0 || room.is_marked_unread());
        let mentions = counts.highlight_count as u32;
        // the other person, when it's a DM
        let with: Option<String> = match room.is_direct().await.unwrap_or(false) {
            true => {
                lock(starting).retain(|s| s.room.as_deref() != Some(room.room_id()));
                Some(room.direct_targets().into_iter().next().map(|u| u.to_string()).unwrap_or_default())
            }
            false => started_with(&room, starting).await.map(|u| u.to_string()),
        };
        if let Some(user) = with.filter(|_| !room.is_space() && !spaced.contains(room.room_id())) {
            // the room's own picture, else the other person's; and whether they joined yet
            let mut avatar = room.avatar_url().map(|u| u.to_string()).unwrap_or_default();
            let mut pending = false;
            if let Ok(uid) = UserId::parse(user.as_str()) {
                if let Ok(Some(m)) = room.get_member_no_sync(&uid).await {
                    if avatar.is_empty() {
                        avatar = m.avatar_url().map(|u| u.to_string()).unwrap_or_default();
                    }
                    pending = *m.membership() == matrix_sdk::ruma::events::room::member::MembershipState::Invite;
                }
            }
            dms.push(DmInfo {
                room: room.room_id().to_string(),
                name,
                avatar,
                user,
                preview: latest_text(&room),
                last_event: latest_id(&room),
                ts_ms: room_ts(&room, seen),
                unread: if muted { 0 } else { (counts.notification_count as u32).max(u32::from(unread)) },
                mentions,
                muted,
                mentions_only,
                encrypted: room.encryption_state().is_encrypted(),
                presence: String::new(),
                status: String::new(),
                pending,
                call: vec![],
                calls: vec![],
            });
            continue;
        }
        let is_space = room.is_space();
        let children = kids.remove(room.room_id()).unwrap_or_default();
        rows.insert(
            room.room_id().to_owned(),
            RoomRow {
                call: if is_space { vec![] } else { call_of(&room).await },
                id: room.room_id().to_owned(),
                name,
                avatar: room.avatar_url().map(|u| u.to_string()).unwrap_or_default(),
                topic: room.topic().unwrap_or_default(),
                unread,
                count: messages as u32,
                mentions,
                preview: if is_space { String::new() } else { latest_line(&room).await },
                last_event: if is_space { String::new() } else { latest_id(&room) },
                ts_ms: room_ts(&room, seen),
                muted,
                // a room's every message notifies only when it was set to (the bell's "All
                // messages"); by default only mentions do, as a DM's every message does
                mentions_only: !muted && mode != Some(RoomNotificationMode::AllMessages),
                encrypted: room.encryption_state().is_encrypted(),
                is_space,
                children,
            },
        );
    }
    dms.sort_by(|a, b| b.ts_ms.cmp(&a.ts_ms).then_with(|| a.name.cmp(&b.name)));
    // the people DMs are with: are they around
    let ids: Vec<OwnedUserId> = dms.iter().filter_map(|d| UserId::parse(d.user.as_str()).ok()).collect();
    let by = presence_of(client, &ids).await;
    for d in &mut dms {
        if let Some((p, s)) = by.get(&d.user).cloned() {
            d.presence = p;
            d.status = s;
        }
    }

    let in_a_space: HashSet<OwnedRoomId> = rows.values().filter(|r| r.is_space).flat_map(|r| r.children.iter().map(|c| c.0.clone())).collect();
    let mut tops: Vec<&RoomRow> = rows.values().filter(|r| r.is_space && !in_a_space.contains(&r.id)).collect();
    tops.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));

    let text = |r: &RoomRow, depth: i32| ChannelInfo {
        id: r.id.to_string(),
        name: r.name.clone(),
        avatar: r.avatar.clone(),
        kind: ChannelKind::Text,
        topic: r.topic.clone(),
        unread: r.unread,
        count: r.count,
        mentions: r.mentions,
        preview: r.preview.clone(),
        last_event: r.last_event.clone(),
        ts_ms: r.ts_ms,
        muted: r.muted,
        mentions_only: r.mentions_only,
        encrypted: r.encrypted,
        depth,
        // a call going on in it
        users: r.call.clone(),
    };
    let sorted_children = |s: &RoomRow| -> Vec<&RoomRow> {
        let mut c: Vec<(&Option<String>, &RoomRow)> = s.children.iter().filter_map(|(id, o)| rows.get(id).map(|r| (o, r))).collect();
        c.sort_by(|a, b| match (a.0, b.0) {
            (Some(x), Some(y)) => x.cmp(y),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            _ => a.1.name.to_lowercase().cmp(&b.1.name.to_lowercase()),
        });
        c.into_iter().map(|x| x.1).collect()
    };

    let mut servers = Vec::new();
    for top in tops {
        let mut channels = Vec::new();
        let mut seen = HashSet::new();
        seen.insert(top.id.clone());
        for c in sorted_children(top) {
            if !c.is_space && seen.insert(c.id.clone()) {
                channels.push(text(c, 0));
            }
        }
        // sub-spaces: a category each, with all the rooms below it
        for sub in sorted_children(top).into_iter().filter(|c| c.is_space) {
            if !seen.insert(sub.id.clone()) {
                continue;
            }
            let mut rooms = Vec::new();
            let mut stack = vec![sub];
            while let Some(s) = stack.pop() {
                for c in sorted_children(s) {
                    if !seen.insert(c.id.clone()) {
                        continue;
                    }
                    if c.is_space {
                        stack.push(c);
                    } else {
                        rooms.push(text(c, 0));
                    }
                }
            }
            if !rooms.is_empty() {
                channels.push(ChannelInfo {
                    id: format!("cat:{}", sub.id),
                    name: sub.name.to_uppercase(),
                    avatar: String::new(),
                    kind: ChannelKind::Category,
                    topic: String::new(),
                    unread: false,
                    count: 0,
                    mentions: 0,
                    preview: String::new(),
                    last_event: String::new(),
                    ts_ms: 0,
                    muted: false,
                    mentions_only: false,
                    encrypted: false,
                    depth: 0,
                    users: vec![],
                });
                channels.extend(rooms);
            }
        }
        let n = channels.iter().filter(|c| c.kind != ChannelKind::Category).count();
        let default_channel = channels.iter().position(|c| c.kind != ChannelKind::Category).unwrap_or(0);
        let bridged = is_bridged_space(client, &top.id, &channels).await;
        servers.push(ServerInfo {
            id: top.id.to_string(),
            name: top.name.clone(),
            avatar: top.avatar.clone(),
            meta: format!("Space · {n} room{}", if n == 1 { "" } else { "s" }),
            topic: top.topic.clone(),
            channels,
            default_channel,
            offline: String::new(),
            connecting: false,
            bridged,
            kept: false,
            takes_rooms: match client.get_room(&top.id) {
                Some(r) => room::takes_rooms(&r).await,
                None => false,
            },
        });
    }
    let mut loose: Vec<&RoomRow> = rows.values().filter(|r| !r.is_space && !in_a_space.contains(&r.id)).collect();
    loose.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    if !loose.is_empty() {
        let n = loose.len();
        servers.push(ServerInfo {
            id: "other".into(),
            name: "Other rooms".into(),
            avatar: String::new(),
            meta: format!("{n} room{} outside a space", if n == 1 { "" } else { "s" }),
            topic: String::new(),
            channels: loose.into_iter().map(|r| text(r, 0)).collect(),
            default_channel: 0,
            offline: String::new(),
            connecting: false,
            bridged: false,
            kept: false,
            takes_rooms: false,
        });
    }
    (servers, dms)
}

/// A poll to send, and its text for clients without polls. None: fewer than two answers.
fn poll_start(question: &str, answers: &[String], max: u32, hidden: bool) -> Option<(String, matrix_sdk::ruma::events::poll::unstable_start::UnstablePollStartContentBlock)> {
    use matrix_sdk::ruma::events::poll::{start::PollKind, unstable_start::{UnstablePollAnswer, UnstablePollAnswers, UnstablePollStartContentBlock}};
    let answers: Vec<&str> = answers.iter().map(|a| a.trim()).filter(|a| !a.is_empty()).take(20).collect();
    if answers.len() < 2 || question.trim().is_empty() {
        return None;
    }
    let text = std::iter::once(question.trim().to_string()).chain(answers.iter().enumerate().map(|(i, a)| format!("{}. {a}", i + 1))).collect::<Vec<_>>().join("\n");
    let list: Vec<UnstablePollAnswer> = answers.iter().enumerate().map(|(i, a)| UnstablePollAnswer::new(format!("{}", i + 1), *a)).collect();
    let n = list.len() as u32;
    let mut poll = UnstablePollStartContentBlock::new(question.trim(), UnstablePollAnswers::try_from(list).ok()?);
    poll.max_selections = max.clamp(1, n).into();
    poll.kind = if hidden { PollKind::Undisclosed } else { PollKind::Disclosed };
    Some((text, poll))
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_version_says_its_own_text() {
        let v = |j: &str| super::version_text(&serde_json::from_str(j).unwrap());
        assert_eq!(v(r#"{"content":{"msgtype":"m.text","body":"first"}}"#).as_deref(), Some("first"));
        assert_eq!(v(r#"{"content":{"body":"* second","m.new_content":{"msgtype":"m.text","body":"second"}}}"#).as_deref(), Some("second"));
        // (deleted: it says nothing)
        assert_eq!(v(r#"{"content":{}}"#), None);
    }

    #[test]
    fn a_dm_being_started() {
        let e = |sender: &str, content: serde_json::Value| serde_json::json!({"type": "m.room.member", "state_key": "@ana:x", "sender": sender, "content": content}).to_string();
        let dm = serde_json::json!({"membership": "invite", "is_direct": true});
        assert!(super::invites_to_dm(&e("@me:x", dm.clone()), "@me:x"));
        // someone else's, or an invitation to a room
        assert!(!super::invites_to_dm(&e("@eve:x", dm), "@me:x"));
        assert!(!super::invites_to_dm(&e("@me:x", serde_json::json!({"membership": "invite"})), "@me:x"));
        assert!(!super::invites_to_dm("not json", "@me:x"));
    }

    #[test]
    fn a_poll_to_send() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let (text, p) = super::poll_start(" Where? ", &a(&["Home", " ", "Kafana "]), 9, true).unwrap();
        assert_eq!(text, "Where?\n1. Home\n2. Kafana");
        let j = serde_json::to_value(&p).unwrap();
        assert_eq!(j["kind"], "org.matrix.msc3381.poll.undisclosed");
        assert_eq!(j["max_selections"], 2);
        assert_eq!(j["answers"][1]["org.matrix.msc1767.text"], "Kafana");
        assert!(super::poll_start("Where?", &a(&["Home", ""]), 1, false).is_none());
        assert!(super::poll_start(" ", &a(&["Home", "Kafana"]), 1, false).is_none());
    }

    #[test]
    fn who_put_you_out() {
        let e = |who: &str, by: &str, now: &str, was: &str| {
            serde_json::json!({"type": "m.room.member", "state_key": who, "sender": by, "content": {"membership": now, "reason": "too loud"}, "unsigned": {"prev_content": {"membership": was}}}).to_string()
        };
        let out = |v: &[String]| put_out(v.iter().map(|s| s.as_str()), "@me:x").map(|p| p.says("Ana", "Kafana"));
        assert_eq!(out(&[e("@me:x", "@ana:x", "leave", "join")]).as_deref(), Some("Ana removed you from Kafana: too loud"));
        assert_eq!(out(&[e("@me:x", "@ana:x", "ban", "join")]).as_deref(), Some("Ana banned you from Kafana: too loud"));
        assert_eq!(out(&[e("@me:x", "@ana:x", "leave", "invite")]).as_deref(), Some("Ana took back the invitation to Kafana: too loud"));
        assert_eq!(out(&[e("@me:x", "@ana:x", "leave", "knock")]).as_deref(), Some("Ana didn't let you into Kafana: too loud"));
        // you left, someone else had to go, or a ban once you weren't there
        assert_eq!(out(&[e("@me:x", "@me:x", "leave", "join")]), None);
        assert_eq!(out(&[e("@eve:x", "@ana:x", "leave", "join"), "not json".into()]), None);
        assert_eq!(out(&[e("@me:x", "@ana:x", "ban", "leave")]), None);
        // the last word counts
        assert_eq!(out(&[e("@me:x", "@ana:x", "leave", "join"), e("@me:x", "@me:x", "leave", "join")]), None);
    }

    #[test]
    fn hidden_text_goes_out_marked() {
        let html = |t: &str| match text_content(t, &[]).msgtype {
            MessageType::Text(t) => (t.body, t.formatted.map(|f| f.body).unwrap_or_default()),
            _ => unreachable!(),
        };
        let (body, sent) = html("so ||he **dies**|| ok");
        assert_eq!(body, "so ||he **dies**|| ok");
        assert_eq!(sent, "so <span data-mx-spoiler>he <strong>dies</strong></span> ok");
        assert_eq!(html("||all||").1, "<span data-mx-spoiler>all</span>");
        assert_eq!(html("a || b").1, "");
    }

    #[test]
    fn previews_before_opening() {
        let text = |b: &str| preview_of(&MessageType::text_plain(b));
        assert_eq!(text("hi there"), "hi there");
        assert_eq!(text("> <@a:x.org> old\n> more\n\nmy answer"), "my answer");
        assert_eq!(text("> just a quote"), "> just a quote");
        let file = MessageType::File(matrix_sdk::ruma::events::room::message::FileMessageEventContent::plain("notes.pdf".into(), "mxc://x/y".into()));
        assert_eq!(preview_of(&file), "notes.pdf");
        let picture = |c: matrix_sdk::ruma::events::room::message::ImageMessageEventContent| preview_of(&MessageType::Image(c));
        let plain = matrix_sdk::ruma::events::room::message::ImageMessageEventContent::plain("IMG_1.jpg".into(), "mxc://x/y".into());
        assert_eq!(picture(plain.clone()), "Picture");
        let mut told = plain;
        (told.filename, told.body) = (Some("IMG_1.jpg".into()), "the lake".into());
        assert_eq!(picture(told), "the lake");
    }

    #[test]
    fn who_a_message_names() {
        let m = |id: &str, name: &str| (id.to_string(), name.to_string());
        let all = [m("@me:x.org", "Nn"), m("@nn:y.org", "Nn"), m("@a:x.org", "Bo"), m("@b:x.org", "bo"), m("@ana:x.org", "Ana")];
        let ids = |t: &str, before: &[Mention]| {
            let n = named(t, &all, "@me:x.org", before);
            (n.mentions.as_ref().is_some_and(|m| m.room), n.mentions.map(|m| m.user_ids.iter().map(|u| u.to_string()).collect::<Vec<_>>()).unwrap_or_default())
        };
        assert_eq!(ids("@Ana and @room", &[]), (true, vec!["@ana:x.org".to_string()]));
        // of two with one name neither, but by address; yours is the other's
        assert_eq!(ids("@bo", &[]), (false, vec![]));
        assert_eq!(ids("@b:x.org", &[]), (false, vec!["@b:x.org".to_string()]));
        assert_eq!(ids("@nn", &[]), (false, vec!["@nn:y.org".to_string()]));
        assert_eq!(ids("@me:x.org", &[]), (false, vec!["@me:x.org".to_string()]));
        // changing a message that named one of them keeps who it was
        assert_eq!(ids("@Bo!", &[Mention { id: "@b:x.org".into(), name: "Bo".into() }]), (false, vec!["@b:x.org".to_string()]));
        // it goes out as a link to them, the text as typed
        let c = content_with("@b:x.org **hi**", named("@b:x.org **hi**", &all, "@me:x.org", &[]));
        let MessageType::Text(t) = c.msgtype else { panic!() };
        assert_eq!((t.body.as_str(), t.formatted.unwrap().body.as_str()), ("@b:x.org **hi**", "<a href=\"https://matrix.to/#/@b:x.org\">@bo</a> <strong>hi</strong>"));
    }

    #[test]
    fn what_names_you() {
        use super::{has_word, Me};
        assert!(has_word("hey NNRA, look", "nnra"));
        assert!(!has_word("nnra6864 said", "nnra"));
        assert!(!has_word("xnnra", "nnra"));
        assert!(has_word("ćao Đorđe!", "đorđe"));
        let id = matrix_sdk::ruma::user_id!("@nnra:nnstdios.com");
        let me = Me { id, name: "nn", own: Default::default() };
        assert!(me.named_in("ping @nnra:nnstdios.com", None));
        assert!(me.named_in("nnra", Some("<a href=\"https://matrix.to/#/%40nnra%3Annstdios.com\">nnra</a>")));
        assert!(me.named_in("nn: look", None));
        assert!(!me.named_in("nnn", None));
        let short = Me { id, name: "n", own: Default::default() };
        assert!(!short.named_in("n", None));
    }

    use super::*;

    #[test]
    fn rooms_to_join() {
        let room = |id: &str, more: serde_json::Value| {
            let mut v = serde_json::json!({"room_id": id, "num_joined_members": 5, "world_readable": false, "guest_can_join": false, "join_rule": "public", "children_state": []});
            v.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            serde_json::from_value(v).unwrap()
        };
        let child = |id: &str| serde_json::json!({"type": "m.space.child", "state_key": id, "sender": "@a:x.org", "origin_server_ts": 1, "content": {"via": ["x.org", "y.org"]}});
        let chunks = vec![
            room("!s:x.org", serde_json::json!({"room_type": "m.space", "children_state": [child("!in:x.org"), child("!a:x.org"), child("!b:x.org")]})),
            room("!in:x.org", serde_json::json!({"name": "joined"})),
            room("!a:x.org", serde_json::json!({"name": "general", "topic": "all of it", "join_rule": "restricted", "allowed_room_ids": ["!s:x.org"]})),
            room("!b:x.org", serde_json::json!({"canonical_alias": "#b:x.org", "join_rule": "knock"})),
            // in two spaces: once
            room("!a:x.org", serde_json::json!({"name": "general"})),
            room("!c:x.org", serde_json::json!({"name": " ", "join_rule": "invite"})),
        ];
        let got = joinable_of(chunks, &HashSet::from([OwnedRoomId::try_from("!in:x.org").unwrap()]));
        assert_eq!(got.iter().map(|r| (r.name.as_str(), r.how)).collect::<Vec<_>>(), [("general", JoinHow::Open), ("#b:x.org", JoinHow::Ask), ("!c:x.org", JoinHow::Invite)]);
        assert_eq!((got[0].via.as_slice(), got[0].topic.as_str(), got[0].members), (["x.org".to_string(), "y.org".to_string()].as_slice(), "all of it", 5));
    }

    #[test]
    fn server_from_user_id() {
        assert_eq!(server_of("@nnra:example.org"), Some("example.org"));
        assert_eq!(server_of("nnra"), None);
        assert_eq!(server_of("@nnra:"), None);
    }

    #[test]
    fn sizes() {
        assert_eq!(size_text(0), "");
        assert_eq!(size_text(2048), "2.0 KB");
        assert_eq!(size_text(5 * 1048576), "5.0 MB");
    }

    #[test]
    fn a_stopped_queue_is_tried_again() {
        let (mut b, t) = (Backoff::default(), std::time::Instant::now());
        let waits: Vec<u64> = (0..6).map(|_| b.next(t).as_secs()).collect();
        assert_eq!(waits, [5, 10, 20, 40, 60, 60]);
        assert_eq!(b.next(t + Duration::from_secs(200)).as_secs(), 5);
    }

    #[test]
    fn polls_are_read() {
        let answers = [("Kafana", 2), ("Most", 1), ("Home", 0)];
        assert_eq!(poll_text("Where?", &answers, false, false), "📊 **Where?**\n- Kafana\n- Most\n- Home");
        assert_eq!(poll_text("Where?", &answers, true, false), "📊 **Where?**\n- Kafana · 2 votes\n- Most · 1 vote\n- Home");
        assert!(poll_text("Where?", &answers, true, true).ends_with("Home\n\nThe poll has ended."));
    }

    #[test]
    fn refusals() {
        assert_eq!(refusal("the server returned an error: [403 / M_FORBIDDEN] not in this room"), "not in this room");
        // (as the store keeps it)
        assert_eq!(refusal("Other unrecoverable error: the server returned an error: [413 / M_TOO_LARGE] too big"), "too big");
        assert_eq!(refusal("the server returned an error: [403 / M_FORBIDDEN] "), "the server returned an error: [403 / M_FORBIDDEN] ");
        assert_eq!(refusal("Media content disappeared"), "Media content disappeared");
    }

    #[test]
    fn what_the_queue_holds() {
        use matrix_sdk::ruma::events::AnyMessageLikeEventContent as C;
        let raw = |kind: &str, v: serde_json::Value| {
            matrix_sdk::store::SerializableEventContent::from_raw(matrix_sdk::ruma::serde::Raw::new(&v).unwrap().cast_unchecked(), kind.into()).deserialize().unwrap()
        };
        assert_eq!(unseen(&C::RoomMessage(RoomMessageEventContent::text_plain("hi"))), None);
        let edit = serde_json::json!({"msgtype": "m.text", "body": "* a", "m.new_content": {"msgtype": "m.text", "body": "a"}, "m.relates_to": {"rel_type": "m.replace", "event_id": "$a"}});
        assert_eq!(unseen(&raw("m.room.message", edit)), Some("edit the message"));
        let react = serde_json::json!({"m.relates_to": {"rel_type": "m.annotation", "event_id": "$a", "key": "x"}});
        assert_eq!(unseen(&raw("m.reaction", react)), Some("react"));
    }

    #[test]
    fn item_ids() {
        assert!(matches!(item_id("txn:abc"), Some(TimelineEventItemId::TransactionId(_))));
        assert!(matches!(item_id("$ev:example.org"), Some(TimelineEventItemId::EventId(_))));
        assert!(item_id("nonsense").is_none());
    }
}
