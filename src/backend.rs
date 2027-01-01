//! The real accounts (docs/PLAN.md §10): runs the `zeux-core` hub with the Matrix and Mumble
//! adapters, and maps what they report onto the UI's model.
//!
//! Profile 0 is the real one ("Main"). In demo builds (`--features demo`) it only exists once
//! there is an account, and the made-up profiles follow it. Its workspaces are Home, Matrix and Mumble; Matrix spaces and Mumble
//! servers are its servers, Matrix DMs are its DMs. Everything here runs on the UI thread: the
//! hub wakes it with `invoke_from_event_loop` and [`pump`] takes the batch.

use crate::checks::{Checks, Now};
use crate::mock::{self, ProfileData, ServerData, Target, WorkspaceData};
use crate::*;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, RwLock};
use crate::screens::{Program, Source};
use zeux_core::manifest::Manifest;
use zeux_core::{self as core, AccountCommand, AccountInfo, AfterSave, Command, E2eeAction, E2eeStep, Event, LoginRequest, LoginStep, MediaKind, MsgKind, RoomChange};

/// Separates the account id from the server id in `Server.id`.
pub const SEP: char = '\u{1f}';
const ACCOUNT_COLORS: [u32; 6] = [0x56d8f5, 0xf472b6, 0xa78bfa, 0x34d399, 0xf5c542, 0xfb923c];
const SERVER_COLORS: [(u32, u32); 8] = [
    (0xf97316, 0x7c2d12),
    (0x22c55e, 0x14532d),
    (0x0ea5e9, 0x1e3a8a),
    (0xe879f9, 0x7e22ce),
    (0x14b8a6, 0x134e4a),
    (0x6366f1, 0x312e81),
    (0xf59e0b, 0x9a3412),
    (0xef4444, 0x7f1d1d),
];
const PEOPLE_COLORS: [u32; 12] = [0xf472b6, 0x60a5fa, 0x34d399, 0xf59e0b, 0xa78bfa, 0xfb7185, 0x2dd4bf, 0xe879f9, 0xef4444, 0x38bdf8, 0xf97316, 0x84cc16];

struct Net {
    hub: core::Hub,
    /// Who each account has blocked.
    blocked: HashMap<String, Vec<String>>,
    accounts: Vec<AccountInfo>,
    servers: HashMap<String, Vec<core::ServerInfo>>,
    dms: HashMap<String, Vec<core::DmInfo>>,
    /// The DMs of the real profile, in its order: (account, room).
    dm_keys: Vec<(String, String)>,
    invites: HashMap<String, Vec<core::InviteInfo>>,
    /// Friends without a DM, by account.
    friends: HashMap<String, Vec<core::FriendInfo>>,
    /// The invites as Home lists them: (account, room).
    invite_keys: Vec<(String, String)>,
    /// Invites answered, waiting for the server: (account, room).
    invites_busy: HashSet<(String, String)>,
    /// Accounts whose first list of rooms is still coming in (`Event::FirstRooms`).
    first_rooms: HashSet<String>,
    msgs: HashMap<(String, String), Vec<Message>>,
    /// When the latest message kept in `msgs` was sent: the room list's own time may be
    /// later (a message since, in a chat not open), and then what's kept is not its latest.
    msgs_ts: HashMap<(String, String), u64>,
    /// The last message of each chat you had on screen, by its id: read.
    read_to: HashMap<(String, String), String>,
    /// What's new in chats that aren't open, as their platforms say (`AccountCommand::News`),
    /// with the time of the chat's latest message when it was asked; what was asked; and what
    /// is to be.
    news: HashMap<(String, String), (u64, Vec<Message>)>,
    news_asked: HashMap<(String, String), u64>,
    news_wanted: Vec<(String, String)>,
    members: HashMap<(String, String), Vec<Member>>,
    /// how many each of those rooms has (more than came, where they come in pieces)
    member_counts: HashMap<(String, String), i32>,
    /// Who else `@` reaches in each room (`core::GroupMention`), from its members' event.
    groups: HashMap<(String, String), Vec<core::GroupMention>>,
    e2ee: HashMap<String, core::E2eeStatus>,
    /// The chat on screen, if it is a real one.
    open: Option<(String, String)>,
    /// Older messages asked for in the open chat, not here yet (one request at a time).
    older_asked: Option<std::time::Instant>,
    /// A message to go to once older history brings it in (a pinned one): its id and how many
    /// pages were asked for.
    jump: Option<(String, u32)>,
    /// The open chat came again with less of its history than what is on screen (`behind`).
    behind: Option<Behind>,
    /// Rows of the open chat its account hasn't loaded again yet (`with_older`).
    refill: Option<Refill>,
    /// The joins-and-leaves setting changed: the open chat comes whole, no row of before kept.
    anew: bool,
    /// The open chat shows older messages (`AccountCommand::OpenAt`), not its latest ones.
    at_old: bool,
    /// The search through what's loaded of the open chat, and further back (`look_here`).
    here: Option<Here>,
    /// The search in the open chat: its number, what it asks for, and where it goes on from.
    search: (u32, core::search::Search, String),
    /// Where each message of the panel is, when every chat was searched.
    found_in: Vec<String>,
    /// How each account's search index is doing.
    indexes: HashMap<String, core::IndexState>,
    reply_event: Option<String>,
    /// The account shown in the account dialog.
    dialog: Option<String>,
    /// What the accounts' encryption asks, which that dialog shows.
    checks: Checks,
    /// Profile 0 is the real profile.
    real: bool,
    /// A login is under way: switch to the real profile when it works.
    switch_on_login: bool,
    /// A chat the user started: open it once it shows up in the sidebar.
    /// The public rooms New chat found last, and by which account.
    found: Option<(String, Vec<core::JoinableRoom>)>,
    pending_open: Option<(String, String)>,
    /// The rooms of each space that aren't joined: by (account, space), with when to ask again.
    joinable: HashMap<(String, String), (Vec<core::JoinableRoom>, std::time::Instant)>,
    /// Rooms being joined, waiting for the server: (account, room).
    joining: HashSet<(String, String)>,
    pics: Pics,
    /// Files waiting in a chat's composer, sent with the next Enter: by (account, room).
    pending: HashMap<(String, String), Vec<PendingUpload>>,
    /// the attachment the player waits for (event id, message index)
    to_play: Option<(String, i32)>,
    /// The file the player waits for, whole: it couldn't play it while it came.
    to_play_whole: Option<String>,
    /// profile pictures being fetched whole: by cache path, what then ("view", "copy",
    /// "save") and the name to save it under
    avatar_after: HashMap<String, (&'static str, String)>,
    /// the profile picture the viewer shows (its key and whose it is), for its Save button
    viewer_avatar: Option<(String, String)>,
    /// The account whose voice is on (one at a time).
    voice: Option<String>,
    /// The server the call is on (its id in the profile).
    voice_server: Option<String>,
    /// The channel it's in there, to go back to if its platform is started again.
    voice_room: Option<String>,
    /// The DMs that call you now (account, room), the latest last.
    rings: Vec<(String, String)>,
    /// Who talks, by account: their user ids, and whether we do.
    talking: HashMap<String, (HashSet<String>, bool)>,
    ptt_down: bool,
    binder: Option<crate::ptt::Binder>,
    /// The room whose settings are open, by its account.
    room: Option<(String, core::RoomSettings)>,
    /// Your profiles: which accounts each shows. The open one is `App::profiles[0]`.
    profiles: crate::profiles::Profiles,
}

impl Net {
    /// The latest message kept of a chat, if it is still its latest by the room list's time
    /// (`ts_ms`, 0: unknown).
    fn latest_kept(&self, key: &(String, String), ts_ms: u64) -> Option<Message> {
        self.newest_kept(key, ts_ms, 1).pop()
    }

    /// The chat's newest `n` messages kept here (not the room's notices), the latest last, if
    /// what's kept is up to its latest (`ts_ms`).
    fn newest_kept(&self, key: &(String, String), ts_ms: u64, n: usize) -> Vec<Message> {
        let kept = self.msgs_ts.get(key).copied().unwrap_or(0);
        if ts_ms > kept {
            return vec![];
        }
        let mut v: Vec<Message> = self.msgs.get(key).into_iter().flatten().rev().filter(|m| !m.system).take(n).cloned().collect();
        v.reverse();
        v
    }

    /// Those of a chat's newest messages that are new to you, at most the inbox's lines: not
    /// your own or what's before them, nor what you had on screen. `count` is how many the
    /// platform says are unread (0: it doesn't say). And whether there are later ones, which
    /// aren't here yet.
    fn news(&self, key: &(String, String), ts_ms: u64, count: usize) -> (Vec<Message>, bool) {
        let mut v = self.newest_kept(key, ts_ms, if count > 0 { count.min(INBOX_LINES) } else { INBOX_LINES });
        let read = self.read_to.get(key);
        if v.is_empty() {
            // the chat wasn't open: what its platform said
            let Some((at, told)) = self.news.get(key) else { return (v, true) };
            let after = told.iter().rposition(|m| read.is_some_and(|r| m.id == r.as_str())).map_or(0, |i| i + 1);
            return (told[after..].to_vec(), *at < ts_ms);
        }
        let seen = v.iter().rposition(|m| m.own || read.is_some_and(|r| m.id == r.as_str()));
        match seen {
            Some(i) if i + 1 < v.len() => drop(v.drain(..=i)),
            // the latest is read or yours, yet the chat is unread (marked so by hand), or it
            // isn't known how much of it is new: the latest alone
            Some(_) => drop(v.drain(..v.len() - 1)),
            None if count == 0 && read.is_none() => drop(v.drain(..v.len().saturating_sub(1))),
            None => {}
        }
        (v, false)
    }

    /// The platforms are to say what's new in the chats Home's inbox shows first, as they come
    /// on it or get something more. `unread`: every chat in it, the time of its latest message
    /// and whether that isn't here.
    fn want_news(&mut self, mut unread: Vec<(u64, (String, String), bool)>) {
        let there: HashSet<&(String, String)> = unread.iter().map(|u| &u.1).collect();
        self.news.retain(|k, _| there.contains(k));
        self.news_asked.retain(|k, _| there.contains(k));
        unread.sort_by(|a, b| b.0.cmp(&a.0));
        for (ts_ms, key, _) in unread.into_iter().take(NEWS_OF).filter(|u| u.2) {
            if self.news_asked.insert(key.clone(), ts_ms) != Some(ts_ms) {
                self.news_wanted.push(key);
            }
        }
    }

    /// The chat is on screen, up to its latest message: what's kept of it is read.
    fn read_now(&mut self, key: &(String, String)) {
        if let Some(m) = self.msgs.get(key).into_iter().flatten().rev().find(|m| !m.system) {
            self.read_to.insert(key.clone(), m.id.to_string());
        }
    }
}

#[derive(Clone)]
struct PendingUpload {
    path: String,
    name: String,
    size: String,
    thumb: Option<Image>,
    /// what it's turned into on the way out
    opts: crate::convert::Options,
}

/// "image", "video", "audio" or "file", by the name.
fn kind_of(name: &str) -> &'static str {
    let m = core::media::mime_of_name(name);
    if m.starts_with("image/") {
        "image"
    } else if m.starts_with("video/") {
        "video"
    } else if m.starts_with("audio/") {
        "audio"
    } else {
        "file"
    }
}

fn badge(o: &crate::convert::Options) -> &'static str {
    if o.mp4 {
        "MP4"
    } else if o.png {
        "PNG"
    } else if o.ogg {
        "OGG"
    } else if o.jxl {
        "JXL"
    } else {
        ""
    }
}

/// Settings → Uploads: what files are turned into unless the file's preview says otherwise.
fn upload_defaults(ui: &AppWindow) -> crate::convert::Options {
    let s = st(ui);
    crate::convert::Options { mp4: s.get_upload_mp4(), png: s.get_upload_png(), ogg: s.get_upload_ogg(), jxl: s.get_upload_jxl() }
}

fn pending_row(f: &PendingUpload) -> PendingFile {
    PendingFile {
        name: f.name.clone().into(),
        size: f.size.clone().into(),
        thumb: f.thumb.clone().unwrap_or_default(),
        has_thumb: f.thumb.is_some(),
        kind: kind_of(&f.name).into(),
        badge: badge(&f.opts).into(),
    }
}

/// How much the timeline's pictures may take (decoded, in RAM) before those not on screen for
/// the longest go (a moving one opened in the viewer keeps its sharper frames, up to 96 MB:
/// see `sharpen`).
const PIC_BUDGET: usize = 96 << 20;
/// The pictures on screen last, whatever they take: they don't go. A tall window's worth.
const SEEN_KEPT: usize = 12;
/// How many pictures beyond the one on screen are had already, up and down.
const AHEAD: usize = 4;
/// How many pictures are asked for at once, and how many wait behind them (a screenful and
/// what's round it).
const ON_WAY: usize = 6;
const WANTED_KEPT: usize = 40;
/// A picture asked for keeps its place among those for this long at most.
const ON_WAY_FOR: Duration = Duration::from_secs(20);
/// Still pictures the viewer had whole (one of 4096 px square takes 64 MB).
const STILLS_BUDGET: usize = 48 << 20;
/// Link previews and cloud cards kept (each may hold a picture); the oldest go first.
const LINKS_KEPT: usize = 160;
/// GIFs of links that move at the same time (each takes up to 12 MB).
const LINKS_MOVE: usize = 10;
/// Blurhash stand-ins kept (32 px each, quick to make again).
const BLURS_KEPT: usize = 3000;
/// The frames of moving profile pictures and server icons before the least recently shown ones
/// stand still; and the pictures themselves (at most 64 KB each) before those go.
const AVATAR_FRAMES: usize = 32 << 20;
const AVATAR_STILLS: usize = 24 << 20;
/// Asked for and not answered in this long: asked for again.
const AVATAR_WAIT: Duration = Duration::from_secs(60);

/// A copy of messages to keep off screen (a chat's cache): without their pictures, which the
/// bounded caches hold and `refill` puts back. Kept with them, a picture stays in memory for
/// as long as the chat is remembered, whatever the caches let go of.
fn light(v: &[Message]) -> Vec<Message> {
    v.iter()
        .map(|m| {
            let mut m = Message { saving: false, ..m.clone() };
            if m.image_ready || m.has_blur {
                m.image = Image::default();
                m.image_ready = false;
                m.frames = ModelRc::default();
                m.blur = Image::default();
                m.has_blur = false;
            }
            if m.embeds.iter().any(|e| e.has_image) {
                m.embeds = model(m.embeds.iter().map(|e| Embed { image: Image::default(), has_image: false, frames: ModelRc::default(), ..e }).collect());
            }
            if m.has_cloud_image {
                m.cloud_image = Image::default();
                m.has_cloud_image = false;
            }
            m
        })
        .collect()
}

/// Puts back what `light` took out, from the caches (what they let go of is asked for again
/// when the chat's timeline comes).
fn refill(v: &mut [Message], pics: &Pics) {
    for m in v.iter_mut() {
        if m.has_image && !m.image_ready {
            if let Some(img) = pics.thumbs.get(m.id.as_str()) {
                m.image = pics.lows.get(m.id.as_str()).unwrap_or(img).clone();
                m.image_ready = true;
                m.frames_loading = pics.coming(m.id.as_str());
                if let Some((f, ms)) = pics.anims.get(m.id.as_str()) {
                    m.frames = f.clone();
                    m.frame_ms = *ms;
                }
            } else if let Some(b) = pics.blurs.get(m.id.as_str()) {
                m.blur = b.clone();
                m.has_blur = true;
            }
        }
        fill_previews(m, pics);
        fill_cloud(m, pics);
    }
}

/// The pictures of attachments, by event id.
#[derive(Default)]
struct Pics {
    /// as the timeline shows them, last seen last in `order`
    thumbs: HashMap<String, Image>,
    /// how large each attachment's picture is asked for (its longer side)
    sides: HashMap<String, u32>,
    /// the pictures on screen last, the latest last
    seen: VecDeque<String>,
    /// let go of, their rows in the open chat not told yet
    let_go: Vec<String>,
    /// animated ones' frames and how long each shows
    anims: HashMap<String, (ModelRc<Image>, i32)>,
    order: VecDeque<String>,
    bytes: usize,
    blurs: HashMap<String, Image>,
    /// Attachments that came without a size: sized by their picture once it's here.
    no_size: HashSet<String>,
    asked: HashSet<String>,
    /// files being saved: where to, and whose they are (the account, the message)
    saving: HashMap<String, (String, String)>,
    /// to be asked for, the first one next: (account, room, event, how large)
    wanted: VecDeque<(String, String, String, u32)>,
    /// asked for just now, without an answer yet
    on_way: HashMap<String, std::time::Instant>,
    /// couldn't be had or shown: a file card instead
    failed: HashSet<String>,
    /// (file name, size) of every attachment seen, for the file card and for saving it
    names: HashMap<String, (String, String)>,
    /// the event whose whole picture the viewer waits for
    viewer: Option<String>,
    /// the event whose picture the viewer shows, waited for or not (what its Save and its link
    /// are about)
    viewing: Option<String>,
    /// moving ones whose frames are the viewer's (sharper): opened again, nothing is fetched
    sharp: HashSet<String>,
    /// moving ones whose still is here and whose frames are still being decoded
    stepping: HashSet<String>,
    /// those of them whose frames will be smaller than the still: the still at their size,
    /// shown until they come (a sharp still doesn't turn soft as they start)
    lows: HashMap<String, Image>,
    /// moving ones whose sharp frames (the viewer's) are being fetched for the chat
    sharpening: HashSet<String>,
    /// still pictures the viewer had whole, the latest last: opened again, nothing is fetched
    stills: VecDeque<(String, Image)>,
    /// link previews by URL (`None`: the page has none)
    previews: HashMap<String, Option<Preview>>,
    asked_links: HashSet<String>,
    /// GIFs of links that moved until there were too many of them
    stilled: HashSet<String>,
    /// Settings → link previews
    links_on: bool,
    /// cloud share links: what each one points at
    clouds: HashMap<String, Cloud>,
    /// the passwords typed for them (kept only while Zeux runs)
    cloud_keys: HashMap<String, String>,
    /// links looked up (previews and clouds), oldest first: past LINKS_KEPT the oldest go
    link_order: VecDeque<String>,
    /// Settings → cloud links: 0 off, 1 when clicked, 2 at once
    cloud_mode: i32,
}

enum Cloud {
    Loading,
    Ready { name: SharedString, meta: SharedString, kind: &'static str, share: Box<zeux_cloud::Share>, image: Option<(Image, f32)>, trail: Vec<String> },
    /// It wants a password (true: the one given was wrong).
    Locked(bool),
    Failed(SharedString),
}

/// Fills in a message's cloud share card: one to load, loading, what the link points at.
fn fill_cloud(x: &mut Message, pics: &Pics) {
    fill_cloud_card(x, pics);
    cards_below(x);
}

fn fill_cloud_card(x: &mut Message, pics: &Pics) {
    x.cloud_state = "".into();
    if pics.cloud_mode == 0 || x.cloud_url.is_empty() {
        return;
    }
    x.cloud_items = ModelRc::default();
    x.cloud_inside = false;
    match pics.clouds.get(x.cloud_url.as_str()) {
        None => x.cloud_state = "ask".into(),
        Some(Cloud::Loading) => x.cloud_state = "loading".into(),
        Some(Cloud::Failed(e)) => {
            x.cloud_state = "failed".into();
            x.cloud_meta = e.clone();
        }
        Some(Cloud::Locked(wrong)) => {
            x.cloud_state = "locked".into();
            x.cloud_meta = if *wrong { "That isn't its password." } else { "It has a password." }.into();
        }
        Some(Cloud::Ready { name, meta, kind, share, image, trail }) => {
            x.cloud_state = "ready".into();
            x.cloud_name = name.clone();
            x.cloud_meta = meta.clone();
            x.cloud_kind = (*kind).into();
            x.cloud_file = share.file_url.as_str().into();
            x.cloud_inside = !trail.is_empty();
            if !share.list.is_empty() {
                x.cloud_items = ModelRc::new(VecModel::from_iter(share.list.iter().map(|i| CloudItem {
                    name: i.name.as_str().into(),
                    size: if i.folder || i.size == 0 { "".into() } else { size_text(i.size).into() },
                    kind: cloud_kind(i.folder, &i.mime).into(),
                })));
            }
            x.has_cloud_image = image.is_some();
            if let Some((img, h)) = image {
                x.cloud_image = img.clone();
                x.cloud_image_h = *h;
            }
        }
    }
}

/// What a shared file is, as its card marks it.
fn cloud_kind(folder: bool, mime: &str) -> &'static str {
    match mime.split('/').next() {
        _ if folder => "folder",
        Some("video") => "video",
        Some("audio") => "audio",
        Some("image") => "image",
        _ => "file",
    }
}

/// Looks a cloud share link up (the cloud server sees this computer's address).
fn cloud_start(url: &str) {
    let fresh = with_net(|n| !matches!(n.pics.clouds.get(url), Some(Cloud::Loading | Cloud::Ready { .. }))).unwrap_or(false);
    if !fresh {
        return;
    }
    with_net(|n| n.pics.clouds.insert(url.to_string(), Cloud::Loading));
    cloud_look(url, Vec::new());
}

/// Asks the cloud for the share, or for the folder in it that `trail` (the folders opened one
/// after another) ends with.
fn cloud_look(url: &str, trail: Vec<String>) {
    let password = with_net(|n| n.pics.cloud_keys.get(url).cloned()).flatten().unwrap_or_default();
    let url = url.to_string();
    let look = zeux_cloud::Look { url: url.clone(), password, path: trail.last().cloned().unwrap_or_default() };
    zeux_cloud::spawn(look, move |mut r| {
        // a video the server has no picture of: one of its frames, from mpv
        let needs_frame = r.as_ref().is_ok_and(|s| s.picture.is_none() && s.mime.starts_with("video/") && !s.file_url.is_empty()) && crate::player::available();
        if !needs_frame {
            let _ = slint::invoke_from_event_loop(move || cloud_in(&url, r, trail));
            return;
        }
        std::thread::spawn(move || {
            if let Ok(s) = r.as_mut() {
                s.picture = crate::player::video_frame(&s.file_url, &s.header).and_then(|png| core::media::decode(&png, 640).ok());
            }
            let _ = slint::invoke_from_event_loop(move || cloud_in(&url, r, trail));
        });
    });
}

fn cloud_in(url: &str, r: Result<zeux_cloud::Share, zeux_cloud::Miss>, trail: Vec<String>) {
    let c = match r {
        Ok(mut s) => {
            let kind = cloud_kind(s.folder, &s.mime);
            let what = match kind {
                "folder" => format!("Folder · {} item{}", s.items, if s.items == 1 { "" } else { "s" }),
                "video" => "Video".into(),
                "audio" => "Audio".into(),
                "image" => "Picture".into(),
                _ => "File".into(),
            };
            let size = if s.size > 0 { format!(" · {}", size_text(s.size)) } else { String::new() };
            Cloud::Ready {
                name: s.name.as_str().into(),
                meta: format!("{what}{size} · {} on {}", s.product, s.host).into(),
                kind,
                image: s.picture.take().filter(|p| p.width >= 32 && p.height >= 32).map(|p| (to_image(&p), (532.0 * p.height as f32 / p.width as f32).min(340.0))),
                share: Box::new(s),
                trail,
            }
        }
        Err(zeux_cloud::Miss::Password) => Cloud::Locked(with_net(|n| n.pics.cloud_keys.remove(url)).flatten().is_some()),
        Err(zeux_cloud::Miss::Other(e)) => Cloud::Failed(format!("Couldn't look it up: {e}").into()),
    };
    with_net(|n| {
        n.pics.clouds.insert(url.to_string(), c);
        n.pics.link_seen(url);
        // the chats' caches: the card's text (its picture comes back with `refill`)
        let fill = |m: &mut Message| {
            if m.cloud_url.as_str() == url {
                fill_cloud(m, &n.pics);
                m.cloud_image = Image::default();
                m.has_cloud_image = false;
            }
        };
        for v in n.msgs.values_mut() {
            v.iter_mut().for_each(fill);
        }
    });
    APP.with(|a| {
        let Ok(mut a) = a.try_borrow_mut() else { return };
        let Some(app) = a.as_mut() else { return };
        with_net(|n| {
            for i in 0..app.messages.row_count() {
                let Some(mut m) = app.messages.row_data(i) else { continue };
                if m.cloud_url.as_str() == url {
                    fill_cloud(&mut m, &n.pics);
                    app.messages.set_row_data(i, m);
                }
            }
        });
        let fill = |m: &mut Message, n: &Net| {
            fill_cloud(m, &n.pics);
            m.cloud_image = Image::default();
            m.has_cloud_image = false;
        };
        for w in app.profiles[0].workspaces.iter_mut() {
            for sd in w.servers.iter_mut() {
                for ch in sd.channels.iter_mut() {
                    with_net(|n| ch.messages.iter_mut().filter(|m| m.cloud_url.as_str() == url).for_each(|m| fill(m, n)));
                }
            }
        }
        for d in app.profiles[0].dms.iter_mut() {
            with_net(|n| d.messages.iter_mut().filter(|m| m.cloud_url.as_str() == url).for_each(|m| fill(m, n)));
        }
    });
}

/// The card's "Show what it is": looks the link of message `mi` up.
pub fn cloud_load(app: &mut App, mi: usize) {
    let Some(m) = app.messages.row_data(mi) else { return };
    // (a click is a yes, whatever the mode was when the chat was filled)
    with_net(|n| n.pics.cloud_mode = n.pics.cloud_mode.max(1));
    cloud_start(&m.cloud_url);
    cloud_refill(app, &m.cloud_url);
}

/// The open chat's cards of that link, as things stand.
fn cloud_refill(app: &mut App, url: &str) {
    with_net(|n| {
        for i in 0..app.messages.row_count() {
            let Some(mut r) = app.messages.row_data(i) else { continue };
            if r.cloud_url == url {
                fill_cloud(&mut r, &n.pics);
                app.messages.set_row_data(i, r);
            }
        }
    });
}

/// The card's Play: streams the shared file in the player.
pub fn cloud_play(app: &mut App, ui: &AppWindow, mi: usize) {
    let Some(m) = app.messages.row_data(mi) else { return };
    let header = cloud_share(&m.cloud_url, |s| s.header.clone()).unwrap_or_default();
    if m.cloud_file.is_empty() || !crate::player::play_url(ui, &m.cloud_file, &header, &m.cloud_name, mi as i32) {
        open_link(&m.cloud_url);
    }
}

/// What a looked-up link points at.
fn cloud_share<T>(url: &str, f: impl FnOnce(&zeux_cloud::Share) -> T) -> Option<T> {
    with_net(|n| match n.pics.clouds.get(url) {
        Some(Cloud::Ready { share, .. }) => Some(f(share)),
        _ => None,
    })
    .flatten()
}

/// The card's "Enter password…": asks for it and looks again.
pub fn cloud_password(app: &mut App, ui: &AppWindow, mi: usize) {
    let Some(m) = app.messages.row_data(mi) else { return };
    let url = m.cloud_url.to_string();
    let host = crate::player::site_of(&url);
    let mut body = format!("It goes only to {host}, and Zeux forgets it when it closes.");
    if url.starts_with("http://") {
        body.push_str(" This link isn't encrypted (http), so others on the way can read it.");
    }
    crate::features::ask(ui, crate::features::Ask { title: "The share's password", body: &body, placeholder: "Password", action: "Open", secret: true, ..Default::default() }, move |app, _, text| {
        if text.is_empty() {
            return;
        }
        with_net(|n| n.pics.cloud_keys.insert(url.clone(), text.to_string()));
        cloud_start(&url);
        cloud_refill(app, &url);
    });
}

/// A line of a folder's list, clicked: a folder opens in the card, a video or sound plays, any
/// other file is saved.
pub fn cloud_open(app: &mut App, ui: &AppWindow, mi: usize, item: usize) {
    let Some(m) = app.messages.row_data(mi) else { return };
    let Some(Some(i)) = cloud_share(&m.cloud_url, |s| s.list.get(item).cloned()) else { return };
    if i.folder {
        let mut trail = cloud_trail(&m.cloud_url);
        trail.push(i.path);
        cloud_look(&m.cloud_url, trail);
        return;
    }
    let header = cloud_share(&m.cloud_url, |s| s.header.clone()).unwrap_or_default();
    if !matches!(cloud_kind(false, &i.mime), "video" | "audio") || !crate::player::play_url(ui, &i.url, &header, &i.name, -1) {
        cloud_save(app, ui, mi, item as i32);
    }
}

fn cloud_trail(url: &str) -> Vec<String> {
    with_net(|n| match n.pics.clouds.get(url) {
        Some(Cloud::Ready { trail, .. }) => trail.clone(),
        _ => Vec::new(),
    })
    .unwrap_or_default()
}

/// Back to the folder this one was opened from.
pub fn cloud_up(app: &mut App, mi: usize) {
    let Some(m) = app.messages.row_data(mi) else { return };
    let mut trail = cloud_trail(&m.cloud_url);
    trail.pop();
    cloud_look(&m.cloud_url, trail);
}

/// Saves the shared file (`item` -1), or one of the folder's, where the user picks.
pub fn cloud_save(app: &mut App, ui: &AppWindow, mi: usize, item: i32) {
    let Some(m) = app.messages.row_data(mi) else { return };
    let what = cloud_share(&m.cloud_url, |s| match usize::try_from(item) {
        Ok(i) => s.list.get(i).filter(|i| !i.folder).map(|i| (i.url.clone(), i.name.clone(), s.header.clone())),
        Err(_) => Some((s.file_url.clone(), s.name.clone(), s.header.clone())),
    });
    let Some(Some((url, name, header))) = what else { return };
    if url.is_empty() {
        return;
    }
    let picture = core::media::mime_of_name(&name).starts_with("image/");
    let path = features::save_to(ui, &safe_name(&name), picture);
    if path.is_empty() {
        return;
    }
    toast(ui, &format!("Downloading {name}…"));
    zeux_cloud::download(url, header, path.into(), move |r| {
        let _ = slint::invoke_from_event_loop(move || {
            with_app(|_, ui| match &r {
                Ok(()) => toast(ui, &format!("Saved {name}")),
                Err(e) => toast(ui, &format!("Couldn't download {name}: {e}")),
            })
        });
    });
}

struct Preview {
    site: SharedString,
    title: SharedString,
    desc: SharedString,
    image: Option<(Image, f32)>,
    /// how wide it is, when it's all there is to show (`bare`: no card round it)
    bare: Option<f32>,
    /// a GIF's frames, and how long each shows
    frames: Option<(ModelRc<Image>, i32)>,
}

/// Fills in the previews of a message's links, those there are by now.
fn fill_previews(x: &mut Message, pics: &Pics) {
    if pics.links_on && x.embeds.row_count() > 0 {
        x.embeds = model(x.embeds.iter().map(|e| preview_of(&e.url, pics)).collect());
    }
    cards_below(x);
}

/// Whether a message has cards to show under it: some of its links have a preview, and aren't
/// each under their own line (nor the cloud's, once its card says more).
fn cards_below(x: &mut Message) {
    let shown = |e: &Embed| (!e.title.is_empty() || !e.desc.is_empty() || e.has_image) && !(x.cloud_state == "ready" && e.url == x.cloud_url);
    x.embeds_below = !x.embeds_in_text && x.embeds.iter().any(|e| shown(&e));
}

/// A link's card, empty while there's nothing to say about it.
fn preview_of(url: &str, pics: &Pics) -> Embed {
    let media = crate::player::is_media_link(url);
    let color = c(crate::player::site_color(url).unwrap_or(0x56d8f5));
    let mut e = Embed { url: url.into(), color, wide: media, video: crate::player::is_video_link(url), ..Default::default() };
    if let Some(p) = pics.previews.get(url).and_then(|p| p.as_ref()) {
        (e.site, e.title, e.desc) = (p.site.clone(), p.title.clone(), p.desc.clone());
        if let Some((img, h)) = &p.image {
            (e.image, e.has_image, e.image_h) = (img.clone(), true, *h);
            (e.bare, e.image_w) = (p.bare.is_some() && !media, p.bare.unwrap_or(0.0));
        }
        if let Some((f, ms)) = &p.frames {
            (e.frames, e.frame_ms) = (f.clone(), *ms);
        }
    }
    // no preview (not yet, none from the server, or a network without them) or an empty one:
    // a video or sound link still gets its card, with the site and the address, to play it
    if media && e.title.is_empty() && e.desc.is_empty() {
        if e.site.is_empty() {
            e.site = crate::player::site_of(url).into();
        }
        e.title = url.split_once("://").map_or(url, |x| x.1).trim_start_matches("www.").into();
    }
    e
}

/// The links a message has cards for (none when its platform says it has none).
fn links_of(m: &core::MessageInfo) -> Vec<String> {
    if m.link.is_empty() {
        return vec![];
    }
    let mut v = core::preview_links(&m.text);
    if !v.contains(&m.link) {
        v.insert(0, m.link.clone());
    }
    v
}

/// The first of them that is a cloud's share.
fn cloud_link(m: &core::MessageInfo) -> Option<String> {
    links_of(m).into_iter().find(|l| zeux_cloud::is_link(l))
}

/// A message's text as blocks; each link's card is under the line it's in when there are
/// several (`rich::blocks` ends a block there).
fn set_blocks(x: &mut Message, said: &str, shown: bool) {
    let mut blocks = crate::rich::blocks_of(said, shown, &people(x));
    // a few emoji alone are drawn large (Discord draws up to 27 so)
    x.jumbo = blocks.is_empty() && core::emoji::emoji_only(said).is_some_and(|n| n <= 27);
    // plain text too is drawn as StyledText, which can be selected
    if blocks.is_empty() && !x.jumbo && !said.is_empty() {
        blocks.push(crate::rich::plain(said));
    }
    let urls: Vec<String> = x.embeds.iter().map(|e| e.url.to_string()).collect();
    x.embeds_in_text = place_cards(&mut blocks, &urls);
    x.blocks = model(blocks);
    cards_below(x);
}

/// Puts the cards of `urls` after the blocks their links are in. `false`: there's one at most,
/// or not all have such a place: they go under the message.
fn place_cards(blocks: &mut [crate::TextBlock], urls: &[String]) -> bool {
    if urls.len() < 2 {
        return false;
    }
    let mut next = 0;
    for b in blocks.iter_mut().filter(|b| b.kind == "md") {
        let here = core::preview_links(&b.text);
        let n = urls[next..].iter().take_while(|u| here.contains(u)).count();
        (b.card, b.cards) = (next as i32, n as i32);
        next += n;
    }
    if next < urls.len() {
        blocks.iter_mut().for_each(|b| b.cards = 0);
    }
    next == urls.len()
}

impl Pics {
    /// Whether that message's file is being saved.
    fn saves(&self, event: &str) -> bool {
        self.saving.values().any(|(_, e)| e == event)
    }

    /// Of the links' GIFs only so many move, for the memory their frames take: past that the one whose
    /// message is furthest up doesn't any longer (`at`: its row, `None`: in no message here).
    fn stand_still(&mut self, at: impl Fn(&str) -> Option<usize>) -> Option<String> {
        let moving = || self.previews.iter().filter(|(_, p)| p.as_ref().is_some_and(|p| p.frames.is_some())).map(|(u, _)| u);
        if moving().count() <= LINKS_MOVE {
            return None;
        }
        let old = moving().min_by_key(|u| at(u)).cloned()?;
        if let Some(Some(p)) = self.previews.get_mut(&old) {
            p.frames = None;
        }
        self.stilled.insert(old.clone());
        Some(old)
    }

    /// A link was looked up: past LINKS_KEPT the oldest one's preview and card go (asked for
    /// again if it shows up again).
    fn link_seen(&mut self, url: &str) {
        if let Some(at) = self.link_order.iter().position(|u| u == url) {
            self.link_order.remove(at);
        }
        self.link_order.push_back(url.to_string());
        while self.link_order.len() > LINKS_KEPT {
            let Some(old) = self.link_order.pop_front() else { break };
            self.previews.remove(&old);
            self.asked_links.remove(&old);
            self.stilled.remove(&old);
            if matches!(self.clouds.get(&old), Some(Cloud::Ready { .. } | Cloud::Locked(_) | Cloud::Failed(_))) {
                self.clouds.remove(&old);
            }
        }
    }

    /// A kept picture's frames, in place of any it had. `false`: it isn't kept (any more).
    fn frames(&mut self, id: &str, frames: ModelRc<Image>, ms: i32) -> bool {
        if !self.thumbs.contains_key(id) {
            return false;
        }
        if let Some((f, _)) = self.anims.remove(id) {
            self.bytes = self.bytes.saturating_sub(f.iter().map(|i| px(&i)).sum::<usize>());
        }
        self.bytes += frames.iter().map(|i| px(&i)).sum::<usize>();
        self.anims.insert(id.to_string(), (frames, ms));
        true
    }

    /// A moving picture's frames from the viewer replace the timeline's: it plays sharp in
    /// the chat too, and opens again at once. Seen now: the last to go.
    /// More of its frames are on the way: the timeline's (`stepping`) or the sharp ones.
    fn coming(&self, id: &str) -> bool {
        self.stepping.contains(id) || self.sharpening.contains(id)
    }

    fn sharpen(&mut self, id: &str, frames: ModelRc<Image>, ms: i32) {
        if !self.frames(id, frames, ms) {
            return;
        }
        self.sharp.insert(id.to_string());
        self.sharpening.remove(id);
        if let Some(at) = self.order.iter().position(|o| o == id) {
            self.order.remove(at);
            self.order.push_back(id.to_string());
        }
        self.trim();
    }

    fn keep(&mut self, id: &str, img: Image, anim: Option<(ModelRc<Image>, i32)>) {
        let mut bytes = px(&img);
        if let Some((f, _)) = &anim {
            bytes += f.iter().map(|i| px(&i)).sum::<usize>();
        }
        let frames = |f: &ModelRc<Image>| f.iter().map(|i| px(&i)).sum::<usize>();
        match self.thumbs.insert(id.to_string(), img) {
            None => self.order.push_back(id.to_string()),
            // (a sharper one in the place of the first small one)
            Some(old) => {
                let was = anim.as_ref().filter(|_| !self.sharp.contains(id)).and_then(|_| self.anims.get(id)).map_or(0, |(f, _)| frames(f));
                self.bytes = self.bytes.saturating_sub(px(&old) + was);
            }
        }
        self.bytes += bytes;
        // the viewer's sharper frames stay
        if let Some(a) = anim {
            if self.sharp.contains(id) {
                self.bytes = self.bytes.saturating_sub(frames(&a.0));
            } else {
                self.anims.insert(id.to_string(), a);
            }
        }
        self.trim();
    }

    /// A still picture the viewer had whole, kept for opening it again (the latest
    /// STILLS_BUDGET's worth, and the latest one always).
    fn keep_still(&mut self, id: &str, img: Image) {
        self.stills.retain(|(k, _)| k != id);
        self.stills.push_back((id.to_string(), img));
        while self.stills.len() > 1 && self.stills.iter().map(|(_, i)| px(i)).sum::<usize>() > STILLS_BUDGET {
            self.stills.pop_front();
        }
    }

    /// It's on screen: among the last to go.
    fn see(&mut self, id: &str) {
        self.seen.retain(|s| s != id);
        self.seen.push_back(id.to_string());
        if self.seen.len() > SEEN_KEPT {
            self.seen.pop_front();
        }
        if let Some(at) = self.order.iter().position(|o| o == id) {
            let id = self.order.remove(at).unwrap_or_default();
            self.order.push_back(id);
        }
    }

    /// Wanted now, the first one the most, before those wanted earlier; past WANTED_KEPT the
    /// earliest are let go of (far off screen by then: asked for when they show up again).
    fn want(&mut self, account: &str, room: &str, ids: &[String]) {
        for id in ids.iter().rev() {
            if self.thumbs.contains_key(id) || self.failed.contains(id) || self.asked.contains(id) {
                continue;
            }
            let Some(&side) = self.sides.get(id) else { continue };
            self.wanted.retain(|w| w.2 != *id);
            self.wanted.push_front((account.to_string(), room.to_string(), id.clone(), side));
        }
        self.wanted.truncate(WANTED_KEPT);
    }

    /// What of it can be asked for now.
    fn next_wanted(&mut self) -> Vec<(String, String, String, u32)> {
        // (one without an answer for this long doesn't hold up the others)
        self.on_way.retain(|_, t| t.elapsed() < ON_WAY_FOR);
        let mut v = Vec::new();
        while self.on_way.len() < ON_WAY {
            let Some(w) = self.wanted.pop_front() else { break };
            self.asked.insert(w.2.clone());
            self.on_way.insert(w.2.clone(), std::time::Instant::now());
            v.push(w);
        }
        v
    }

    /// Over the budget: those not seen for the longest go (asked for again when they show up).
    fn trim(&mut self) {
        while self.bytes > PIC_BUDGET {
            let Some(at) = self.order.iter().position(|o| !self.seen.contains(o)) else { break };
            let Some(old) = self.order.remove(at) else { break };
            self.let_go.push(old.clone());
            if let Some(i) = self.thumbs.remove(&old) {
                let mut b = px(&i);
                if let Some((f, _)) = self.anims.remove(&old) {
                    b += f.iter().map(|i| px(&i)).sum::<usize>();
                }
                self.bytes = self.bytes.saturating_sub(b);
                self.asked.remove(&old);
                self.sharp.remove(&old);
                self.lows.remove(&old);
            }
        }
    }
}

/// What a decoded picture takes in RAM.
fn px(i: &Image) -> usize {
    let s = i.size();
    (s.width * s.height * 4) as usize
}

// ------------------------------------------------------------------ avatars

/// Profile pictures and server icons, by `shared_key`. Read from Slint bindings
/// (`AppState.avatar-of`), so it lives apart from `Net` and asks for missing ones later.
#[derive(Default)]
struct Avatars {
    pics: HashMap<String, Image>,
    /// The ones that move: their frames.
    anims: HashMap<String, AvatarAnim>,
    /// Those that move and whose frames went (`trim`): fetched again when they're shown.
    stopped: HashSet<String>,
    /// Asked for: which account, and when.
    asked: HashMap<String, (String, std::time::Instant)>,
    /// Couldn't be had: how many times, and when to ask again (None: now).
    failed: HashMap<String, (u32, Option<std::time::Instant>)>,
    queue: Vec<String>,
    flushing: bool,
    bumping: bool,
    /// when each was last shown (a counter)
    used: HashMap<String, u64>,
    tick: u64,
    /// the tick at the last two redraws of them all (`avatar-rev`): one read after the older
    /// is on screen, so it stays whatever the budget says (dropped, it was asked for again at
    /// once, came back, pushed another one out: they took turns going still)
    rev_ticks: [u64; 2],
}

/// What an avatar's frames take in RAM (the even clock has some of them several times).
fn frames_px(a: &AvatarAnim) -> usize {
    a.bytes.max(0) as usize
}

impl Avatars {
    fn touch(&mut self, key: &str) {
        self.tick += 1;
        if let Some(t) = self.used.get_mut(key) {
            *t = self.tick;
        }
    }

    /// Asks for it, unless that was done, or it's not time again after it couldn't be had.
    fn ask(&mut self, key: &str) {
        let k = shared_key(key);
        if self.asked.contains_key(k) || self.failed.get(k).is_some_and(|f| f.1.is_some()) {
            return;
        }
        let Some((account, _)) = key.split_once(AVATAR_SEP) else { return };
        self.asked.insert(k.to_string(), (account.to_string(), std::time::Instant::now()));
        self.queue.push(key.to_string());
        if !self.flushing {
            self.flushing = true;
            // not from inside a binding: the account is asked once this frame is done
            slint::Timer::single_shot(Duration::ZERO, flush_avatars);
        }
    }

    /// It couldn't be had, this time: asked for again in a while, a few times. A picture that
    /// failed once was only its letters from then on.
    fn miss(&mut self, k: &str) {
        self.asked.remove(k);
        let n = self.failed.get(k).map_or(0, |f| f.0) + 1;
        let wait = Duration::from_secs([10, 60, 300, 1800][n.min(4) as usize - 1]);
        self.failed.insert(k.to_string(), (n, Some(std::time::Instant::now() + wait)));
    }

    /// Over the budgets, the least recently shown (all but `keep`) go until a quarter is free:
    /// of the moving ones first only their frames, their picture stays. What is on screen
    /// stays whole.
    fn trim(&mut self, keep: &str) {
        let shown = self.rev_ticks[0];
        let mut by_age: Vec<(u64, String)> =
            self.used.iter().filter(|(k, t)| k.as_str() != keep && **t <= shown).map(|(k, t)| (*t, k.clone())).collect();
        by_age.sort_unstable();
        let mut frames: usize = self.anims.values().map(frames_px).sum();
        if frames > AVATAR_FRAMES {
            for (_, k) in &by_age {
                if frames <= AVATAR_FRAMES / 4 * 3 {
                    break;
                }
                if let Some(a) = self.anims.remove(k) {
                    frames -= frames_px(&a);
                    self.stopped.insert(k.clone());
                }
            }
        }
        let mut stills: usize = self.pics.values().map(px).sum();
        if stills > AVATAR_STILLS {
            for (_, k) in by_age {
                if stills <= AVATAR_STILLS / 4 * 3 {
                    break;
                }
                let Some(i) = self.pics.remove(&k) else { continue };
                stills -= px(&i);
                self.anims.remove(&k);
                self.stopped.remove(&k);
                self.used.remove(&k);
                SHAPED.with(|s| s.borrow_mut().retain(|x, _| x.0 != k));
            }
        }
    }
}

thread_local! {
    static AVATARS: std::cell::RefCell<Avatars> = Default::default();
    /// Looks after the ones that didn't come, while there are any.
    static AVATAR_CARE: Timer = Timer::default();
}

/// What a picture is kept by: its address where that names one picture for every account
/// (Matrix, the web), so two accounts that see the same people have it once; else the account
/// goes with it.
fn shared_key(key: &str) -> &str {
    match key.split_once(AVATAR_SEP) {
        Some((_, url)) if ["mxc://", "https://", "http://"].iter().any(|p| url.starts_with(p)) => url,
        _ => key,
    }
}

const AVATAR_SEP: char = '\u{1f}';

/// What a row keeps for its picture: the account that can fetch it and the address.
pub fn avatar_key(account: &str, url: &str) -> SharedString {
    if url.is_empty() || account.is_empty() {
        return SharedString::new();
    }
    format!("{account}{AVATAR_SEP}{url}").into()
}

thread_local! {
    /// Server pictures cut to the rail icons' shape: (key, radius share ‰, power %) → picture.
    static SHAPED: RefCell<HashMap<(String, u32, u32), Image>> = RefCell::new(HashMap::new());
}

/// A server's picture with its corners cut to a superellipse: `frac` the radius as a share of
/// the side, `power` the rounding power (Slint only clips round corners). Square, from the
/// middle of the picture.
pub fn icon_shape(key: &str, frac: f32, power: f32) -> Image {
    let base = avatar_of(key);
    let k = (shared_key(key).to_string(), (frac.clamp(0.0, 0.5) * 1000.0).round() as u32, (power.clamp(1.0, 50.0) * 100.0).round() as u32);
    if let Some(i) = SHAPED.with(|s| s.borrow().get(&k).cloned()) {
        return i;
    }
    let Some(px) = base.to_rgba8() else { return base };
    let out = Image::from_rgba8(cut_corners(&px, frac, power));
    SHAPED.with(|s| {
        let mut s = s.borrow_mut();
        // the shape changes as a theme slider moves: not a copy for every step of it
        if s.len() >= 512 {
            s.clear();
        }
        s.insert(k, out.clone())
    });
    out
}

fn cut_corners(src: &slint::SharedPixelBuffer<slint::Rgba8Pixel>, frac: f32, power: f32) -> slint::SharedPixelBuffer<slint::Rgba8Pixel> {
    let (w, h) = (src.width() as usize, src.height() as usize);
    let side = w.min(h);
    let (ox, oy) = ((w - side) / 2, (h - side) / 2);
    let r = frac.clamp(0.0, 0.5) * side as f32;
    let mut out = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(side as u32, side as u32);
    let sp = src.as_slice();
    let dst = out.make_mut_slice();
    for y in 0..side {
        for x in 0..side {
            let mut p = sp[(y + oy) * w + x + ox];
            let a = corner_coverage(x as f32 + 0.5, y as f32 + 0.5, side as f32, r, power);
            p.a = (p.a as f32 * a).round() as u8;
            dst[y * side + x] = p;
        }
    }
    out
}

/// How much of the pixel at (x, y) is inside a side × side square with superellipse corners
/// of radius r (about a pixel of soft edge).
pub(crate) fn corner_coverage(x: f32, y: f32, side: f32, r: f32, power: f32) -> f32 {
    if r <= 0.0 {
        return 1.0;
    }
    let dx = if x < r { r - x } else if x > side - r { x - (side - r) } else { return 1.0 };
    let dy = if y < r { r - y } else if y > side - r { y - (side - r) } else { return 1.0 };
    let n = power.max(1.0);
    let norm = ((dx / r).powf(n) + (dy / r).powf(n)).powf(1.0 / n);
    ((1.0 - norm) * r + 0.5).clamp(0.0, 1.0)
}

thread_local! {
    /// Notifications whose text is the message before's (`Note::fresh`), each waiting a
    /// moment for its chat's last line to catch up, by (account, room)
    static HELD: RefCell<HashMap<(String, String), crate::notify::Note>> = RefCell::new(HashMap::new());
}

/// How long a notification waits for its chat's last line (Matrix's comes about 120 ms after
/// the count).
const HOLD_MS: u64 = 600;

/// New notifications from a room list: out now, or (their text not caught up yet) when it
/// has, or after HOLD_MS with what there is. A chat's last line catching up (`Note::late`)
/// puts its held one right, or the line it's on in the island.
fn notes_in(ui: &AppWindow, notes: Vec<crate::notify::Note>) {
    let mut now = Vec::new();
    for n in notes {
        let key = (n.account.clone(), n.room.clone());
        if let Some((was, _)) = n.late.clone() {
            match HELD.with(|h| h.borrow_mut().remove(&key)) {
                Some(mut held) if held.body == was => {
                    held.body = n.body;
                    held.event = n.event;
                    held.fresh = true;
                    now.push(held);
                }
                // (another message since: the line is its own)
                Some(held) => {
                    now.push(held);
                    now.push(n);
                }
                None => now.push(n),
            }
            continue;
        }
        // a newer one: the one held goes out first, as it is
        if let Some(held) = HELD.with(|h| h.borrow_mut().remove(&key)) {
            now.push(held);
        }
        if n.fresh {
            now.push(n);
            continue;
        }
        HELD.with(|h| h.borrow_mut().insert(key.clone(), n));
        let w = ui.as_weak();
        Timer::single_shot(Duration::from_millis(HOLD_MS), move || {
            let (Some(ui), Some(n)) = (w.upgrade(), HELD.with(|h| h.borrow_mut().remove(&key))) else { return };
            notes_out(&ui, vec![n]);
        });
    }
    notes_out(ui, now);
}

/// Notifications out: in the title bar's island while Zeux is on screen (or only while it has
/// the focus, as set; not for the chat on screen while it has the focus: that one's read),
/// and while it hasn't the focus, the
/// desktop's pop-ups and the sound too (those Once per chat lets through; nor for a late line,
/// whose message had its pop-up).
fn notes_out(ui: &AppWindow, notes: Vec<crate::notify::Note>) {
    let s = st(ui);
    // do not disturb: nothing pops up and nothing sounds (the inbox and the badges still say)
    let notes: Vec<_> = notes.into_iter().filter(|n| !hushed(&s, &n.account)).collect();
    if notes.is_empty() {
        return;
    }
    let focused = ui.global::<crate::Theme>().get_focused();
    if s.get_top_island() && s.get_notify_island() && (focused || !s.get_notify_island_focused()) && !ui.window().is_minimized() {
        let open = with_net(|n| n.open.clone()).flatten();
        let shown = notes.iter().filter(|x| !(focused && open.as_ref() == Some(&(x.account.clone(), x.room.clone())))).cloned().collect();
        crate::notify::island(ui, shown);
    }
    if focused {
        return;
    }
    let pops: Vec<crate::notify::Note> = notes.into_iter().filter(|n| n.popup && n.late.is_none()).collect();
    crate::overlay::notes(ui, &pops);
    // the pop-up and the sound each have their own setting
    if !pops.is_empty() && s.get_notify_sound() {
        let picks = s.get_sounds();
        let id = pops.iter().map(|n| crate::sounds::of(&picks, n.account.split('/').next().unwrap_or(""), false)).find(|id| *id != zeux_voice::sounds::NONE);
        // (a flood of messages isn't a flood of sounds)
        let soon = SOUNDED.get().is_some_and(|t| t.elapsed() < SOUND_GAP);
        if let Some(id) = id.filter(|_| !soon) {
            SOUNDED.set(Some(std::time::Instant::now()));
            sound(&s, id, false);
        }
    }
    if !pops.is_empty() && s.get_notify_taskbar() {
        use crate::winit_030::{WinitWindowAccessor, winit::window::UserAttentionType};
        ui.window().with_winit_window(|w| w.request_user_attention(Some(UserAttentionType::Informational)));
    }
    if s.get_notify_popups() {
        // your first few recent reactions, as its actions (the desktop's menu of them)
        let n = s.get_quick_reactions().clamp(0, 4) as usize;
        let keys: Vec<String> = s.get_recent_reactions().iter().take(n).map(|k| k.to_string()).collect();
        with_pictures(pops, keys, PICTURE_WAITS);
    }
}

thread_local! {
    /// When a message last made a sound.
    static SOUNDED: std::cell::Cell<Option<std::time::Instant>> = const { std::cell::Cell::new(None) };
}
const SOUND_GAP: Duration = Duration::from_millis(1500);

/// Plays a message's sound or (`ring`) a call's, where the calls play.
pub fn sound(s: &crate::AppState, id: &str, ring: bool) {
    if zeux_voice::sounds::length(id, ring).is_zero() {
        return;
    }
    let out = s.get_output_device().to_string();
    zeux_voice::play_sound(id, ring, (!out.is_empty()).then_some(out));
}

/// How often it's looked whether a notification's picture came, and how long between.
const PICTURE_WAITS: u32 = 8;
const PICTURE_WAIT: Duration = Duration::from_millis(150);

/// The desktop's pop-ups, each with its picture: one that isn't here yet is asked for, and
/// waited for a moment.
fn with_pictures(mut pops: Vec<crate::notify::Note>, keys: Vec<String>, waits: u32) {
    let mut missing = false;
    for n in pops.iter_mut().filter(|n| n.picture.is_none() && !n.avatar.is_empty()) {
        n.picture = note_picture(&n.account, &n.avatar);
        if n.picture.is_none() {
            avatar_of(&avatar_key(&n.account, &n.avatar));
            missing = true;
        }
    }
    if missing && waits > 0 {
        return Timer::single_shot(PICTURE_WAIT, move || with_pictures(pops, keys, waits - 1));
    }
    crate::notify::show(pops, keys);
}

/// Do not disturb is on for an account, or it's the quiet hours: no notifications.
pub fn hushed(s: &AppState, account: &str) -> bool {
    let quiet = s.get_notify_quiet().then(|| crate::notify::quiet_hours(&s.get_notify_quiet_hours())).flatten();
    crate::status::quiet(account) || quiet.is_some_and(|q| crate::notify::is_quiet(q, core::time::minute_of_day()))
}

/// A reminder's notification (src/later.rs).
pub fn remind(ui: &AppWindow, note: crate::notify::Note) {
    notes_out(ui, vec![note]);
}

pub fn connected(account: &str) -> bool {
    with_net(|n| n.accounts.iter().any(|a| a.id == account && a.status == core::Status::Connected)).unwrap_or(false)
}

/// A chat stands out in the list until it's opened (where its platform keeps that: Matrix).
pub fn keep_unread(account: &str, room: &str) {
    if with_net(|n| n.accounts.iter().any(|a| a.id == account && a.protocol == "matrix")).unwrap_or(false) {
        account_cmd(account, AccountCommand::MarkUnread { rooms: vec![core::split_thread(room).0.to_string()] });
    }
}

/// The account and room these name, if that's one chat.
pub fn one_chat(rooms: &[(String, String, Option<usize>)]) -> Option<(String, String)> {
    if rooms.len() != 1 {
        return None;
    }
    let (account, rooms) = rooms_by_account(rooms).into_iter().next()?;
    Some((account, rooms.into_iter().next()?))
}

/// A notification's picture as a file, if it's here (a moving one: its still frame).
fn note_picture(account: &str, url: &str) -> Option<std::path::PathBuf> {
    let key = avatar_key(account, url);
    if key.is_empty() {
        return None;
    }
    let img = AVATARS.with(|a| a.try_borrow().ok().and_then(|a| a.pics.get(shared_key(&key)).cloned()))?;
    crate::notify::picture_file(&key, &img.to_rgba8()?)
}

/// The picture for `key`, or an empty image (then it's fetched, once).
pub fn avatar_of(key: &str) -> Image {
    if key.is_empty() {
        return Image::default();
    }
    AVATARS.with(|a| {
        let Ok(mut a) = a.try_borrow_mut() else { return Image::default() };
        let k = shared_key(key);
        if let Some(i) = a.pics.get(k).cloned() {
            a.touch(k);
            return i;
        }
        a.ask(key);
        Image::default()
    })
}

fn flush_avatars() {
    let queue = AVATARS.with(|a| {
        let mut a = a.borrow_mut();
        a.flushing = false;
        std::mem::take(&mut a.queue)
    });
    for key in queue {
        if let Some((account, url)) = key.split_once(AVATAR_SEP) {
            account_cmd(account, AccountCommand::Avatar { url: url.to_string() });
        }
    }
    AVATAR_CARE.with(|t| {
        if !t.running() {
            t.start(slint::TimerMode::Repeated, Duration::from_secs(5), care_for_avatars);
        }
    });
}

/// Pictures that didn't come: those without an answer count as not to be had, and those it's
/// time for again are looked for by the rows that show them.
fn care_for_avatars() {
    let now = std::time::Instant::now();
    let (due, rest) = AVATARS.with(|a| {
        let mut a = a.borrow_mut();
        let late: Vec<String> = a.asked.iter().filter(|(_, x)| now.duration_since(x.1) > AVATAR_WAIT).map(|(k, _)| k.clone()).collect();
        for k in late {
            a.miss(&k);
        }
        let mut due = false;
        for f in a.failed.values_mut().filter(|f| f.1.is_some_and(|t| t <= now)) {
            f.1 = None;
            due = true;
        }
        (due, !a.asked.is_empty() || a.failed.values().any(|f| f.1.is_some()))
    });
    if due {
        let s = crate::ui();
        let s = st(&s);
        s.set_avatar_rev(s.get_avatar_rev().wrapping_add(1));
    }
    if !rest {
        AVATAR_CARE.with(|t| t.stop());
    }
}

thread_local! {
    /// The colour of each profile picture, for the profile card's banner.
    static TONES: RefCell<HashMap<String, Color>> = RefCell::new(HashMap::new());
}

/// The colour a profile picture reads as (its saturated pixels count most), made light
/// enough to be a banner behind white: `or` until the picture is here.
pub fn avatar_tone(key: &str, or: Color) -> Color {
    if let Some(c) = TONES.with(|t| t.borrow().get(key).copied()) {
        return c;
    }
    let Some(px) = avatar_of(key).to_rgba8() else { return or };
    let (mut r, mut g, mut b, mut wsum) = (0f64, 0f64, 0f64, 0f64);
    for p in px.as_slice() {
        let (pr, pg, pb, pa) = (p.r as f64 / 255.0, p.g as f64 / 255.0, p.b as f64 / 255.0, p.a as f64 / 255.0);
        let (mx, mn) = (pr.max(pg).max(pb), pr.min(pg).min(pb));
        // grey and near-black pixels say little about the picture's colour
        let w = pa * (0.05 + (mx - mn) * (mx - mn) * 4.0) * (0.2 + mx);
        r += pr * w;
        g += pg * w;
        b += pb * w;
        wsum += w;
    }
    if wsum <= 0.0 {
        return or;
    }
    let (r, g, b) = (r / wsum, g / wsum, b / wsum);
    // as HSV: bright enough, not neon
    let mx = r.max(g).max(b);
    let mn = r.min(g).min(b);
    let (s, v) = (if mx > 0.0 { (mx - mn) / mx } else { 0.0 }, mx);
    let h = if mx == mn {
        0.0
    } else if mx == r {
        60.0 * (((g - b) / (mx - mn)).rem_euclid(6.0))
    } else if mx == g {
        60.0 * ((b - r) / (mx - mn) + 2.0)
    } else {
        60.0 * ((r - g) / (mx - mn) + 4.0)
    };
    let (s, v) = ((s * 1.1).min(0.8), v.clamp(0.42, 0.78));
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = v - c;
    let (r1, g1, b1) = match (h / 60.0) as i32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let to = |f: f64| ((f + m) * 255.0).round().clamp(0.0, 255.0) as u8;
    let out = Color::from_rgb_u8(to(r1), to(g1), to(b1));
    TONES.with(|t| {
        let mut t = t.borrow_mut();
        if t.len() >= 512 {
            t.clear();
        }
        t.insert(key.to_string(), out);
    });
    out
}

/// An avatar's frames, when it moves (none: it doesn't, or isn't here yet).
pub fn avatar_anim(key: &str) -> AvatarAnim {
    AVATARS
        .with(|a| {
            let mut a = a.try_borrow_mut().ok()?;
            let k = shared_key(key);
            if let Some(an) = a.anims.get(k).cloned() {
                a.touch(k);
                return Some(an);
            }
            // on screen again: its frames are fetched again, and it stands still until then
            if a.stopped.contains(k) {
                a.ask(key);
            }
            None
        })
        .unwrap_or_default()
}

fn avatar_in(ui: &AppWindow, account: &str, url: &str, picture: Option<core::media::Picture>, animation: Option<core::media::Animation>) {
    let key = avatar_key(account, url);
    let k = shared_key(&key).to_string();
    let bump = AVATARS.with(|a| {
        let mut a = a.borrow_mut();
        let Some(p) = picture else {
            a.miss(&k);
            return false;
        };
        a.asked.remove(&k);
        a.failed.remove(&k);
        a.stopped.remove(&k);
        if let Some(an) = animation {
            // the distinct frames (the even clock repeats some)
            let bytes = an.frames.iter().map(|f| f.rgba.len()).sum::<usize>() as i32;
            let (ms, frames) = anim_frames(&an);
            a.anims.insert(k.clone(), AvatarAnim { frames: mock::model(frames), ms: ms as i32, bytes });
        }
        a.pics.insert(k.clone(), to_image(&p));
        a.tick += 1;
        let t = a.tick;
        a.used.insert(k.clone(), t);
        a.trim(&k);
        !std::mem::replace(&mut a.bumping, true)
    });
    if bump {
        // a batch of them redraws once
        let weak = ui.as_weak();
        slint::Timer::single_shot(Duration::from_millis(120), move || {
            AVATARS.with(|a| {
                let mut a = a.borrow_mut();
                a.bumping = false;
                a.rev_ticks = [a.rev_ticks[1], a.tick];
            });
            if let Some(ui) = weak.upgrade() {
                let s = st(&ui);
                s.set_avatar_rev(s.get_avatar_rev().wrapping_add(1));
            }
        });
    }
}

/// An animation's frames on an even clock (a frame that shows longer is in it several times,
/// the same picture): the tick's length and the pictures.
pub fn anim_frames(a: &core::media::Animation) -> (u32, Vec<Image>) {
    let pics: Vec<Image> = a.frames.iter().map(to_image).collect();
    let (tick, order) = a.ticks();
    (tick, order.into_iter().filter_map(|i| pics.get(i).cloned()).collect())
}

pub fn to_image(p: &core::media::Picture) -> Image {
    let buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(&p.rgba, p.width, p.height);
    Image::from_rgba8(buf)
}

/// "1:05", "1:02:03"
fn duration_text(ms: u64) -> String {
    if ms == 0 {
        return String::new();
    }
    let s = ms / 1000;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

/// The size an attachment's picture takes in the timeline (the timeline narrows it further
/// when it's narrower).
fn fit(kind: MediaKind, w: u32, h: u32) -> (f32, f32) {
    if w == 0 || h == 0 {
        return if kind == MediaKind::Video { (480.0, 270.0) } else if kind == MediaKind::Sticker { (160.0, 160.0) } else { (400.0, 280.0) };
    }
    let (w, h) = (w as f32, h as f32);
    // up to 560 wide, and wider the wider its shape past 2:1 (a 4:1 banner 1120, at most
    // 1400), so a wide strip uses the room beside it instead of being a thin line
    let (max_w, max_h) = if kind == MediaKind::Sticker { (180.0, 180.0) } else { ((280.0 * w / h).clamp(560.0, 1400.0), 440.0) };
    // (a picture never larger than it is; a small video may be, its controls need the room)
    let s = (max_w / w).min(max_h / h).min(if kind == MediaKind::Video { 2.0 } else { 1.0 });
    // in its own shape (the box crops to fill): a tiny one at least 48 px along its longer
    // side, never a short side stretched to 48, which zoomed into a wide strip
    let s = s.max(48.0 / w.max(h)).min((max_w / w).min(max_h / h));
    (w * s, h * s)
}

thread_local! {
    static NET: RefCell<Option<Net>> = const { RefCell::new(None) };
}

fn with_net<R>(f: impl FnOnce(&mut Net) -> R) -> Option<R> {
    NET.with(|n| n.borrow_mut().as_mut().map(f))
}

pub fn with_profiles<R>(f: impl FnOnce(&mut crate::profiles::Profiles) -> R) -> Option<R> {
    with_net(|n| f(&mut n.profiles))
}

fn hash(s: &str) -> usize {
    s.bytes().fold(5381usize, |h, b| h.wrapping_mul(33) ^ b as usize)
}

/// Who reacted (`who`: user ids, one a line), as the open chat's member list knows them; one
/// it doesn't know goes by their address's name, the account itself by "You".
pub fn reactors(who: &str) -> Vec<crate::Reactor> {
    NET.with(|n| {
        // read only, and never while the backend has it (this runs as the UI draws)
        let n = n.try_borrow().ok();
        let net = n.as_ref().and_then(|n| n.as_ref());
        let open = net.and_then(|n| n.open.as_ref());
        let open = open.map(|o| (o.0.clone(), core::split_thread(&o.1).0.to_string()));
        let open = open.as_ref();
        let members = net.zip(open).and_then(|(n, o)| n.members.get(o));
        let me = net.zip(open).and_then(|(n, o)| n.accounts.iter().find(|a| a.id == o.0)).map(|a| a.handle.as_str());
        who.lines()
            .filter(|id| !id.is_empty())
            .map(|id| match members.and_then(|v| v.iter().find(|m| m.id == id)) {
                Some(m) => crate::Reactor {
                    name: if me == Some(id) { "You".into() } else { m.name.clone() },
                    avatar: m.avatar.clone(),
                    initials: m.initials.clone(),
                    color: m.color,
                },
                None => {
                    let name = id.trim_start_matches('@').split(':').next().unwrap_or(id).to_string();
                    crate::Reactor { initials: initials(&name), name: name.into(), avatar: "".into(), color: person_color(id) }
                }
            })
            .collect()
    })
}

/// Somebody a message in the open chat names, as its member list has them (for their picture);
/// one it doesn't know goes by the name.
pub fn named(id: &str, name: &str) -> crate::Reactor {
    NET.with(|n| {
        // (as `reactors`: this runs as the UI draws)
        let n = n.try_borrow().ok();
        let net = n.as_ref().and_then(|n| n.as_ref());
        let open = net.and_then(|n| n.open.as_ref()).map(|o| (o.0.clone(), core::split_thread(&o.1).0.to_string()));
        let member = net.zip(open).and_then(|(n, o)| n.members.get(&o)?.iter().find(|m| m.id == id));
        match member {
            Some(m) => crate::Reactor { name: m.name.clone(), avatar: m.avatar.clone(), initials: m.initials.clone(), color: m.color },
            None => crate::Reactor { name: name.into(), avatar: "".into(), initials: initials(name), color: person_color(id) },
        }
    })
}

/// Someone's colour, the same wherever they show. On Mumble an ID is the connection's, a new
/// one each time: their name stands for them there.
fn colour_of(id: &str, name: &str) -> Color {
    let connection = !id.starts_with('@') && id.contains('/');
    person_color(if connection { name } else { id })
}

pub(crate) fn person_color(id: &str) -> Color {
    c(PEOPLE_COLORS[hash(id) % PEOPLE_COLORS.len()])
}

pub(crate) fn initials(name: &str) -> SharedString {
    let mut words: Vec<&str> = name.split(|c: char| c.is_whitespace() || c == '-' || c == '_').filter(|w| !w.is_empty()).collect();
    // (an emoji may be several characters, the first of which is nothing by itself)
    if words.iter().any(|w| w.contains(char::is_alphanumeric)) {
        words.retain(|w| w.contains(char::is_alphanumeric));
    }
    let pick = |w: &str| w.trim_start_matches(['#', '@', '!']).chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default();
    match words.as_slice() {
        [] => "?".into(),
        [one] => pick(one).into(),
        [a, b, ..] => format!("{}{}", pick(a), pick(b)).into(),
    }
}

fn status_text(s: &core::Status) -> &'static str {
    match s {
        core::Status::Connected => "connected",
        core::Status::Connecting => "connecting",
        core::Status::Offline(_) => "offline",
    }
}

// ------------------------------------------------------------------ start

/// Starts the hub (and every saved account). Before the first profile is shown, so a real
/// profile, if there are accounts, is the one the app opens with.
pub fn start(app: &mut App) {
    if std::env::var_os("ZEUX_NO_BACKEND").is_some() {
        if app.profiles.is_empty() {
            app.profiles.push(empty_profile());
        }
        return;
    }
    let data = crate::prefs::config_dir();
    let connectors = connectors();
    let saved = data.as_ref().map(|d| connectors.iter().filter(|c| !crate::plugins::is_off(c.protocol())).map(|c| core::saved_accounts(d, c.protocol()).len()).sum::<usize>()).unwrap_or(0);
    let off = app.x.prefs.platforms_off.clone();
    zeux_voice::serve_calls();
    let hub = core::Hub::start(data, connectors, off, || {
        let _ = slint::invoke_from_event_loop(pump);
    });
    NET.with(|n| {
        *n.borrow_mut() = Some(Net {
            hub,
            accounts: vec![],
            servers: HashMap::new(),
            dms: HashMap::new(),
            invites: HashMap::new(),
            blocked: HashMap::new(),
            friends: HashMap::new(),
            invite_keys: Vec::new(),
            invites_busy: HashSet::new(),
            first_rooms: HashSet::new(),
            dm_keys: vec![],
            msgs: HashMap::new(),
            msgs_ts: HashMap::new(),
            read_to: HashMap::new(),
            news: HashMap::new(),
            news_asked: HashMap::new(),
            news_wanted: vec![],
            members: HashMap::new(),
            member_counts: HashMap::new(),
            groups: HashMap::new(),
            e2ee: HashMap::new(),
            open: None,
            older_asked: None,
            behind: None,
            refill: None,
            anew: false,
            jump: None,
            at_old: false,
            here: None,
            search: Default::default(),
            found_in: Vec::new(),
            indexes: HashMap::new(),
            reply_event: None,
            dialog: None,
            checks: Checks::default(),
            real: false,
            switch_on_login: false,
            found: None,
            pending_open: None,
            joinable: HashMap::new(),
            joining: HashSet::new(),
            pics: Pics::default(),
            pending: HashMap::new(),
            to_play: None,
            to_play_whole: None,
            avatar_after: HashMap::new(),
            viewer_avatar: None,
            voice: None,
            voice_server: None,
            voice_room: None,
            rings: vec![],
            talking: HashMap::new(),
            ptt_down: false,
            binder: None,
            room: None,
            profiles: crate::profiles::load(),
        })
    });
    // push-to-talk, binding its key, and the settings' mic meter
    VOICE_TIMER.with(|t| t.start(slint::TimerMode::Repeated, std::time::Duration::from_millis(20), voice_poll));
    if saved > 0 || !DEMO || app.profiles.is_empty() {
        let mut p = empty_profile();
        with_net(|n| {
            n.real = true;
            p.profile = profile_row(n, n.profiles.active);
        });
        app.profiles.insert(0, p);
    }
}

fn empty_profile() -> ProfileData {
    ProfileData {
        profile: Profile { name: crate::profiles::FIRST.into(), description: "Your accounts".into(), initials: "M".into(), color: c(0x56d8f5), accounts: 0 },
        accounts: vec![],
        workspaces: vec![
            WorkspaceData { kind: "home", name: "Home", servers: vec![] },
            WorkspaceData { kind: "matrix", name: "Matrix", servers: vec![] },
            WorkspaceData { kind: "mumble", name: "Mumble", servers: vec![] },
        ]
        .into_iter()
        .chain(plugins().iter().filter(|m| !m.part).map(|m| WorkspaceData { kind: core::wire::intern(&m.protocol), name: &m.name, servers: vec![] }))
        .collect(),
        dms: vec![],
        inbox: vec![],
        live: vec![],
        favorites: vec![],
        start: Target::Channel { ws: 1, server: 0, channel: 0 },
    }
}

/// Stops the network thread (the accounts' state is all on disk already).
pub fn shutdown() {
    let net = NET.with(|n| n.borrow_mut().take());
    drop(net);
}

/// Where an account's room is in the real profile: a DM or a server's channel.
pub fn target_of(app: &App, account: &str, room: &str) -> Option<Target> {
    if let Some(i) = with_net(|n| n.dm_keys.iter().position(|(a, r)| a == account && r == room)).flatten() {
        return Some(Target::Dm(i));
    }
    let p = app.profiles.first()?;
    p.workspaces.iter().enumerate().skip(1).find_map(|(ws, w)| {
        w.servers.iter().enumerate().find_map(|(server, sd)| {
            (sd.server.id.split(SEP).next() == Some(account))
                .then(|| sd.channels.iter().position(|c| c.id == room).map(|channel| Target::Channel { ws, server, channel }))
                .flatten()
        })
    })
}

// Your profiles (profiles.rs). Every account stays connected; the open profile's rooms and
// chats are built from its own accounts only, as the app's one real profile (`profiles[0]`).

/// One of them as the lists show it.
fn profile_row(n: &Net, i: usize) -> Profile {
    let Some(one) = n.profiles.list.get(i) else { return empty_profile().profile };
    let accounts: Vec<&AccountInfo> = n.accounts.iter().filter(|a| n.profiles.has(i, &a.id)).collect();
    let chats = |a: &AccountInfo| {
        let servers = n.servers.get(&a.id).into_iter().flatten().filter(|s| !n.profiles.hides(i, &format!("{}{SEP}{}", a.id, s.id)));
        let rooms = servers.flat_map(|s| &s.channels).filter(|c| c.unread && !c.muted && !room_hidden(n, i, &a.id, &c.id)).count();
        rooms + n.dms.get(&a.id).into_iter().flatten().filter(|d| d.unread > 0 && !d.muted).count()
    };
    let unread: usize = accounts.iter().map(|a| chats(a)).sum();
    // the one that shows everything is you: your own initials
    let name = match accounts.first() {
        Some(a) if one.accounts.is_none() && !a.display_name.is_empty() => &a.display_name,
        Some(a) if one.accounts.is_none() => &a.handle,
        _ => &one.name,
    };
    Profile {
        name: one.name.clone().into(),
        description: match unread {
            _ if accounts.is_empty() => "No accounts in it yet".into(),
            0 => "All read".into(),
            1 => "1 unread chat".into(),
            k => format!("{k} unread chats").into(),
        },
        initials: initials(name),
        color: c(ACCOUNT_COLORS[one.color % ACCOUNT_COLORS.len()]),
        accounts: accounts.len() as i32,
    }
}

/// How many of the profiles listed are yours (the demo's come after them).
pub fn own_profiles() -> usize {
    with_net(|n| if n.real { n.profiles.list.len() } else { 0 }).unwrap_or(0)
}

/// The lists of profiles, and which is open.
pub fn show_profiles(app: &App, ui: &AppWindow) {
    let own = own_profiles();
    let mut rows = with_net(|n| (0..own).map(|i| profile_row(n, i)).collect::<Vec<_>>()).unwrap_or_default();
    rows.extend(app.profiles.iter().skip(usize::from(own > 0)).map(|p| p.profile.clone()));
    let active = if own == 0 {
        app.p
    } else if app.p == 0 {
        with_net(|n| n.profiles.active).unwrap_or(0)
    } else {
        own + app.p - 1
    };
    let s = st(ui);
    // never past the end of the list, whichever is set first
    if s.get_active_profile() as usize >= rows.len() {
        s.set_active_profile(0);
    }
    s.set_profiles(crate::kept(s.get_profiles(), rows));
    s.set_active_profile(active as i32);
    s.set_own_profiles(own as i32);
    let own_rail = with_net(|n| n.profiles.list.get(n.profiles.active).is_some_and(|p| app.x.order.has_own(&p.name))).unwrap_or(false);
    s.set_own_rail(is_real(app) && own_rail);
    crate::status::show(ui);
    crate::status::tell(ui);
    let hidden = if is_real(app) { with_net(|n| hidden_servers(n).into_iter().map(|x| x.1).collect()).unwrap_or_default() } else { vec![] };
    s.set_hidden_servers(crate::kept(s.get_hidden_servers(), hidden));
}

/// The colours of a server without a picture, by its id.
fn server_colors(id: &str) -> (u32, u32) {
    SERVER_COLORS[hash(id) % SERVER_COLORS.len()]
}

/// A chat some profile shows. One that every profile hides (it, its server or its account)
/// notifies of nothing: there is nowhere to open it.
fn shown_somewhere(p: &crate::profiles::Profiles, account: &str, servers: &[core::ServerInfo], room: &str) -> bool {
    let server = servers.iter().find(|s| s.channels.iter().any(|c| c.id == room)).map_or("", |s| s.id.as_str());
    p.shown_elsewhere(account, &format!("{account}{SEP}{server}"), &format!("{account}{SEP}{room}")).is_some()
}

/// Whether profile `i` hides this room of an account.
fn room_hidden(n: &Net, i: usize, account: &str, room: &str) -> bool {
    n.profiles.hides(i, &format!("{account}{SEP}{room}"))
}

/// The servers the open profile hides, and the rooms of the others (their ids), of the
/// accounts it shows.
fn hidden_servers(n: &Net) -> Vec<(String, HiddenServer)> {
    let accounts = n.accounts.iter().filter(|a| n.profiles.here(&a.id));
    let servers = accounts.flat_map(|a| n.servers.get(&a.id).into_iter().flatten().map(move |s| (format!("{}{SEP}{}", a.id, s.id), a, s)));
    let mut v = Vec::new();
    for (id, a, s) in servers {
        let row = HiddenServer { name: s.name.clone().into(), account: a.handle.clone().into(), protocol: a.protocol.into(), avatar: avatar_key(&a.id, &s.avatar), initials: initials(&s.name), color: c(server_colors(&s.id).0) };
        if n.profiles.hides(n.profiles.active, &id) {
            v.push((id, row));
            continue;
        }
        for ch in s.channels.iter().filter(|ch| room_hidden(n, n.profiles.active, &a.id, &ch.id)) {
            v.push((format!("{}{SEP}{}", a.id, ch.id), HiddenServer { name: ch.name.clone().into(), account: format!("{} · {}", s.name, a.handle).into(), ..row.clone() }));
        }
    }
    v
}

/// A room's menu can hide it. Not a Mumble channel: its tree is one thing.
pub fn can_hide_room(app: &App, ws: usize, server: usize, channel: usize) -> bool {
    let sd = app.prof().workspaces.get(ws).and_then(|w| w.servers.get(server));
    can_hide(app) && sd.is_some_and(|sd| sd.server.protocol != "mumble" && sd.channels.get(channel).is_some_and(|c| c.kind != "category"))
}

/// The open profile stops showing a room of a server it shows.
pub fn hide_room(app: &mut App, ui: &AppWindow, ws: usize, server: usize, channel: usize) {
    let Some(sd) = app.prof().workspaces.get(ws).and_then(|w| w.servers.get(server)) else { return };
    let Some(ch) = sd.channels.get(channel) else { return };
    let Some(account) = sd.server.id.split(SEP).next() else { return };
    let (id, name) = (format!("{account}{SEP}{}", ch.id), ch.name.clone());
    let Some(profile) = with_net(|n| {
        n.profiles.hide_here(&id, true);
        crate::profiles::save(&n.profiles);
        n.profiles.list[n.profiles.active].name.clone()
    }) else {
        return;
    };
    rebuild(app, ui);
    toast(ui, &format!("{name} is hidden in {profile}. Settings → Accounts & profiles brings it back."));
}

/// A server's menu can hide it: on the real accounts, where there is somewhere else to see it.
pub fn can_hide(app: &App) -> bool {
    is_real(app) && own_profiles() > 1
}

/// The open profile stops showing a server; its account stays as it was, and so do the other
/// profiles.
pub fn hide_server(app: &mut App, ui: &AppWindow, ws: usize, server: usize) {
    let Some(sv) = app.prof().workspaces.get(ws).and_then(|w| w.servers.get(server)).map(|s| s.server.clone()) else { return };
    let Some(profile) = with_net(|n| {
        n.profiles.hide_here(&sv.id, true);
        crate::profiles::save(&n.profiles);
        n.profiles.list[n.profiles.active].name.clone()
    }) else {
        return;
    };
    rebuild(app, ui);
    toast(ui, &format!("{} is hidden in {profile}. Settings → Accounts & profiles brings it back.", sv.name));
}

/// Settings' list of hidden servers: the `i`th is shown again.
pub fn unhide_server(app: &mut App, ui: &AppWindow, i: usize) {
    with_net(|n| {
        if let Some((id, _)) = hidden_servers(n).into_iter().nth(i) {
            n.profiles.hide_here(&id, false);
            crate::profiles::save(&n.profiles);
        }
    });
    rebuild(app, ui);
}

/// A room the open profile hides, itself or with its server (a notification's): the profile
/// that shows it opens, or, when none does, this one shows it again.
pub fn go_to_hidden(app: &mut App, ui: &AppWindow, account: &str, room: &str) {
    let Some((id, own, to)) = with_net(|n| {
        let s = n.servers.get(account)?.iter().find(|s| s.channels.iter().any(|c| c.id == room))?;
        let id = format!("{account}{SEP}{}", s.id);
        let own = format!("{account}{SEP}{room}");
        (n.profiles.hides(n.profiles.active, &id) || n.profiles.hides(n.profiles.active, &own)).then(|| {
            let to = n.profiles.shown_elsewhere(account, &id, &own);
            (id, own, to)
        })
    })
    .flatten()
    .filter(|_| is_real(app)) else {
        return;
    };
    if let Some(i) = to {
        return open_profile(app, ui, i);
    }
    with_net(|n| {
        n.profiles.hide_here(&id, false);
        n.profiles.hide_here(&own, false);
        crate::profiles::save(&n.profiles);
    });
    rebuild(app, ui);
}

/// Settings' list of the accounts.
pub fn show_accounts(app: &App, ui: &AppWindow) {
    let rows = account_rows(app);
    st(ui).set_accounts_here(rows.iter().filter(|a| a.in_profile).count() as i32);
    crate::keep_rows(&app.accounts, rows);
}

/// Home's block of the accounts that wait for a sign-in.
fn show_signed_out(ui: &AppWindow) {
    let v = with_net(|n| accounts_here(n).into_iter().filter(|(_, a)| !a.off && signed_out(a)).map(|(i, a)| ui_account(i, a)).collect::<Vec<_>>());
    st(ui).set_signed_out(crate::kept(st(ui).get_signed_out(), v.unwrap_or_default()));
}

/// The accounts the open profile shows, in its order, each with its place in `Net::accounts`.
fn accounts_here(n: &Net) -> Vec<(usize, &AccountInfo)> {
    let mut v: Vec<_> = n.accounts.iter().enumerate().filter(|(_, a)| n.profiles.here(&a.id)).collect();
    v.sort_by_key(|(_, a)| n.profiles.place(&a.id));
    v
}

/// The account of a row of Settings' list.
pub fn account_at(app: &App, i: i32) -> Option<String> {
    app.accounts.row_data(usize::try_from(i).ok()?).map(|a| a.id.to_string()).filter(|id| !id.is_empty())
}

/// An account was dragged to another place in the open profile's list.
pub fn move_account(app: &mut App, ui: &AppWindow, from: i32, to: i32) {
    let (Ok(from), Ok(to)) = (usize::try_from(from), usize::try_from(to)) else { return };
    if !is_real(app) {
        return;
    }
    with_net(|n| {
        let shown = accounts_here(n).into_iter().map(|(_, a)| a.id.clone()).collect();
        n.profiles.move_here(shown, from, to);
        crate::profiles::save(&n.profiles);
    });
    rebuild(app, ui);
}

/// Every account: first those the open profile shows, in its order, then the others (Settings →
/// Accounts).
pub fn account_rows(app: &App) -> Vec<Account> {
    if !is_real(app) {
        return app.prof().accounts.clone();
    }
    with_net(|n| {
        let here = accounts_here(n).into_iter().map(|(i, a)| ui_account(i, a));
        let others = n.accounts.iter().enumerate().filter(|(_, a)| !n.profiles.here(&a.id));
        here.chain(others.map(|(i, a)| Account { in_profile: false, ..ui_account(i, a) })).collect()
    })
    .unwrap_or_default()
}

/// Opens one of your profiles.
pub fn open_profile(app: &mut App, ui: &AppWindow, i: usize) {
    let at = crate::places::now(app, ui);
    let was = with_net(|n| std::mem::replace(&mut n.profiles.active, i)).unwrap_or(0);
    if was == i && app.p == 0 {
        return;
    }
    with_net(|n| {
        // it opens where you leave it now
        if let Some(p) = n.profiles.list.get_mut(was).filter(|_| app.p == 0) {
            p.at = at;
        }
        crate::profiles::save(&n.profiles);
    });
    app.p = 0;
    profile_changed(app, ui);
}

/// The rail's order is the open profile's.
fn open_order(app: &mut App) {
    if let Some(name) = with_net(|n| n.profiles.list.get(n.profiles.active).map(|p| p.name.clone())).flatten() {
        app.x.order.open(&name);
    }
}

thread_local! {
    /// The rail as each Matrix account keeps it for your devices.
    static RAILS: RefCell<BTreeMap<String, crate::rail::Doc>> = const { RefCell::new(BTreeMap::new()) };
}

/// The servers' names for your other devices (`rail::key`), by their ids here.
pub fn rail_keys(ids: &[String]) -> Vec<(String, String)> {
    let handles: HashMap<String, String> = with_net(|n| n.accounts.iter().filter(|a| a.handle != a.id).map(|a| (a.id.clone(), a.handle.clone())).collect()).unwrap_or_default();
    ids.iter()
        .filter_map(|id| {
            let (account, server) = id.split_once(SEP)?;
            let protocol = account.split('/').next().unwrap_or("");
            Some((id.clone(), crate::rail::key(protocol, handles.get(account).map_or("", |h| h), server)))
        })
        .collect()
}

/// The rail here as your other devices get it.
fn rail_items(app: &App) -> Vec<crate::rail::DocItem> {
    let keys: HashMap<String, String> = rail_keys(&app.x.order.placed_here()).into_iter().collect();
    app.x.order.doc(&|id| keys.get(id).cloned().unwrap_or_default())
}

/// The newest rail your devices left with a Matrix account is this one's, and an account with an
/// older one gets it.
fn settle_rail(app: &mut App, ui: &AppWindow) {
    if !st(ui).get_tell_order() || !is_real(app) {
        return;
    }
    let newest = RAILS.with_borrow(|r| r.values().max_by_key(|d| d.time).cloned()).unwrap_or_default();
    if newest.time > app.x.order.told {
        crate::rail::keep_before();
        let mut ids = app.x.order.placed_here();
        for w in &app.prof().workspaces {
            for s in &w.servers {
                if !ids.iter().any(|i| *i == s.server.id.as_str()) {
                    ids.push(s.server.id.to_string());
                }
            }
        }
        app.x.order.adopt(&newest, &rail_keys(&ids));
        crate::rail::save(&app.x.order);
        features::refresh_rail(app, ui);
    }
    // never told by any device: a computer's is the one to start from (at 1, so that whatever was
    // really arranged is newer)
    let first = app.x.order.told == 0;
    if first {
        if cfg!(target_os = "android") || app.x.order.placed_here().is_empty() {
            return;
        }
        app.x.order.told = 1;
        crate::rail::save(&app.x.order);
    }
    let on = with_net(|n| n.accounts.iter().filter(|a| a.protocol == "matrix" && a.status == core::Status::Connected).map(|a| a.id.clone()).collect::<Vec<_>>()).unwrap_or_default();
    let doc = crate::rail::Doc { time: app.x.order.told, items: rail_items(app) };
    for a in on {
        let old = RAILS.with_borrow(|r| r.get(&a).is_some_and(|d| d.time < doc.time));
        if let Some(text) = serde_json::to_string(&doc).ok().filter(|_| old) {
            RAILS.with_borrow_mut(|r| r.insert(a.clone(), doc.clone()));
            account_cmd(&a, AccountCommand::TellRail { doc: text, first: doc.time == 1 });
        }
    }
}

/// The setting was turned on: what your devices share already counts, not what's here.
pub fn share_order_changed(app: &mut App, ui: &AppWindow) {
    if st(ui).get_tell_order() && RAILS.with_borrow(|r| r.values().any(|d| d.time > 0)) {
        app.x.order.told = 0;
    }
    settle_rail(app, ui);
}

/// The rail was arranged: your other devices are told, and the Matrix accounts' other clients, if
/// that's on. A little later, as one move often follows another.
pub fn tell_order_soon(ui: &AppWindow) {
    thread_local! {
        static TELL: slint::Timer = slint::Timer::default();
    }
    if !st(ui).get_tell_order() {
        return TELL.with(|t| t.stop());
    }
    TELL.with(|t| t.start(slint::TimerMode::SingleShot, std::time::Duration::from_secs(2), || with_app(tell_order)));
}

fn tell_order(app: &mut App, ui: &AppWindow) {
    use crate::rail::Suggested;
    let items = rail_items(app);
    if RAILS.with_borrow(|r| r.values().max_by_key(|d| d.time).map_or(app.x.order.told > 0, |d| d.items != items)) {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
        app.x.order.told = now.max(app.x.order.told + 1);
        crate::rail::save(&app.x.order);
        settle_rail(app, ui);
    }
    let accounts = with_net(|n| n.accounts.iter().filter(|a| a.protocol == "matrix" && a.status == core::Status::Connected).map(|a| a.id.clone()).collect::<Vec<_>>()).unwrap_or_default();
    for a in accounts {
        let items: Vec<core::OrderItem> = app
            .x
            .order
            .of_account(&format!("{a}{SEP}"))
            .into_iter()
            .map(|s| match s {
                Suggested::Server(s) => core::OrderItem::Server(s),
                Suggested::Folder { name, servers } => core::OrderItem::Folder { name, servers },
            })
            .collect();
        if !items.is_empty() {
            account_cmd(&a, AccountCommand::TellOrder { items });
        }
    }
}

/// The open profile's rail is arranged by itself from now on, or as the others' are.
pub fn own_order(app: &mut App, ui: &AppWindow, on: bool) {
    let Some(name) = with_net(|n| n.profiles.list.get(n.profiles.active).map(|p| p.name.clone())).flatten().filter(|_| is_real(app)) else { return };
    app.x.order.set_own(&name, on);
    crate::rail::save(&app.x.order);
    rebuild(app, ui);
    show_profiles(app, ui);
}

/// The open profile is another one.
fn profile_changed(app: &mut App, ui: &AppWindow) {
    open_order(app);
    app.ws = 0;
    app.dm = None;
    st(ui).set_home_page("overview".into());
    app.last_server.clear();
    if let Some(p) = with_net(|n| build(n, app.profiles.first(), &app.x.order)) {
        app.profiles[0] = p;
    }
    crate::fill_profile(app, ui);
    let at = with_net(|n| n.profiles.list.get(n.profiles.active).and_then(|p| p.at.clone())).flatten();
    if !at.is_some_and(|at| crate::places::go(app, ui, &at)) {
        select_workspace(app, ui, 0);
    }
    show_me(app, ui);
    show_invites(app, ui);
    crate::menus::show_notify(app, ui);
}

/// "New profile": its name, then it opens, and Settings' list says which accounts it shows.
pub fn new_profile(ui: &AppWindow) {
    if own_profiles() == 0 {
        return toast(ui, "These are demo profiles: add a real account first.");
    }
    let a = crate::features::Ask {
        title: "New profile",
        body: "It shows only the accounts you put in it. All of them stay connected, whichever profile is open.",
        placeholder: "Work, Bots, Games…",
        action: "Create",
        ..Default::default()
    };
    crate::features::ask(ui, a, |app, ui, name| match with_net(|n| n.profiles.add(name)) {
        Some(Ok(i)) => {
            open_profile(app, ui, i);
            toast(ui, "Now add accounts to it from the list below");
        }
        Some(Err(why)) => toast(ui, &why),
        None => {}
    });
}

pub fn rename_profile(ui: &AppWindow, i: usize) {
    let Some(name) = with_net(|n| n.profiles.list.get(i).map(|p| p.name.clone())).flatten() else { return };
    let a = crate::features::Ask { title: "Rename profile", text: &name, action: "Rename", ..Default::default() };
    crate::features::ask(ui, a, move |app, ui, name| match with_net(|n| n.profiles.rename(i, name)) {
        Some(Ok(old)) => {
            let name = with_net(|n| {
                crate::profiles::save(&n.profiles);
                n.profiles.list[i].name.clone()
            })
            .unwrap_or_default();
            // what it showed is kept by its name
            if let Some(shown) = app.x.prefs.shown.remove(&old) {
                app.x.prefs.shown.insert(name.clone(), shown);
            }
            if app.p == 0 && with_net(|n| n.profiles.active) == Some(i) {
                app.profiles[0].profile.name = name.as_str().into();
            }
            crate::later::renamed(&old, &name);
            app.x.order.profile_named(&old, with_net(|n| n.profiles.list[i].name.clone()).as_deref());
            open_order(app);
            crate::rail::save(&app.x.order);
            crate::features::store_prefs(app, ui);
            show_profiles(app, ui);
        }
        Some(Err(why)) => toast(ui, &why),
        None => {}
    });
}

pub fn delete_profile(ui: &AppWindow, i: usize) {
    let Some(name) = with_net(|n| n.profiles.list.get(i).map(|p| p.name.clone())).flatten() else { return };
    let title = format!("Delete the profile {name}?");
    let a = crate::features::Ask { title: &title, body: "Its accounts stay signed in: they're still in Settings, to put in another profile.", action: "Delete", confirm: true, danger: true, ..Default::default() };
    crate::features::ask(ui, a, move |app, ui, _| {
        let Some((open, gone)) = with_net(|n| {
            let open = n.profiles.active == i;
            let gone = n.profiles.remove(i)?;
            crate::profiles::save(&n.profiles);
            Some((open, gone))
        })
        .flatten() else {
            return;
        };
        app.x.order.profile_named(&gone.name, None);
        open_order(app);
        crate::rail::save(&app.x.order);
        if open && app.p == 0 {
            profile_changed(app, ui);
        }
        app.x.prefs.shown.remove(&gone.name);
        crate::features::store_prefs(app, ui);
        show_profiles(app, ui);
    });
}

/// An account goes into the open profile, or out of it.
pub fn account_here(app: &mut App, ui: &AppWindow, account: &str, on: bool) {
    if !is_real(app) {
        return;
    }
    with_net(|n| {
        let all: Vec<String> = n.accounts.iter().map(|a| a.id.clone()).collect();
        n.profiles.set_here(account, on, &all);
        crate::profiles::save(&n.profiles);
    });
    rebuild(app, ui);
    show_invites(app, ui);
}

/// Opens the profile that has this account, when the open one doesn't (a notification's chat).
pub fn go_to_account(app: &mut App, ui: &AppWindow, account: &str) {
    if let Some(i) = with_net(|n| n.profiles.elsewhere(account)).flatten().filter(|_| is_real(app)) {
        open_profile(app, ui, i);
    }
}

/// The protocols built into Zeux, then the plugins'.
fn connectors() -> Vec<Box<dyn core::Connector>> {
    let data = crate::prefs::config_dir();
    let mut all = crate::platforms::connectors(data.as_deref());
    if let Some(data) = data {
        all.extend(plugins().iter().map(|m| connector(m, &data)));
    }
    all
}

/// The parts there are: what plugins share.
static PARTS: LazyLock<Arc<core::parts::Parts>> = LazyLock::new(Arc::default);

fn connector(m: &Manifest, data: &Path) -> Box<dyn core::Connector> {
    #[cfg(target_os = "android")]
    if let Some(c) = crate::platforms::inside(m) {
        return c;
    }
    match m.part {
        true => PARTS.add(m.plugin(data)),
        false => Box::new(core::process::ProcessConnector::new(m.plugin(data)).with(&PARTS)),
    }
}

/// What a plugin has to do with parts.
#[derive(Default)]
pub struct Shares {
    /// It's one itself: the names of the platforms that need it.
    pub part_of: Option<Vec<&'static str>>,
    /// What it needs that isn't there.
    pub missing: Option<&'static str>,
}

pub fn shares(protocol: &str) -> Shares {
    let Some(m) = plugin(protocol) else { return Shares::default() };
    let needs = |m: &Manifest, part: &str| m.needs.iter().any(|n| n == part);
    Shares {
        part_of: m.part.then(|| plugins().iter().filter(|p| needs(p, protocol)).map(|p| p.name.as_str()).collect()),
        missing: m.needs.iter().find(|n| !plugin(n).is_some_and(|p| p.part)).map(|n| n.as_str()),
    }
}

/// The plugins that come with Zeux (`default-members` in Cargo.toml: built with it).
const BUNDLED: [core::manifest::Bundled; 3] = [
    core::manifest::Bundled { manifest: include_str!("../crates/zeux-irc/plugin.toml"), icon: include_str!("../crates/zeux-irc/icon.svg") },
    core::manifest::Bundled { manifest: include_str!("../crates/zeux-stoat/plugin.toml"), icon: include_str!("../crates/zeux-stoat/icon.svg") },
    core::manifest::Bundled { manifest: include_str!("../crates/zeux-fluxer/plugin.toml"), icon: include_str!("../crates/zeux-fluxer/icon.svg") },
];

type Found = (Vec<Manifest>, Vec<(PathBuf, String)>);

/// What [`found`] says. (Kept for good, each one there was: a new one is rare, and small.)
static FOUND: RwLock<Option<&'static Found>> = RwLock::new(None);

/// The protocol plugins in Zeux's folder (`plugins/`) and those that come with it, and those
/// that can't be used, with why.
fn found() -> &'static Found {
    if let Some(f) = *FOUND.read().unwrap() {
        return f;
    }
    // (Android runs no programs from an app's folder: only what comes with Zeux)
    #[cfg(target_os = "android")]
    let all: Found = (core::manifest::built_in(&BUNDLED), Vec::new());
    #[cfg(not(target_os = "android"))]
    let mut all = crate::prefs::config_dir().map(|d| core::manifest::find(&d)).unwrap_or_default();
    #[cfg(not(target_os = "android"))]
    if let Some(beside) = std::env::current_exe().ok().as_deref().and_then(|p| p.parent()) {
        all.0.extend(core::manifest::bundled(&BUNDLED, beside, &all.0));
    }
    for (dir, why) in &all.1 {
        eprintln!("zeux: the plugin in {} can't be used: {why}", dir.display());
    }
    *FOUND.write().unwrap().insert(Box::leak(Box::new(all)))
}

fn plugins() -> &'static [Manifest] {
    &found().0
}

pub fn unusable() -> &'static [(PathBuf, String)] {
    &found().1
}

/// The plugins put in Zeux's folder since it started work from now on. One it had goes on as it
/// was: what changed in it, or that it's gone, counts from the next start.
pub fn find_new_plugins(app: &mut App, ui: &AppWindow) {
    let Some(data) = crate::prefs::config_dir().filter(|_| !DEMO && cfg!(not(target_os = "android"))) else { return };
    let (had, had_bad) = found();
    let (now, bad) = core::manifest::find(&data);
    let new: Vec<Manifest> = now.into_iter().filter(|m| m.is_whole() && !had.iter().any(|h| h.protocol == m.protocol)).collect();
    if new.is_empty() && bad == *had_bad {
        return;
    }
    let all: Vec<Manifest> = had.iter().chain(&new).cloned().collect();
    *FOUND.write().unwrap() = Some(Box::leak(Box::new((all, bad))));
    let more: Vec<_> = new.iter().map(|m| connector(m, &data)).collect();
    if !more.is_empty() {
        let known: Vec<Known> = known().iter().cloned().chain(more.iter().map(|c| known_of(c.as_ref()))).collect();
        *KNOWN.write().unwrap() = Box::leak(known.into_boxed_slice());
    }
    show_platforms(ui);
    for c in more {
        with_net(|n| n.hub.add(c));
    }
    rebuild(app, ui);
}

/// Every platform there is: its protocol, version ("": it's Zeux's own), what it can do, and
/// whether it runs as a program of its own.
pub fn platforms() -> Vec<(&'static str, &'static str, core::Capabilities, bool)> {
    known().iter().map(|(p, c, apart)| (*p, plugin(p).map_or("", |m| if m.version.is_empty() { "unknown" } else { &m.version }), c.clone(), *apart)).collect()
}

/// The protocol of each account there is.
pub fn account_protocols() -> Vec<&'static str> {
    with_net(|n| n.accounts.iter().map(|a| a.protocol).collect()).unwrap_or_default()
}

pub fn platform_change(protocol: &str, change: core::PlatformChange) {
    send(Command::Platform { protocol: protocol.to_string(), change });
}

/// Settings → Plugins: a platform goes on or off. Off: its accounts leave the app, but stay
/// signed in and in their profiles.
pub fn platform_power(app: &mut App, ui: &AppWindow, protocol: &str, on: bool) {
    show_login_platforms(ui);
    if on {
        platform_change(protocol, core::PlatformChange::On);
        return;
    }
    let of = |id: &str| id.split('/').next() == Some(protocol);
    if with_net(|n| n.voice.as_deref().is_some_and(of)).unwrap_or(false) {
        leave_voice(ui);
    }
    // (a sign-in under way)
    let s = st(ui);
    if s.get_login_busy() && s.get_add_account_protocol() == protocol {
        cancel_login();
    }
    platform_change(protocol, core::PlatformChange::Off);
    let ids: Vec<String> = with_net(|n| n.accounts.iter().filter(|a| of(&a.id)).map(|a| a.id.clone()).collect()).unwrap_or_default();
    for id in &ids {
        drop_account(ui, id);
    }
    if !ids.is_empty() {
        rebuild(app, ui);
        show_invites(app, ui);
        features::refresh_friends(app, ui);
    }
}

pub fn plugin(protocol: &str) -> Option<&'static Manifest> {
    plugins().iter().find(|m| m.protocol == protocol)
}

/// The plugins' names, colours and icons for the UI, and their place in the add-account dialog.
pub fn show_platforms(ui: &AppWindow) {
    let t = ui.global::<crate::Theme>();
    t.on_platform_name(|p| plugin(&p).map_or(p.clone(), |m| m.name.as_str().into()));
    t.on_platform_color(|p| plugin(&p).and_then(|m| m.rgb()).map_or_else(|| person_color(&p), c));
    let icons: HashMap<&str, slint::Image> = plugins()
        .iter()
        .filter_map(|m| {
            if !m.icon_svg.is_empty() {
                return slint::Image::load_from_svg_data(m.icon_svg.as_bytes()).ok().map(|i| (m.protocol.as_str(), i));
            }
            let path = m.icon_path()?;
            match slint::Image::load_from_path(&path) {
                Ok(i) => Some((m.protocol.as_str(), i)),
                Err(_) => {
                    eprintln!("zeux: can't read {}", path.display());
                    None
                }
            }
        })
        .collect();
    t.on_platform_icon(move |p| icons.get(p.as_str()).cloned().unwrap_or_default());
    show_login_platforms(ui);
}

/// The platforms you can add an account on: the ones that are on.
fn show_login_platforms(ui: &AppWindow) {
    let all = ["matrix", "mumble"].into_iter().chain(plugins().iter().filter(|m| !m.part).map(|m| m.protocol.as_str()));
    st(ui).set_login_platforms(model(all.filter(|p| !crate::plugins::is_off(p)).map(SharedString::from).collect()));
}

/// What a protocol can do, as its connector says (nothing, for one Zeux doesn't have), and as far
/// as the user lets it. The demo's servers go by it too.
pub fn caps(protocol: &str) -> core::Capabilities {
    let c = known().iter().find(|(p, ..)| *p == protocol).map(|(_, c, _)| c.clone()).unwrap_or_default();
    if c.reads_first && !core::discord_writing() { c.only_read() } else { c }
}

/// A connector's protocol, what it can do, and whether it runs as a program of its own.
type Known = (&'static str, core::Capabilities, bool);

fn known_of(c: &dyn core::Connector) -> Known {
    (c.protocol(), c.capabilities(), c.apart())
}

/// What [`known`] says (kept for good, as [`FOUND`]).
static KNOWN: RwLock<&'static [Known]> = RwLock::new(&[]);

/// Every connector there is.
fn known() -> &'static [Known] {
    let k = *KNOWN.read().unwrap();
    if !k.is_empty() {
        return k;
    }
    let mut all: Vec<Known> = connectors().iter().map(|c| known_of(c.as_ref())).collect();
    if cfg!(feature = "demo") {
        all.push(("discord", demo_discord(), false));
    }
    let all: &'static [Known] = Box::leak(all.into_boxed_slice());
    *KNOWN.write().unwrap() = all;
    all
}

/// The demo's made-up Discord (the real one is a plugin, docs/PLAN.md §9.2).
fn demo_discord() -> core::Capabilities {
    core::Capabilities {
        name: "Discord".into(),
        reactions: true,
        replies: true,
        edits: true,
        redactions: true,
        pins: true,
        threads: true,
        forward: true,
        markdown: true,
        spoilers: true,
        mentions_only: true,
        profile: true,
        ..Default::default()
    }
}

/// What the open chat's protocol can do.
pub fn chat_caps(ui: &AppWindow) -> core::Capabilities {
    caps(&st(ui).get_server_protocol())
}

/// The open profile is the real one.
pub fn is_real(app: &App) -> bool {
    app.p == 0 && with_net(|n| n.real).unwrap_or(false)
}

fn send(cmd: Command) {
    with_net(|n| n.hub.send(cmd));
}

pub fn account_cmd(account: &str, cmd: AccountCommand) {
    send(Command::Account { account: account.to_string(), cmd });
}

// ------------------------------------------------------------------ events

/// Takes what the hub has queued and applies it.
pub fn pump() {
    let events = with_net(|n| n.hub.drain()).unwrap_or_default();
    if events.is_empty() {
        return;
    }
    // a callback still holds the app (a nested event loop, e.g. a file dialog): later
    let busy = APP.with(|a| a.try_borrow_mut().is_err());
    if busy {
        // put them back by applying them a moment later
        let ev = RefCell::new(Some(events));
        Timer::single_shot(Duration::from_millis(30), move || {
            if let Some(events) = ev.take() {
                with_app(|app, ui| apply_all(app, ui, events));
            }
        });
        return;
    }
    with_app(|app, ui| apply_all(app, ui, events));
}

/// Takes an account out of the app (its folder is another matter).
fn drop_account(ui: &AppWindow, id: &str) {
    call_over(ui, id);
    with_net(|n| {
        n.accounts.retain(|a| a.id != id);
        n.servers.remove(id);
        n.dms.remove(id);
        n.invites.remove(id);
        n.friends.remove(id);
        n.talking.remove(id);
        n.rings.retain(|k| k.0 != id);
        n.indexes.remove(id);
        n.msgs.retain(|k, _| k.0 != id);
        n.msgs_ts.retain(|k, _| k.0 != id);
        n.read_to.retain(|k, _| k.0 != id);
        n.news.retain(|k, _| k.0 != id);
        n.news_asked.retain(|k, _| k.0 != id);
        n.checks.forget(id);
        if n.dialog.as_deref() == Some(id) {
            n.dialog = None;
        }
    });
    show_checks(ui, false);
    if st(ui).get_account_shown().handle.is_empty() || st(ui).get_show_account() {
        st(ui).set_show_account(false);
    }
}

/// Said by an account of a platform that was turned off, before it stopped.
fn from_off(e: &Event) -> bool {
    let account = match e {
        Event::Account(a) => &a.id,
        Event::Servers { account, .. }
        | Event::Friends { account, .. }
        | Event::Invites { account, .. }
        | Event::SearchIndex { account, .. }
        | Event::Talking { account, .. }
        | Event::Ring { account, .. }
        | Event::Video { account, .. }
        | Event::Notice { account, .. } => account,
        _ => return false,
    };
    crate::plugins::is_off(account.split('/').next().unwrap_or(""))
}

fn apply_all(app: &mut App, ui: &AppWindow, events: Vec<Event>) {
    BY_ACCOUNTS.set(true);
    apply_events(app, ui, events);
    BY_ACCOUNTS.set(false);
}

thread_local! {
    /// What changes now is an account's doing, not yours.
    static BY_ACCOUNTS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Another chat is open. If that was you, the one from before a crash isn't wanted any more.
pub fn chat_opened() {
    if !BY_ACCOUNTS.get() {
        crate::back::elsewhere();
    }
}

fn apply_events(app: &mut App, ui: &AppWindow, events: Vec<Event>) {
    let mut rebuild_needed = false;
    for e in events {
        if from_off(&e) {
            continue;
        }
        match e {
            // (it's signed out in a moment)
            Event::Account(info) if given_up(&info.id) => {}
            Event::Account(info) => {
                // (said once, when it happens: at a start too)
                let before = with_net(|n| n.accounts.iter().any(|a| a.id == info.id && signed_out(a))).unwrap_or(false);
                if signed_out(&info) && !before {
                    toast(ui, &format!("{} was signed out by its server (Settings → Accounts)", info.handle));
                }
                with_net(|n| match n.accounts.iter_mut().find(|a| a.id == info.id) {
                    Some(a) => *a = info,
                    None => n.accounts.push(info),
                });
                rebuild_needed = true;
            }
            Event::AccountGone(id) => {
                if let Some(error) = SIGN_IN.with_borrow_mut(|l| l.gone(&id)) {
                    login_failed(&st(ui), id.split('/').next().unwrap_or(""), &error);
                }
                with_net(|n| {
                    n.profiles.forget(&id);
                    crate::profiles::save(&n.profiles);
                });
                drop_account(ui, &id);
                rebuild_needed = true;
            }
            Event::LoginFailed { protocol, error } => {
                if let Some(error) = SIGN_IN.with_borrow_mut(|l| l.failed(protocol, error)) {
                    login_failed(&st(ui), protocol, &error);
                }
            }
            Event::LoginStarted { account } => {
                if SIGN_IN.with_borrow_mut(|l| l.started(&account)) {
                    send(Command::Account { account, cmd: AccountCommand::Logout });
                }
            }
            // a plugin's steps (a QR code, a code to enter), for the add-account dialog
            Event::LoginProgress { account, protocol, step } => {
                if !given_up(&account) {
                    login_step(&st(ui), protocol, step);
                }
            }
            // (it got through just before it was told to stop)
            Event::LoggedIn { account } if given_up(&account) => {}
            Event::LoggedIn { account } => {
                let s = st(ui);
                SIGN_IN.with_borrow_mut(|l| l.done());
                login_over(&s);
                s.set_login_error("".into());
                // what was typed (a password) isn't kept
                s.set_login_fields(Default::default());
                // signed in from this profile: it shows it
                with_net(|n| {
                    if !n.profiles.here(&account) {
                        n.profiles.set_here(&account, true, &[]);
                        crate::profiles::save(&n.profiles);
                    }
                });
                rebuild_needed = true;
                // a new Mumble identity: on to adding a server to it
                let mumble = account
                    .starts_with("mumble/")
                    .then(|| with_net(|n| n.accounts.iter().find(|a| a.id == account).map(|a| a.handle.clone())).flatten().unwrap_or_else(|| "your new identity".into()));
                match mumble {
                    Some(handle) => {
                        s.set_add_server_name(handle.into());
                        s.set_add_server_for(account.into());
                    }
                    None => s.set_show_add_account(false),
                }
            }
            Event::Servers { account, mut servers, mut dms } => {
                // what's new since its last list: a notification (nor from an account whose
                // kind is turned off), out at once, or (its text not caught up yet) a moment
                // later (`notes_out`)
                let focused = ui.global::<crate::Theme>().get_focused();
                let on = |p: &str| match p {
                    "matrix" => st(ui).get_notify_matrix(),
                    "mumble" => st(ui).get_notify_mumble(),
                    _ => true,
                };
                let notes = with_net(|n| {
                    let protocol = n.accounts.iter().find(|a| a.id == account).map(|a| a.protocol).unwrap_or("");
                    if !on(protocol) {
                        return vec![];
                    }
                    // (a first list isn't news, however many pieces it comes in)
                    let old = n.servers.get(&account).zip(n.dms.get(&account)).filter(|_| !n.first_rooms.contains(&account)).map(|(s, d)| (s.as_slice(), d.as_slice()));
                    let o = crate::notify::Opts { text: st(ui).get_notify_text(), first_only: st(ui).get_notify_first() };
                    let mut notes = crate::notify::changes(old, &servers, &dms, o);
                    let words = crate::notify::words_of(&st(ui).get_notify_words());
                    let more = crate::notify::with_words(old.map(|o| o.0), &servers, &words, o.text, &notes);
                    notes.extend(more);
                    notes.retain(|x| shown_somewhere(&n.profiles, &account, &servers, &x.room));
                    notes
                })
                .unwrap_or_default();
                let mut notes = notes;
                for n in notes.iter_mut() {
                    n.account = account.clone();
                }
                notes_in(ui, notes);
                with_net(|n| {
                    // the chat on screen is read, whatever the server's count says (its receipt
                    // may still be on the way); not with Zeux in the background, where it
                    // isn't read
                    if let Some((_, room)) = n.open.as_ref().filter(|(a, _)| *a == account && focused) {
                        for ch in servers.iter_mut().flat_map(|s| s.channels.iter_mut()).filter(|c| c.id == *room) {
                            ch.unread = false;
                            ch.mentions = 0;
                        }
                        for d in dms.iter_mut().filter(|d| d.room == *room) {
                            d.unread = 0;
                            d.mentions = 0;
                        }
                    }
                    // (nothing new in them: an account says all of it for the least change, and
                    // what changed may not be shown anywhere)
                    if n.servers.get(&account) == Some(&servers) && n.dms.get(&account) == Some(&dms) {
                        return;
                    }
                    n.servers.insert(account.clone(), servers);
                    n.dms.insert(account, dms);
                    rebuild_needed = true;
                });
            }
            Event::Friends { account, friends } => {
                with_net(|n| n.friends.insert(account, friends));
                crate::features::refresh_friends(app, ui);
            }
            Event::Invites { account, invites } => {
                with_net(|n| {
                    // the account's list is new: what was being answered is done, or failed
                    n.invites_busy.retain(|k| k.0 != account);
                    n.invites.insert(account, invites);
                });
                show_invites(app, ui);
            }
            Event::FirstRooms { account, coming } => {
                with_net(|n| if coming { n.first_rooms.insert(account) } else { n.first_rooms.remove(&account) });
            }
            Event::ServerOrder { account, items } => {
                if rebuild_needed {
                    rebuild(app, ui);
                    rebuild_needed = false;
                }
                features::suggest_order(app, ui, &account, &items);
            }
            Event::RailOrder { account, doc } => {
                if rebuild_needed {
                    rebuild(app, ui);
                    rebuild_needed = false;
                }
                RAILS.with_borrow_mut(|r| r.insert(account, serde_json::from_str(&doc).unwrap_or_default()));
                settle_rail(app, ui);
            }
            Event::Timeline { account, room, messages, at_start } => {
                if rebuild_needed {
                    rebuild(app, ui);
                    rebuild_needed = false;
                }
                if behind(app, ui, &account, &room, &messages, at_start) {
                    continue;
                }
                timeline(app, ui, &account, &room, &messages, at_start);
                if open_key(app).is_some_and(|k| k.0 == account && k.1 == room) {
                    st(ui).set_history_start(at_start);
                    with_net(|n| n.older_asked = None);
                    refill_on(app, ui);
                    jump_on(app, ui);
                    look_here(app, ui);
                }
            }
            Event::Members { account, room, members, groups, many } => {
                with_net(|n| n.groups.insert((account.clone(), room.clone()), groups));
                members_in(app, ui, &account, &room, members, many)
            }
            Event::Pins { account, room, messages, loading } => {
                if open_key(app).is_some_and(|k| k.0 == account && k.1 == room) && !st(ui).get_pins_edits() && !st(ui).get_pins_saved() {
                    let s = st(ui);
                    let mut rows = with_net(|n| to_messages(&account, &messages, &mut n.pics)).unwrap_or_default();
                    for (r, m) in rows.iter_mut().zip(&messages) {
                        r.time = format!("{} at {}", core::time::day_label(m.ts_ms), core::time::clock(m.ts_ms)).into();
                    }
                    app.fill_images(&mut rows);
                    fill_pictures(&mut rows);
                    s.set_pins(model(rows));
                    s.set_pins_loading(loading);
                }
            }
            Event::Edits { account, room, messages } => {
                let s = st(ui);
                if open_key(app).is_some_and(|k| k.0 == account && k.1 == room) && s.get_show_pins() && s.get_pins_edits() {
                    let mut rows = with_net(|n| to_messages(&account, &messages, &mut n.pics)).unwrap_or_default();
                    for (r, m) in rows.iter_mut().zip(&messages) {
                        r.time = format!("{} at {}", core::time::day_label(m.ts_ms), core::time::clock(m.ts_ms)).into();
                    }
                    app.fill_images(&mut rows);
                    fill_pictures(&mut rows);
                    s.set_pins(model(rows));
                    s.set_pins_loading(false);
                }
            }
            Event::Found { account, room, id, messages, rooms, note, more, done } => {
                let s = st(ui);
                let wanted = with_net(|n| n.search.0 == id).unwrap_or(false);
                let here = open_key(app).is_some_and(|k| k.0 == account && (k.1 == room || room.is_empty()));
                if !wanted || !s.get_show_pins() || !here {
                    continue;
                }
                let mut rows = with_net(|n| {
                    n.search.2 = more.clone();
                    n.found_in.extend(rooms.iter().cloned());
                    to_messages(&account, &messages, &mut n.pics)
                })
                .unwrap_or_default();
                for (r, m) in rows.iter_mut().zip(&messages) {
                    r.time = format!("{} at {}", core::time::day_label(m.ts_ms), core::time::clock(m.ts_ms)).into();
                }
                for ((r, m), room) in rows.iter_mut().zip(&messages).zip(&rooms) {
                    let chat = with_net(|n| room_name(n, &account, room)).unwrap_or_default();
                    r.time = format!("{chat} · {}", core::time::brief(m.ts_ms)).into();
                }
                app.fill_images(&mut rows);
                fill_pictures(&mut rows);
                let rows: Vec<Message> = s.get_pins().iter().chain(rows).collect();
                s.set_pins(model(rows));
                s.set_pins_loading(!done);
                s.set_found_note(note.into());
                s.set_found_more(!more.is_empty());
            }
            Event::SearchIndex { account, state } => {
                let all = with_net(|n| {
                    n.indexes.insert(account, state);
                    n.indexes.retain(|a, _| n.accounts.iter().any(|x| x.id == *a));
                    n.indexes.values().copied().collect::<Vec<_>>()
                });
                let all = all.unwrap_or_default();
                let s = st(ui);
                s.set_index_kept(all.iter().any(|i| i.messages > 0));
                s.set_index_note(index_note(&all).into());
            }
            Event::AtLatest { account, room } => {
                if with_net(|n| n.at_old).unwrap_or(false) && open_key(app).is_some_and(|k| k.0 == account && k.1 == room) {
                    back_to_latest(app, ui);
                }
            }
            Event::News { account, room, messages } => {
                rebuild_needed |= with_net(|n| {
                    let msgs = light(&to_messages(&account, &messages, &mut n.pics));
                    let key = (account, room);
                    // (none: the chat has been read since)
                    let Some(at) = n.news_asked.get(&key).copied() else { return false };
                    n.news.insert(key, (at, msgs));
                    true
                })
                .unwrap_or(false);
            }
            Event::Watched { account, messages, .. } => {
                let mut rows = with_net(|n| to_messages(&account, &messages, &mut n.pics)).unwrap_or_default();
                fill_pictures(&mut rows);
                if crate::notify::watched(ui, &account, rows) {
                    crate::features::refresh_home(app, ui);
                }
            }
            Event::Dated { account, room, event } => {
                // (still the chat it was asked in)
                if open_key(app).is_some_and(|k| k.0 == account && k.1 == room) {
                    jump_to(app, ui, &event);
                }
            }
            Event::Blocked { account, users } => {
                with_net(|n| n.blocked.insert(account, users));
                show_blocked(app, ui);
            }
            Event::Common { account, user, rooms } => common_came(app, ui, &account, &user, &rooms),
            Event::Threads { account, room, messages, loading } => {
                if room_key(app).is_some_and(|k| k.0 == account && k.1 == room) {
                    let mut rows = with_net(|n| to_messages(&account, &messages, &mut n.pics)).unwrap_or_default();
                    for (r, m) in rows.iter_mut().zip(&messages) {
                        r.time = format!("{} at {}", core::time::day_label(m.ts_ms), core::time::clock(m.ts_ms)).into();
                        r.grouped = false;
                        r.day_divider = "".into();
                    }
                    app.fill_images(&mut rows);
                    fill_pictures(&mut rows);
                    crate::threads::list_in(ui, rows, loading);
                }
            }
            Event::Restarted { account } => restarted(app, ui, &account),
            Event::Platform { protocol, state } => {
                // (a call waits for a program that is started again, not for one that can't be)
                if let core::ProgramState::Failed { .. } = state {
                    if let Some(a) = with_net(|n| n.voice.clone()).flatten().filter(|a| a.split('/').next() == Some(protocol)) {
                        call_over(ui, &a);
                    }
                }
                crate::plugins::program(ui, protocol, state)
            }
            Event::Notice { text, .. } => {
                if !text.is_empty() {
                    toast(ui, &text);
                }
                // a fetch to play that failed: the card stops saying it's loading
                if text.starts_with("Couldn't download") {
                    st(ui).set_media_fetching("".into());
                }
            }
            Event::E2ee { account, status, step, with, check, who, session } => e2ee_event(ui, crate::checks::Item { account, check, with, who, session, ..Default::default() }, status, step),
            Event::Trust { user, trust, .. } => {
                let s = st(ui);
                if s.get_user().handle == user.as_str() {
                    s.set_user_trust(match trust {
                        core::Trust::Unknown => "",
                        core::Trust::New => "new",
                        core::Trust::Verified => "verified",
                        core::Trust::Changed => "changed",
                    }.into());
                }
            }
            Event::ChatReady { account, room } => {
                let s = st(ui);
                s.set_new_chat_busy(false);
                s.set_show_new_chat(false);
                s.set_show_new_room(false);
                with_net(|n| {
                    n.joining.remove(&(account.clone(), room.clone()));
                    n.pending_open = Some((account, room));
                });
                rebuild_needed = true;
            }
            Event::Directory { account, query, people, rooms, error } => {
                let s = st(ui);
                // (typed on since: a later answer comes)
                if query == s.get_found_for().as_str() && s.get_show_new_chat() {
                    s.set_finding(false);
                    s.set_found_people(model(
                        people
                            .iter()
                            .map(|p| crate::FoundPerson { id: p.id.clone().into(), name: p.name.clone().into(), avatar: avatar_key(&account, &p.avatar), initials: initials(&p.name), color: person_color(&p.id) })
                            .collect(),
                    ));
                    s.set_found_rooms(model(rooms.iter().map(|r| join_row(&account, r, false)).collect()));
                    s.set_new_chat_error(error.into());
                    with_net(|n| n.found = Some((account, rooms)));
                }
            }
            Event::Sessions { account, sessions, error } => {
                if with_net(|n| n.dialog.as_deref() == Some(account.as_str())).unwrap_or(false) {
                    let s = st(ui);
                    let row = |x: &core::SessionInfo| {
                        let when = if x.seen_ms > 0 { format!("Last used {}", core::time::brief(x.seen_ms)) } else { "Not used yet".into() };
                        let under = if x.this { "This one, in use now".into() } else if x.ip.is_empty() { when } else { format!("{when} from {}", x.ip) };
                        crate::SessionRow { id: x.id.clone().into(), name: x.name.clone().into(), under: under.into(), verified: x.verified, this: x.this }
                    };
                    s.set_sessions(model(sessions.iter().map(row).collect()));
                    s.set_sessions_loading(false);
                    s.set_sessions_error(error.into());
                }
            }
            Event::Joinable { account, server, rooms } => {
                with_net(|n| {
                    if let Some(e) = n.joinable.get_mut(&(account, server)) {
                        match rooms {
                            Some(r) => e.0 = r,
                            // the server didn't say: sooner than usual again
                            None => e.1 = std::time::Instant::now() + BROWSE_RETRY,
                        }
                    }
                });
                show_joinable(app, ui);
            }
            Event::RoomSettings { account, settings } => {
                let mine = with_net(|n| match &mut n.room {
                    Some((a, r)) if *a == account && r.room == settings.room => {
                        *r = settings;
                        true
                    }
                    _ => false,
                });
                if mine.unwrap_or(false) && st(ui).get_show_room() {
                    show_room(ui, false);
                }
            }
            Event::CertChanged { account, server, new, .. } => cert_changed(app, ui, account, server, new),
            Event::RoomChanged { account, room, change, error, person } => room_changed(ui, account, room, change, error, person),
            Event::JoinAnswer { account, room, text } => {
                with_net(|n| n.joining.remove(&(account, room)));
                st(ui).set_new_chat_busy(false);
                toast(ui, &text);
                show_joinable(app, ui);
            }
            Event::ChatFailed { error, .. } => {
                let s = st(ui);
                s.set_new_chat_busy(false);
                if !s.get_show_new_chat() {
                    toast(ui, &format!("The chat couldn't be started: {error}"));
                }
                s.set_new_chat_error(error.into());
            }
            Event::Media { event, full, picture, animation, more, error, .. } => {
                media_in(app, ui, &event, full, picture, animation, more, &error);
                if !full && !more && with_net(|n| n.pics.on_way.remove(&event).is_some()).unwrap_or(false) {
                    ask_wanted();
                }
                pictures_gone(app);
            }
            Event::Avatar { account, url, picture, animation } => avatar_in(ui, &account, &url, picture, animation),
            Event::Preview { url, preview, .. } => preview_in(app, &url, preview),
            Event::Saved { text, path, then, .. } => {
                if with_net(|n| n.pics.saving.remove(&path)).flatten().is_some() {
                    show_saving(app, ui);
                }
                if !text.is_empty() {
                    toast(ui, &text);
                }
                let waited = |n: &mut Net| n.to_play_whole.take_if(|p| *p == path).is_some();
                if !path.is_empty() && with_net(waited).unwrap_or(false) {
                    crate::player::fetched(ui, (then == AfterSave::Play).then_some(path.as_str()));
                    continue;
                }
                if then == AfterSave::Play && path.is_empty() {
                    st(ui).set_media_fetching("".into());
                }
                // a profile picture that couldn't be fetched: nothing more comes for the viewer
                if then == AfterSave::Toast && with_net(|n| n.avatar_after.remove(&path)).flatten().is_some_and(|w| w.0 == "view") {
                    st(ui).set_viewer_loading(false);
                }
                match then {
                    AfterSave::Copy => copy_file(ui, &path),
                    AfterSave::View => avatar_fetched(ui, &path),
                    AfterSave::Play => {
                        let mi = with_net(|n| n.to_play.take().map(|x| x.1)).flatten().unwrap_or(-1);
                        crate::player::play_message_file(ui, &path, mi);
                    }
                    _ => {}
                }
            }
            Event::Typing { account, room, names } => {
                let open = with_net(|n| n.open.as_ref().is_some_and(|(a, r)| *a == account && core::split_thread(r).0 == room)).unwrap_or(false);
                if open {
                    st(ui).set_typing(typing_text(&names).into());
                }
            }
            Event::Talking { account, users, me } => {
                with_net(|n| n.talking.insert(account.clone(), (users.into_iter().collect(), me)));
                show_talking(ui);
                talking_in(app, &account);
                crate::calls::show(app, ui);
            }
            Event::Voice { account, status } => {
                voice_in(ui, &account, status);
                crate::calls::show(app, ui);
            }
            Event::Ring { account, room, on } => ring_in(ui, account, room, on),
            Event::Gifs { account, query, gifs, error } => crate::gifs::found(ui, account, query, gifs, &error),
            Event::GifPicture { account, url, animation } => crate::gifs::picture(ui, &account, &url, &animation),
            Event::Cameras { account, names } => crate::callview::cameras_are(ui, &account, names),
            Event::Video { account, user, camera, picture } => crate::callview::comes(ui, account, user, camera, picture),
            Event::StreamUrl { event, url, header, .. } => {
                let Some((id, mi)) = with_net(|n| n.to_play.clone()).flatten() else { continue };
                if id != event {
                    continue;
                }
                let title = with_net(|n| n.pics.names.get(&event).map(|x| x.0.clone())).flatten().unwrap_or_default();
                // streamed while it downloads; else (encrypted) fetched whole, then played
                if url.is_empty() || !crate::player::play_url(ui, &url, &header, &title, mi) {
                    save_media(app, ui, mi.max(0) as usize, AfterSave::Play);
                }
            }
        }
    }
    if rebuild_needed {
        rebuild(app, ui);
        show_invites(app, ui);
        open_pending(app, ui);
        crate::back::reopen(app, ui);
        show_ring(ui);
        crate::calls::show(app, ui);
        // (an account that got through: what was arranged meanwhile)
        if RAILS.with_borrow(|r| !r.is_empty()) {
            settle_rail(app, ui);
        }
    }
}

/// "ana is typing…", "ana and luka are typing…", "Several people are typing…".
fn typing_text(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [a] => format!("{a} is typing…"),
        [a, b] => format!("{a} and {b} are typing…"),
        [a, b, c] => format!("{a}, {b} and {c} are typing…"),
        _ => "Several people are typing…".into(),
    }
}

/// The friends without a DM, on the accounts shown (only on the real profile).
pub fn friends_without_dm(app: &App) -> Vec<Friend> {
    if !is_real(app) || app.p != 0 {
        return vec![];
    }
    with_net(|n| {
        let accounts = n.accounts.iter().enumerate().filter(|(_, a)| n.profiles.here(&a.id));
        accounts
            .flat_map(|(i, acc)| n.friends.get(&acc.id).into_iter().flatten().map(move |f| (i, acc, f)))
            .map(|(i, acc, f)| Friend {
                name: f.name.clone().into(),
                handle: f.user.clone().into(),
                avatar: avatar_key(&acc.id, &f.avatar),
                initials: initials(&f.name),
                color: person_color(&f.user),
                protocol: acc.protocol.into(),
                account: acc.handle.clone().into(),
                account_color: c(ACCOUNT_COLORS[i % ACCOUNT_COLORS.len()]),
                status: f.presence.clone().into(),
                activity: f.status.clone().into(),
                section: "".into(),
                dm: -1,
                pending: "".into(),
                invite: -1,
            })
            .collect()
    })
    .unwrap_or_default()
}

/// Home's Invites, from every account (only on the real profile).
fn show_invites(app: &App, ui: &AppWindow) {
    let real = is_real(app) && app.p == 0;
    let items = with_net(|n| {
        let mut items = Vec::new();
        let mut keys = Vec::new();
        if real {
            for (i, acc) in n.accounts.iter().enumerate().filter(|(_, a)| n.profiles.here(&a.id)) {
                for inv in n.invites.get(&acc.id).into_iter().flatten() {
                    let key = (acc.id.clone(), inv.room.clone());
                    let by = if inv.inviter_name.is_empty() { inv.inviter.clone() } else { inv.inviter_name.clone() };
                    let detail = match (inv.is_direct, by.is_empty()) {
                        (true, false) if by == inv.name => format!("wants to chat · {}", inv.inviter),
                        (true, false) => format!("wants to chat · {by}"),
                        (false, false) => format!("invited by {by}"),
                        (_, true) => "invited you".to_string(),
                    };
                    items.push(InviteItem {
                        direct: inv.is_direct,
                        handle: inv.inviter.clone().into(),
                        account: acc.handle.clone().into(),
                        name: inv.name.clone().into(),
                        initials: initials(&inv.name),
                        color: person_color(if inv.is_direct { &inv.inviter } else { &inv.room }),
                        protocol: acc.protocol.into(),
                        detail: detail.into(),
                        busy: n.invites_busy.contains(&key),
                        account_color: c(ACCOUNT_COLORS[i % ACCOUNT_COLORS.len()]),
                    });
                    keys.push(key);
                }
            }
        }
        n.invite_keys = keys;
        items
    })
    .unwrap_or_default();
    st(ui).set_invites(model(items));
    // Friends → Pending lists the DM invites
    crate::features::refresh_friends(app, ui);
}

/// Accept or decline invite `i` of Home's list.
pub fn answer_invite(app: &App, ui: &AppWindow, i: usize, accept: bool) {
    let Some(key) = with_net(|n| n.invite_keys.get(i).cloned()).flatten() else { return };
    with_net(|n| {
        n.invites_busy.insert(key.clone());
        if accept {
            // open it once it shows up
            n.pending_open = Some(key.clone());
        }
    });
    account_cmd(&key.0, AccountCommand::AnswerInvite { room: key.1, accept });
    show_invites(app, ui);
}

/// How long a space's list of rooms to join is kept, and how soon one that failed is asked again.
const BROWSE_EVERY: std::time::Duration = std::time::Duration::from_secs(600);
const BROWSE_RETRY: std::time::Duration = std::time::Duration::from_secs(30);

/// The open server's (account, space), if it is a real Matrix space.
fn open_space(app: &App) -> Option<(String, String)> {
    if !is_real(app) {
        return None;
    }
    let sd = app.profiles[0].workspaces.get(app.ws)?.servers.get(app.server)?;
    let (account, space) = sd.server.id.split_once(SEP)?;
    (sd.server.protocol == "matrix" && space.starts_with('!')).then(|| (account.to_string(), space.to_string()))
}

/// The open space's rooms you're not in, after its own in the sidebar and on its page; asks
/// the server for them when what's known is old.
pub fn show_joinable(app: &App, ui: &AppWindow) {
    let s = st(ui);
    let Some(key) = open_space(app) else {
        let demo = DEMO && !is_real(app) && s.get_server_protocol() == "matrix";
        s.set_joinable(crate::kept(s.get_joinable(), if demo { mock::joinable() } else { vec![] }));
        return;
    };
    let now = std::time::Instant::now();
    let ask = with_net(|n| match n.joinable.get_mut(&key) {
        Some(e) if e.1 > now => false,
        Some(e) => {
            e.1 = now + BROWSE_EVERY;
            true
        }
        None => {
            n.joinable.insert(key.clone(), (vec![], now + BROWSE_EVERY));
            true
        }
    });
    if ask == Some(true) {
        account_cmd(&key.0, AccountCommand::Browse { server: key.1.clone() });
    }
    // joined since the list came: it's among the server's own by now
    let mine: HashSet<&str> = app.profiles[0].workspaces[app.ws].servers[app.server].channels.iter().map(|c| c.id.as_str()).collect();
    let rows = with_net(|n| {
        let rooms = n.joinable.get(&key).map(|e| e.0.as_slice()).unwrap_or_default();
        rooms.iter().filter(|r| !mine.contains(r.id.as_str())).map(|r| join_row(&key.0, r, n.joining.contains(&(key.0.clone(), r.id.clone())))).collect::<Vec<_>>()
    });
    s.set_joinable(crate::kept(s.get_joinable(), rows.unwrap_or_default()));
}

fn join_row(account: &str, r: &core::JoinableRoom, busy: bool) -> crate::JoinRoom {
    crate::JoinRoom {
        id: r.id.clone().into(),
        name: r.name.clone().into(),
        topic: one_line(&r.topic).into(),
        avatar: avatar_key(account, &r.avatar),
        members: r.members as i32,
        how: match r.how {
            core::JoinHow::Open => "join",
            core::JoinHow::Ask => "ask",
            core::JoinHow::Invite => "invite",
        }
        .into(),
        busy,
    }
}

/// A room to join picked: `sure` joins it, else what it is comes first, with the Join button.
pub fn join_room(app: &App, ui: &AppWindow, id: &str, sure: bool) {
    let Some(r) = st(ui).get_joinable().iter().find(|r| r.id == id) else { return };
    if r.busy {
        return;
    }
    if r.how == "invite" {
        toast(ui, &format!("{} is invite only: someone in it has to invite you", r.name));
        return;
    }
    let asks = r.how == "ask";
    if !sure {
        let people = format!("{} member{}", r.members, if r.members == 1 { "" } else { "s" });
        let body = if r.topic.is_empty() { people } else { format!("{}\n\n{people}", r.topic) };
        let title = if asks { format!("Ask to join {}?", r.name) } else { format!("Join {}?", r.name) };
        let id = id.to_string();
        let a = crate::features::Ask { title: &title, body: &body, action: if asks { "Ask to join" } else { "Join" }, confirm: true, ..Default::default() };
        crate::features::ask(ui, a, move |app, ui, _| join_room(app, ui, &id, true));
        return;
    }
    let Some(key) = open_space(app) else {
        toast(ui, "This is the demo: there's no room to join");
        return;
    };
    let via = with_net(|n| {
        n.joining.insert((key.0.clone(), id.to_string()));
        n.joinable.get(&key).and_then(|e| e.0.iter().find(|r| r.id == id)).map(|r| r.via.clone())
    });
    account_cmd(&key.0, AccountCommand::JoinRoom { room: id.to_string(), via: via.flatten().unwrap_or_default(), ask: asks });
    show_joinable(app, ui);
}

/// Opens the chat the user started, if the sidebar has it by now.
fn open_pending(app: &mut App, ui: &AppWindow) {
    let Some(key) = with_net(|n| n.pending_open.clone()).flatten() else { return };
    if open_place(app, ui, &key) {
        with_net(|n| n.pending_open = None);
    }
}

/// Opens this chat (account, room), if the sidebar has it.
pub fn open_place(app: &mut App, ui: &AppWindow, key: &(String, String)) -> bool {
    if !is_real(app) {
        return false;
    }
    if let Some(i) = with_net(|n| n.dm_keys.iter().position(|k| k == key)).flatten() {
        crate::open_dm(app, ui, i);
        return true;
    }
    for (wi, w) in app.profiles[0].workspaces.iter().enumerate() {
        for (si, sd) in w.servers.iter().enumerate() {
            if sd.server.id.split(SEP).next() != Some(key.0.as_str()) {
                continue;
            }
            if let Some(ci) = sd.channels.iter().position(|c| c.id == key.1) {
                let s = st(ui);
                app.ws = wi;
                s.set_active_workspace(wi as i32);
                s.set_active_kind(w.kind.into());
                app.last_rooms.set(&sd.server.id, crate::room_id(&sd.channels[ci]), sd.server.protocol != "mumble");
                select_server(app, ui, si);
                return true;
            }
        }
    }
    false
}

/// An account's protocol and handle, as the filters know it.
pub fn account_named(account: &str) -> Option<(&'static str, String)> {
    with_net(|n| n.accounts.iter().find(|a| a.id == account).map(|a| (a.protocol, a.handle.clone()))).flatten()
}

/// The open server of the real profile ("account SEP server").
fn open_server_id(app: &App) -> Option<String> {
    let w = (is_real(app) && app.ws > 0).then(|| app.profiles[0].workspaces.get(app.ws)).flatten()?;
    w.servers.get(app.server).map(|s| s.server.id.to_string())
}

/// "Message" for the person whose card or menu is open: your chat with them, or a new one.
pub fn message_user(app: &mut App, ui: &AppWindow) {
    let u = st(ui).get_user();
    if u.is_me {
        toast(ui, "That's you");
        return;
    }
    // by who they are: two people can have the same name (the demo's have no more than that)
    let id = u.handle.to_string();
    let dms = &app.prof().dms;
    let same = |d: &mock::DmData| u.protocol.is_empty() || d.item.protocol == u.protocol;
    let known = dms.iter().position(|d| !id.is_empty() && d.user == id && same(d));
    let at = known.or_else(|| dms.iter().position(|d| d.item.name == u.name && same(d) && (!is_real(app) || !u.protocol.eq("matrix"))));
    if let Some(i) = at {
        crate::open_dm(app, ui, i);
        let s = st(ui);
        s.set_focus_composer(s.get_focus_composer() + 1);
        return;
    }
    if is_real(app) && u.protocol == "matrix" && id.starts_with('@') {
        // from the account you see them with
        let Some(account) = open_key(app).map(|k| k.0) else { return };
        let title = format!("Start a chat with {}?", u.name);
        let a = crate::features::Ask { title: &title, body: &format!("{id} gets an invitation to it."), action: "Start", confirm: true, ..Default::default() };
        crate::features::ask(ui, a, move |_, _, _| account_cmd(&account, AccountCommand::StartChat { target: id.clone() }));
        return;
    }
    // Mumble: a private chat with someone on the open server
    let server = open_server_id(app).filter(|_| u.protocol == "mumble");
    if let Some((account, server)) = server.as_deref().and_then(|id| id.split_once(SEP)) {
        account_cmd(account, AccountCommand::StartChat { target: format!("{server}\u{1f}{}", u.name) });
        return;
    }
    // a plugin's: from the account you see them with
    if let Some((account, _)) = open_key(app).filter(|_| is_real(app) && !id.is_empty() && plugin(&u.protocol).is_some() && caps(&u.protocol).start_chat) {
        account_cmd(&account, AccountCommand::StartChat { target: id });
        return;
    }
    toast(ui, &format!("No conversation with {} yet", u.name));
}

/// The profile's accounts a chat can be started from.
fn chat_accounts(app: &App) -> Vec<(String, core::Protocol, String)> {
    if !is_real(app) {
        return vec![];
    }
    with_net(|n| accounts_here(n).into_iter().map(|(_, a)| a).filter(|a| !a.off && caps(a.protocol).start_chat).map(|a| (a.id.clone(), a.protocol, a.handle.clone())).collect()).unwrap_or_default()
}

/// The new-chat dialog is for the `i`th of them (-1: the open server's, else the one used last,
/// else the first).
pub fn new_chat_from(app: &App, ui: &AppWindow, i: i32) {
    let s = st(ui);
    let all = chat_accounts(app);
    let here = || {
        let sd = app.prof().workspaces.get(app.ws).filter(|_| app.ws > 0)?.servers.get(app.server)?;
        let account = sd.server.id.split(SEP).next()?;
        all.iter().position(|a| a.0 == account)
    };
    let last = || all.iter().position(|a| a.0 == s.get_new_chat_last().as_str());
    let i = usize::try_from(i).ok().filter(|i| *i < all.len()).or_else(here).or_else(last).unwrap_or(0);
    let protocol = all.get(i).map_or("matrix", |a| a.1);
    s.set_new_chat_accounts(model(all.iter().map(|(_, p, handle)| format!("{} · {handle}", caps(p).name).into()).collect()));
    s.set_new_chat_account(i as i32);
    s.set_new_chat_hint(match plugin(protocol) {
        Some(m) if m.chat_hint.is_empty() => "Their name, or the room's".into(),
        Some(m) => m.chat_hint.as_str().into(),
        None => "A name (or #room) on your server, @someone:matrix.org…".into(),
    });
    s.set_new_chat_makes_rooms(protocol == "matrix");
    s.set_new_chat_error("".into());
}

/// The account a chat or room was just started from: the next one starts from it too.
fn chat_from(ui: &AppWindow, account: &str) {
    let s = st(ui);
    if s.get_new_chat_last() != account {
        s.set_new_chat_last(account.into());
        // (not here: the settings are written with the app free)
        slint::Timer::single_shot(std::time::Duration::ZERO, || with_app(crate::features::store_prefs));
    }
}

/// The new-chat dialog's Start.
pub fn start_chat(app: &mut App, ui: &AppWindow, target: &str) {
    let s = st(ui);
    let target = target.trim();
    if target.is_empty() {
        return;
    }
    let Some((account, ..)) = chat_accounts(app).into_iter().nth(s.get_new_chat_account().max(0) as usize) else {
        s.set_new_chat_error("Add an account that can start chats to this profile first (Settings → Accounts).".into());
        return;
    };
    s.set_new_chat_error("".into());
    s.set_new_chat_busy(true);
    chat_from(ui, &account);
    account_cmd(&account, AccountCommand::StartChat { target: target.to_string() });
}

/// A name typed in New chat: a moment later (it's typed on) people and rooms are looked for. An
/// address (@name:server, #room:server) isn't searched.
pub fn find_chats(app: &App, ui: &AppWindow, typed: &str) {
    thread_local! {
        static SOON: slint::Timer = slint::Timer::default();
    }
    let s = st(ui);
    let query = typed.trim().to_string();
    let named = query.chars().count() >= 2 && !((query.starts_with('@') || query.starts_with('#') || query.starts_with('!')) && query.contains(':')) && !query.contains("matrix.to/");
    s.set_new_chat_error("".into());
    s.set_found_people(model(vec![]));
    s.set_found_rooms(model(vec![]));
    SOON.with(|t| t.stop());
    // (the account picked in the dialog; only Matrix looks people and rooms up)
    let account = chat_accounts(app).into_iter().nth(s.get_new_chat_account().max(0) as usize).filter(|a| named && a.1 == "matrix").map(|a| a.0);
    s.set_finding(account.is_some());
    let Some(account) = account else {
        s.set_found_for("".into());
        return;
    };
    // ("@ana" finds Ana)
    let query = query.trim_start_matches(['@', '#']).to_string();
    s.set_found_for(query.as_str().into());
    let server = if s.get_find_wide() { "matrix.org".to_string() } else { String::new() };
    SOON.with(|t| {
        t.start(slint::TimerMode::SingleShot, std::time::Duration::from_millis(350), move || {
            account_cmd(&account, AccountCommand::Directory { query: query.clone(), server: server.clone() });
        });
    });
}

/// One of the public rooms New chat found: joined, and opened once it's here.
pub fn join_found(_app: &App, ui: &AppWindow, id: &str) {
    let s = st(ui);
    let Some((account, room)) = with_net(|n| n.found.as_ref().and_then(|(a, rooms)| Some((a.clone(), rooms.iter().find(|r| r.id == id)?.clone())))).flatten() else { return };
    if room.how == core::JoinHow::Invite {
        return toast(ui, &format!("{} is invite only: someone in it has to invite you", room.name));
    }
    s.set_new_chat_busy(true);
    account_cmd(&account, AccountCommand::JoinRoom { room: room.id, via: room.via, ask: room.how == core::JoinHow::Ask });
}

pub fn toast(ui: &AppWindow, text: &str) {
    let s = st(ui);
    s.set_toast(text.into());
    s.set_toast_tick(s.get_toast_tick() + 1);
}

// ------------------------------------------------------------------ the real profile

fn ui_account(i: usize, a: &AccountInfo) -> Account {
    let note = match &a.status {
        core::Status::Offline(why) if !why.is_empty() => why.clone(),
        _ => a.note.clone(),
    };
    Account {
        id: a.id.clone().into(),
        protocol: a.protocol.into(),
        handle: a.handle.clone().into(),
        server: a.server.clone().into(),
        initials: initials(if a.display_name.is_empty() { a.handle.trim_start_matches('@') } else { &a.display_name }),
        color: c(ACCOUNT_COLORS[i % ACCOUNT_COLORS.len()]),
        status: status_text(&a.status).into(),
        note: note.into(),
        in_profile: true,
        avatar: avatar_key(&a.id, &a.avatar),
        name: a.display_name.clone().into(),
        off: a.off,
        own_page: caps(a.protocol).own_page,
        profile: caps(a.protocol).profile,
        no_picture: no_picture(a).into(),
    }
}

/// Your picture there can be set from here. (A Mumble identity has a picture, and no other name.)
fn takes_picture(protocol: &str) -> bool {
    protocol == "mumble" || caps(protocol).profile
}

/// Why it can't, for whoever looks for it; "" where it can.
fn no_picture(a: &AccountInfo) -> String {
    let c = caps(a.protocol);
    match (takes_picture(a.protocol), c.own_page) {
        (true, _) => String::new(),
        (false, true) => format!("{0} changes it only on its own site: Open {1} below, then your profile in its settings. Zeux shows the new one by itself.", c.name, a.server),
        (false, false) => format!("{} has no pictures of people.", c.name),
    }
}

fn server_data(n: &Net, acc_i: usize, acc: &AccountInfo, si: &core::ServerInfo, old: Option<&ServerData>) -> ServerData {
    let (c1, c2) = server_colors(&si.id);
    let channels: Vec<mock::ChannelData> = si
        .channels
        .iter()
        .map(|ch| {
            let key = (acc.id.clone(), ch.id.clone());
            let cached = n.msgs.get(&key);
            let collapsed = old.and_then(|o| o.channels.iter().find(|x| x.id == ch.id)).is_some_and(|x| x.collapsed);
            mock::ChannelData {
                id: ch.id.clone(),
                name: ch.name.clone(),
                kind: ch.kind.as_str(),
                topic: ch.topic.clone(),
                avatar: avatar_key(&acc.id, &ch.avatar).to_string(),
                unread: ch.unread,
                mentions: ch.mentions as i32,
                muted: ch.muted,
                mentions_only: ch.mentions_only,
                ts_ms: ch.ts_ms,
                depth: ch.depth,
                collapsed,
                users: ch
                    .users
                    .iter()
                    .map(|u| VoiceUser {
                        id: u.id.clone().into(),
                        name: u.name.clone().into(),
                        avatar: avatar_key(&acc.id, &u.avatar),
                        initials: initials(&u.name),
                        color: colour_of(&u.id, &u.name),
                        talking: n.talking.get(&acc.id).is_some_and(|(t, me)| if u.is_me { *me } else { t.contains(&u.id) }),
                        muted: u.muted,
                        deafened: u.deafened,
                        streaming: u.live,
                        camera: u.camera,
                        is_me: u.is_me,
                    })
                    .collect(),
                messages: cached.cloned().unwrap_or_default(),
                loaded: cached.is_some(),
            }
        })
        .collect();
    let members = old.map(|o| o.members.clone()).unwrap_or_default();
    let count = members.len() as i32;
    ServerData {
        server: Server {
            id: format!("{}{SEP}{}", acc.id, si.id).into(),
            name: si.name.clone().into(),
            avatar: avatar_key(&acc.id, &si.avatar),
            initials: initials(&si.name),
            color: c(c1),
            color2: c(c2),
            protocol: acc.protocol.into(),
            account: acc.handle.clone().into(),
            account_color: c(ACCOUNT_COLORS[acc_i % ACCOUNT_COLORS.len()]),
            unread: channels.iter().any(|c| c.news()),
            mentions: channels.iter().map(|c| c.pings()).sum(),
            muted: channels.iter().any(|c| c.kind != "category") && channels.iter().all(|c| c.muted || c.kind == "category"),
            live: false,
            ..Default::default()
        },
        meta: si.meta.clone(),
        topic: si.topic.clone(),
        channels,
        members,
        member_count: count,
        default_channel: si.default_channel,
        offline: si.offline.clone(),
        connecting: si.connecting,
        kept: si.kept,
    }
}

/// A DM's line in the chat list: its latest message kept here when that is its latest,
/// else what the room list says, else (with nothing said there) that there's something new,
/// else the last one kept.
fn dm_preview(fresh: Option<&Message>, d: &core::DmInfo, kept: Option<&Message>) -> String {
    if let Some(m) = fresh {
        return said(m);
    }
    if !d.preview.trim().is_empty() {
        return one_line(&d.preview);
    }
    if d.unread > 0 || d.mentions > 0 {
        return unread_text(d.mentions);
    }
    kept.map(said).unwrap_or_default()
}

/// How many of a chat's newest messages Home's inbox shows (as many as a notification does,
/// unless Settings says otherwise there).
const INBOX_LINES: usize = 3;

/// How many chats of the inbox show more than their last line without having been opened.
const NEWS_OF: usize = 40;

/// A chat's newest messages as Home's inbox shows them, the latest last (`who`: with their
/// author's name, not in a DM); none kept, or not the latest (`behind`): the preview, as its
/// latest.
fn inbox_lines(msgs: &[Message], behind: bool, who: bool, social: bool, preview: &str, event: &str) -> Vec<crate::NoticeLine> {
    let last = (behind || msgs.is_empty()).then(|| crate::NoticeLine { text: preview.into(), event: event.into(), social: social && !event.is_empty(), ..Default::default() });
    let room = INBOX_LINES - usize::from(last.is_some());
    msgs[msgs.len().saturating_sub(room)..]
        .iter()
        .map(|m| {
            let body = said(m);
            crate::NoticeLine {
                text: if who { format!("{}: {body}", m.author) } else { body }.into(),
                reactions: m.reactions.clone(),
                social,
                event: m.id.clone(),
            }
        })
        .chain(last)
        .collect()
}

fn unread_text(mentions: u32) -> String {
    match mentions {
        0 => "New messages".into(),
        1 => "You were mentioned".into(),
        n => format!("{n} mentions"),
    }
}

/// A message as one line for a chat list or the inbox: a code block's fences dropped and its
/// lines, like the message's own, joined with spaces (a preview has room for one line only).
pub fn one_line(text: &str) -> String {
    let fence = |l: &str| {
        let l = l.trim_start();
        l.starts_with("```") || l.starts_with("~~~")
    };
    core::spoiler::masked(text).lines().filter(|l| !fence(l)).flat_map(str::split_whitespace).collect::<Vec<_>>().join(" ")
}

/// What a message says as one line: its text, else what its attachment is, as the platforms'
/// own previews call it (`core::attachment_line`).
pub fn said(m: &Message) -> String {
    let text = one_line(&m.text);
    if !text.is_empty() {
        return text;
    }
    let kind = match m.media_kind.as_str() {
        "image" => MediaKind::Image,
        "sticker" => MediaKind::Sticker,
        "video" => MediaKind::Video,
        "audio" => MediaKind::Audio,
        "file" => MediaKind::File,
        // (emoji pictures alone, a demo's picture)
        _ if m.has_image => MediaKind::Image,
        _ => return m.file_name.to_string(),
    };
    core::attachment_line(kind, m.is_gif, m.voice, &m.file_name)
}

/// A message's first line, for a quote over an answer: the first one that says something (a code
/// block's own, not its fence), with "…" when there are more.
fn first_line(text: &str) -> String {
    let masked = core::spoiler::masked(text);
    let mut lines = masked.lines().map(one_line).filter(|l| !l.is_empty());
    let first = lines.next().unwrap_or_default();
    if lines.next().is_some() { format!("{first} …") } else { first }
}

/// A server's room order: as chosen for it, else its own way.
fn room_order<'a>(si: &core::ServerInfo, chosen: Option<&'a String>) -> &'a str {
    chosen.map_or(if si.bridged { "activity" } else { "space" }, |s| s.as_str())
}

/// The server with its rooms in this order, each category's among themselves (`own`: the ids
/// as you dragged them; a room that isn't there yet goes after those that are).
fn in_order(si: &core::ServerInfo, how: &str, own: &[String]) -> core::ServerInfo {
    let mut si = si.clone();
    let opens = si.channels.get(si.default_channel).map(|c| c.id.clone());
    for rooms in si.channels.split_mut(|c| c.kind == core::ChannelKind::Category) {
        match how {
            "activity" => rooms.sort_by_key(|c| std::cmp::Reverse(c.ts_ms)),
            "name" => rooms.sort_by_cached_key(|c| c.name.to_lowercase()),
            "own" => rooms.sort_by_cached_key(|c| own.iter().position(|id| *id == c.id).unwrap_or(usize::MAX)),
            _ => {}
        }
    }
    si.default_channel = opens.and_then(|id| si.channels.iter().position(|c| c.id == id)).unwrap_or(0);
    si
}

/// How the rooms of a server in the menu are ordered (None: not one whose order can be chosen).
pub fn order_of(app: &App, ws: usize, server: usize) -> Option<String> {
    let id = matrix_server(app, ws, server)?;
    let (account, space) = id.split_once(SEP)?;
    with_net(|n| {
        let si = n.servers.get(account)?.iter().find(|s| s.id == space)?;
        Some(room_order(si, app.x.order.rooms.get(&id)).to_string())
    })?
}

fn matrix_server(app: &App, ws: usize, server: usize) -> Option<String> {
    let sd = is_real(app).then(|| app.profiles[0].workspaces.get(ws)?.servers.get(server))??;
    (sd.server.protocol == "matrix").then(|| sd.server.id.to_string())
}

/// The room (or space) a menu's settings line is for: its account and id. Matrix only.
fn settings_of(app: &App, at: SettingsAt) -> Option<(String, String)> {
    if !is_real(app) {
        return None;
    }
    let (account, room) = match at {
        SettingsAt::Space(ws, server) => {
            let id = matrix_server(app, ws, server)?;
            let (account, space) = id.split_once(SEP)?;
            (account.to_string(), space.to_string())
        }
        SettingsAt::Room(ws, server, channel) => {
            let id = matrix_server(app, ws, server)?;
            let ch = app.profiles[0].workspaces[ws].servers[server].channels.get(channel)?;
            (id.split_once(SEP)?.0.to_string(), ch.id.clone())
        }
        SettingsAt::Dm(i) => with_net(|n| n.dm_keys.get(i).cloned()).flatten().filter(|k| k.0.starts_with("matrix/"))?,
    };
    room.starts_with('!').then_some((account, room))
}

/// What a menu is on, for its settings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SettingsAt {
    Space(usize, usize),
    Room(usize, usize, usize),
    Dm(usize),
}

/// It has settings to open (the demo's Matrix rooms do, to look at).
pub fn has_settings(app: &App, at: SettingsAt) -> bool {
    settings_of(app, at).is_some() || demo_room(app, at).is_some()
}

fn demo_room(app: &App, at: SettingsAt) -> Option<core::RoomSettings> {
    if !DEMO || is_real(app) {
        return None;
    }
    let (ws, server) = match at {
        SettingsAt::Space(w, s) | SettingsAt::Room(w, s, _) => (w, s),
        SettingsAt::Dm(_) => return None,
    };
    let sd = app.prof().workspaces.get(ws)?.servers.get(server).filter(|sd| sd.server.protocol == "matrix")?;
    let ch = match at {
        SettingsAt::Room(_, _, c) => Some(sd.channels.get(c)?),
        _ => None,
    };
    Some(mock::room_settings(ch.map_or(sd.server.name.as_str(), |c| &c.name), ch.map_or("", |c| &c.topic), ch.is_none()))
}

pub fn open_room_settings(app: &App, ui: &AppWindow, at: SettingsAt) {
    if let Some(r) = demo_room(app, at) {
        with_net(|n| n.room = Some((String::new(), r)));
        return show_room(ui, false);
    }
    let Some((account, room)) = settings_of(app, at) else { return };
    with_net(|n| n.room = Some((account.clone(), core::RoomSettings { room: room.clone(), ..Default::default() })));
    show_room(ui, true);
    account_cmd(&account, AccountCommand::RoomSettings { room });
}

/// A permission as the dialog says it.
fn permission(key: &str) -> &'static str {
    match key {
        "say" => "Send messages",
        "rooms" => "Add and remove rooms",
        "invite" => "Invite people",
        "notify" => "Notify everyone with @room",
        "pin" => "Pin messages",
        "redact" => "Delete others' messages",
        "kick" => "Remove people",
        "ban" => "Ban people",
        "name" => "Change its name, topic and picture",
        "roles" => "Change roles and permissions",
        _ => "Change anything else",
    }
}

fn show_room(ui: &AppWindow, loading: bool) {
    let Some((account, r, handle)) = with_net(|n| {
        let (a, r) = n.room.clone()?;
        let handle = n.accounts.iter().find(|x| x.id == a).map(|x| x.handle.clone()).unwrap_or_else(|| "demo".into());
        Some((a, r, handle))
    })
    .flatten() else {
        return;
    };
    let s = st(ui);
    let can = |w: &str| r.can.iter().any(|c| c == w);
    // (a room's maker is above any number)
    let level = |l: i64| l.clamp(-1000, 1000) as i32;
    s.set_room(RoomInfo {
        shown: r.shown.clone().into(),
        name: r.name.clone().into(),
        topic: r.topic.clone().into(),
        account: handle.into(),
        avatar: avatar_key(&account, &r.avatar),
        initials: initials(&r.shown),
        color: person_color(&r.room),
        space: r.space,
        encrypted: r.encrypted,
        join: r.join.clone().into(),
        history: r.history.clone().into(),
        level: level(r.level),
        loading,
        can_name: can("name"),
        can_topic: can("topic"),
        can_picture: can("picture"),
        can_join: can("join"),
        can_history: can("history"),
        can_encrypt: can("encrypt"),
        can_levels: can("levels"),
        can_invite: can("invite"),
        can_unban: can("unban"),
        can_address: can("address"),
        can_list: can("list"),
        can_delete: can("delete"),
        address: r.address.clone().into(),
        listed: match r.listed {
            Some(true) => "yes",
            Some(false) => "no",
            None => "",
        }
        .into(),
        indexed: r.indexed,
    });
    s.set_room_perms(model(r.levels.iter().map(|(k, l)| RoomPerm { key: k.into(), label: permission(k).into(), level: level(*l) }).collect()));
    let people = |v: &[core::RoomPerson]| {
        model(
            v.iter()
                .map(|p| RoomRole { id: p.id.clone().into(), name: p.name.clone().into(), avatar: avatar_key(&account, &p.avatar), initials: initials(&p.name), color: person_color(&p.id), level: level(p.level), me: p.me })
                .collect(),
        )
    };
    s.set_room_people(people(&r.people));
    s.set_room_banned(people(&r.banned));
    s.set_show_room(true);
}

/// Something in the open room's settings was changed. What can't be undone asks first.
pub fn room_set(ui: &AppWindow, what: &str, value: &str) {
    let Some(r) = with_net(|n| n.room.as_ref().map(|r| r.1.clone())).flatten() else { return };
    let v = value.trim().to_string();
    let thing = if r.space { "space" } else { "room" };
    let sure = |title: String, body: &str, action: &str, c: RoomChange| {
        let a = crate::features::Ask { title: &title, body, action, confirm: true, danger: true, ..Default::default() };
        crate::features::ask(ui, a, move |_, ui, _| change_room(ui, c));
    };
    match what {
        "name" => change_room(ui, RoomChange::Name(v)),
        "topic" => change_room(ui, RoomChange::Topic(v)),
        "join" if v == "public" && r.join != "public" => {
            sure(format!("Let anyone join {}?", r.shown), "Everyone on Matrix can come in, without being asked.", "Open it", RoomChange::Join(v))
        }
        "join" => change_room(ui, RoomChange::Join(v)),
        "history" => change_room(ui, RoomChange::History(v)),
        "encrypt" => sure("Turn on encryption?".into(), "New messages are readable only to those in the room. It can't be turned off again, and bots and bridges that don't support it stop working there.", "Turn on", RoomChange::Encrypt),
        "picture" => {
            let path = pick_file(false, "");
            if !path.is_empty() {
                change_room(ui, RoomChange::Picture(Some(path)));
            }
        }
        "no-picture" => change_room(ui, RoomChange::Picture(None)),
        "view-picture" => avatar_action(ui, &st(ui).get_room().avatar, &r.shown, "view"),
        "invite" if !v.is_empty() => change_room(ui, RoomChange::Invite(v)),
        "unban" => change_room(ui, RoomChange::Unban(v)),
        "address" => change_room(ui, RoomChange::Address(v)),
        "list" => change_room(ui, RoomChange::Listed(v == "yes")),
        "index" => change_room(ui, RoomChange::Indexed(v == "yes")),
        "leave" => {
            // the last admin leaving leaves nobody who can change it
            let last = r.level >= 100 && !r.people.iter().any(|p| !p.me && p.level >= 100);
            let body = match (last, r.join == "public") {
                (true, _) => format!("You're its only admin: after this nobody can change the {thing}'s settings. To come back you may need an invite."),
                (_, true) => "You can join it again.".into(),
                _ => "To come back you may need an invite.".into(),
            };
            sure(format!("Leave {}?", r.shown), &body, "Leave", RoomChange::Leave);
        }
        "delete" => {
            let body = match r.space {
                true => "Everyone is taken out of it, and nobody can come back. The rooms in it stay: yours are in Other rooms after this. It can't be undone.",
                false => "Everyone is taken out of it, and nobody can come back to it or to what was written there. It can't be undone.",
            };
            sure(format!("Delete {}?", r.shown), body, "Delete", RoomChange::Delete);
        }
        _ => {}
    }
}

pub fn room_permission(ui: &AppWindow, what: &str, level: i32) {
    change_room(ui, RoomChange::Level { what: what.into(), level: level.into() });
}

pub fn room_role(ui: &AppWindow, who: &str, level: i32) {
    let c = RoomChange::Role { who: who.trim().into(), level: level.into() };
    let me = with_net(|n| n.room.as_ref().and_then(|r| r.1.people.iter().find(|p| p.me).map(|p| (p.id.clone(), p.level)))).flatten();
    if me.is_some_and(|(id, now)| id == who.trim() && i64::from(level) < now) {
        let a = crate::features::Ask { title: "Give up your role?", body: "You can't take it back yourself: someone with a higher role has to give it to you.", action: "Give it up", confirm: true, danger: true, ..Default::default() };
        return crate::features::ask(ui, a, move |_, ui, _| change_room(ui, c));
    }
    change_room(ui, c);
}

/// Shows the change at once and makes it; if it isn't taken, what is comes back.
fn change_room(ui: &AppWindow, c: RoomChange) {
    let to = with_net(|n| {
        let (account, r) = n.room.as_mut()?;
        r.apply(&c);
        Some((account.clone(), r.room.clone()))
    })
    .flatten();
    let Some((account, room)) = to else { return };
    show_room(ui, false);
    if account.is_empty() {
        return toast(ui, "The demo's rooms only look changed");
    }
    account_cmd(&account, AccountCommand::ChangeRoom { room, change: c });
}

/// This profile's Matrix accounts.
fn matrix_accounts() -> Vec<String> {
    with_net(|n| n.accounts.iter().filter(|a| a.protocol == "matrix" && n.profiles.here(&a.id)).map(|a| a.id.clone()).collect()).unwrap_or_default()
}

/// The people blocked on any of this profile's accounts, for Settings.
fn show_blocked(app: &App, ui: &AppWindow) {
    let here = matrix_accounts();
    let mut all: Vec<String> = with_net(|n| here.iter().filter_map(|a| n.blocked.get(a)).flatten().cloned().collect()).unwrap_or_default();
    all.sort();
    all.dedup();
    st(ui).set_blocked(model(all.into_iter().map(Into::into).collect()));
    block_state(app, ui);
}

/// What the open person menu's Block line does.
pub fn block_state(app: &App, ui: &AppWindow) {
    let s = st(ui);
    let u = s.get_user();
    let can = is_real(app) && !u.is_me && u.protocol == "matrix" && u.handle.starts_with('@') && u.handle.contains(':');
    s.set_user_block(match can {
        false => 0,
        true if s.get_blocked().iter().any(|b| b == u.handle) => 2,
        true => 1,
    });
    // whether they are verified, for the same people
    s.set_user_trust("".into());
    if can && let Some(a) = verifier(app, &u.handle) {
        account_cmd(&a, AccountCommand::E2ee(E2eeAction::TrustOf(u.handle.to_string())));
    }
}

/// The Matrix account that verifies somebody: the open chat's, else this profile's first. Not
/// their own, which may be here too.
fn verifier(app: &App, who: &str) -> Option<String> {
    let theirs = with_net(|n| n.accounts.iter().filter(|a| a.handle == who).map(|a| a.id.clone()).collect::<Vec<_>>()).unwrap_or_default();
    let all: Vec<String> = matrix_accounts().into_iter().filter(|a| !theirs.contains(a)).collect();
    room_key(app).map(|k| k.0).filter(|a| all.contains(a)).or_else(|| all.into_iter().next())
}

/// Asks whoever the open menu or card is about to compare emojis; the account's dialog shows how
/// it goes.
pub fn verify_user(app: &App, ui: &AppWindow) {
    let s = st(ui);
    let who = s.get_user().handle.to_string();
    let Some(id) = verifier(app, &who) else { return };
    s.set_show_user(false);
    s.set_show_user_menu(false);
    with_net(|n| n.checks.ask(&id, &who, &s.get_user().name));
    show_checks(ui, true);
    account_cmd(&id, AccountCommand::E2ee(E2eeAction::VerifyUser(who)));
}

/// Block (after asking) or unblock whoever the open menu is about.
pub fn ask_block(app: &App, ui: &AppWindow) {
    let s = st(ui);
    let u = s.get_user();
    let who = u.handle.to_string();
    match s.get_user_block() {
        0 => {}
        2 => block(app, &who, false),
        _ => {
            let title = format!("Block {}?", u.name);
            let body = format!("Nothing {who} writes or sends reaches you any more, in rooms you share too, and what they wrote before is hidden. They aren't told. You can unblock them here or in Settings → Accounts & profiles.");
            let a = crate::features::Ask { title: &title, body: &body, action: "Block", confirm: true, danger: true, ..Default::default() };
            crate::features::ask(ui, a, move |app, _, _| block(app, &who, true));
        }
    }
}

/// On every Matrix account of this profile: its chats are one list, so someone blocked on one
/// account would still be there through another.
pub fn block(app: &App, who: &str, on: bool) {
    if !is_real(app) {
        return;
    }
    for a in matrix_accounts() {
        // (an account can't block itself)
        if !with_net(|n| n.accounts.iter().any(|x| x.id == a && x.handle == who)).unwrap_or(false) {
            account_cmd(&a, AccountCommand::Block { user: who.to_string(), on });
        }
    }
}

/// Asks before the person in the open menu is removed from the open room, or banned.
pub fn ask_remove(app: &App, ui: &AppWindow, ban: bool) {
    let u = st(ui).get_user();
    let who = u.handle.to_string();
    let key = room_key(app);
    let body = match ban {
        true => format!("{who} is out and can't come back, until the ban is lifted in the room's settings."),
        false => format!("{who} is out. They can come back if they're invited, or if the room lets them in."),
    };
    let title = format!("{} {}?", if ban { "Ban" } else { "Remove" }, u.name);
    let a = crate::features::Ask { title: &title, body: &body, placeholder: "Reason (optional)", action: if ban { "Ban" } else { "Remove" }, danger: true, ..Default::default() };
    crate::features::ask(ui, a, move |_, ui, reason| match key {
        Some((account, room)) => account_cmd(&account, AccountCommand::ChangeRoom { room, change: RoomChange::Remove { who, ban, reason: reason.to_string() } }),
        None => toast(ui, "The demo's rooms only look changed"),
    });
}

/// A Matrix space (not the group of rooms outside one) at this place: its account and id.
fn space_at(app: &App, ws: usize, server: usize) -> Option<(String, String)> {
    let id = matrix_server(app, ws, server)?;
    let (account, space) = id.split_once(SEP)?;
    space.starts_with('!').then(|| (account.to_string(), space.to_string()))
}

/// A Matrix space you may put rooms in.
pub fn takes_rooms(app: &App, ws: usize, server: usize) -> bool {
    match is_real(app) {
        true => space_at(app, ws, server).is_some_and(|(a, space)| with_net(|n| n.servers.get(&a).is_some_and(|v| v.iter().any(|s| s.id == space && s.takes_rooms))).unwrap_or(false)),
        false => DEMO && app.prof().workspaces.get(ws).and_then(|w| w.servers.get(server)).is_some_and(|sd| sd.server.protocol == "matrix"),
    }
}

thread_local! {
    /// Where the room being made goes: the accounts it can be made from, as the dialog lists
    /// them, and its space ("": on its own).
    static NEW_ROOM_IN: RefCell<(Vec<String>, String)> = const { RefCell::new((Vec::new(), String::new())) };
}

/// The dialog for a new room (or space), in this server or on its own.
pub fn open_new_room(app: &App, ui: &AppWindow, at: Option<(usize, usize)>, space: bool) {
    let s = st(ui);
    let to = at.and_then(|(ws, sv)| matrix_server(app, ws, sv)).and_then(|id| id.split_once(SEP).map(|(a, r)| (a.to_string(), r.to_string())));
    let (first, space_id) = match to {
        // the account whose space it is; another one of yours in it can be picked
        Some((account, space)) => (Some(account), space),
        // the one picked in New chat, where this was opened
        None => {
            let picked = chat_accounts(app).into_iter().nth(s.get_new_chat_account().max(0) as usize).map(|a| a.0);
            (picked.filter(|_| s.get_show_new_chat()), String::new())
        }
    };
    let accounts: Vec<(String, String)> = with_net(|n| {
        let there = |a: &str| space_id.is_empty() || n.servers.get(a).is_some_and(|v| v.iter().any(|x| x.id == space_id && x.takes_rooms));
        n.accounts.iter().filter(|a| !a.off && a.protocol == "matrix" && n.profiles.here(&a.id) && there(&a.id)).map(|a| (a.id.clone(), a.handle.clone())).collect()
    })
    .filter(|_| is_real(app))
    .unwrap_or_default();
    let place = |id: &str| accounts.iter().position(|a| a.0 == id);
    let from = first.and_then(|f| place(&f)).or_else(|| place(&s.get_new_chat_last())).unwrap_or(0);
    s.set_new_room_accounts(model(accounts.iter().map(|a| a.1.as_str().into()).collect()));
    s.set_new_room_account(from as i32);
    NEW_ROOM_IN.with(|n| *n.borrow_mut() = (accounts.into_iter().map(|a| a.0).collect(), space_id));
    let name = at.and_then(|(ws, sv)| Some(app.prof().workspaces.get(ws)?.servers.get(sv)?.server.name.clone()));
    s.set_new_room_parent(name.unwrap_or_default());
    s.set_new_room_space(space);
    s.set_new_chat_busy(false);
    s.set_show_new_chat(false);
    s.set_show_new_room(true);
}

pub fn create_room(app: &App, ui: &AppWindow, name: &str, topic: &str, join: &str, encrypted: bool) {
    let s = st(ui);
    let (accounts, parent) = NEW_ROOM_IN.with(|n| n.borrow().clone());
    let Some(account) = accounts.into_iter().nth(s.get_new_room_account().max(0) as usize).filter(|_| is_real(app)) else {
        s.set_new_chat_error("Add a Matrix account to this profile first (Settings → Accounts).".into());
        return;
    };
    s.set_new_chat_error("".into());
    s.set_new_chat_busy(true);
    let new = core::NewRoom { name: name.trim().into(), topic: topic.trim().into(), space: s.get_new_room_space(), parent, join: join.into(), encrypted };
    chat_from(ui, &account);
    account_cmd(&account, AccountCommand::CreateRoom(new));
}

fn room_changed(ui: &AppWindow, account: String, room: String, change: RoomChange, error: Option<String>, person: Option<core::RoomPerson>) {
    let s = st(ui);
    let open = s.get_show_room() && with_net(|n| n.room.as_ref().is_some_and(|r| r.0 == account && r.1.room == room)).unwrap_or(false);
    if let Some(e) = error {
        toast(ui, &format!("Couldn't change it: {e}"));
        if open {
            account_cmd(&account, AccountCommand::RoomSettings { room });
        }
        return;
    }
    match change {
        RoomChange::Leave | RoomChange::Delete => {
            toast(ui, if change == RoomChange::Delete { "It's deleted" } else { "You left it" });
            if open {
                s.set_show_room(false);
            }
        }
        RoomChange::AddRoom(_) => toast(ui, "It's in the space now"),
        RoomChange::DropRoom(_) => toast(ui, "It's out of the space"),
        RoomChange::Invite(who) => toast(ui, &format!("Invited {who}")),
        RoomChange::Remove { who, ban, .. } => toast(ui, &format!("{} {who}", if ban { "Banned" } else { "Removed" })),
        RoomChange::Unban(who) => toast(ui, &format!("{who} can come back")),
        // (typed short, or refused in part: as the server has it)
        RoomChange::Address(_) if open => account_cmd(&account, AccountCommand::RoomSettings { room }),
        RoomChange::Picture(Some(_)) => toast(ui, "The picture is changed"),
        // someone who had no role before joins the list
        RoomChange::Role { .. } if open => {
            with_net(|n| {
                if let (Some((_, r)), Some(p)) = (n.room.as_mut(), person) {
                    r.people.retain(|x| x.id != p.id);
                    r.people.push(p);
                    r.people.sort_by_key(|x| std::cmp::Reverse(x.level));
                }
            });
            show_room(ui, false);
        }
        _ => {}
    }
}

/// Orders a server's rooms this way from now on.
pub fn set_order(app: &mut App, ui: &AppWindow, ws: usize, server: usize, how: &str) {
    let Some(id) = matrix_server(app, ws, server) else { return };
    app.x.order.rooms.insert(id, how.to_string());
    crate::rail::save(&app.x.order);
    rebuild(app, ui);
}

/// The open server's rooms can be dragged into an order of your own.
pub fn rooms_move(app: &App) -> bool {
    app.ws > 0 && (space_at(app, app.ws, app.server).is_some() || (!is_real(app) && takes_rooms(app, app.ws, app.server)))
}

/// The rooms of yours a space can take in: those of its account that aren't in it.
pub fn rooms_for(app: &App, ws: usize, server: usize) -> Option<RoomsFor> {
    let (account, space) = space_at(app, ws, server)?;
    let mut rooms: Vec<(String, usize, usize, usize)> = Vec::new();
    let servers = &app.profiles[0].workspaces[ws].servers;
    let mut seen: HashSet<&str> = servers[server].channels.iter().map(|c| c.id.as_str()).collect();
    for (si, sd) in servers.iter().enumerate().filter(|(_, sd)| sd.server.id.split(SEP).next() == Some(account.as_str())) {
        for (ci, c) in sd.channels.iter().enumerate().filter(|(_, c)| c.id.starts_with('!')) {
            if seen.insert(&c.id) {
                rooms.push((c.id.clone(), ws, si, ci));
            }
        }
    }
    Some(RoomsFor { account, space, rooms })
}

/// What `rooms_for` found: the space, and each room's id with its place (workspace, server, room).
pub struct RoomsFor {
    pub account: String,
    pub space: String,
    pub rooms: Vec<(String, usize, usize, usize)>,
}

/// The picked rooms go in the space.
pub fn add_rooms(account: &str, space: &str, rooms: Vec<String>) {
    for r in rooms {
        account_cmd(account, AccountCommand::ChangeRoom { room: space.to_string(), change: RoomChange::AddRoom(r) });
    }
}

/// Asks before a room is taken out of its space.
pub fn ask_drop_room(app: &App, ui: &AppWindow, ws: usize, server: usize, channel: usize) {
    let Some(sd) = app.prof().workspaces.get(ws).and_then(|w| w.servers.get(server)) else { return };
    let Some(ch) = sd.channels.get(channel) else { return };
    let (to, room) = (space_at(app, ws, server), ch.id.clone());
    let title = format!("Take {} out of {}?", ch.name, sd.server.name);
    let a = crate::features::Ask { title: &title, body: "The room stays, with everyone in it: you'll find it in Other rooms. It only isn't in the space any more, for anyone.", action: "Take out", confirm: true, ..Default::default() };
    crate::features::ask(ui, a, move |_, ui, _| match to {
        Some((account, space)) => account_cmd(&account, AccountCommand::ChangeRoom { room: space, change: RoomChange::DropRoom(room) }),
        None => toast(ui, "The demo's rooms only look changed"),
    });
}

/// The room `from` dragged to `to`'s place (before it, or `after` it), both by their place in
/// the server. It stays in its category: that is the space's to say.
pub fn move_room(app: &mut App, ui: &AppWindow, from: usize, to: usize, after: bool) {
    let (p, ws, sv) = (app.p, app.ws, app.server);
    if !rooms_move(app) {
        return;
    }
    let rooms = &mut app.profiles[p].workspaces[ws].servers[sv].channels;
    let cats: Vec<bool> = rooms.iter().map(|c| c.kind == "category").collect();
    let Some(at) = moved_to(&cats, from, to, after) else {
        return toast(ui, "A room stays in its category");
    };
    if at == from {
        return;
    }
    let open = rooms.get(app.channel).map(|c| c.id.clone());
    let r = rooms.remove(from);
    rooms.insert(at, r);
    let ids: Vec<String> = rooms.iter().map(|c| c.id.clone()).collect();
    // (the open one is told by its place)
    if from == app.channel {
        app.channel = at;
    } else if let Some(i) = open.and_then(|id| ids.iter().position(|x| *x == id)).filter(|_| is_real(app)) {
        app.channel = i;
    } else if from < app.channel && at >= app.channel {
        app.channel -= 1;
    } else if from > app.channel && at <= app.channel {
        app.channel += 1;
    }
    let Some(id) = matrix_server(app, ws, sv) else { return crate::refresh_channels(app, ui) };
    app.x.order.own.insert(id.clone(), ids);
    app.x.order.rooms.insert(id, "own".into());
    crate::rail::save(&app.x.order);
    rebuild(app, ui);
}

/// Where a row lands when it's dragged from `from` to before or after `to`: its place once it's
/// taken out. None: in another category (`cats`: which rows are categories).
fn moved_to(cats: &[bool], from: usize, to: usize, after: bool) -> Option<usize> {
    if from >= cats.len() || to >= cats.len() || cats[from] {
        return None;
    }
    // before a category's name is after the last room of the one above it, and after its name
    // before its first
    let gap = to + usize::from(after);
    let of = |gap: usize| cats[..gap].iter().filter(|c| **c).count();
    (of(gap) == of(from)).then_some(if gap > from { gap - 1 } else { gap })
}

/// What the real profile shows, from what the accounts reported.
fn build(n: &mut Net, old: Option<&ProfileData>, orders: &crate::rail::Order) -> ProfileData {
    let mut p = empty_profile();
    let old_server = |id: &str| old.and_then(|o| o.workspaces.iter().flat_map(|w| w.servers.iter()).find(|s| s.server.id.as_str() == id));
    let mut dm_keys = Vec::new();
    // Home's inbox: every chat with something new that isn't muted, the latest first
    let mut inbox: Vec<(u64, InboxItem, Target)> = Vec::new();
    let mut unread = Vec::new();
    let mut live: Vec<(LiveItem, Target)> = Vec::new();
    for (i, acc) in accounts_here(n) {
        p.accounts.push(ui_account(i, acc));
        let Some(ws) = p.workspaces.iter().position(|w| w.kind == acc.protocol) else { continue };
        for si in n.servers.get(&acc.id).into_iter().flatten() {
            let id = format!("{}{SEP}{}", acc.id, si.id);
            if n.profiles.hides(n.profiles.active, &id) {
                continue;
            }
            let mut si = in_order(si, room_order(si, orders.rooms.get(&id)), orders.own.get(&id).map_or(&[], |v| v));
            let opens = si.channels.get(si.default_channel).map(|c| c.id.clone());
            si.channels.retain(|ch| !room_hidden(n, n.profiles.active, &acc.id, &ch.id));
            let first = || si.channels.iter().position(|c| c.kind != core::ChannelKind::Category);
            si.default_channel = si.channels.iter().position(|c| Some(&c.id) == opens.as_ref()).or_else(first).unwrap_or(0);
            let si = &si;
            let sd = server_data(n, i, acc, si, old_server(&id));
            let server = p.workspaces[ws].servers.len();
            for (ci, ch) in si.channels.iter().enumerate().filter(|(_, ch)| (ch.unread || ch.mentions > 0) && !ch.muted) {
                let key = (acc.id.clone(), ch.id.clone());
                let (newest, behind) = n.news(&key, ch.ts_ms, ch.count as usize);
                unread.push((ch.ts_ms, key, behind));
                let last = newest.last().filter(|_| !behind).cloned();
                inbox.push((
                    ch.ts_ms,
                    InboxItem {
                        protocol: acc.protocol.into(),
                        kind: if ch.mentions > 0 { "mention" } else { "unread" }.into(),
                        title: ch.name.clone().into(),
                        context: si.name.clone().into(),
                        // the latest message kept here, else the room list's, else that there's something
                        preview: match &last {
                            Some(m) => format!("{}: {}", m.author, said(m)),
                            None if !ch.preview.trim().is_empty() => one_line(&ch.preview),
                            None => unread_text(ch.mentions),
                        }
                        .into(),
                        time: if ch.ts_ms > 0 { core::time::short(ch.ts_ms).into() } else { last.as_ref().map(|m| m.time.clone()).unwrap_or_default() },
                        // the room's own icon, else its space's
                        avatar: avatar_key(&acc.id, if ch.avatar.is_empty() { &si.avatar } else { &ch.avatar }),
                        initials: sd.server.initials.clone(),
                        color: sd.server.color,
                        unread: true,
                        account: acc.handle.clone().into(),
                        account_color: c(ACCOUNT_COLORS[i % ACCOUNT_COLORS.len()]),
                        hidden: false,
                        event: last.as_ref().map(|m| m.id.to_string()).unwrap_or_else(|| ch.last_event.clone()).into(),
                        lines: model(inbox_lines(&newest, behind, true, caps(acc.protocol).reactions, &match &last {
                            Some(m) => format!("{}: {}", m.author, said(m)),
                            None if !ch.preview.trim().is_empty() => one_line(&ch.preview),
                            None => unread_text(ch.mentions),
                        }, &ch.last_event)),
                        social: caps(acc.protocol).reactions,
                    },
                    Target::Channel { ws, server, channel: ci },
                ));
            }
            // Home's activity: people in a voice channel, or in a room's call
            for (ci, ch) in si.channels.iter().enumerate().filter(|(_, ch)| ch.users.iter().any(|u| !u.is_me)) {
                live.push((
                    LiveItem {
                        protocol: acc.protocol.into(),
                        server: si.name.clone().into(),
                        channel: ch.name.clone().into(),
                        streaming: "".into(),
                        users: model(sd.channels[ci].users.clone()),
                        color: sd.server.color,
                        joinable: ch.kind == core::ChannelKind::Voice && caps(acc.protocol).voice,
                        hidden: false,
                    },
                    Target::Channel { ws, server, channel: ci },
                ));
            }
            p.workspaces[ws].servers.push(sd);
        }
    }
    // the DMs of every account in one list, the latest message first
    let mut all_dms: Vec<(usize, &core::DmInfo)> = n.accounts.iter().enumerate().filter(|(_, a)| n.profiles.here(&a.id)).flat_map(|(i, acc)| n.dms.get(&acc.id).into_iter().flatten().map(move |d| (i, d))).collect();
    all_dms.sort_by(|(_, a), (_, b)| b.ts_ms.cmp(&a.ts_ms).then_with(|| a.name.cmp(&b.name)));
    for (i, d) in all_dms {
        let acc = &n.accounts[i];
        let key = (acc.id.clone(), d.room.clone());
        let msgs = n.msgs.get(&key).cloned().unwrap_or_default();
        let ac = c(ACCOUNT_COLORS[i % ACCOUNT_COLORS.len()]);
        p.dms.push(mock::DmData {
            item: DmItem {
                name: d.name.clone().into(),
                avatar: avatar_key(&acc.id, &d.avatar),
                initials: initials(&d.name),
                color: person_color(&d.user),
                protocol: acc.protocol.into(),
                preview: dm_preview(n.latest_kept(&key, d.ts_ms).as_ref(), d, msgs.last()).into(),
                time: core::time::short(d.ts_ms).into(),
                unread: d.unread as i32,
                status: d.presence.clone().into(),
                account_color: ac,
                muted: d.muted,
                activity: d.status.clone().into(),
                account: acc.handle.clone().into(),
            },
            user: d.user.clone(),
            messages: msgs,
            account: acc.handle.clone(),
            account_color: ac,
            mentions: d.mentions as i32,
            mentions_only: d.mentions_only,
            pending: d.pending,
        });
        if (d.unread > 0 || d.mentions > 0) && !d.muted {
            let it = &p.dms.last().unwrap().item;
            let (newest, behind) = n.news(&key, d.ts_ms, (d.unread as usize).max(1));
            unread.push((d.ts_ms, key.clone(), behind));
            let last = newest.last().filter(|_| !behind).cloned();
            let preview = if it.preview.is_empty() { unread_text(d.mentions) } else { it.preview.to_string() };
            inbox.push((
                d.ts_ms,
                InboxItem {
                    protocol: acc.protocol.into(),
                    kind: if d.mentions > 0 { "mention" } else { "dm" }.into(),
                    title: it.name.clone(),
                    context: "Direct message".into(),
                    preview: preview.clone().into(),
                    time: it.time.clone(),
                    avatar: it.avatar.clone(),
                    initials: it.initials.clone(),
                    color: it.color,
                    unread: true,
                    account: acc.handle.clone().into(),
                    account_color: ac,
                    hidden: false,
                    event: last.as_ref().map(|m| m.id.to_string()).unwrap_or_else(|| d.last_event.clone()).into(),
                    lines: model(inbox_lines(&newest, behind, false, caps(acc.protocol).reactions, &preview, &d.last_event)),
                    social: caps(acc.protocol).reactions,
                },
                Target::Dm(p.dms.len() - 1),
            ));
        }
        dm_keys.push(key);
    }
    n.dm_keys = dm_keys;
    n.want_news(unread);
    inbox.sort_by(|a, b| b.0.cmp(&a.0));
    p.inbox = inbox.into_iter().map(|(_, i, t)| (i, t)).collect();
    // the busiest first
    live.sort_by(|a, b| b.0.users.row_count().cmp(&a.0.users.row_count()));
    p.live = live;
    p.profile = profile_row(n, n.profiles.active);
    p.start = match (1..p.workspaces.len()).find_map(|ws| p.workspaces[ws].servers.first().map(|s| (ws, s.default_channel))) {
        Some((ws, channel)) => Target::Channel { ws, server: 0, channel },
        None => Target::Channel { ws: 1, server: 0, channel: 0 },
    };
    p
}

/// The room of a DM in the list (the demo's have none).
pub fn dm_room(app: &App, i: usize) -> Option<String> {
    is_real(app).then(|| with_net(|n| n.dm_keys.get(i).map(|k| k.1.clone())).flatten()).flatten()
}

/// As `dm_room`, from a binding: None (as if no room) while the connection's state is busy.
pub fn dm_room_now(app: &App, i: usize) -> Option<String> {
    if !is_real(app) {
        return None;
    }
    NET.with(|n| n.try_borrow().ok().and_then(|n| n.as_ref().and_then(|n| n.dm_keys.get(i).map(|k| k.1.clone()))))
}

thread_local! {
    /// The channel on screen when its Mumble server went offline, or when it was gone from its
    /// server (server, channel): it's opened again when it's back, if the server's page is
    /// still what's shown.
    static LEFT_AT: RefCell<Option<(String, String)>> = const { RefCell::new(None) };
}

/// Puts the accounts' state into the real profile, keeping the user where they are.
fn rebuild(app: &mut App, ui: &AppWindow) {
    crate::plugins::show(ui);
    // a popover frozen under another one shows what changed (Settings' account list)
    if ui.global::<crate::Theme>().get_xray_layered() {
        crate::backdrop::request_soon(ui);
    }
    let Some((real, any, switch)) = with_net(|n| (n.real, !n.accounts.is_empty(), n.switch_on_login)) else { return };
    if !any {
        if real && !DEMO {
            // the last account is gone: an empty profile, Home says how to add one
            app.profiles[0] = empty_profile();
            if let Some(p) = with_net(|n| profile_row(n, n.profiles.active)) {
                app.profiles[0].profile = p;
            }
            app.p = 0;
            app.last_server.clear();
            let s = st(ui);
            s.set_me_name("".into());
            s.set_me_handle("".into());
            s.set_me_initials("?".into());
            s.set_me_avatar("".into());
            apply_profile(app, ui);
        } else if real {
            // the last account is gone: back to the demo profiles
            app.profiles.remove(0);
            with_net(|n| n.real = false);
            app.p = app.p.saturating_sub(1);
            app.last_server.clear();
            apply_profile(app, ui);
        }
        return;
    }
    let showing = app.p == 0 && real;
    // where the user is, by id
    let here_server = (showing && app.ws > 0).then(|| app.profiles[0].workspaces.get(app.ws).and_then(|w| w.servers.get(app.server)).map(|s| s.server.id.to_string())).flatten();
    let here_channel = (showing && app.ws > 0)
        .then(|| app.profiles[0].workspaces.get(app.ws).and_then(|w| w.servers.get(app.server)).and_then(|s| s.channels.get(app.channel)).map(|c| c.id.clone()))
        .flatten();
    let here_dm = if showing { app.dm.and_then(|d| with_net(|n| n.dm_keys.get(d).cloned()).flatten()) } else { None };

    open_order(app);
    let new = with_net(|n| build(n, if real { Some(&app.profiles[0]) } else { None }, &app.x.order)).expect("net");
    for (account, room) in with_net(|n| std::mem::take(&mut n.news_wanted)).unwrap_or_default() {
        account_cmd(&account, AccountCommand::News { room, most: INBOX_LINES as u32 });
    }
    let start = new.start;
    if !real {
        app.profiles.insert(0, new);
        with_net(|n| n.real = true);
        app.last_server.clear();
        if switch {
            app.p = 0;
            with_net(|n| n.switch_on_login = false);
            safe_apply(app, ui, start);
        } else {
            app.p += 1;
            show_profiles(app, ui);
        }
        return;
    }
    app.profiles[0] = new;
    if switch && app.p != 0 {
        app.p = 0;
        with_net(|n| n.switch_on_login = false);
        safe_apply(app, ui, start);
        return;
    }
    show_profiles(app, ui);
    if !showing {
        return;
    }
    let s = st(ui);
    if s.get_show_checks() {
        // (an account's name or picture on a card)
        show_checks(ui, false);
    }
    if s.get_show_account() {
        let row = with_net(|n| n.dialog.as_ref().and_then(|d| n.accounts.iter().position(|a| a.id == *d).map(|i| ui_account(i, &n.accounts[i])))).flatten();
        if let Some(row) = row {
            s.set_account_shown(row);
        }
    }
    s.set_has_matrix(with_net(|n| n.accounts.iter().any(|a| a.protocol == "matrix")).unwrap_or(false));
    let pictures = |here: bool| with_net(|n| n.accounts.iter().filter(|a| takes_picture(a.protocol) && (!here || n.profiles.here(&a.id))).count()).unwrap_or(0) as i32;
    s.set_picture_accounts(pictures(false));
    s.set_picture_accounts_here(pictures(true));
    show_accounts(app, ui);
    show_signed_out(ui);
    s.set_accounts(ModelRc::from(app.accounts.clone()));
    // the DM that was open
    app.dm = here_dm.and_then(|k| with_net(|n| n.dm_keys.iter().position(|x| *x == k)).flatten());
    if let Some(d) = app.dm.and_then(|i| app.profiles[0].dms.get(i)) {
        s.set_channel_name(d.item.name.clone());
    }
    show_me(app, ui);
    follow_voice(ui);
    chat_lock(ui);
    refresh_workspaces(app, ui);
    // the open room is elsewhere now (it was put in a space, or taken out, or turned out to be a
    // DM): it's followed there
    let moved = here_server.as_deref().zip(here_channel.as_deref()).filter(|_| !s.get_server_home()).and_then(|(server, room)| {
        let still = app.profiles[0].workspaces.iter().flat_map(|w| &w.servers).any(|x| x.server.id == server && x.channels.iter().any(|c| c.id == room));
        (!still).then(|| (server.split(SEP).next().unwrap_or_default().to_string(), room.to_string()))
    });
    if moved.is_some() {
        refresh_servers(app, ui);
    }
    if moved.is_some_and(|key| open_place(app, ui, &key)) {
        // (that showed all of it)
    } else if app.ws > 0 {
        let ws = app.ws;
        let found = here_server.and_then(|id| app.profiles[0].workspaces[ws].servers.iter().position(|s| s.server.id.as_str() == id));
        match found {
            Some(sv) => {
                app.server = sv;
                let sd = &app.profiles[0].workspaces[ws].servers[sv];
                let here = here_channel.as_ref().and_then(|id| sd.channels.iter().position(|c| c.id == *id));
                app.channel = here.unwrap_or(sd.default_channel);
                s.set_server_meta(sd.meta.clone().into());
                s.set_server_name(sd.server.name.clone());
                // the open room's name and topic, changed while it's open
                let home = s.get_server_home();
                if let Some(c) = here.and_then(|_| sd.channels.get(app.channel)).filter(|_| !home) {
                    s.set_channel_name(c.name.clone().into());
                    s.set_channel_topic(c.topic.clone().into());
                } else if home {
                    s.set_channel_name(sd.server.name.clone());
                }
                // the open channel isn't there: its Mumble server went offline (the server's page
                // says so), or it was deleted or left. Never the next one in its place: what is
                // being typed would go there
                let offline = sd.channels.is_empty();
                let gone = !home && (offline || (here_channel.is_some() && here.is_none()));
                if gone && !offline {
                    toast(ui, &format!("{} is gone from {}", s.get_channel_name(), sd.server.name));
                }
                refresh_servers(app, ui);
                refresh_channels(app, ui);
                let server = app.profiles[0].workspaces[ws].servers[sv].server.id.to_string();
                if gone {
                    open_server_home(app, ui);
                    LEFT_AT.with(|l| *l.borrow_mut() = here_channel.map(|c| (server, c)));
                } else if let Some((at, channel)) = LEFT_AT.with(|l| l.borrow().clone()) {
                    let back = app.profiles[0].workspaces[ws].servers[sv].channels.iter().position(|c| c.id == channel);
                    let waits = at == server && s.get_server_home();
                    if !waits || back.is_some() {
                        LEFT_AT.with(|l| *l.borrow_mut() = None);
                    }
                    if let Some(i) = back.filter(|_| waits) {
                        s.set_server_home(false);
                        crate::select_channel(app, ui, i);
                    }
                }
            }
            None if app.profiles[0].workspaces[ws].servers.is_empty() => {
                refresh_servers(app, ui);
                select_workspace(app, ui, 0);
            }
            None => {
                // what was open is gone (or nothing was open yet): the first server
                refresh_servers(app, ui);
                select_server(app, ui, 0);
            }
        }
    } else {
        refresh_servers(app, ui);
        if app.dm.is_none() && s.get_home_page() == "dm" {
            s.set_home_page("overview".into());
            crate::player::left_chat(ui);
        }
    }
    crate::features::refresh_dms(app, ui);
    // the inbox, the activity and the friends follow what the accounts said
    crate::features::refresh_home(app, ui);
    crate::menus::show_notify(app, ui);
}

/// Shows a profile; one with nothing to open yet starts at Home.
fn safe_apply(app: &mut App, ui: &AppWindow, start: Target) {
    app.prof_mut().start = start;
    apply_profile(app, ui);
}

/// `apply_profile`'s start target can be checked here first.
pub fn start_ok(app: &App) -> bool {
    match app.prof().start {
        Target::Channel { ws, server, channel } => app.prof().workspaces.get(ws).and_then(|w| w.servers.get(server)).is_some_and(|s| channel < s.channels.len()),
        Target::Dm(i) => i < app.prof().dms.len(),
    }
}

// ------------------------------------------------------------------ messages

fn to_messages(account: &str, v: &[core::MessageInfo], pics: &mut Pics) -> Vec<Message> {
    let mut out = Vec::with_capacity(v.len());
    let mut last_day = None;
    for m in v {
        let day = core::time::day(m.ts_ms);
        let mut x = Message {
            id: m.id.clone().into(),
            author: m.sender.clone().into(),
            avatar: avatar_key(account, &m.sender_avatar),
            initials: initials(&m.sender),
            color: colour_of(&m.sender_id, &m.sender),
            role_color: Color::from_argb_u8(0, 0, 0, 0),
            time: core::time::clock(m.ts_ms).into(),
            sent_min: (m.ts_ms / 60_000) as i32,
            failed: m.failed,
            send_error: m.send_error.clone().into(),
            waiting: m.waiting,
            text: match m.kind {
                MsgKind::Emote => format!("✱ {} {}", m.sender, m.text).into(),
                _ => m.text.clone().into(),
            },
            system: m.kind == MsgKind::System,
            bot: m.kind == MsgKind::Notice,
            edited: m.edited,
            own: m.own,
            may_delete: m.may_delete,
            pinned: m.pinned,
            seen: m.seen.join("\n").into(),
            named: m.mentions.iter().map(|x| format!("{}\t{}", x.id, x.name)).collect::<Vec<_>>().join("\n").into(),
            thread_count: m.thread_count as i32,
            thread_latest: first_line(&m.thread_latest).into(),
            thread_time: if m.thread_ts_ms > 0 { core::time::short(m.thread_ts_ms).into() } else { "".into() },
            mentions_me: m.mentions_me,
            pending: m.pending,
            uploaded: m.uploaded,
            saving: pics.saves(&m.id),
            reply_author: m.reply_author.clone().into(),
            reply_text: first_line(&m.reply_text).into(),
            reply_id: m.reply_id.clone().into(),
            file_name: m.file_name.clone().into(),
            file_size: m.file_size.clone().into(),
            reactions: model(
                m.reactions
                    .iter()
                    .map(|r| Reaction { emoji: r.key.clone().into(), pic: avatar_key(account, &r.image), count: r.count as i32, mine: r.mine, who: r.senders.join("\n").into() })
                    .collect(),
            ),
            ..Default::default()
        };
        if let Some(md) = &m.media {
            attach_media(&mut x, m, md, pics);
        }
        if !m.link.is_empty() {
            x.embeds = model(links_of(m).iter().map(|l| Embed { url: l.into(), ..Default::default() }).collect());
            x.cloud_url = cloud_link(m).unwrap_or_default().into();
            fill_previews(&mut x, pics);
            fill_cloud(&mut x, pics);
        }
        if !m.emoji_pics.is_empty() && m.media.is_none() {
            x.emoji_pics = model(m.emoji_pics.iter().map(|u| avatar_key(account, u)).collect());
        } else if m.kind != MsgKind::System && m.media.is_none() {
            if let Some(p) = &m.poll {
                fill_poll(&mut x, p);
            }
            // (a poll's answers are rows of their own, under its question)
            let said = m.poll.as_ref().map_or(x.text.to_string(), |p| format!("📊 **{}**", p.question));
            set_blocks(&mut x, &said, UNCOVERED.with(|u| u.borrow().contains(&m.id)));
        }
        if last_day != Some(day) {
            x.day_divider = core::time::day_label(m.ts_ms).into();
            last_day = Some(day);
        }
        if m.first_new {
            x.first_new = true;
            x.day_divider = if x.day_divider.is_empty() { "New".into() } else { format!("{} · New", x.day_divider).into() };
        }
        out.push(x);
    }
    mock::group(out)
}

fn fill_poll(x: &mut Message, p: &core::PollInfo) {
    let most = p.answers.iter().map(|a| a.votes).max().unwrap_or(0);
    let row = |a: &core::PollAnswer| crate::PollAnswer {
        id: a.id.clone().into(),
        text: a.text.clone().into(),
        votes: a.votes as i32,
        share: a.votes as f32 / p.voters.max(1) as f32,
        mine: a.mine,
        lead: a.votes == most,
    };
    x.poll = model(p.answers.iter().map(row).collect());
    x.poll_state = if p.ended { "ended" } else if p.shown { "open" } else { "hidden" }.into();
    x.poll_max = p.max as i32;
    x.poll_voters = p.voters as i32;
    x.poll_note = poll_note(p).into();
}

/// "3 votes · pick one", "1 vote · the result shows when it ends", "The poll has ended · 5 votes".
fn poll_note(p: &core::PollInfo) -> String {
    let votes = match p.voters {
        0 => "No votes yet".to_string(),
        1 => "1 vote".into(),
        n => format!("{n} votes"),
    };
    if p.ended {
        return format!("The poll has ended · {}", if p.voters == 0 { "no votes" } else { &votes });
    }
    let pick = match p.max {
        0 | 1 => "pick one".to_string(),
        n if n as usize >= p.answers.len() => "pick any".into(),
        n => format!("pick up to {n}"),
    };
    let kept = if p.shown { "" } else { " · the result shows when it ends" };
    format!("{votes} · {pick}{kept}")
}

/// What you have picked once answer `i` is clicked: with one answer it takes the other's
/// place (or is let go), with several it's added or let go. None: that would be too many.
fn picked(p: &core::PollInfo, i: usize) -> Option<Vec<bool>> {
    let mut v: Vec<bool> = p.answers.iter().map(|a| a.mine).collect();
    let on = !*v.get(i)?;
    if p.max <= 1 {
        v.fill(false);
    }
    v[i] = on;
    (v.iter().filter(|x| **x).count() <= p.max.max(1) as usize).then_some(v)
}

/// The poll as its row shows it.
fn poll_of(m: &Message) -> core::PollInfo {
    core::PollInfo {
        question: String::new(),
        answers: m.poll.iter().map(|a| core::PollAnswer { id: a.id.to_string(), text: a.text.to_string(), votes: a.votes.max(0) as u32, mine: a.mine }).collect(),
        max: m.poll_max.max(1) as u32,
        voters: m.poll_voters.max(0) as u32,
        shown: m.poll_state != "hidden",
        ended: m.poll_state == "ended",
    }
}

/// An answer of the poll in message `mi` clicked. It shows at once; the server's count follows.
pub fn poll_vote(app: &mut App, ui: &AppWindow, mi: usize, ai: usize) {
    let Some(mut m) = app.messages.row_data(mi) else { return };
    let mut p = poll_of(&m);
    if p.ended || m.pending {
        return;
    }
    let Some(now) = picked(&p, ai) else { return toast(ui, &format!("Pick up to {}: let one go first", p.max)) };
    let before = p.answers.iter().any(|a| a.mine);
    for (a, on) in p.answers.iter_mut().zip(&now) {
        a.votes = (a.votes + *on as u32).saturating_sub(a.mine as u32);
        a.mine = *on;
    }
    p.voters = (p.voters + now.contains(&true) as u32).saturating_sub(before as u32);
    fill_poll(&mut m, &p);
    let event = m.id.to_string();
    app.messages.set_row_data(mi, m);
    if let Some((account, room)) = open_key(app) {
        let answers = p.answers.iter().filter(|a| a.mine).map(|a| a.id.clone()).collect();
        account_cmd(&account, AccountCommand::Vote { room, event, answers });
    }
}

/// The open profile's "In common": every Matrix account of this profile says which of its rooms
/// they're in.
pub fn load_common(app: &App, ui: &AppWindow) {
    let s = st(ui);
    s.set_user_common(model(vec![]));
    s.set_user_common_ready(false);
    if !is_real(app) {
        return;
    }
    let accounts = matrix_accounts();
    for user in crate::features::matrix_ids(app, ui) {
        for a in &accounts {
            account_cmd(a, AccountCommand::Common { user: user.clone() });
        }
    }
}

fn common_came(app: &App, ui: &AppWindow, account: &str, user: &str, rooms: &[String]) {
    let s = st(ui);
    if !s.get_show_user() || !crate::features::matrix_ids(app, ui).iter().any(|u| u == user) {
        return;
    }
    s.set_user_common_ready(true);
    let mut all: Vec<crate::CommonChat> = s.get_user_common().iter().collect();
    for room in rooms {
        // (a room a profile leaves out isn't in its lists)
        let Some((name, place)) = target_of(app, account, room).and_then(|t| chat_and_place(app, &t)) else { continue };
        if !all.iter().any(|c| c.account == account && c.room == room.as_str()) {
            all.push(crate::CommonChat { account: account.into(), room: room.as_str().into(), name, place });
        }
    }
    all.sort_by_key(|c| (c.place != "Direct message", c.place.to_lowercase(), c.name.to_lowercase()));
    s.set_user_common(model(all));
}

fn chat_and_place(app: &App, t: &Target) -> Option<(SharedString, SharedString)> {
    match *t {
        Target::Dm(i) => Some((app.prof().dms.get(i)?.item.name.clone(), "Direct message".into())),
        Target::Channel { ws, server, channel } => {
            let s = app.prof().workspaces.get(ws)?.servers.get(server)?;
            Some((s.channels.get(channel)?.name.as_str().into(), s.server.name.clone()))
        }
    }
}

pub fn open_common(app: &mut App, ui: &AppWindow, i: usize) {
    let s = st(ui);
    let Some(c) = s.get_user_common().row_data(i) else { return };
    s.set_show_user(false);
    crate::open_chat_of(app, ui, &c.account, &c.room);
}

/// The open chat can have polls.
pub fn takes_polls(app: &App) -> bool {
    caps(chat_protocol(app)).polls
}

/// What follows "/poll" in a message (None: it isn't one).
pub fn poll_command(text: &str) -> Option<&str> {
    command_rest(text, "/poll")
}

/// What follows a command in a message.
pub fn command_rest<'a>(text: &'a str, command: &str) -> Option<&'a str> {
    let rest = text.strip_prefix(command)?;
    (rest.is_empty() || rest.starts_with(char::is_whitespace)).then(|| rest.trim())
}

/// "Question | answer | answer" as the poll dialog's fields: the answers with an empty line last.
fn poll_fields(text: &str) -> (String, Vec<SharedString>) {
    let mut parts = text.split('|').map(str::trim);
    let question = parts.next().unwrap_or_default().to_string();
    let mut answers: Vec<SharedString> = parts.filter(|a| !a.is_empty()).take(POLL_ANSWERS).map(Into::into).collect();
    // two lines to start with, and one free after the last
    let want = (answers.len() + 1).clamp(2, POLL_ANSWERS);
    answers.resize(want.max(answers.len()), SharedString::new());
    (question, answers)
}

/// Matrix takes at most this many.
const POLL_ANSWERS: usize = 20;

pub fn open_new_poll(app: &App, ui: &AppWindow, text: &str) {
    if !takes_polls(app) || !takes_messages(app, ui) {
        return;
    }
    let s = st(ui);
    let (question, answers) = poll_fields(text);
    s.set_poll_question(question.into());
    s.set_poll_answers(model(answers));
    s.set_show_new_poll(true);
}

/// An answer typed in the poll dialog; filling the last line adds an empty one.
pub fn poll_answer(ui: &AppWindow, i: usize, text: SharedString) {
    let m = st(ui).get_poll_answers();
    if m.row_data(i).is_none_or(|t| t == text) {
        return;
    }
    let last = i + 1 == m.row_count() && !text.is_empty();
    m.set_row_data(i, text);
    if let Some(v) = m.as_any().downcast_ref::<VecModel<SharedString>>().filter(|v| last && v.row_count() < POLL_ANSWERS) {
        v.push(SharedString::new());
    }
}

pub fn send_poll(app: &mut App, ui: &AppWindow, question: &str, several: bool, hidden: bool) {
    let s = st(ui);
    let Some((account, room)) = open_key(app).filter(|_| takes_messages(app, ui)) else { return };
    let answers: Vec<String> = s.get_poll_answers().iter().map(|a| a.trim().to_string()).filter(|a| !a.is_empty()).collect();
    if question.trim().is_empty() || answers.len() < 2 {
        return toast(ui, "A poll needs a question and at least two answers");
    }
    s.set_show_new_poll(false);
    back_to_latest(app, ui);
    let max = if several { answers.len() as u32 } else { 1 };
    account_cmd(&account, AccountCommand::NewPoll { room, question: question.trim().into(), answers, max, hidden });
}

/// "End poll" on a poll of yours: asked first, it can't be opened again.
pub fn poll_end(app: &mut App, ui: &AppWindow, mi: usize) {
    let (Some((account, room)), Some(m)) = (open_key(app), app.messages.row_data(mi)) else { return };
    let event = m.id.to_string();
    let a = crate::features::Ask { title: "End this poll?", body: "Everyone sees the result, and nobody can vote any more. It can't be opened again.", action: "End poll", confirm: true, ..Default::default() };
    crate::features::ask(ui, a, move |_, _, _| account_cmd(&account, AccountCommand::EndPoll { room, event }));
}

/// Lays out a message's attachment: a picture (or its placeholder) for images, stickers and
/// videos we can show, a file card for the rest.
fn attach_media(x: &mut Message, m: &core::MessageInfo, md: &core::MediaInfo, pics: &mut Pics) {
    pics.names.insert(m.id.clone(), (m.file_name.clone(), m.file_size.clone()));
    let pictured = matches!(md.kind, MediaKind::Image | MediaKind::Sticker | MediaKind::Video) && !pics.failed.contains(&m.id);
    x.media_kind = match md.kind {
        MediaKind::Image => "image",
        MediaKind::Sticker => "sticker",
        MediaKind::Video => "video",
        MediaKind::Audio => "audio",
        MediaKind::File => "file",
    }
    .into();
    x.duration = duration_text(md.duration_ms).into();
    if md.voice && !md.waveform.is_empty() {
        x.voice = true;
        x.waveform = model(zeux_voice::bars(&md.waveform, crate::voicemsg::BARS));
    }
    if !pictured {
        if md.kind == MediaKind::Audio && !x.duration.is_empty() {
            x.file_size = format!("{} · {}", m.file_size, x.duration).trim_start_matches(" · ").to_string().into();
        }
        return;
    }
    // the picture is the attachment: no file card
    x.file_name = "".into();
    x.file_size = "".into();
    x.has_image = true;
    let (mut w0, mut h0) = (md.width, md.height);
    (x.full_w, x.full_h) = (w0 as i32, h0 as i32);
    if w0 == 0 || h0 == 0 {
        // no size in the event: the picture's, once it's here (else a guess, wide for videos)
        pics.no_size.insert(m.id.clone());
        if let Some(img) = pics.thumbs.get(&m.id) {
            (w0, h0) = (img.size().width, img.size().height);
        }
    }
    let (w, h) = fit(md.kind, w0, h0);
    x.image_w = w;
    x.image_h = h;
    x.placeholder_1 = c(0x2a3140);
    x.placeholder_2 = c(0x1a1f29);
    if md.kind == MediaKind::Sticker {
        x.placeholder_1 = Color::from_argb_u8(0, 0, 0, 0);
        x.placeholder_2 = Color::from_argb_u8(0, 0, 0, 0);
    }
    x.is_gif = md.mime == "image/gif";
    if let Some(img) = pics.thumbs.get(&m.id) {
        x.image = img.clone();
        x.image_ready = true;
        if let Some((f, ms)) = pics.anims.get(&m.id) {
            x.frames = f.clone();
            x.frame_ms = *ms;
        }
    } else if !md.blurhash.is_empty() {
        if !pics.blurs.contains_key(&m.id) {
            if let Some(p) = core::media::blurhash(&md.blurhash, md.width, md.height) {
                if pics.blurs.len() >= BLURS_KEPT {
                    pics.blurs.clear();
                }
                pics.blurs.insert(m.id.clone(), to_image(&p));
            }
        }
        if let Some(b) = pics.blurs.get(&m.id) {
            x.blur = b.clone();
            x.has_blur = true;
        }
    }
}

/// Asks for the pictures of the open chat's attachments it doesn't have yet.
fn ask_pictures(app: &App, ui: &AppWindow, room: &str, infos: &[core::MessageInfo]) {
    let scale = ui.window().scale_factor();
    // as large as it shows (a wide one wider), in pixels: its longer side
    let side = |md: &core::MediaInfo| {
        let (w, h) = if md.width > 0 && md.height > 0 { fit(md.kind, md.width, md.height) } else { (560.0, 560.0) };
        (w.max(h).max(560.0) * scale).round().clamp(200.0, 2800.0) as u32
    };
    // the newest ones at once, where a chat opens; the others as they come on screen
    // (`picture_seen`). Those there already, too: they may have been asked for too early.
    let first = with_net(|n| {
        if n.pics.sides.len() > 5000 {
            n.pics.sides.clear();
        }
        let mut newest = vec![];
        for m in infos.iter().rev() {
            let Some(md) = &m.media else { continue };
            if matches!(md.kind, MediaKind::Image | MediaKind::Sticker) || (md.kind == MediaKind::Video && md.has_picture) {
                n.pics.sides.insert(m.id.clone(), side(md));
                if newest.len() < AHEAD {
                    newest.push(m.id.clone());
                }
            }
        }
        let mut first: Vec<String> = n.pics.seen.iter().rev().filter(|s| infos.iter().any(|m| m.id == **s)).cloned().collect();
        first.extend(newest);
        first
    })
    .unwrap_or_default();
    pictures_for(app, room, &first);
}

/// These pictures of the open chat are wanted, the first one the most: before all that were
/// wanted earlier. Those that aren't here or on their way are asked for, a few at a time.
fn pictures_for(app: &App, room: &str, ids: &[String]) {
    let Some((account, _)) = open_key(app).filter(|k| k.1 == room) else { return };
    with_net(|n| n.pics.want(&account, room, ids));
    ask_wanted();
}

/// The next pictures wanted are asked for, up to `ON_WAY` at once. All were asked for as they
/// came by: scrolled fast through a long chat, everything on the way was downloaded and
/// decoded first, and what was on screen in the end last.
fn ask_wanted() {
    for (account, room, event, max_side) in with_net(|n| n.pics.next_wanted()).unwrap_or_default() {
        account_cmd(&account, AccountCommand::Media { room, event, full: false, max_side });
    }
}

thread_local! {
    /// Pictures that came on screen, until the frame that shows them is done.
    static SEEN: RefCell<Vec<SharedString>> = const { RefCell::new(Vec::new()) };
}

/// A message with a picture came on screen (its row says so as it's made): it and a few beyond
/// it, both ways, are fetched. A chat's pictures were all fetched when it opened, and all kept.
pub fn picture_seen(id: SharedString) {
    let waits = SEEN.with(|s| {
        let mut s = s.borrow_mut();
        s.push(id);
        s.len() > 1
    });
    if waits {
        return;
    }
    Timer::single_shot(Duration::ZERO, || crate::with_app(|app, _| pictures_seen(app)));
}

fn pictures_seen(app: &mut App) {
    let ids = SEEN.with(|s| std::mem::take(&mut *s.borrow_mut()));
    let Some((_, room)) = open_key(app) else { return };
    let pictured: Vec<SharedString> = app.messages.iter().filter(|m| m.has_image).map(|m| m.id).collect();
    let mut want: Vec<String> = Vec::new();
    let mut near: Vec<(usize, String)> = Vec::new();
    // (the last to come first)
    for id in ids.iter().rev() {
        let Some(at) = pictured.iter().position(|p| p == id) else { continue };
        with_net(|n| n.pics.see(id));
        want.push(id.to_string());
        // the nearest first, after all those on screen
        for d in 1..=AHEAD {
            near.extend(at.checked_sub(d).and_then(|i| pictured.get(i)).map(|s| (d, s.to_string())));
            near.extend(pictured.get(at + d).map(|s| (d, s.to_string())));
        }
    }
    near.sort_by_key(|n| n.0);
    want.extend(near.into_iter().map(|n| n.1));
    pictures_for(app, &room, &want);
    // one that came back on screen as it was let go of has its picture again if it's here
    pictures_gone(app);
}

/// The rows of pictures that were let go of (`Pics::trim`) let go of them too: their blur is
/// back until they're on screen again. A row kept its own before, so the budget held nothing.
fn pictures_gone(app: &mut App) {
    let gone = with_net(|n| {
        let gone = std::mem::take(&mut n.pics.let_go);
        gone.into_iter().filter(|id| !n.pics.thumbs.contains_key(id)).collect::<HashSet<String>>()
    });
    let Some(gone) = gone.filter(|g| !g.is_empty()) else { return };
    for i in 0..app.messages.row_count() {
        let Some(m) = app.messages.row_data(i).filter(|m| m.image_ready && gone.contains(m.id.as_str())) else { continue };
        let mut one = light(&[m]);
        with_net(|n| refill(&mut one, &n.pics));
        if let Some(m) = one.pop() {
            app.messages.set_row_data(i, m);
        }
    }
}

/// Asks for the previews of the open chat's links it doesn't have yet.
fn ask_previews(account: &str, infos: &[core::MessageInfo]) {
    let want: Vec<String> = with_net(|n| {
        if !n.pics.links_on {
            return vec![];
        }
        let (mut v, mut gifs) = (vec![], 0);
        for m in infos.iter().rev().take(120) {
            for link in links_of(m) {
                let gif = n.pics.previews.get(&link).is_some_and(|p| p.as_ref().is_some_and(|p| p.frames.is_some())) || n.pics.stilled.contains(&link);
                gifs += usize::from(gif);
                // (one of the last ones here that had stopped, for another chat's: it moves again)
                let again = gif && gifs <= LINKS_MOVE && n.pics.stilled.remove(&link);
                if again || !n.pics.previews.contains_key(&link) && n.pics.asked_links.insert(link.clone()) {
                    v.push(link);
                }
            }
        }
        v
    })
    .unwrap_or_default();
    for url in want {
        account_cmd(account, AccountCommand::Preview { url });
    }
}

/// A link's preview came.
fn preview_in(app: &mut App, url: &str, p: Option<core::LinkPreview>) {
    // (its words come before its picture, also when it's asked for once more)
    let had = with_net(|n| n.pics.previews.get(url).is_some_and(|p| p.as_ref().is_some_and(|p| p.image.is_some()))).unwrap_or(false);
    if had && p.as_ref().is_some_and(|p| p.image.is_none()) {
        return;
    }
    let bare = p.as_ref().filter(|p| p.bare).and_then(|p| p.image.as_ref()).map(|i| bare_size(i.width, i.height));
    let pv = p.map(|p| Preview {
        bare: bare.map(|b| b.0),
        frames: p.animation.as_ref().map(anim_frames).filter(|(_, f)| f.len() > 1).map(|(ms, f)| (model(f), ms as i32)),
        site: p.site.into(),
        title: p.title.into(),
        desc: p.description.into(),
        // a video site's picture as large as media, another site's smaller (the card is
        // 420px wide then, 392 inside)
        // a video's is 16:9, cut to it (YouTube's pictures are 4:3 with black bands)
        image: p.image.as_ref().filter(|i| i.width >= 64 && i.height >= 48).map(|i| {
            if crate::player::is_video_link(url) {
                return (to_image(i), 532.0 * 9.0 / 16.0);
            }
            if let Some((_, h)) = bare.filter(|_| !crate::player::is_media_link(url)) {
                return (to_image(i), h);
            }
            let (w, most) = if crate::player::is_media_link(url) { (532.0, 320.0) } else { (392.0, 190.0) };
            (to_image(i), (w * i.height as f32 / i.width as f32).min(most))
        }),
    });
    with_net(|n| {
        let moves = pv.as_ref().is_some_and(|p| p.frames.is_some());
        n.pics.previews.insert(url.to_string(), pv);
        n.pics.link_seen(url);
        // (too many that move: the one furthest up stands still from now on)
        let still = if moves { n.pics.stand_still(|u| (0..app.messages.row_count()).rev().find(|&i| app.messages.row_data(i).is_some_and(|m| m.embeds.iter().any(|e| e.url == u)))) } else { None };
        for i in 0..app.messages.row_count() {
            let Some(mut m) = app.messages.row_data(i) else { continue };
            if m.embeds.iter().any(|e| e.url.as_str() == url || Some(e.url.as_str()) == still.as_deref()) {
                fill_previews(&mut m, &n.pics);
                app.messages.set_row_data(i, m);
            }
        }
    });
}

/// How large a picture or a GIF of a link is in the chat.
fn bare_size(w: u32, h: u32) -> (f32, f32) {
    let (w, h) = (w.max(1) as f32, h.max(1) as f32);
    let by = (400.0 / w).min(300.0 / h).min(1.0);
    ((w * by).max(48.0), (h * by).max(32.0))
}

/// Opens a web link in the browser, or the app picked for its site (`linkapps.rs`).
pub fn open_link(url: &str) {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return;
    }
    if !only_says(url) {
        crate::linkapps::open(&crate::ui(), url);
    }
}

/// Opens a web link in the browser's private window, or says why it can't: never in an
/// ordinary one instead, which is what was asked not to happen.
pub fn open_link_private(ui: &AppWindow, url: &str) {
    if !crate::browser::open_private(url) {
        features::toast(ui, "Zeux doesn't know your browser's private window: the link wasn't opened");
    }
}

/// A scripted test run leaves the rest of the computer alone.
fn only_says(what: &str) -> bool {
    let test = std::env::var_os("ZEUX_MEMSTEPS").is_some();
    if test {
        eprintln!("(would open {what})");
    }
    test
}

/// Opens a web link, a file or a folder the way the system does (`opener.rs`).
pub fn shell_open(what: &str) {
    if !only_says(what) {
        crate::opener::open(what);
    }
}

/// A picture came (or couldn't be had).
fn media_in(app: &mut App, ui: &AppWindow, event: &str, full: bool, picture: Option<core::media::Picture>, animation: Option<core::media::Animation>, more: bool, error: &str) {
    let s = st(ui);
    let rows = |app: &App| (0..app.messages.row_count()).filter(move |&i| app.messages.row_data(i).is_some_and(|m| m.id.as_str() == event)).collect::<Vec<_>>();
    if full {
        let waiting = with_net(|n| n.pics.viewer.as_deref() == Some(event)).unwrap_or(false);
        // a moving one's own frames (sharper than the timeline's): the timeline keeps them
        // too, so it plays sharp there and opens again at once
        let sharp = animation.as_ref().map(|a| {
            let (ms, frames) = anim_frames(a);
            let (f, ms) = (model(frames), ms as i32);
            with_net(|n| n.pics.sharpen(event, f.clone(), ms));
            for i in rows(app) {
                if let Some(mut m) = app.messages.row_data(i) {
                    m.frames = f.clone();
                    m.frame_ms = ms;
                    app.messages.set_row_data(i, m);
                }
            }
            (f, ms)
        });
        if !more {
            with_net(|n| n.pics.sharpening.remove(event));
        }
        // the ring in its corner while sharper frames are still coming
        let coming = with_net(|n| n.pics.coming(event)).unwrap_or(false);
        for i in rows(app) {
            if let Some(mut m) = app.messages.row_data(i).filter(|m| m.frames_loading != coming) {
                m.frames_loading = coming;
                app.messages.set_row_data(i, m);
            }
        }
        let img = picture.as_ref().map(to_image);
        // a still one is kept whole, to open again at once
        if let Some(i) = img.as_ref().filter(|_| !more) {
            with_net(|n| n.pics.keep_still(event, i.clone()));
        }
        if waiting && s.get_show_image() {
            if let (Some(p), Some(i)) = (&picture, img) {
                s.set_viewer_image(i);
                s.set_viewer_w(p.width as i32);
                s.set_viewer_h(p.height as i32);
                // a moving one: the timeline's frames play on (stretched) while the sharp
                // ones are decoded; none there yet, its sharp first frame meanwhile
                if more && s.get_viewer_frames().row_count() < 2 {
                    s.set_viewer_frames(ModelRc::default());
                }
            }
            if picture.is_none() {
                // the frames, or (none to be had) the timeline's back
                let (f, ms) = sharp.unwrap_or_else(|| rows(app).first().and_then(|&i| app.messages.row_data(i)).map(|m| (m.frames, m.frame_ms)).unwrap_or_default());
                s.set_viewer_frames(f);
                s.set_viewer_frame_ms(ms);
            }
            if picture.is_none() && animation.is_none() && !error.is_empty() {
                toast(ui, &format!("Couldn't load the full image: {error}"));
            }
            if !more {
                s.set_viewer_loading(false);
            }
        }
        return;
    }
    // a moving one's frames, after its still
    if picture.is_none() && with_net(|n| n.pics.stepping.remove(event)).unwrap_or(false) {
        // the sharp still again under them (and in their place if they didn't come)
        let still = with_net(|n| {
            n.pics.lows.remove(event);
            n.pics.thumbs.get(event).cloned()
        })
        .flatten();
        let anim = animation.map(|a| {
            let (ms, frames) = anim_frames(&a);
            (model(frames), ms as i32)
        });
        // kept, unless the viewer's sharper ones are already (or it went meanwhile)
        let anim = anim.filter(|(f, ms)| {
            with_net(|n| {
                let ok = !n.pics.sharp.contains(event) && n.pics.frames(event, f.clone(), *ms);
                n.pics.trim();
                ok
            })
            .unwrap_or(false)
        });
        // the viewer, open on it with its sharp still only, plays them until its own come
        let waiting = with_net(|n| n.pics.viewer.as_deref() == Some(event)).unwrap_or(false);
        if let Some((f, ms)) = anim.as_ref().filter(|_| waiting && s.get_show_image() && s.get_viewer_loading() && s.get_viewer_frames().row_count() < 2) {
            s.set_viewer_frames(f.clone());
            s.set_viewer_frame_ms(*ms);
        }
        let shown = rows(app);
        // it plays; now its sharp frames (the viewer's), which then play in their place (its
        // ring stays until they do)
        if let Some((f, _)) = anim.as_ref().filter(|_| !shown.is_empty()) {
            sharpen_in_chat(app, event, f);
        }
        let coming = with_net(|n| n.pics.coming(event)).unwrap_or(false);
        for &i in &shown {
            if let Some(mut m) = app.messages.row_data(i) {
                m.frames_loading = coming;
                if let Some(im) = &still {
                    m.image = im.clone();
                }
                if let Some((f, ms)) = &anim {
                    m.frames = f.clone();
                    m.frame_ms = *ms;
                }
                app.messages.set_row_data(i, m);
            }
        }
        return;
    }
    // (more: its frames, or a sharper still in the place of this one)
    with_net(|n| if more { n.pics.stepping.insert(event.to_string()) } else { n.pics.stepping.remove(event) });
    let img = picture.as_ref().map(to_image);
    // with `more`, one frame is no animation: the still at its frames' size, until they come
    let (low, animation) = match animation {
        Some(a) if more && a.frames.len() == 1 => (a.frames.into_iter().next().map(|p| to_image(&p)), None),
        a => (None, a),
    };
    if let Some(l) = low.as_ref().filter(|_| img.is_some()) {
        with_net(|n| n.pics.lows.insert(event.to_string(), l.clone()));
    }
    let anim = animation.map(|a| {
        let (ms, frames) = anim_frames(&a);
        (model(frames), ms as i32)
    });
    with_net(|n| match &img {
        Some(i) => n.pics.keep(event, i.clone(), anim.clone()),
        _ if error == "not in the open room" => {
            n.pics.asked.remove(event);
        }
        _ => {
            n.pics.failed.insert(event.to_string());
        }
    });
    let names = with_net(|n| n.pics.names.get(event).cloned()).flatten().unwrap_or_default();
    let no_size = with_net(|n| n.pics.no_size.contains(event)).unwrap_or(false);
    for i in 0..app.messages.row_count() {
        let Some(mut m) = app.messages.row_data(i) else { continue };
        if m.id.as_str() != event {
            continue;
        }
        match &img {
            Some(im) => {
                m.image = low.as_ref().unwrap_or(im).clone();
                m.image_ready = true;
                m.frames_loading = more;
                if no_size {
                    let kind = match m.media_kind.as_str() {
                        "video" => MediaKind::Video,
                        "sticker" => MediaKind::Sticker,
                        _ => MediaKind::Image,
                    };
                    (m.image_w, m.image_h) = fit(kind, im.size().width, im.size().height);
                }
                if let Some((f, ms)) = &anim {
                    m.frames = f.clone();
                    m.frame_ms = *ms;
                }
            }
            None if m.media_kind == "video" => {}
            None if !error.is_empty() && error != "not in the open room" => {
                // can't show it: offer the file
                m.has_image = false;
                m.file_name = names.0.clone().into();
                m.file_size = names.1.clone().into();
            }
            None => {}
        }
        app.messages.set_row_data(i, m);
    }
}

/// What the sharp frames take at most, all those in the chat together:
/// past it, a moving picture plays the timeline's until it's opened.
const SHARP_BUDGET: usize = PIC_BUDGET / 2;

/// A moving picture in the open chat plays its timeline frames (made smaller or fewer to fit
/// their budget): its sharp ones (the whole file's, as the viewer has them) are fetched and
/// decoded meanwhile, and play in their place when they're here (`Pics::sharpen`). Not when
/// the timeline's are as large as its still already, nor past SHARP_BUDGET.
fn sharpen_in_chat(app: &App, event: &str, frames: &ModelRc<Image>) {
    let Some((account, room)) = open_key(app) else { return };
    let ask = with_net(|n| {
        let p = &mut n.pics;
        if p.sharp.contains(event) || p.sharpening.contains(event) || p.viewer.as_deref() == Some(event) {
            return false;
        }
        let side = |i: &Image| i.size().width.max(i.size().height);
        let (Some(still), Some(first)) = (p.thumbs.get(event), frames.row_data(0)) else { return false };
        if side(&first) + 2 >= side(still) {
            return false;
        }
        let sharp_bytes: usize = p.sharp.iter().filter_map(|id| p.anims.get(id)).map(|(f, _)| f.iter().map(|i| px(&i)).sum::<usize>()).sum();
        if sharp_bytes >= SHARP_BUDGET {
            return false;
        }
        p.sharpening.insert(event.to_string())
    })
    .unwrap_or(false);
    if ask {
        account_cmd(&account, AccountCommand::Media { room, event: event.to_string(), full: true, max_side: 4096 });
    }
}

/// Fills in the pictures a list of messages has by now (a cached chat shown again).
pub fn fill_pictures(v: &mut [Message]) {
    with_net(|n| {
        if !n.pics.saving.is_empty() {
            v.iter_mut().for_each(|m| m.saving = n.pics.saves(m.id.as_str()));
        }
        for m in v.iter_mut().filter(|m| m.has_image && !m.image_ready && !m.media_kind.is_empty()) {
            if let Some(i) = n.pics.thumbs.get(m.id.as_str()) {
                m.image = n.pics.lows.get(m.id.as_str()).unwrap_or(i).clone();
                m.image_ready = true;
                m.frames_loading = n.pics.coming(m.id.as_str());
            }
            if let Some((f, ms)) = n.pics.anims.get(m.id.as_str()) {
                m.frames = f.clone();
                m.frame_ms = *ms;
            }
        }
    });
}

/// The image viewer opened on message `mi`: fetch the whole picture.
pub fn open_image(app: &mut App, ui: &AppWindow, mi: usize) {
    with_net(|n| n.pics.viewing = None);
    let Some((account, room)) = open_key(app) else { return };
    let Some(m) = app.messages.row_data(mi) else { return };
    if m.media_kind.is_empty() {
        return;
    }
    with_net(|n| n.pics.viewing = Some(m.id.to_string()));
    // opened before: a moving one plays its sharp frames already (the timeline's now), a
    // still one is kept whole
    let (sharp, still) = with_net(|n| (n.pics.sharp.contains(m.id.as_str()), n.pics.stills.iter().find(|(k, _)| k == m.id.as_str()).map(|(_, i)| i.clone()))).unwrap_or_default();
    if sharp || still.is_some() {
        if let Some(i) = still {
            let s = st(ui);
            s.set_viewer_w(i.size().width as i32);
            s.set_viewer_h(i.size().height as i32);
            s.set_viewer_image(i);
        }
        with_net(|n| {
            n.pics.viewer = None;
            n.viewer_avatar = None;
        });
        return;
    }
    st(ui).set_viewer_loading(true);
    // its sharp frames on the way for the chat already: the viewer has them as they come
    let coming = with_net(|n| {
        n.pics.viewer = Some(m.id.to_string());
        n.viewer_avatar = None;
        n.pics.sharpening.contains(m.id.as_str())
    })
    .unwrap_or(false);
    if coming {
        return;
    }
    account_cmd(&account, AccountCommand::Media { room, event: m.id.to_string(), full: true, max_side: 4096 });
}

/// Where opened attachments go (the system's app opens them from there).
fn media_cache_dir() -> Option<std::path::PathBuf> {
    let d = crate::prefs::config_dir()?.join("cache").join("media");
    std::fs::create_dir_all(&d).ok()?;
    Some(d)
}

/// Where an attachment is kept once it's fetched (by its event, with its own name).
fn cache_path(event: &str) -> Option<String> {
    let name = with_net(|n| n.pics.names.get(event).map(|x| x.0.clone())).flatten().unwrap_or_default();
    let p = media_cache_dir()?.join(format!("{:08x}-{}", hash(event) as u32, safe_name(&name)));
    Some(p.to_string_lossy().into_owned())
}

fn safe_name(name: &str) -> String {
    let n: String = name.chars().map(|c| if c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') { c } else { '_' }).collect();
    let n = n.trim().trim_start_matches('.').to_string();
    if n.is_empty() { "attachment".into() } else { n }
}

/// The messages of the open chat, and the viewer, say whether their file is being saved.
fn show_saving(app: &App, ui: &AppWindow) {
    for i in 0..app.messages.row_count() {
        let Some(mut m) = app.messages.row_data(i) else { continue };
        let on = with_net(|n| n.pics.saves(m.id.as_str())).unwrap_or(false);
        if m.saving != on {
            m.saving = on;
            app.messages.set_row_data(i, m);
        }
    }
    st(ui).set_viewer_saving(with_net(|n| n.pics.viewing.as_ref().is_some_and(|v| n.pics.saves(v))).unwrap_or(false));
}

/// A message's attachment: saved (`Toast`; where: `features::save_to`), or fetched into the cache
/// and then opened with the system's app, copied or played. `true`: handled.
pub fn save_media(app: &mut App, ui: &AppWindow, mi: usize, then: AfterSave) -> bool {
    let open = then != AfterSave::Toast;
    let Some((account, room)) = open_key(app) else { return false };
    let Some(m) = app.messages.row_data(mi) else { return true };
    if m.media_kind.is_empty() {
        return false;
    }
    // (pressed again while it's on its way)
    if !open && with_net(|n| n.pics.saves(m.id.as_str())).unwrap_or(false) {
        return true;
    }
    let name = with_net(|n| n.pics.names.get(m.id.as_str()).map(|x| x.0.clone())).flatten().unwrap_or_default();
    let name = safe_name(&name);
    let path = if open {
        let Some(p) = cache_path(m.id.as_str()) else { return true };
        p
    } else {
        features::save_to(ui, &name, matches!(m.media_kind.as_str(), "image" | "sticker"))
    };
    if path.is_empty() {
        return true;
    }
    if then == AfterSave::Play {
        with_net(|n| n.to_play = Some((m.id.to_string(), mi as i32)));
    }
    // (its button turns until it's there)
    if then == AfterSave::Toast {
        with_net(|n| n.pics.saving.insert(path.clone(), (account.clone(), m.id.to_string())));
        show_saving(app, ui);
        toast(ui, &format!("Downloading {name}…"));
    }
    // already fetched once: no need to download it again
    if open && std::fs::metadata(&path).is_ok_and(|m| m.len() > 0) && then != AfterSave::Open {
        match then {
            AfterSave::Copy => copy_file(ui, &path),
            _ => crate::player::play_message_file(ui, &path, mi as i32),
        }
        return true;
    }
    match then {
        AfterSave::Open | AfterSave::Play => toast(ui, "Opening…"),
        AfterSave::Copy => toast(ui, "Copying…"),
        AfterSave::Toast | AfterSave::View => {}
    }
    account_cmd(&account, AccountCommand::SaveMedia { room, event: m.id.to_string(), path, then });
    true
}

/// A video or audio attachment clicked: Zeux's player streams it when it can (an unencrypted
/// file plays while it downloads), else it's fetched first; without libmpv the system's app
/// opens it, or it's only saved when its name isn't a video's or a sound's.
pub fn play_media(app: &mut App, ui: &AppWindow, mi: usize) {
    let Some((account, room)) = open_key(app) else { return };
    let Some(m) = app.messages.row_data(mi) else { return };
    if !crate::player::available() {
        let name = with_net(|n| n.pics.names.get(m.id.as_str()).map(|x| x.0.clone())).flatten().unwrap_or_default();
        save_media(app, ui, mi, if core::media::named_as_media(&safe_name(&name)) { AfterSave::Open } else { AfterSave::Toast });
        return;
    }
    let Some(path) = cache_path(m.id.as_str()) else { return };
    // fetched before: straight from the cache
    if std::fs::metadata(&path).is_ok_and(|x| x.len() > 0) {
        crate::player::play_message_file(ui, &path, mi as i32);
        return;
    }
    with_net(|n| n.to_play = Some((m.id.to_string(), mi as i32)));
    // its card or picture says it's loading (the player clears it once it has the file)
    st(ui).set_media_fetching(m.id.clone());
    account_cmd(&account, AccountCommand::StreamUrl { room, event: m.id.to_string(), path });
}

/// Fetches the attachment the player couldn't stream, whole (`player::fetched` has it then).
/// `false`: its message isn't in the open chat.
pub fn fetch_playing(id: &str) -> bool {
    crate::with_app(|app, _| {
        let Some((account, room)) = open_key(app) else { return false };
        let Some(path) = cache_path(id).filter(|_| app.messages.iter().any(|m| m.id == id)) else { return false };
        with_net(|n| n.to_play_whole = Some(path.clone()));
        account_cmd(&account, AccountCommand::SaveMedia { room, event: id.to_string(), path, then: AfterSave::Play });
        true
    })
}

/// A fetched attachment onto the clipboard: a picture as a picture (it pastes anywhere),
/// anything else as the file itself.
fn copy_file(ui: &AppWindow, path: &str) {
    let bytes = std::fs::read(path).unwrap_or_default();
    let is_picture = core::media::sniff(&bytes).is_some_and(core::media::can_decode);
    let r = if is_picture {
        match core::media::decode(&bytes, 8192) {
            Ok(p) => {
                let img = crate::arboard::ImageData { width: p.width as usize, height: p.height as usize, bytes: p.rgba.to_vec().into() };
                crate::features::clipboard(|c| c.set_image(img)).map(|_| "Image copied")
            }
            Err(_) => crate::features::clipboard(|c| c.set().file_list(&[path])).map(|_| "File copied"),
        }
    } else {
        crate::features::clipboard(|c| c.set().file_list(&[path])).map(|_| "File copied")
    };
    match r {
        Ok(t) => toast(ui, t),
        Err(e) => toast(ui, &format!("Couldn't copy: {e}")),
    }
}

/// Someone's profile picture (or a server's icon), whole: shown in the viewer, copied, or
/// saved where the user picks. `key` is the picture's `avatar_key`, `name` whose it is.
pub fn avatar_action(ui: &AppWindow, key: &str, name: &str, what: &'static str) {
    let Some((account, url)) = key.split_once(AVATAR_SEP) else { return };
    let Some(dir) = media_cache_dir() else { return };
    let path = dir.join(format!("avatar-{:08x}", hash(url) as u32)).to_string_lossy().into_owned();
    if what == "view" {
        // the small one at once, the whole one when it's here
        let s = st(ui);
        s.set_viewer_upload(false);
        s.set_viewer_image(avatar_of(key));
        // a moving one plays with its small frames until the whole file's are here
        let an = avatar_anim(key);
        s.set_viewer_frames(an.frames);
        s.set_viewer_frame_ms(an.ms);
        s.set_viewer_title(format!("{name}'s picture").into());
        s.set_viewer_w(0);
        s.set_viewer_h(0);
        s.set_viewer_has_link(false);
        s.set_viewer_loading(true);
        // (no other pictures to go to)
        s.set_viewer_prev(false);
        s.set_viewer_next(false);
        s.set_show_image(true);
        with_net(|n| {
            n.pics.viewer = None;
            n.pics.viewing = None;
            n.viewer_avatar = Some((key.to_string(), name.to_string()));
        });
    }
    with_net(|n| n.avatar_after.insert(path.clone(), (what, name.to_string())));
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 0) {
        return avatar_fetched(ui, &path);
    }
    if what == "copy" {
        toast(ui, "Copying…");
    }
    account_cmd(account, AccountCommand::SaveAvatar { url: url.to_string(), path, then: AfterSave::View });
}

/// A profile picture fetched whole into the cache: what was asked for it.
fn avatar_fetched(ui: &AppWindow, path: &str) {
    let Some((what, name)) = with_net(|n| n.avatar_after.remove(path)).flatten() else { return };
    let bytes = std::fs::read(path).unwrap_or_default();
    let mime = core::media::sniff(&bytes);
    match what {
        "view" => {
            if !st(ui).get_show_image() {
                return;
            }
            // decoded off the UI thread (a moving one takes a moment): the small one shows
            // and plays meanwhile
            std::thread::spawn(move || {
                // the still at once, then a moving one's sharper frames
                let show = move |still: Option<core::media::Picture>, anim: Option<core::media::Animation>, more: bool, error: Option<String>| {
                    let name = name.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        let ui = crate::ui();
                        let s = st(&ui);
                        // still the picture on screen
                        let same = with_net(|n| n.viewer_avatar.as_ref().is_some_and(|v| v.1 == name)).unwrap_or(false);
                        if !s.get_show_image() || !same {
                            return;
                        }
                        if let Some(p) = &still {
                            s.set_viewer_image(to_image(p));
                            // its sharp first frame while the frames are decoded
                            if more {
                                s.set_viewer_frames(ModelRc::default());
                            }
                        }
                        if let Some(a) = anim.filter(|a| a.frames.len() > 1) {
                            let (ms, frames) = anim_frames(&a);
                            s.set_viewer_frames(model(frames));
                            s.set_viewer_frame_ms(ms as i32);
                        }
                        if let Some(e) = &error {
                            toast(&ui, &format!("Couldn't show the picture: {e}"));
                        }
                        if !more {
                            s.set_viewer_loading(false);
                        }
                    });
                };
                let shown = show.clone();
                if let Err(e) = core::media::in_steps(&bytes, 4096, true, move |p, a, more| shown(p, a, more, None)) {
                    show(None, None, false, Some(e));
                }
            });
        }
        "copy" => copy_file(ui, path),
        _ => {
            let ext = match mime {
                Some("image/png") => "png",
                Some("image/jpeg") => "jpg",
                Some("image/gif") => "gif",
                Some("image/webp") => "webp",
                Some("image/jxl") => "jxl",
                _ => "img",
            };
            let to = features::save_to(ui, &format!("{}.{ext}", safe_name(&name)), true);
            if to.is_empty() {
                return;
            }
            match std::fs::copy(path, &to) {
                Ok(_) => toast(ui, &format!("Saved to {to}")),
                Err(e) => toast(ui, &format!("Couldn't save it: {e}")),
            }
        }
    }
}

/// A link to a message that opens in any Matrix app (matrix.to), or a link embed's address.
pub fn copy_link(app: &mut App, ui: &AppWindow, mi: usize) {
    let Some(m) = app.messages.row_data(mi) else { return };
    let s = st(ui);
    let playing = s.get_show_player() && s.get_player_link() && s.get_player_msg_id() == m.id;
    let link = if playing {
        s.get_player_url().to_string()
    } else if let Some(e) = m.embeds.row_data(0).filter(|_| m.media_kind.is_empty()) {
        e.url.to_string()
    } else {
        let Some((account, room)) = open_key(app) else { return };
        message_link(&account, &room, &m.id)
    };
    match crate::features::clipboard(|c| c.set_text(link)) {
        Ok(()) => toast(ui, "Link copied"),
        Err(e) => toast(ui, &format!("Couldn't copy: {e}")),
    }
}

/// A link to the account's message `event` in `room` that opens in any Matrix app (matrix.to).
pub fn message_link(account: &str, room: &str, event: &str) -> String {
    let via = account.rsplit_once(':').map(|x| x.1).unwrap_or_default();
    format!("https://matrix.to/#/{room}/{event}?via={via}")
}

/// The viewer's link: to the message whose picture is on screen.
pub fn copy_viewer_link(app: &mut App, ui: &AppWindow) {
    let Some(id) = with_net(|n| n.pics.viewing.clone()).flatten() else { return };
    if let Some(i) = (0..app.messages.row_count()).find(|&i| app.messages.row_data(i).is_some_and(|m| m.id.as_str() == id)) {
        copy_link(app, ui, i);
    }
}

/// The viewer's Save: the original file of the picture on screen. `true`: handled.
pub fn save_viewer_original(app: &mut App, ui: &AppWindow) -> bool {
    // a profile picture: its original file
    if let Some((key, name)) = with_net(|n| n.viewer_avatar.clone()).flatten() {
        avatar_action(ui, &key, &name, "save");
        return true;
    }
    let Some(id) = with_net(|n| n.pics.viewing.clone()).flatten() else { return false };
    let Some(i) = (0..app.messages.row_count()).find(|&i| app.messages.row_data(i).is_some_and(|m| m.id.as_str() == id)) else { return false };
    save_media(app, ui, i, AfterSave::Toast)
}

/// Files picked with the system's dialog (several at once).
fn pick_files() -> Vec<String> {
    if let Some(dir) = std::env::var_os("ZEUX_TEST_FILES") {
        let names = std::env::var("ZEUX_TEST_ATTACH").unwrap_or_default();
        return names.split('|').filter(|n| !n.is_empty()).map(|n| std::path::PathBuf::from(&dir).join(n).to_string_lossy().into_owned()).collect();
    }
    #[cfg(target_os = "android")]
    return crate::android::pick(true, || with_app(attach));
    #[cfg(not(target_os = "android"))]
    {
    let mut d = rfd::FileDialog::new();
    if let Some(pics) = std::env::var_os("USERPROFILE").map(|h| std::path::PathBuf::from(h).join("Pictures")).filter(|p| p.is_dir()) {
        d = d.set_directory(pics);
    }
    d.pick_files().unwrap_or_default().into_iter().map(|p| p.display().to_string()).collect()
    }
}

/// The chat on screen, if files can be sent to it (a Matrix room or DM); else says why.
/// Where the composer's files go, and whether only pictures can (Mumble carries a picture
/// inside the message, and nothing else).
fn upload_target(app: &App, ui: &AppWindow) -> Option<((String, String), bool)> {
    let Some((account, room)) = open_key(app) else {
        toast(ui, "Open a chat to send files");
        return None;
    };
    let uploads = with_net(|n| n.accounts.iter().find(|a| a.id == account).map(|a| caps(a.protocol).uploads)).flatten();
    match uploads {
        Some(core::Uploads::Any) => Some(((account, room), false)),
        Some(core::Uploads::Pictures) => Some(((account, room), true)),
        _ => {
            toast(ui, "Files can't be sent here");
            None
        }
    }
}

fn size_text(b: u64) -> String {
    match b {
        b if b < 1024 => format!("{b} B"),
        b if b < 1 << 20 => format!("{:.0} KB", b as f64 / 1024.0),
        b => format!("{:.1} MB", b as f64 / 1048576.0),
    }
}

/// Puts a file in the chat's composer, to go with the next Enter; pictures get a thumbnail.
fn add_pending(ui: &AppWindow, key: (String, String), path: String) {
    let p = std::path::Path::new(&path);
    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
    let len = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    if len > 100 << 20 {
        toast(ui, &format!("{name} is over 100 MB; most servers won't take it"));
    }
    let opts = crate::convert::for_file(&path, upload_defaults(ui));
    with_net(|n| n.pending.entry(key.clone()).or_default().push(PendingUpload { path: path.clone(), name: name.clone(), size: size_text(len), thumb: None, opts }));
    // the thumbnail (a video's first frame), off the UI thread
    let picture = len < 40 << 20 && core::media::can_decode(core::media::mime_of_name(&name));
    let video = kind_of(&name) == "video";
    if picture || video {
        std::thread::spawn(move || {
            let pic = if video {
                crate::convert::poster(&path, 480)
            } else {
                std::fs::read(&path).ok().and_then(|b| core::media::decode(&b, 480).ok())
            };
            let Some(pic) = pic else { return };
            let _ = slint::invoke_from_event_loop(move || {
                with_net(|n| {
                    if let Some(f) = n.pending.get_mut(&key).and_then(|v| v.iter_mut().find(|f| f.path == path)) {
                        f.thumb = Some(to_image(&pic));
                    }
                });
                // the app may be busy (a dialog's own event loop): then the next refresh shows it
                APP.with(|a| {
                    if let Ok(mut a) = a.try_borrow_mut() {
                        if let Some(app) = a.as_mut() {
                            show_pending(app, &crate::ui());
                        }
                    }
                });
            });
        });
    }
}

/// The open chat's waiting files, in the composer.
pub fn show_pending(app: &App, ui: &AppWindow) {
    let key = open_key(app);
    let v: Vec<PendingFile> = with_net(|n| {
        key.and_then(|k| n.pending.get(&k))
            .map(|v| {
                v.iter()
                    .map(pending_row)
                    .collect()
            })
            .unwrap_or_default()
    })
    .unwrap_or_default();
    st(ui).set_pending_files(model(v));
}

/// The composer's +: files to send with the next Enter.
pub fn attach(app: &mut App, ui: &AppWindow) {
    if upload_target(app, ui).is_some() {
        attach_files(app, ui, pick_files());
    }
}

/// Text or files another app shared to Zeux: into the open chat's message box, where they can
/// still go to another chat (they aren't sent).
#[cfg(target_os = "android")]
pub fn shared_here(app: &mut App, ui: &AppWindow, text: &str, files: Vec<String>) {
    if open_key(app).is_none() {
        toast(ui, "Open a chat first, then share to Zeux again");
        return;
    }
    if !text.is_empty() {
        let s = st(ui);
        let was = s.get_draft();
        crate::put_draft(ui, &if was.is_empty() { text.to_string() } else { format!("{was}\n{text}") });
    }
    if !files.is_empty() {
        attach_files(app, ui, files);
    }
    st(ui).set_phone_page(1);
}

/// The message box's "+": what to send is picked from the phone's pictures first, on a computer
/// from its files.
pub fn open_attach(app: &mut App, ui: &AppWindow) {
    #[cfg(target_os = "android")]
    if upload_target(app, ui).is_some() {
        crate::android::gallery::open(ui);
    }
    #[cfg(not(target_os = "android"))]
    attach(app, ui);
}

/// These files, to send with the next Enter.
pub fn attach_files(app: &mut App, ui: &AppWindow, files: Vec<String>) {
    let Some((key, pictures_only)) = upload_target(app, ui) else { return };
    let mut left_out = Vec::new();
    for path in files {
        if pictures_only && kind_of(&path) != "image" {
            left_out.push(std::path::Path::new(&path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
            continue;
        }
        add_pending(ui, key.clone(), path);
    }
    if !left_out.is_empty() {
        toast(ui, &format!("Mumble takes pictures only: {} left out", left_out.join(", ")));
    }
    show_pending(app, ui);
    // back to the box, so Enter sends
    let s = st(ui);
    s.set_focus_composer(s.get_focus_composer() + 1);
}

pub fn remove_pending(app: &mut App, ui: &AppWindow, i: usize) {
    if let Some(k) = open_key(app) {
        with_net(|n| {
            if let Some(v) = n.pending.get_mut(&k) {
                if i < v.len() {
                    v.remove(i);
                }
            }
        });
    }
    show_pending(app, ui);
}

/// A waiting file looked at: a picture in the viewer, a video or a sound in the player, each with
/// what it can be sent as; anything else in a small dialog.
pub fn preview_pending(app: &mut App, ui: &AppWindow, i: usize) {
    let Some(k) = open_key(app) else { return };
    let Some(f) = with_net(|n| n.pending.get(&k).and_then(|v| v.get(i).cloned())).flatten() else { return };
    let s = st(ui);
    s.set_upload_index(i as i32);
    s.set_upload_file(pending_row(&f));
    if viewable(&f.name) {
        return view_pending(app, ui, &k, i, &f);
    }
    if matches!(kind_of(&f.name), "video" | "audio") && crate::player::available() {
        show_options(ui, &f);
        crate::player::play_file(ui, &f.path);
        s.set_player_upload(s.get_show_player());
        return;
    }
    s.set_upload_kind(kind_of(&f.name).into());
    s.set_upload_note("".into());
    s.set_upload_has_image(false);
    show_options(ui, &f);
    s.set_show_upload(true);
    // the picture at a size that fills the preview, off the UI thread
    let (path, kind) = (f.path.clone(), kind_of(&f.name));
    if matches!(kind, "image" | "video") {
        std::thread::spawn(move || {
            let pic = if kind == "video" {
                crate::convert::poster(&path, 1280)
            } else {
                std::fs::read(&path).ok().and_then(|b| core::media::decode(&b, 1600).ok())
            };
            let note = pic.as_ref().map(|p| format!("{} × {}", p.width, p.height)).unwrap_or_default();
            let _ = slint::invoke_from_event_loop(move || {
                let ui = crate::ui();
                let s = st(&ui);
                if !s.get_show_upload() || s.get_upload_index() != i as i32 {
                    return;
                }
                if let Some(p) = pic {
                    s.set_upload_image(to_image(&p));
                    s.set_upload_has_image(true);
                    if kind == "image" {
                        s.set_upload_note(note.into());
                    }
                }
            });
        });
    }
}

fn viewable(name: &str) -> bool {
    core::media::can_decode(core::media::mime_of_name(name))
}

/// A waiting picture in the viewer: its thumbnail at once, stretched to the size of the whole one,
/// which is read off the UI thread; a moving one plays once its frames are there.
fn view_pending(app: &App, ui: &AppWindow, key: &(String, String), i: usize, f: &PendingUpload) {
    let s = st(ui);
    show_options(ui, f);
    with_net(|n| {
        n.pics.viewer = None;
        n.pics.viewing = None;
        n.viewer_avatar = None;
    });
    s.set_viewer_upload(true);
    s.set_viewer_saving(false);
    s.set_viewer_has_link(false);
    s.set_viewer_prev(pending_near(app, i, -1).is_some());
    s.set_viewer_next(pending_near(app, i, 1).is_some());
    s.set_viewer_title(format!("{} · {}", f.name, f.size).into());
    s.set_viewer_image(f.thumb.clone().unwrap_or_default());
    s.set_viewer_frames(ModelRc::default());
    s.set_viewer_w(0);
    s.set_viewer_h(0);
    s.set_viewer_loading(true);
    s.set_show_image(true);
    let (path, key) = (f.path.clone(), key.clone());
    // (the viewer may be closed, or at another picture, by the time it's read)
    let still_there = move |path: &str| {
        let ui = crate::ui();
        let s = st(&ui);
        let at = s.get_upload_index().max(0) as usize;
        s.get_show_image() && s.get_viewer_upload() && with_net(|n| n.pending.get(&key).and_then(|v| v.get(at)).is_some_and(|f| f.path == path)).unwrap_or(false)
    };
    std::thread::spawn(move || {
        let bytes = std::fs::read(&path).unwrap_or_default();
        let pic = core::media::decode(&bytes, 4096);
        let (moves, whole) = (core::media::is_animated(&bytes), path.clone());
        let there = still_there.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if !there(&whole) {
                return;
            }
            let ui = crate::ui();
            let s = st(&ui);
            match pic {
                Ok(p) => {
                    s.set_viewer_image(to_image(&p));
                    s.set_viewer_w(p.width as i32);
                    s.set_viewer_h(p.height as i32);
                }
                Err(e) => toast(&ui, &format!("Couldn't show it: {e}")),
            }
            s.set_viewer_loading(moves);
        });
        if !moves {
            return;
        }
        let anim = core::media::decode_animation(&bytes, 1600);
        let _ = slint::invoke_from_event_loop(move || {
            if !still_there(&path) {
                return;
            }
            let ui = crate::ui();
            let s = st(&ui);
            if let Some(a) = anim {
                let (ms, frames) = anim_frames(&a);
                s.set_viewer_frame_ms(ms as i32);
                s.set_viewer_frames(model(frames));
            }
            s.set_viewer_loading(false);
        });
    });
}

/// The waiting picture before (`dir` < 0) or after the one at `at`.
fn pending_near(app: &App, at: usize, dir: i32) -> Option<usize> {
    let key = open_key(app)?;
    let names: Vec<String> = with_net(|n| n.pending.get(&key).map(|v| v.iter().map(|f| f.name.clone()).collect())).flatten()?;
    let pic = |j: &usize| viewable(&names[*j]);
    if dir < 0 { (0..at.min(names.len())).rev().find(pic) } else { (at + 1..names.len()).find(pic) }
}

/// The viewer's way from one waiting picture to the next.
pub fn step_pending(app: &mut App, ui: &AppWindow, dir: i32) {
    if let Some(i) = pending_near(app, st(ui).get_upload_index().max(0) as usize, dir) {
        preview_pending(app, ui, i);
    }
}

fn show_options(ui: &AppWindow, f: &PendingUpload) {
    let s = st(ui);
    let a = crate::convert::applies(&f.path);
    s.set_up_can_mp4(a.mp4);
    s.set_up_can_png(a.png);
    s.set_up_can_ogg(a.ogg);
    s.set_up_can_jxl(a.jxl);
    s.set_up_mp4(f.opts.mp4);
    s.set_up_png(f.opts.png);
    s.set_up_ogg(f.opts.ogg);
    s.set_up_jxl(f.opts.jxl);
}

/// A switch in the preview: what this one file is sent as.
pub fn pending_option(app: &mut App, ui: &AppWindow, what: &str, on: bool) {
    let Some(k) = open_key(app) else { return };
    let i = st(ui).get_upload_index().max(0) as usize;
    let f = with_net(|n| {
        let f = n.pending.get_mut(&k)?.get_mut(i)?;
        match what {
            "mp4" => f.opts.mp4 = on,
            "png" => f.opts.png = on,
            "ogg" => f.opts.ogg = on,
            "jxl" => f.opts.jxl = on,
            _ => {}
        }
        // one at a time: a picture isn't sent both as PNG and as JPEG XL
        if on {
            let o = &mut f.opts;
            *o = crate::convert::Options { mp4: what == "mp4" && o.mp4, png: what == "png" && o.png, ogg: what == "ogg" && o.ogg, jxl: what == "jxl" && o.jxl };
        }
        Some(f.clone())
    })
    .flatten();
    if let Some(f) = f {
        show_options(ui, &f);
        st(ui).set_upload_file(pending_row(&f));
    }
    show_pending(app, ui);
}

/// The preview's play button: the waiting video or audio, in the player.
pub fn play_pending(app: &mut App, ui: &AppWindow) {
    let Some(k) = open_key(app) else { return };
    let i = st(ui).get_upload_index().max(0) as usize;
    if let Some(path) = with_net(|n| n.pending.get(&k).and_then(|v| v.get(i)).map(|f| f.path.clone())).flatten() {
        crate::player::play_file(ui, &path);
    }
}

/// Files wait in the open chat's composer.
pub fn has_pending(app: &App) -> bool {
    open_key(app).is_some_and(|k| with_net(|n| n.pending.get(&k).is_some_and(|v| !v.is_empty())).unwrap_or(false))
}

/// The chat was scrolled near its top: ask for older messages (ChatPanel asks; one request at
/// a time, and none once the start of the room is there).
pub fn load_older(app: &mut App, ui: &AppWindow) {
    let Some((account, room)) = open_key(app) else { return };
    if st(ui).get_history_start() {
        return;
    }
    let busy = with_net(|n| n.older_asked.is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(3))).unwrap_or(true);
    if busy {
        return;
    }
    with_net(|n| n.older_asked = Some(std::time::Instant::now()));
    account_cmd(&account, AccountCommand::LoadOlder { room });
}

/// The member list is scrolled to its end: where it comes piece by piece, the next one.
pub fn more_members(app: &mut App, ui: &AppWindow) {
    let Some((account, room)) = room_key(app).filter(|_| caps(chat_protocol(app)).long_lists) else { return };
    // (a filter's few rows end soon, and aren't the list)
    if !st(ui).get_member_filter().is_empty() {
        return;
    }
    let have = with_net(|n| n.members.get(&(account.clone(), room.clone())).map(Vec::len)).flatten().unwrap_or(0) as u32;
    if have > 0 {
        account_cmd(&account, AccountCommand::MoreMembers { room, have });
    }
}

/// Ctrl+V in the composer: files copied in a file manager, or a picture (a screenshot, a
/// browser's Copy Image), wait to be sent. `false`: nothing for us, paste text as usual.
pub fn paste_image(app: &mut App, ui: &AppWindow) -> bool {
    use crate::features::clipboard;
    // files (text/uri-list): each one waits, as from the + button
    let files: Vec<String> = clipboard(|c| c.get().file_list())
        .unwrap_or_default()
        .into_iter()
        .filter(|p| p.is_file())
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    if !files.is_empty() {
        let Some((key, pictures_only)) = upload_target(app, ui) else { return true };
        let mut left_out = Vec::new();
        for path in files {
            if pictures_only && kind_of(&path) != "image" {
                left_out.push(std::path::Path::new(&path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
                continue;
            }
            add_pending(ui, key.clone(), path);
        }
        if !left_out.is_empty() {
            toast(ui, &format!("Mumble takes pictures only: {} left out", left_out.join(", ")));
        }
        show_pending(app, ui);
        return true;
    }
    let Ok(img) = clipboard(|c| c.get_image()) else { return false };
    // a picture with text beside it: the picture, unless the text is what was copied (a
    // spreadsheet's cells come with a picture of them too); a browser's Copy Image gives its
    // address, or an <img>, as the text
    let text = clipboard(|c| c.get_text()).unwrap_or_default();
    let text = text.trim();
    let just_address = !text.contains(char::is_whitespace) && (text.starts_with("http://") || text.starts_with("https://") || text.starts_with("data:"));
    let img_html = || clipboard(|c| c.get().html()).is_ok_and(|h| h.contains("<img"));
    if !text.is_empty() && !just_address && !img_html() {
        return false;
    }
    let Some((key, _)) = upload_target(app, ui) else { return true };
    let Some(dir) = media_cache_dir() else { return true };
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let path = dir.join(format!("pasted-{secs}.png"));
    let _ = app;
    // written off the UI thread (a big screenshot takes a moment to compress); it waits to be
    // sent once it's on disk
    let (w, h, bytes) = (img.width as u32, img.height as u32, img.bytes.into_owned());
    std::thread::spawn(move || {
        let res = (|| -> Result<(), Box<dyn std::error::Error>> {
            let f = std::io::BufWriter::new(std::fs::File::create(&path)?);
            let mut enc = png::Encoder::new(f, w, h);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            enc.set_compression(png::Compression::Fast);
            enc.write_header()?.write_image_data(&bytes)?;
            Ok(())
        })()
        .map_err(|e| e.to_string());
        let path = path.to_string_lossy().into_owned();
        let _ = slint::invoke_from_event_loop(move || {
            let ui = crate::ui();
            if let Err(e) = res {
                toast(&ui, &format!("Couldn't paste the picture: {e}"));
                return;
            }
            add_pending(&ui, key, path);
            APP.with(|a| {
                if let Ok(mut a) = a.try_borrow_mut() {
                    if let Some(app) = a.as_mut() {
                        show_pending(app, &ui);
                    }
                }
            });
        });
    });
    true
}

/// The chat on screen: (account, room).
/// The open chat's members, as the account last listed them.
pub fn open_members(app: &App) -> Option<Vec<Member>> {
    let key = room_key(app)?;
    with_net(|n| n.members.get(&key).cloned()).flatten()
}

/// Everyone in the chats opened so far.
pub fn all_members() -> Vec<Member> {
    with_net(|n| n.members.values().flatten().cloned().collect()).unwrap_or_default()
}

/// The chat `key` is on screen now: the account of the one before, if another, hears that
/// its room isn't (its new messages stay unread). Same account: its `Open` replaces the room.
fn set_open(key: &(String, String)) {
    // (a chat opens at its latest messages, also one left at older ones)
    let old = with_net(|n| {
        n.at_old = false;
        n.behind = None;
        n.refill = None;
        n.pics.wanted.clear();
        n.here = None;
        n.read_now(key);
        n.open.replace(key.clone())
    })
    .flatten();
    st(&crate::ui()).set_viewing_old(false);
    // what the title bar's island showed for it is seen
    crate::notify::seen(&crate::ui(), &key.0, &key.1);
    #[cfg(target_os = "android")]
    crate::android::note_away(&key.0, &key.1);
    if let Some(old) = old.filter(|o| o.0 != key.0) {
        account_cmd(&old.0, AccountCommand::Close);
    }
}

/// The chat in front of you: a room or DM page, not Home's overview or friends, nor a
/// server's own page (`open_key` still names a room there: the server's last or first).
fn on_screen(app: &App, ui: &AppWindow) -> Option<(String, String)> {
    let s = st(ui);
    let chat = if app.ws == 0 { s.get_home_page() == "dm" } else { !s.get_server_home() };
    if chat { open_key(app) } else { None }
}

/// The same, but the room a thread on screen is in.
pub fn room_on_screen(app: &App, ui: &AppWindow) -> Option<(String, String)> {
    on_screen(app, ui).and_then(|_| room_key(app))
}

/// The chat in front of you, the demo's too (no account there, and any name that tells them apart).
pub fn chat_on_screen(app: &App, ui: &AppWindow) -> Option<(String, String)> {
    if is_real(app) {
        return on_screen(app, ui);
    }
    let s = st(ui);
    let chat = if app.ws == 0 { s.get_home_page() == "dm" } else { !s.get_server_home() };
    chat.then(|| (String::new(), format!("{}/{}/{}/{}/{}", app.p, app.ws, app.server, s.get_channel_name(), s.get_thread_root())))
}

/// The message has been sent: until then its ID is only ours, and nobody else would know what
/// is being answered.
fn answerable(app: &App, id: &str) -> bool {
    !id.is_empty() && !app.messages.iter().any(|m| m.id == id && (m.pending || m.failed))
}

/// The message being answered, once: the banner goes with it.
pub fn reply_taken(app: &mut App, ui: &AppWindow) -> Option<String> {
    let on = !st(ui).get_reply_to().is_empty();
    app.reply = None;
    st(ui).set_reply_to("".into());
    with_net(|n| n.reply_event.take()).flatten().filter(|r| on && answerable(app, r))
}

/// After anything you did (lib.rs `with_app`): left the chat for a page that isn't one (Home,
/// friends, a server's page), its account hears that it isn't on screen, so what comes into
/// it stays unread and in the inbox. Before, the room stayed "open" to its account, and every
/// new message was marked read as it came in.
pub fn screen_changed(app: &App, ui: &AppWindow) {
    thread_local! {
        /// Home's page when your bar was last filled in.
        static PAGE: RefCell<SharedString> = RefCell::default();
    }
    let page = if app.ws == 0 { st(ui).get_home_page() } else { SharedString::new() };
    if PAGE.with(|p| p.replace(page.clone()) != page) {
        show_me(app, ui);
    }
    let now = on_screen(app, ui);
    let gone = with_net(|n| if n.open.is_some() && n.open != now { n.open.take() } else { None }).flatten();
    if let Some((account, _)) = gone {
        account_cmd(&account, AccountCommand::Close);
    }
}

/// Zeux got or lost the focus: the chat on screen is read as messages come only while it has
/// it; back in front, what came meanwhile is read (an `Open` of the same room).
pub fn focus_changed(focused: bool) {
    #[cfg(windows)]
    if focused {
        crate::toasts::seen();
    }
    let Some(Some(key)) = with_net(|n| n.open.clone()) else { return };
    // older messages are on screen: they stay, and nothing is read by looking at them
    if with_net(|n| n.at_old).unwrap_or(false) {
        return;
    }
    if focused {
        with_net(|n| n.read_now(&key));
        account_cmd(&key.0, AccountCommand::Open { room: key.1, read: true });
    } else {
        account_cmd(&key.0, AccountCommand::Close);
    }
}

/// The account's platform crashed and is back, knowing nothing of what it was asked: what never
/// came is asked for again, and the open chat opened again.
fn restarted(app: &App, ui: &AppWindow, account: &str) {
    let mine = with_net(|n| {
        n.pics.on_way.clear();
        n.pics.saving.retain(|_, s| s.0 != account);
        n.pics.asked.retain(|k| n.pics.thumbs.contains_key(k));
        n.pics.asked_links.retain(|k| n.pics.previews.contains_key(k));
        n.invites_busy.retain(|k| k.0 != account);
        n.joining.retain(|k| k.0 != account);
        n.talking.remove(account);
        n.news_asked.retain(|k, _| k.0 != account);
        let mine = n.open.clone().filter(|o| o.0 == account);
        if mine.is_some() {
            n.older_asked = None;
            n.at_old = false;
        }
        mine
    })
    .flatten();
    AVATARS.with(|a| {
        let mut a = a.borrow_mut();
        a.asked.retain(|_, x| x.0 != account);
        a.failed.clear();
    });
    let s = st(ui);
    s.set_avatar_rev(s.get_avatar_rev().wrapping_add(1));
    s.set_media_fetching("".into());
    s.set_new_chat_busy(false);
    // (what rang says so again, if it still does)
    with_net(|n| n.rings.retain(|k| k.0 != account));
    show_ring(ui);
    // back into the call you were in
    let room = with_net(|n| n.voice_room.clone().filter(|_| n.voice.as_deref() == Some(account))).flatten();
    if room.is_some() && own_sound(account) {
        call_over(ui, account);
        toast(ui, "Your call ended: what it was in stopped. Join it again.");
    } else if let Some(room) = room {
        account_cmd(account, AccountCommand::Join { channel: room });
        voice_on(ui, account);
    }
    let Some(key) = mine else { return };
    s.set_viewing_old(false);
    s.set_typing("".into());
    if on_screen(app, ui).as_ref() == Some(&key) {
        // (behind another window nothing is read by it)
        let read = ui.global::<crate::Theme>().get_focused();
        account_cmd(&key.0, AccountCommand::Open { room: key.1, read });
    }
}

/// The chat on screen: (account, room); a thread open in it is a room of its own (its key
/// names the room and the thread, see `zeux_core::THREAD`).
pub fn open_key(app: &App) -> Option<(String, String)> {
    let (account, room) = room_key(app)?;
    Some(match crate::threads::current(app) {
        Some(root) => (account, format!("{room}{}{root}", core::THREAD)),
        None => (account, room),
    })
}

/// The room on screen: (account, room), without the thread open in it.
/// Who else `@` reaches in the open chat beside its people: `@room`, `@everyone`, roles
/// (`core::GroupMention`), as its account says. None in the demo.
pub fn mention_groups(app: &App) -> Vec<core::GroupMention> {
    room_key(app).and_then(|k| with_net(|n| n.groups.get(&k).cloned()).flatten()).unwrap_or_default()
}

pub fn room_key(app: &App) -> Option<(String, String)> {
    if !is_real(app) {
        return None;
    }
    if app.ws == 0 {
        return app.dm.and_then(|d| with_net(|n| n.dm_keys.get(d).cloned()).flatten());
    }
    let sd = app.profiles[0].workspaces.get(app.ws)?.servers.get(app.server)?;
    let account = sd.server.id.split(SEP).next()?.to_string();
    let ch = sd.channels.get(app.channel)?;
    (ch.kind != "category").then(|| (account, ch.id.clone()))
}

/// `infos` without who joined and left (the setting off); the "New" line goes to the next one.
fn without_joins(infos: &[core::MessageInfo]) -> Vec<core::MessageInfo> {
    let mut out = Vec::with_capacity(infos.len());
    let mut first_new = false;
    for m in infos {
        if m.join_leave {
            first_new |= m.first_new;
            continue;
        }
        let mut m = m.clone();
        m.first_new |= std::mem::take(&mut first_new);
        out.push(m);
    }
    out
}

/// The joins-and-leaves setting changed: the open chat comes again, with them or without.
pub fn joins_changed(app: &mut App, ui: &AppWindow) {
    if let Some((account, room)) = open_key(app).filter(|_| is_real(app) && !with_net(|n| n.at_old).unwrap_or(false)) {
        with_net(|n| n.anew = true);
        account_cmd(&account, AccountCommand::Open { room, read: ui.global::<crate::Theme>().get_focused() });
    }
}

/// The open chat as its account sent it again, with nothing of what is on screen in it: many
/// messages came meanwhile, and the ones between are still to be loaded.
struct Behind {
    infos: Vec<core::MessageInfo>,
    since: std::time::Instant,
    /// the first message it had when older ones were asked for, and how often they were
    first: String,
    asks: u32,
}

/// The open chat's older rows, on screen from before: its account hasn't loaded them (again)
/// yet (`with_older`).
struct Refill {
    /// the first message the account has now, and had when it was asked for older ones last
    first: String,
    asked: String,
    at: std::time::Instant,
    asks: u32,
}

/// How long a chat stays as it is on screen while the messages between are loaded.
const BEHIND_FOR: Duration = Duration::from_secs(30);
/// Older messages asked for and nothing came: asked for again after this long (a page of
/// events the chat doesn't show brings no news).
const ASK_AGAIN: Duration = Duration::from_secs(3);

thread_local! {
    /// Looks after `Net::behind` and `Net::refill` while there is one.
    static BEHIND: Timer = Timer::default();
}

fn watch_behind() {
    BEHIND.with(|t| {
        if !t.running() {
            t.start(slint::TimerMode::Repeated, Duration::from_millis(400), || crate::with_app(behind_over));
        }
    });
}

/// How often older messages are asked for by Zeux itself. Discord: a few pages only (see
/// `jump_on`).
fn most_asks(app: &App) -> u32 {
    if caps(chat_protocol(app)).few_pages { 4 } else { 60 }
}

/// Where the open chat is scrolled to: the message at the top of the view, and how far up.
fn place(ui: &AppWindow) -> (SharedString, f32) {
    let s = st(ui);
    if s.get_restore_from_bottom() > 0.0 { (s.get_restore_id(), s.get_restore_from_bottom()) } else { (s.get_chat_top_id(), s.get_chat_from_bottom()) }
}

/// The open chat came again (opened again, or its history started anew) without any message
/// that is on screen, while you're scrolled up in it: what's on screen stays, and older ones
/// are asked for until the two meet. `true`: not to be shown yet.
fn behind(app: &App, ui: &AppWindow, account: &str, room: &str, infos: &[core::MessageInfo], at_start: bool) -> bool {
    if open_key(app).is_none_or(|k| k.0 != account || k.1 != room) || app.messages.row_count() == 0 {
        return false;
    }
    if with_net(|n| n.at_old || n.jump.is_some()).unwrap_or(true) || at_start {
        with_net(|n| n.behind = None);
        return false;
    }
    // (nothing at all, and not its start: its history is being loaded anew, more follows)
    if infos.is_empty() {
        return true;
    }
    let (_, up) = place(ui);
    let meets = {
        let have: HashSet<&str> = infos.iter().map(|m| m.id.as_str()).collect();
        app.messages.iter().any(|m| have.contains(m.id.as_str()))
    };
    let most = most_asks(app);
    let ask = with_net(|n| {
        let first = infos.first().map(|m| m.id.clone()).unwrap_or_default();
        let (since, before, asks) = n.behind.take().map_or((std::time::Instant::now(), None, 0), |b| (b.since, Some(b.first), b.asks));
        if meets || up < crate::KEEP_PLACE || since.elapsed() > BEHIND_FOR || asks > most {
            return None;
        }
        // (one request at a time: the next once this one brought something)
        let ask = before.as_ref() != Some(&first);
        n.behind = Some(Behind { infos: infos.to_vec(), since, first, asks: asks + ask as u32 });
        n.older_asked = Some(std::time::Instant::now());
        Some(ask)
    })
    .flatten();
    let Some(ask) = ask else { return false };
    if ask {
        account_cmd(account, AccountCommand::LoadOlder { room: room.to_string() });
    }
    watch_behind();
    true
}

/// The rows (`rows`, by id) that go before `list` (by id too): those above the first one the
/// two share. None shared, or none above it: 0.
fn older_rows(rows: &[&str], list: &[&str]) -> usize {
    let have: HashSet<&str> = list.iter().copied().collect();
    rows.iter().position(|r| have.contains(r)).unwrap_or(0)
}

/// You're scrolled up in the open chat, and its account sent less of its history than what's
/// on screen (opened again, most come with their latest page only): the rows above stay as
/// they are, and are loaded again behind them, the account being asked for older messages up
/// to where you read. Before, the shorter list took their place, and you were somewhere else.
fn with_older(app: &App, ui: &AppWindow, msgs: &mut Vec<Message>, at_start: bool) {
    let (_, up) = place(ui);
    let mut above: Vec<Message> = Vec::new();
    if !at_start && up >= crate::KEEP_PLACE && !msgs.is_empty() {
        let rows: Vec<Message> = app.messages.iter().collect();
        let k = older_rows(&rows.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), &msgs.iter().map(|m| m.id.as_str()).collect::<Vec<_>>());
        // (what comes after another message is said by the one before it, which the shorter
        // list hasn't)
        if let (Some(was), Some(m)) = (rows.get(k), msgs.first_mut()) {
            if k > 0 && was.id == m.id {
                m.day_divider = was.day_divider.clone();
                m.grouped = was.grouped;
            }
        }
        // (the account goes further back than the rows now: what it hasn't of them is deleted)
        let further = rows.get(k).zip(msgs.first()).is_some_and(|(was, m)| was.id != m.id && rows[0].sent_min >= m.sent_min);
        above = rows.into_iter().take(if further { 0 } else { k }).collect();
    }
    with_net(|n| {
        if above.is_empty() {
            n.refill = None;
            return;
        }
        let first = msgs.first().map(|m| m.id.to_string()).unwrap_or_default();
        let r = n.refill.get_or_insert_with(|| Refill { first: String::new(), asked: String::new(), at: std::time::Instant::now(), asks: 0 });
        r.first = first;
    });
    if !above.is_empty() {
        above.append(msgs);
        *msgs = above;
        watch_behind();
    }
}

/// The rows above what the account has loaded are on screen, or nearly: older messages are
/// asked for, one request at a time, until they are its own again.
fn refill_on(app: &App, ui: &AppWindow) {
    let Some((account, room)) = open_key(app) else { return };
    let (top, up) = place(ui);
    let first = with_net(|n| n.refill.as_ref().map(|r| r.first.clone())).flatten();
    let Some(first) = first.filter(|_| up >= crate::KEEP_PLACE) else { return };
    let ids: Vec<SharedString> = app.messages.iter().map(|m| m.id).collect();
    let (Some(loaded), Some(at)) = (ids.iter().position(|i| *i == first.as_str()), ids.iter().position(|i| *i == top)) else { return };
    // (a few messages more than what's in view, so scrolling on finds them there)
    if at >= loaded + REFILL_AHEAD || loaded == 0 {
        return;
    }
    let most = most_asks(app);
    let ask = with_net(|n| {
        let Some(r) = n.refill.as_mut() else { return false };
        if r.asks >= most || (r.asked == r.first && r.at.elapsed() < ASK_AGAIN) {
            return false;
        }
        r.asked = r.first.clone();
        r.at = std::time::Instant::now();
        r.asks += 1;
        n.older_asked = Some(r.at);
        true
    })
    .unwrap_or(false);
    if ask {
        account_cmd(&account, AccountCommand::LoadOlder { room });
    }
}

const REFILL_AHEAD: usize = 20;

/// What waits in `Net::behind` is shown when it waited long enough, or you went to the bottom;
/// and what is above the loaded messages goes on being loaded.
fn behind_over(app: &mut App, ui: &AppWindow) {
    refill_on(app, ui);
    let down = place(ui).1 < crate::KEEP_PLACE;
    let (waits, now) = with_net(|n| {
        let now = n.behind.take_if(|b| down || b.since.elapsed() > BEHIND_FOR);
        (n.behind.is_some() || n.refill.is_some(), now)
    })
    .unwrap_or_default();
    if !waits {
        BEHIND.with(|t| t.stop());
    }
    if let (Some(b), Some((account, room))) = (now, open_key(app)) {
        with_net(|n| n.older_asked = None);
        timeline(app, ui, &account, &room, &b.infos, false);
    }
}

fn timeline(app: &mut App, ui: &AppWindow, account: &str, room: &str, infos: &[core::MessageInfo], at_start: bool) {
    let on = st(ui).get_link_previews();
    let cloud = st(ui).get_cloud_links();
    let shown = (!st(ui).get_show_joins()).then(|| without_joins(infos));
    let mut msgs = with_net(|n| {
        n.pics.links_on = on;
        n.pics.cloud_mode = cloud;
        to_messages(account, shown.as_deref().unwrap_or(infos), &mut n.pics)
    })
    .unwrap_or_default();
    let key = (account.to_string(), room.to_string());
    // older messages (a pin's, a search result's): on screen only, the chat's latest are kept
    if with_net(|n| n.at_old).unwrap_or(false) && open_key(app).as_ref() == Some(&key) {
        // (its latest again, sent before the older ones got here: not what was asked for)
        let wanted = with_net(|n| n.jump.clone()).flatten();
        if wanted.is_none_or(|(id, _)| infos.iter().any(|m| m.id == id)) {
            st(ui).set_loading(false);
            show_messages(app, ui, msgs);
            ask_pictures(app, ui, room, infos);
            ask_previews(account, infos);
        }
        return;
    }
    if open_key(app).as_ref() == Some(&key) {
        let anew = with_net(|n| std::mem::take(&mut n.anew)).unwrap_or(false);
        with_older(app, ui, &mut msgs, at_start || anew);
    }
    let kept = light(&msgs);
    let focused = ui.global::<crate::Theme>().get_focused();
    let newest = infos.iter().filter(|m| m.kind != MsgKind::System).map(|m| m.ts_ms).max().unwrap_or(0);
    with_net(|n| {
        n.msgs.insert(key.clone(), kept.clone());
        n.msgs_ts.insert(key.clone(), newest);
        if n.open.as_ref() == Some(&key) && focused {
            n.read_now(&key);
        }
    });
    let real = with_net(|n| n.real).unwrap_or(false);
    if !real {
        return;
    }
    // keep a copy where the sidebar data lives, so reopening shows it at once
    for w in app.profiles[0].workspaces.iter_mut() {
        for sd in w.servers.iter_mut() {
            if sd.server.id.split(SEP).next() != Some(account) {
                continue;
            }
            for ch in sd.channels.iter_mut().filter(|c| c.id == room) {
                ch.messages = kept.clone();
                ch.loaded = true;
            }
        }
    }
    if let Some(i) = with_net(|n| n.dm_keys.iter().position(|k| *k == key)).flatten() {
        if let Some(d) = app.profiles[0].dms.get_mut(i) {
            d.messages = kept.clone();
            if let Some(m) = msgs.last() {
                d.item.preview = said(m).into();
            }
        }
    }
    if open_key(app) != Some(key) {
        return;
    }
    st(ui).set_loading(false);
    show_messages(app, ui, msgs);
    new_above(app, ui);
    ask_pictures(app, ui, room, infos);
    ask_previews(account, infos);
    // at once: every link, or (when clicked) those from the clouds the user trusts
    let hosts = st(ui).get_cloud_hosts().to_string();
    if cloud == 2 || (cloud == 1 && !hosts.trim().is_empty()) {
        for m in infos.iter().rev().take(120) {
            if let Some(link) = cloud_link(m).filter(|l| cloud == 2 || host_listed(l, &hosts)) {
                cloud_start(&link);
            }
        }
    }
}

/// The link's host is in `hosts` (space or comma separated; a host counts for its subdomains).
fn host_listed(url: &str, hosts: &str) -> bool {
    let rest = url.split_once("://").map_or(url, |x| x.1);
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = host.rsplit_once('@').map_or(host, |x| x.1);
    let host = host.split(':').next().unwrap_or("").to_ascii_lowercase();
    !host.is_empty()
        && hosts.split([' ', ',', '\n']).map(|h| h.trim().trim_start_matches("https://").trim_end_matches('/').to_ascii_lowercase()).filter(|h| !h.is_empty()).any(|h| host == h || host.ends_with(&format!(".{h}")))
}

/// Puts new messages on screen: appends, puts older ones in above, removes or updates rows
/// when it can, so the view stays put (replacing the whole list scrolls to the bottom).
fn show_messages(app: &mut App, ui: &AppWindow, msgs: Vec<Message>) {
    let old: Vec<SharedString> = app.messages.iter().map(|m| m.id).collect();
    // where the rows on screen now start in the new list: 0 when only newer ones came, more when
    // older ones came in above them (scrolled up, or the history loading on its own)
    let at = old.first().and_then(|first| msgs.iter().position(|m| m.id == *first));
    let kept = at.filter(|&k| k + old.len() <= msgs.len() && old.iter().zip(&msgs[k..]).all(|(a, b)| *a == b.id));
    if let Some(k) = kept {
        let added = k + old.len() < msgs.len();
        if added {
            crate::fresh_from(ui, k + old.len());
        }
        let mut above: Vec<Message> = msgs[..k].to_vec();
        if !above.is_empty() {
            app.fill_images(&mut above);
            fill_pictures(&mut above);
            // (put in above the first row on screen, even when that is the chat's first: the
            // list keeps what is shown where it is, also scrolled to the top)
            i_slint_core::model::keep_rows_on_insert(|| {
                for (i, m) in above.into_iter().enumerate() {
                    app.messages.insert(i, m);
                }
            });
            let s = st(ui);
            // the rows that were there moved down by k: what points at them moves with them
            if s.get_cursor_msg() >= 0 {
                s.set_cursor_msg(s.get_cursor_msg() + k as i32);
            }
            if s.get_bar_msg() >= 0 {
                s.set_bar_msg(s.get_bar_msg() + k as i32);
            }
            if s.get_player_message() >= 0 {
                s.set_player_message(s.get_player_message() + k as i32);
            }
            // ChatPanel keeps what was on screen where it was
            s.set_prepend_tick(s.get_prepend_tick() + 1);
        }
        for (i, m) in msgs.iter().enumerate().skip(k) {
            if i < k + old.len() {
                let cur = app.messages.row_data(i);
                if cur.as_ref().is_none_or(|c| !same_message(c, m)) {
                    app.messages.set_row_data(i, m.clone());
                }
            } else {
                app.messages.push(m.clone());
            }
        }
        // the chat follows them only if it's near the bottom (ChatPanel decides)
        if added {
            let s = st(ui);
            // (counted first: a chat that follows them has none below)
            let others = msgs[k + old.len()..].iter().filter(|m| !m.own && !m.system).count() as i32;
            s.set_new_below(s.get_new_below() + others);
            s.set_follow_tick(s.get_follow_tick() + 1);
        }
        return;
    }
    // some rows gone (a message deleted, an echo replaced), the rest in the same order and
    // nothing new: take those rows out instead of rebuilding the list
    let mut next = 0;
    let mut gone: Vec<usize> = Vec::new();
    for (i, id) in old.iter().enumerate() {
        if msgs.get(next).is_some_and(|m| m.id == *id) {
            next += 1;
        } else {
            gone.push(i);
        }
    }
    // (not the oldest ones, above the view: the list wouldn't stay where it is)
    if !msgs.is_empty() && next == msgs.len() && !gone.is_empty() && gone[0] != 0 {
        let s = st(ui);
        for &i in gone.iter().rev() {
            app.messages.remove(i);
            let i = i as i32;
            // the selection moves to the row after a removed one (or the last); the player's
            // message is let go
            let c = s.get_cursor_msg();
            if c > i || (c == i && c >= msgs.len() as i32) {
                s.set_cursor_msg(c - 1);
            }
            if s.get_bar_msg() >= i {
                s.set_bar_msg(-1);
            }
            let p = s.get_player_message();
            if p > i {
                s.set_player_message(p - 1);
            } else if p == i {
                s.set_player_message(-1);
            }
        }
        for (i, m) in msgs.iter().enumerate() {
            let cur = app.messages.row_data(i);
            if cur.as_ref().is_none_or(|c| !same_message(c, m)) {
                app.messages.set_row_data(i, m.clone());
            }
        }
        return;
    }
    set_messages(app, ui, msgs);
}

thread_local! {
    /// The first new message whose bar was answered.
    static NEW_DONE: std::cell::RefCell<SharedString> = std::cell::RefCell::default();
}

/// The open chat's row with "New" over it.
fn first_new(app: &App) -> Option<(usize, SharedString)> {
    app.messages.iter().enumerate().find(|(_, m)| m.first_new).map(|(i, m)| (i, m.id))
}

/// How many new messages the bar over the chat offers to go up to: none while the first of them
/// is likely on screen.
fn new_above(app: &App, ui: &AppWindow) {
    const ON_SCREEN: usize = 15;
    let n = first_new(app)
        .filter(|(i, id)| app.messages.row_count() - i > ON_SCREEN && NEW_DONE.with_borrow(|d| d != id))
        .map_or(0, |(i, _)| app.messages.iter().skip(i).filter(|m| !m.own && !m.system).count());
    st(ui).set_new_above(n as i32);
}

/// The bar was answered: to the first new message, or only put away.
pub fn new_above_done(app: &mut App, ui: &AppWindow, go: bool) {
    st(ui).set_new_above(0);
    let Some((_, id)) = first_new(app) else { return };
    NEW_DONE.set(id.clone());
    if go {
        jump_to(app, ui, &id);
    }
}

fn same_message(a: &Message, b: &Message) -> bool {
    a.id == b.id
        && a.text == b.text
        && a.author == b.author
        && a.avatar == b.avatar
        && a.day_divider == b.day_divider
        && a.first_new == b.first_new
        && a.pending == b.pending
        && a.uploaded == b.uploaded
        && a.saving == b.saving
        && a.mentions_me == b.mentions_me
        && (a.failed, a.waiting, &a.send_error) == (b.failed, b.waiting, &b.send_error)
        && a.time == b.time
        && a.edited == b.edited
        && a.may_delete == b.may_delete
        && a.pinned == b.pinned
        && a.seen == b.seen
        && a.named == b.named
        && a.thread_count == b.thread_count
        && a.thread_latest == b.thread_latest
        && a.thread_time == b.thread_time
        && a.grouped == b.grouped
        && a.reply_author == b.reply_author
        && a.reply_text == b.reply_text
        && a.reply_id == b.reply_id
        && (&a.poll_state, &a.poll_note) == (&b.poll_state, &b.poll_note)
        && a.poll.iter().eq(b.poll.iter())
        && a.image_ready == b.image_ready
        && a.embeds.iter().map(|e| (e.url, e.title, e.has_image, e.frames.row_count())).eq(b.embeds.iter().map(|e| (e.url, e.title, e.has_image, e.frames.row_count())))
        && a.has_image == b.has_image
        && a.reactions.row_count() == b.reactions.row_count()
        && a.reactions.iter().zip(b.reactions.iter()).all(|(x, y)| x.emoji == y.emoji && x.count == y.count && x.mine == y.mine && x.who == y.who)
}

/// Admins first, then who's online (or away), then those the server says nothing about,
/// then who's offline; each group keeps the backend's order.
fn member_group(m: &core::MemberInfo) -> usize {
    match (m.admin, m.presence.as_str()) {
        (true, _) => 0,
        (_, "online" | "idle" | "dnd") => 1,
        (_, "") => 2,
        _ => 3,
    }
}

fn members_in(app: &mut App, ui: &AppWindow, account: &str, room: &str, mut members: Vec<core::MemberInfo>, many: core::MemberCount) {
    members.sort_by_key(member_group);
    let protocol = with_net(|n| n.accounts.iter().find(|a| a.id == account).map(|a| a.protocol)).flatten().unwrap_or("matrix");
    let mut counts = [0usize; 4];
    for m in &members {
        counts[member_group(m)] += 1;
    }
    // how many there are, where only the first of them came (Discord sends the rest as the list
    // is scrolled): as its server says
    if many.online > 0 {
        let (all, online) = (many.all as usize, many.online as usize);
        counts[1] = counts[1].max(online.saturating_sub(counts[0]));
        counts[3] = counts[3].max(all.saturating_sub(online));
    }
    let total = members.len().max(many.all as usize) as i32;
    let mut last = usize::MAX;
    let v: Vec<Member> = members
        .iter()
        .map(|m| {
            let g = member_group(m);
            let section = if g != last {
                last = g;
                format!("{} — {}", ["ADMINS", "ONLINE", "MEMBERS", "OFFLINE"][g], counts[g])
            } else {
                String::new()
            };
            Member {
                name: m.name.clone().into(),
                avatar: avatar_key(account, &m.avatar),
                initials: initials(&m.name),
                color: colour_of(&m.id, &m.name),
                role_color: if m.admin { c(0x56d8f5) } else { Color::from_argb_u8(0, 0, 0, 0) },
                status: m.presence.clone().into(),
                // their status message; without one, their address (when the name hides it; a
                // Discord ID is a number, no address)
                activity: if !m.status.is_empty() {
                    m.status.clone().into()
                } else if m.name != m.id && caps(protocol).readable_ids {
                    m.id.clone().into()
                } else {
                    "".into()
                },
                section: section.into(),
                protocol: protocol.into(),
                id: m.id.clone().into(),
                may_remove: m.may_remove,
                may_ban: m.may_ban,
            }
        })
        .collect();
    let was = with_net(|n| {
        n.member_counts.insert((account.to_string(), room.to_string()), total);
        n.members.insert((account.to_string(), room.to_string()), v.clone())
    })
    .flatten();
    let here = room_key(app).is_some_and(|k| k.0 == account && k.1 == room);
    // the same list again (a busy server says it often): what shows it is as it was
    let shown = !here || app.ws == 0 || {
        let sd = &app.profiles[0].workspaces[app.ws].servers[app.server];
        sd.members == v && sd.member_count == total
    };
    if shown && was.as_ref() == Some(&v) {
        return;
    }
    st(ui).set_members_rev(st(ui).get_members_rev() + 1);
    if !here {
        return;
    }
    if app.ws == 0 {
        crate::features::refresh_members(app, ui);
        return;
    }
    let (ws, sv) = (app.ws, app.server);
    let sd = &mut app.profiles[0].workspaces[ws].servers[sv];
    sd.member_count = total;
    sd.members = v;
    st(ui).set_member_count(sd.member_count);
    crate::features::refresh_members(app, ui);
}

// ------------------------------------------------------------------ hooks from lib.rs

/// A channel of the real profile was opened: ask for its timeline. `true`: handled here.
pub fn open_channel(app: &mut App, ui: &AppWindow) -> bool {
    show_pending(app, ui);
    let Some(key) = open_key(app) else { return false };
    crate::player::chat_changed(ui, &format!("{}\u{1f}{}", key.0, key.1));
    // whoever was typing in the last one isn't here (the new room's news follows)
    if with_net(|n| n.open.as_ref() != Some(&key)).unwrap_or(false) {
        st(ui).set_typing("".into());
    }
    let s = st(ui);
    let (ws, sv, ch) = (app.ws, app.server, app.channel);
    let room = room_key(app).unwrap_or_default();
    let sd = &mut app.profiles[0].workspaces[ws].servers[sv];
    // members: the room's own (Matrix), else what the server had
    if let Some((m, many)) = with_net(|n| Some((n.members.get(&room)?.clone(), n.member_counts.get(&room).copied()))).flatten() {
        sd.member_count = many.unwrap_or(m.len() as i32);
        sd.members = m;
        s.set_member_count(sd.member_count);
        crate::features::refresh_members(app, ui);
    }
    let cached = with_net(|n| {
        n.msgs.get(&key).cloned().map(|mut v| {
            refill(&mut v, &n.pics);
            v
        })
    })
    .flatten();
    let _ = ch;
    s.set_new_above(0);
    match cached {
        Some(m) => {
            s.set_loading(false);
            set_messages(app, ui, m);
        }
        None => {
            s.set_loading(true);
            app.messages.set_vec(vec![]);
        }
    }
    set_open(&key);
    with_net(|n| {
        n.reply_event = None;
        n.older_asked = None;
    });
    s.set_history_start(false);
    account_cmd(&key.0, AccountCommand::Open { room: key.1, read: true });
    chat_lock(ui);
    true
}

/// The voice card names the channel you are in, as the server has it: someone can move you, and
/// a server can keep you out of the one you picked.
fn follow_voice(ui: &AppWindow) {
    let at = with_net(|n| {
        let (account, id) = n.voice_server.as_ref()?.split_once(SEP)?;
        let here = n.servers.get(account)?.iter().find(|s| s.id == id)?;
        let c = here.channels.iter().find(|c| c.users.iter().any(|u| u.is_me))?;
        n.voice_room = Some(c.id.clone());
        Some(c.name.clone())
    });
    if let Some(name) = at.flatten().filter(|_| st(ui).get_in_voice()) {
        st(ui).set_voice_channel(name.into());
    }
}

/// Your bar at the foot of the sidebar: the account of the chat or server you're in (on Home
/// without one open: the account picked, if just one, else your first account with a profile,
/// by the platforms' order in the rail: not by which one connected first, which made it a
/// plugin's account more often than not; a Mumble identity is only a name).
pub fn show_me(app: &App, ui: &AppWindow) {
    if !is_real(app) {
        return;
    }
    let here = if app.ws == 0 {
        // (Home's own pages keep the last DM in mind: it's not on screen)
        app.dm.filter(|_| st(ui).get_home_page() == "dm").and_then(|d| with_net(|n| n.dm_keys.get(d).map(|k| k.0.clone())).flatten())
    } else {
        app.profiles[0].workspaces.get(app.ws).and_then(|w| w.servers.get(app.server)).and_then(|s| s.server.id.split(SEP).next().map(str::to_string))
    };
    let picked: Vec<String> = app.x.accounts_shown.clone();
    let platforms: Vec<&str> = app.profiles[0].workspaces.iter().map(|w| w.kind).collect();
    let Some(a) = with_net(|n| {
        let by_id = here.as_ref().and_then(|id| n.accounts.iter().find(|a| a.id == *id));
        let one_picked = (picked.len() == 1).then(|| n.accounts.iter().find(|a| a.handle == picked[0])).flatten();
        let first = || {
            let at = |a: &core::AccountInfo| platforms.iter().position(|p| *p == a.protocol).unwrap_or(usize::MAX);
            n.accounts.iter().filter(|a| n.profiles.here(&a.id)).min_by_key(|a| (n.profiles.place(&a.id), !caps(a.protocol).profile, at(a), a.id.as_str()))
        };
        by_id.or(one_picked).or_else(first).cloned()
    })
    .flatten() else {
        return;
    };
    let s = st(ui);
    s.set_me_handle(a.handle.clone().into());
    let name = if a.display_name.is_empty() { a.handle.trim_start_matches('@').split([':', '@']).next().unwrap_or("").to_string() } else { a.display_name.clone() };
    if !name.is_empty() {
        s.set_me_initials(initials(&name));
        s.set_me_name(name.into());
    }
    s.set_me_avatar(avatar_key(&a.id, &a.avatar));
}

/// A DM of the real profile was opened.
pub fn open_dm(app: &mut App, ui: &AppWindow) -> bool {
    show_pending(app, ui);
    let Some(key) = open_key(app) else { return false };
    crate::player::chat_changed(ui, &format!("{}\u{1f}{}", key.0, key.1));
    // whoever was typing in the last one isn't here (the new room's news follows)
    if with_net(|n| n.open.as_ref() != Some(&key)).unwrap_or(false) {
        st(ui).set_typing("".into());
    }
    // what was kept of it, with its pictures from the caches
    let cached = with_net(|n| {
        n.msgs.get(&key).cloned().map(|mut v| {
            refill(&mut v, &n.pics);
            v
        })
    })
    .flatten();
    match cached {
        Some(m) => set_messages(app, ui, m),
        None => st(ui).set_loading(true),
    }
    set_open(&key);
    with_net(|n| n.older_asked = None);
    st(ui).set_history_start(false);
    account_cmd(&key.0, AccountCommand::Open { room: key.1, read: true });
    chat_lock(ui);
    true
}

/// Remembers which event a reply is to.
pub fn set_reply(id: &str) {
    with_net(|n| n.reply_event = Some(id.to_string()));
}

thread_local! {
    /// The chat we last said we're typing in, and when.
    static TYPING: RefCell<Option<((String, String), std::time::Instant)>> = const { RefCell::new(None) };
}

/// The message box changed: a typing notification (again every few seconds while it goes
/// on), or that it stopped once the box is empty. Nothing when they're off (Settings → Privacy).
pub fn typing(app: &mut App, ui: &AppWindow) {
    if !is_real(app) || !zeux_core::presence().typing {
        return;
    }
    let Some(key) = open_key(app) else { return };
    let empty = st(ui).get_draft().trim().is_empty();
    let last = TYPING.with(|t| t.borrow().clone());
    match (empty, last) {
        (true, Some((k, _))) => {
            account_cmd(&k.0, AccountCommand::Typing { room: k.1, typing: false });
            TYPING.with(|t| *t.borrow_mut() = None);
        }
        (true, None) => {}
        (false, last) => {
            if last.as_ref().is_some_and(|(k, at)| *k == key && at.elapsed() < Duration::from_secs(3)) {
                return;
            }
            // moved to another chat while typing: that one stops
            if let Some((k, _)) = last.filter(|(k, _)| *k != key) {
                account_cmd(&k.0, AccountCommand::Typing { room: k.1, typing: false });
            }
            account_cmd(&key.0, AccountCommand::Typing { room: key.1.clone(), typing: true });
            TYPING.with(|t| *t.borrow_mut() = Some((key, std::time::Instant::now())));
        }
    }
}

/// Its server ended the session: nothing works until it's added again, or signed in on its site.
fn signed_out(a: &core::AccountInfo) -> bool {
    matches!(&a.status, core::Status::Offline(why) if why.starts_with("signed out"))
}

/// Why nothing can go out in a room now ("": it can). What was written for it stays then.
fn blocked(a: &core::AccountInfo, servers: &[core::ServerInfo], dm: bool, room: &str) -> &'static str {
    let room = core::split_thread(room).0;
    if a.off {
        "Not sent: this account is turned off (Settings → Accounts)"
    } else if signed_out(a) {
        "Not sent: this account is signed out (Settings → Accounts)"
    } else if a.protocol == "mumble" && !servers.iter().any(|s| s.offline.is_empty() && s.channels.iter().any(|c| c.id == room || (dm && c.id.split('/').next() == room.split('/').next()))) {
        "Not sent: this server isn't connected"
    } else {
        ""
    }
}

/// `blocked` for a room of an account, or its platform is one Zeux only reads.
pub fn cannot_send(account: &str, room: &str) -> &'static str {
    with_net(|n| {
        let Some(a) = n.accounts.iter().find(|a| a.id == account) else { return "" };
        let c = caps(a.protocol);
        if c.reads_first && c.read_only {
            return "Not sent: Zeux only reads Discord until you turn on Settings → Accounts → Write to Discord";
        }
        if c.read_only {
            return "Not sent: Zeux only reads this account. Write in its own app";
        }
        let dm = n.dms.get(account).into_iter().flatten().any(|d| d.room == room);
        blocked(a, n.servers.get(account).map_or(&[][..], |s| s.as_slice()), dm, room)
    })
    .unwrap_or("")
}

/// Whether the open chat takes what you write; if not, it says why.
pub fn takes_messages(app: &App, ui: &AppWindow) -> bool {
    let why = open_key(app).map_or("", |(a, r)| cannot_send(&a, &r));
    if !why.is_empty() {
        toast(ui, why);
    }
    why.is_empty()
}

/// Sends an address by itself in the open chat (a GIF's), as the answer to what is answered. What is
/// in the composer stays there.
pub fn send_link(app: &mut App, ui: &AppWindow, url: &str) {
    let Some((account, room)) = open_key(app).filter(|_| takes_messages(app, ui)) else { return };
    back_to_latest(app, ui);
    let s = st(ui);
    let reply = with_net(|n| n.reply_event.take()).flatten().filter(|r| !s.get_reply_to().is_empty() && answerable(app, r));
    s.set_reply_to("".into());
    account_cmd(&account, AccountCommand::Send { room, text: url.into(), reply_to: reply });
}

/// Sends a message in a real chat, then the files waiting in its composer. `true`: handled
/// (nothing to show locally: the echo comes back).
pub fn send_message(app: &mut App, ui: &AppWindow, text: &str) -> bool {
    let Some((account, room)) = open_key(app) else { return false };
    // what's sent goes under the latest messages: show those
    back_to_latest(app, ui);
    // sent: no longer typing
    if TYPING.with(|t| t.borrow_mut().take()).is_some() {
        account_cmd(&account, AccountCommand::Typing { room: room.clone(), typing: false });
    }
    let reply = if st(ui).get_reply_to().is_empty() { None } else { with_net(|n| n.reply_event.take()).flatten() };
    let reply = reply.filter(|r| answerable(app, r));
    with_net(|n| n.reply_event = None);
    let files = with_net(|n| n.pending.remove(&(account.clone(), room.clone()))).flatten().unwrap_or_default();
    let text = text.to_string();
    // the text first, then its files under it, in the order it reads in the composer; a reply
    // goes with whichever is sent first
    let send_all = move |paths: Vec<String>, account: String, room: String, text: String| {
        let mut reply_once = reply;
        if !text.trim().is_empty() {
            account_cmd(&account, AccountCommand::Send { room: room.clone(), text, reply_to: reply_once.take() });
        }
        for path in paths {
            account_cmd(&account, AccountCommand::SendFile { room: room.clone(), path, reply_to: reply_once.take() });
        }
    };
    if files.iter().all(|f| f.opts == crate::convert::Options::default()) {
        send_all(files.into_iter().map(|f| f.path).collect(), account, room, text);
    } else {
        // conversions first (ffmpeg, cjxl), off the UI thread; then everything in order
        toast(ui, "Converting…");
        let dir = media_cache_dir();
        // without the thumbnails (they stay on this thread)
        let files: Vec<(String, String, crate::convert::Options)> = files.into_iter().map(|f| (f.path, f.name, f.opts)).collect();
        std::thread::spawn(move || {
            let mut paths = Vec::new();
            let mut errors = Vec::new();
            for (path, name, opts) in files {
                let (p, err) = match &dir {
                    Some(d) => crate::convert::prepare(&path, opts, d),
                    None => (path.clone(), None),
                };
                if let Some(e) = err {
                    errors.push(format!("{name}: {e}, sent as it is"));
                }
                paths.push(p);
            }
            let _ = slint::invoke_from_event_loop(move || {
                send_all(paths, account, room, text);
                if !errors.is_empty() {
                    toast(&crate::ui(), &errors.join(" · "));
                }
            });
        });
    }
    show_pending(app, ui);
    true
}

/// A message that wasn't sent: tried again, or taken back (nobody has seen it, so without a
/// question).
pub fn unsent(app: &App, mi: usize, again: bool) {
    let Some((account, room)) = open_key(app) else { return };
    let Some(m) = app.messages.row_data(mi).filter(|m| m.failed || m.waiting) else { return };
    let event = m.id.to_string();
    account_cmd(&account, if again { AccountCommand::Resend { room, event } } else { AccountCommand::Redact { room, event } });
}

/// Deletes a message for everyone, once the dialog that shows it is answered.
pub fn ask_redact(app: &mut App, ui: &AppWindow, mi: usize) {
    let Some((account, room)) = open_key(app) else { return };
    let Some(m) = app.messages.row_data(mi) else { return };
    let event = m.id.to_string();
    let what = if !m.text.trim().is_empty() {
        m.text.to_string()
    } else if !m.file_name.is_empty() {
        m.file_name.to_string()
    } else {
        String::new()
    };
    let what = what.trim();
    let body = match (m.own, what.is_empty()) {
        (true, true) => "It goes for everyone in the chat. This can't be undone.".to_string(),
        (true, false) => format!("{what}\n\nIt goes for everyone in the chat. This can't be undone."),
        (false, _) => format!("{}: {what}\n\nIt goes for everyone in the chat. This can't be undone.", m.author),
    };
    let ask = features::Ask { title: "Delete this message?", body: &body, action: "Delete", confirm: true, danger: true, ..Default::default() };
    features::ask(ui, ask, move |_, _, _| account_cmd(&account, AccountCommand::Redact { room, event }));
}

/// Every version of the edited message `mi`, in the pinned messages' panel.
pub fn open_edits(app: &App, ui: &AppWindow, mi: usize) {
    let Some((account, room)) = open_key(app) else { return };
    let Some(m) = app.messages.row_data(mi) else { return };
    let s = st(ui);
    s.set_pins_found(false);
    s.set_pins_edits(true);
    s.set_pins_saved(false);
    s.set_pins(model(Vec::new()));
    s.set_pins_loading(true);
    s.set_show_pins(true);
    account_cmd(&account, AccountCommand::Edits { room, event: m.id.to_string() });
}

/// Asks why, then tells the server's admins about message `mi`.
pub fn ask_report(app: &App, ui: &AppWindow, mi: usize) {
    let Some((account, room)) = open_key(app) else { return };
    let Some(m) = app.messages.row_data(mi) else { return };
    let event = m.id.to_string();
    let body = format!("Your server's admins get to see this message by {}, and what you write here. {0} isn't told.", m.author);
    let ask = features::Ask { title: "Report this message?", body: &body, placeholder: "What's wrong with it (optional)", action: "Report", danger: true, ..Default::default() };
    features::ask(ui, ask, move |_, _, reason| account_cmd(&account, AccountCommand::Report { room, event, reason: reason.trim().to_string() }));
}

/// Saves an edit of message `id` (yours) in the open chat, if its text changed.
pub fn edit(app: &mut App, id: &str, text: &str) {
    let Some((account, room)) = open_key(app) else { return };
    let same = (0..app.messages.row_count()).filter_map(|i| app.messages.row_data(i)).any(|m| m.id.as_str() == id && crate::commands::typed(&m.author, &m.text).trim() == text);
    if !same {
        account_cmd(&account, AccountCommand::Edit { room, event: id.to_string(), text: text.to_string() });
    }
}

/// The protocol of the open chat's account ("matrix", "mumble"), or "" (the demo).
pub fn chat_protocol(app: &App) -> &'static str {
    let Some((account, _)) = open_key(app) else { return "" };
    with_net(|n| n.accounts.iter().find(|a| a.id == account).map(|a| a.protocol)).flatten().unwrap_or("")
}

/// Home's inbox row `i`'s latest message, as a notification's is picked (its menu, its
/// reactions): the one its chat keeps, else the one followed for the inbox.
pub fn inbox_picked(app: &App, i: usize, line: Option<usize>) -> Option<crate::notify::Picked> {
    let (item, t) = app.prof().inbox.get(i)?;
    // its `line`-th message, else its latest
    let l = line.and_then(|j| item.lines.row_data(j));
    let (event, text) = match &l {
        Some(l) => (l.event.to_string(), l.text.to_string()),
        None => (item.event.to_string(), item.preview.to_string()),
    };
    if event.is_empty() || !is_real(app) {
        return None;
    }
    let (account, room) = target_key(app, *t)?;
    let kept = with_net(|n| n.msgs.get(&(account.clone(), room.clone())).and_then(|v| v.iter().rev().find(|m| m.id == event).cloned())).flatten();
    let msg = kept.or_else(|| crate::notify::inbox_msg(&account, &event));
    Some(crate::notify::Picked { island: false, text, event, msg, account, room })
}

/// (account, room) of Home's inbox row `i`.
pub fn inbox_key(app: &App, i: usize) -> Option<(String, String)> {
    if !is_real(app) {
        return None;
    }
    target_key(app, app.prof().inbox.get(i)?.1)
}

/// A chat of the profile → (account, room) of a real one.
fn target_key(app: &App, t: Target) -> Option<(String, String)> {
    match t {
        Target::Dm(di) => with_net(|n| n.dm_keys.get(di).cloned()).flatten(),
        Target::Channel { ws, server, channel } => {
            let sd = app.prof().workspaces.get(ws)?.servers.get(server)?;
            let account = sd.server.id.split(SEP).next()?.to_string();
            Some((account, sd.channels.get(channel)?.id.clone()))
        }
    }
}

/// Forwards message `mi` of the open chat to chats `to` of its account, each with `note` after
/// it. `false`: nothing went.
pub fn forward(app: &mut App, ui: &AppWindow, mi: usize, to: &[Target], note: &str) -> bool {
    let Some(m) = app.messages.row_data(mi) else { return false };
    // the demo's chats: nothing to send it with
    let Some((account, room)) = open_key(app) else { return true };
    let rooms: Vec<String> = to.iter().filter_map(|&t| target_key(app, t)).filter(|(a, _)| *a == account).map(|(_, r)| r).collect();
    if rooms.is_empty() {
        toast(ui, "Those chats are on another account");
        return false;
    }
    if !caps(chat_protocol(app)).forward {
        // text only: the text, then the note
        for r in rooms {
            account_cmd(&account, AccountCommand::Send { room: r.clone(), text: m.text.to_string(), reply_to: None });
            if !note.is_empty() {
                account_cmd(&account, AccountCommand::Send { room: r, text: note.to_string(), reply_to: None });
            }
        }
        return true;
    }
    account_cmd(&account, AccountCommand::Forward { room, event: m.id.to_string(), to: rooms, comment: note.to_string() });
    true
}

/// Pins message `mi` of the open chat, or unpins it (the demo's chats: only here).
pub fn pin(app: &mut App, mi: usize, pin: bool) {
    let Some(mut m) = app.messages.row_data(mi) else { return };
    let Some((account, room)) = open_key(app) else {
        m.pinned = pin;
        app.messages.set_row_data(mi, m);
        return;
    };
    account_cmd(&account, AccountCommand::Pin { room, event: m.id.to_string(), pin });
}

/// The pin button: the open chat's pinned messages, in a panel whose right edge is at x.
pub fn open_pins(app: &mut App, ui: &AppWindow, x: f32, y: f32) {
    let s = st(ui);
    if s.get_show_pins() {
        s.set_show_pins(false);
        return;
    }
    s.set_pins_x(x);
    s.set_pins_y(y);
    s.set_pins_found(false);
    s.set_pins_edits(false);
    s.set_pins_saved(false);
    let Some((account, room)) = open_key(app) else {
        // the demo: the chat's own pinned rows, the latest first
        let rows: Vec<Message> = app.messages.iter().filter(|m| m.pinned).collect();
        s.set_pins(model(rows.into_iter().rev().collect()));
        s.set_pins_loading(false);
        s.set_show_pins(true);
        return;
    };
    let c = caps(chat_protocol(app));
    if !c.pins {
        toast(ui, &format!("{} has no pinned messages", c.name));
        return;
    }
    s.set_pins(model(Vec::new()));
    s.set_pins_loading(true);
    s.set_show_pins(true);
    account_cmd(&account, AccountCommand::Pins { room });
}

/// Searches the whole open chat for what its search box says, the results in the panel whose
/// right edge is at x (`more`: on from where the last stretch stopped). Where the platform can't
/// look through it itself (`Capabilities::search`), Zeux does (`look_here`).
pub fn search_all(app: &mut App, ui: &AppWindow, x: f32, y: f32, more: bool) {
    let s = st(ui);
    // Discord: a few pages only (see `jump_on`)
    let pages = if caps(chat_protocol(app)).few_pages { 4 } else { 10 };
    if more && with_net(|n| n.here.as_mut().map(|h| h.pages = pages)).flatten().is_some() {
        return look_here(app, ui);
    }
    let query = match core::search::Search::parse(&s.get_chat_search()) {
        Ok(q) if q.is_empty() => return,
        Ok(q) => q,
        Err(why) => return toast(ui, &why),
    };
    let matrix = chat_protocol(app) == "matrix";
    if !query.rooms.is_empty() {
        if !matrix {
            return toast(ui, "in: looks in Matrix chats only: open one first");
        }
        s.set_found_all(true);
    }
    s.set_found_all_can(matrix && open_key(app).is_some());
    let everywhere = matrix && s.get_found_all();
    let whole = caps(chat_protocol(app)).search;
    let key = open_key(app).filter(|k| whole && (everywhere || core::split_thread(&k.1).1.is_none()));
    let key = key.map(|(account, room)| (account, if everywhere { String::new() } else { room }));
    if let (true, Some((account, room))) = (more, key.clone()) {
        // the same search, whatever the box says by now
        let Some((id, query, from)) = with_net(|n| n.search.clone()).filter(|q| !q.2.is_empty()) else { return };
        s.set_pins_loading(true);
        s.set_found_more(false);
        return account_cmd(&account, AccountCommand::Search { room, query, id, from });
    }
    s.set_pins_x(x);
    s.set_pins_y(y);
    s.set_pins_found(true);
    s.set_pins_edits(false);
    s.set_pins_saved(false);
    s.set_found_more(false);
    s.set_found_note("".into());
    s.set_pins(model(Vec::new()));
    s.set_show_pins(true);
    let Some((account, room)) = key else {
        with_net(|n| n.here = Some(Here { query, pages, asked: 0 }));
        return look_here(app, ui);
    };
    s.set_pins_loading(true);
    let id = with_net(|n| {
        n.here = None;
        n.found_in.clear();
        n.search = (n.search.0.wrapping_add(1), query.clone(), String::new());
        n.search.0
    });
    account_cmd(&account, AccountCommand::Search { room, query, id: id.unwrap_or(0), from: String::new() });
}

/// A search of a chat whose platform can't look through it itself: what's loaded is looked
/// through, then older messages are loaded for it.
struct Here {
    query: core::search::Search,
    /// How many more pages to load before it asks whether to go on.
    pages: u32,
    /// How many were asked for.
    asked: u32,
}

/// When a message on screen was sent, to the minute (0: not known).
fn sent(m: &Message) -> u64 {
    m.sent_min.max(0) as u64 * 60_000
}

/// The search through the open chat's own list (`Net::here`): when it starts, and each time
/// older messages came.
fn look_here(app: &mut App, ui: &AppWindow) {
    let s = st(ui);
    let Some(query) = with_net(|n| n.here.as_ref().map(|h| h.query.clone())).flatten() else { return };
    if !s.get_show_pins() || !s.get_pins_found() {
        with_net(|n| n.here = None);
        return;
    }
    let found = app.messages.iter().filter(|m| query.finds(looked(m)));
    let mut rows: Vec<Message> = found
        .map(|m| {
            let at = sent(&m);
            Message { time: if at > 0 { format!("{} at {}", core::time::day_label(at), m.time).into() } else { m.time.clone() }, ..m }
        })
        .collect();
    rows.reverse();
    if rows.len() != s.get_pins().row_count() {
        s.set_pins(model(rows));
    }
    let oldest = app.messages.iter().map(|m| sent(&m)).find(|t| *t > 0).unwrap_or(0);
    let start = s.get_history_start() || open_key(app).is_none();
    // the start of the chat, or of the time that was asked for
    let end = start || (query.since_ms > 0 && oldest > 0 && oldest < query.since_ms);
    let asked = with_net(|n| {
        let h = n.here.as_mut().filter(|h| !end && h.pages > 0)?;
        h.pages -= 1;
        h.asked += 1;
        Some(h.asked)
    })
    .flatten();
    let day = if oldest > 0 { core::time::day_label(oldest) } else { String::new() };
    s.set_pins_loading(asked.is_some());
    s.set_found_more(asked.is_none() && !end);
    s.set_found_note(match (day.as_str(), asked, start) {
        ("", ..) | (_, Some(_), _) => "".into(),
        (d, None, true) => format!("Looked back to {d}, where the messages here begin").into(),
        (d, None, false) => format!("Looked back to {d}").into(),
    });
    let Some(asked) = asked else { return };
    load_older(app, ui);
    // (an answer that doesn't come)
    slint::Timer::single_shot(Duration::from_secs(10), move || {
        crate::with_app(|_, ui| {
            if with_net(|n| n.here.as_ref().is_some_and(|h| h.asked == asked)).unwrap_or(false) && st(ui).get_pins_loading() {
                st(ui).set_pins_loading(false);
                st(ui).set_found_more(true);
                st(ui).set_found_note("The older messages aren't coming just now".into());
            }
        })
    });
}

/// What a chat of the account is called in the sidebar.
fn room_name(n: &Net, account: &str, room: &str) -> String {
    let channel = n.servers.get(account).into_iter().flatten().flat_map(|s| &s.channels).find(|c| c.id == room).map(|c| c.name.clone());
    channel.or_else(|| n.dms.get(account).into_iter().flatten().find(|d| d.room == room).map(|d| d.name.clone())).unwrap_or_else(|| "A hidden chat".into())
}

/// A message on screen as a search sees it.
pub fn looked(m: &Message) -> core::search::Looked<'_> {
    use core::MediaKind as K;
    core::search::Looked {
        sender: &m.author,
        text: &m.text,
        file_name: &m.file_name,
        media: match m.media_kind.as_str() {
            "image" => Some(K::Image),
            "sticker" => Some(K::Sticker),
            "video" => Some(K::Video),
            "audio" => Some(K::Audio),
            "file" => Some(K::File),
            _ => None,
        },
        mentions_me: m.mentions_me,
        own: m.own,
        ts_ms: sent(m),
        ..Default::default()
    }
}

/// "48,210 messages, 12 MB · still reading 3 chats, at 3 March 2021".
fn index_note(all: &[core::IndexState]) -> String {
    let messages: u64 = all.iter().map(|i| i.messages).sum();
    let bytes: u64 = all.iter().map(|i| i.bytes).sum();
    let digits = messages.to_string();
    let grouped: Vec<&str> = digits.as_bytes().rchunks(3).rev().map(|c| std::str::from_utf8(c).unwrap_or_default()).collect();
    let mut note = format!("{} message{}, {:.1} MB", grouped.join(","), if messages == 1 { "" } else { "s" }, bytes as f64 / (1 << 20) as f64);
    let waiting: u32 = all.iter().map(|i| i.waiting).sum();
    if waiting > 0 && all.iter().any(|i| i.held) {
        note.push_str(&format!(" · {waiting} chat{} left to read, waiting for a network that isn't metered", if waiting == 1 { "" } else { "s" }));
    } else if waiting > 0 {
        note.push_str(&format!(" · still reading {waiting} chat{}", if waiting == 1 { "" } else { "s" }));
        if let Some(at) = all.iter().map(|i| i.back_to_ms).max().filter(|t| *t > 0) {
            note.push_str(&format!(", at {}", core::time::day_label(at)));
        }
    }
    note
}

/// The panel closed: a search still going on has nobody to show to.
pub fn found_closed(app: &App) {
    if let Some((account, _)) = open_key(app) {
        with_net(|n| {
            n.search.0 = n.search.0.wrapping_add(1);
            n.here = None;
        });
        account_cmd(&account, AccountCommand::StopSearch);
    }
}

/// From older messages back to the chat's latest ones.
pub fn back_to_latest(app: &mut App, ui: &AppWindow) {
    if !with_net(|n| std::mem::take(&mut n.at_old)).unwrap_or(false) {
        return;
    }
    let s = st(ui);
    s.set_viewing_old(false);
    s.set_history_start(false);
    let Some(key) = open_key(app) else { return };
    let kept = with_net(|n| {
        n.jump = None;
        n.older_asked = None;
        n.msgs.get(&key).cloned().map(|mut v| {
            refill(&mut v, &n.pics);
            v
        })
    });
    crate::at_bottom(|| set_messages(app, ui, kept.flatten().unwrap_or_default()));
    account_cmd(&key.0, AccountCommand::Open { room: key.1, read: true });
}

/// Older messages shown, scrolled near their end: the ones after them.
pub fn load_newer(app: &App) {
    let Some((account, room)) = open_key(app) else { return };
    let busy = with_net(|n| !n.at_old || n.older_asked.is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(3))).unwrap_or(true);
    if !busy {
        with_net(|n| n.older_asked = Some(std::time::Instant::now()));
        account_cmd(&account, AccountCommand::LoadNewer { room });
    }
}

/// Ask the open room's account for its threads (`false`: no room is open).
pub fn ask_threads(app: &App) -> bool {
    let Some((account, room)) = room_key(app) else { return false };
    account_cmd(&account, AccountCommand::Threads { room });
    true
}

/// The Matrix account that has room `id` (`!…:server`): a room of its or a DM.
pub fn matrix_room(app: &App, id: &str) -> Option<String> {
    let accounts: Vec<String> = with_net(|n| n.accounts.iter().filter(|a| a.protocol == "matrix").map(|a| a.id.clone()).collect()).unwrap_or_default();
    accounts.into_iter().find(|a| target_of(app, a, id).is_some())
}

/// The account's chat `room` opens, at message `event` when there's one (loaded if it's
/// further back). `false`: that chat isn't here.
pub fn open_chat_at(app: &mut App, ui: &AppWindow, account: &str, room: &str, event: Option<&str>) -> bool {
    let here = open_key(app).is_some_and(|(a, r)| a == account && r == room);
    if !here && !crate::open_chat_of(app, ui, account, room) {
        return false;
    }
    match event {
        Some(e) if here => jump_to(app, ui, e),
        // (just opened, it goes to its newest messages: only the way below holds against that)
        Some(e) => jump_far(app, ui, e),
        None => {}
    }
    true
}

/// A pinned message clicked in the panel: the chat goes to it, loading older history until it
/// is there.
pub fn pin_jump(app: &mut App, ui: &AppWindow, i: usize) {
    let s = st(ui);
    if s.get_pins_saved() {
        let Some((account, room, event)) = crate::saved::place(i) else { return };
        s.set_show_pins(false);
        if !open_chat_at(app, ui, &account, &room, Some(&event)) {
            toast(ui, "That chat isn't in the list any more");
        }
        return;
    }
    let Some(p) = s.get_pins().row_data(i) else { return };
    let elsewhere = with_net(|n| n.found_in.get(i).cloned()).flatten().filter(|_| s.get_pins_found() && s.get_found_all());
    s.set_show_pins(false);
    // found in another chat: there first
    let mut opened = false;
    if let (Some(room), Some((account, here))) = (elsewhere, open_key(app)) {
        if room != here {
            if !crate::open_chat_of(app, ui, &account, &room) {
                return toast(ui, "That chat isn't in the list");
            }
            opened = true;
        }
    }
    // (just opened, it goes to its newest messages: only the way below holds against that)
    if opened {
        jump_far(app, ui, &p.id);
    } else {
        jump_to(app, ui, &p.id);
    }
}

thread_local! {
    /// Messages whose hidden text you had shown, until Zeux closes.
    static UNCOVERED: RefCell<std::collections::HashSet<String>> = RefCell::new(Default::default());
}

/// Whom a message names: id, and the name as its text has it (Message.named).
fn people(m: &Message) -> Vec<(String, String)> {
    m.named.lines().filter_map(|l| l.split_once('\t')).map(|(id, name)| (id.to_string(), name.to_string())).collect()
}

/// Show what a message hides (its blocks clicked, or its menu).
pub fn uncover(app: &App, mi: usize) {
    let Some(mut m) = app.messages.row_data(mi) else { return };
    UNCOVERED.with(|u| u.borrow_mut().insert(m.id.to_string()));
    let text = m.text.to_string();
    set_blocks(&mut m, &text, true);
    app.messages.set_row_data(mi, m);
}

/// The message hides something still.
pub fn covered(m: &Message) -> bool {
    !core::spoiler::find(&m.text).is_empty() && !UNCOVERED.with(|u| u.borrow().contains(m.id.as_str()))
}

/// The open chat can go to a day (a Matrix room, not a thread).
pub fn has_days(app: &App) -> bool {
    chat_protocol(app) == "matrix" && open_key(app).is_some_and(|k| core::split_thread(&k.1).1.is_none())
}

/// Messages as a text file: each day, then a line a message (its next lines set in under it).
fn as_text(title: &str, rows: &[Message]) -> String {
    let mut out = format!("{title}\n");
    for m in rows {
        if !m.day_divider.is_empty() {
            out.push_str(&format!("\n--- {} ---\n", m.day_divider));
        }
        let mut said: Vec<String> = Vec::new();
        if !m.reply_author.is_empty() {
            said.push(format!("(to {}: {})", m.reply_author, one_line(&m.reply_text)));
        }
        if !m.text.is_empty() {
            said.push(m.text.to_string());
        }
        if !m.file_name.is_empty() {
            said.push(format!("[{}]", m.file_name));
        } else if !m.media_kind.is_empty() {
            said.push(format!("[{}]", m.media_kind));
        }
        let said = said.join(" ").replace('\n', "\n      ");
        let edited = if m.edited { " (edited)" } else { "" };
        match m.system {
            true => out.push_str(&format!("{}  * {said}\n", m.time)),
            false => out.push_str(&format!("{}  {}: {said}{edited}\n", m.time, m.author)),
        }
    }
    out
}

/// The open chat is this one, with something in it to save.
pub fn can_save_chat(app: &App, account_rooms: &[(String, String, Option<usize>)]) -> bool {
    let Some((account, room)) = open_key(app) else { return false };
    app.messages.row_count() > 0 && rooms_by_account(account_rooms).get(&account).is_some_and(|r| r.len() == 1 && r[0] == room)
}

/// The open chat's loaded messages, as a text file picked where.
pub fn save_chat(app: &App, ui: &AppWindow, title: &str) {
    let rows: Vec<Message> = app.messages.iter().collect();
    // (what a file name can't have)
    let name: String = title.chars().map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c }).collect();
    let path = pick_file(true, &format!("{}.txt", name.trim().trim_end_matches('.')));
    if path.is_empty() {
        return;
    }
    match std::fs::write(&path, as_text(title, &rows)) {
        Ok(()) => toast(ui, &format!("Saved {} messages", rows.len())),
        Err(e) => toast(ui, &format!("Couldn't save the chat: {e}")),
    }
}

/// Settings → Clock was changed: the lists and the open chat are written again.
pub fn clock_changed(app: &mut App, ui: &AppWindow) {
    if !core::time::set_twelve(st(ui).get_clock_12()) || !is_real(app) {
        return;
    }
    rebuild(app, ui);
    // (asked for again, its messages come as they are; older ones looked at stay as they were)
    if let Some((account, room)) = open_key(app).filter(|_| !with_net(|n| n.at_old).unwrap_or(false)) {
        account_cmd(&account, AccountCommand::Open { room, read: true });
    }
}

/// A day's line in the chat clicked: which day to go to.
pub fn ask_day(app: &App, ui: &AppWindow) {
    if !has_days(app) {
        return;
    }
    let a = crate::features::Ask { title: "Go to a day", body: "The chat's first message from that day on.", placeholder: "5.2.2024, 5.2., 2024-02, yesterday", action: "Go", ..Default::default() };
    crate::features::ask(ui, a, |app, ui, day| go_to_day(app, ui, day));
}

pub fn go_to_day(app: &App, ui: &AppWindow, day: &str) {
    let Some(ts_ms) = core::search::day_typed(day) else { return toast(ui, "That isn't a day: 5.2.2024, 2024-02 or yesterday, for example") };
    if let Some((account, room)) = open_key(app) {
        account_cmd(&account, AccountCommand::AtDate { room, ts_ms });
    }
}

/// The open chat goes to one of its messages, however old.
fn jump_to(app: &mut App, ui: &AppWindow, id: &str) {
    let s = st(ui);
    match app.messages.iter().position(|m| m.id.as_str() == id) {
        Some(i) => {
            s.set_jump_msg(i as i32);
            s.set_jump_tick(s.get_jump_tick() + 1);
        }
        None => jump_far(app, ui, id),
    }
}

fn jump_far(app: &mut App, ui: &AppWindow, id: &str) {
    let s = st(ui);
    with_net(|n| n.jump = Some((id.to_string(), 0)));
    // straight to it, however old it is, the messages around it in the chat's place
    if let Some((account, room)) = open_key(app).filter(|k| caps(chat_protocol(app)).search && core::split_thread(&k.1).1.is_none()) {
        with_net(|n| {
            n.at_old = true;
            n.older_asked = None;
        });
        s.set_viewing_old(true);
        s.set_history_start(false);
        account_cmd(&account, AccountCommand::OpenAt { room, event: id.to_string() });
        return;
    }
    jump_on(app, ui);
}

/// The x on a pinned message in the panel: unpin it (it leaves the list at once).
pub fn pin_remove(app: &mut App, ui: &AppWindow, i: usize) {
    let s = st(ui);
    if s.get_pins_saved() {
        return crate::saved::remove(ui, i);
    }
    let pins = s.get_pins();
    let Some(p) = pins.row_data(i) else { return };
    match open_key(app) {
        Some((account, room)) => account_cmd(&account, AccountCommand::Pin { room, event: p.id.to_string(), pin: false }),
        None => {
            if let Some(mi) = app.messages.iter().position(|m| m.id == p.id) {
                pin(app, mi, false);
            }
        }
    }
    let rest: Vec<Message> = pins.iter().filter(|m| m.id != p.id).collect();
    s.set_pins(model(rest));
}

/// Another chat opened: stop looking for a message in the last one.
pub fn forget_jump(ui: &AppWindow) {
    with_net(|n| {
        n.jump = None;
        n.at_old = false;
    });
    st(ui).set_viewing_old(false);
    st(ui).set_back_reply("".into());
}

/// A reply's quote clicked: the chat goes to the message it answers, and the bar that comes
/// back to the reply shows.
pub fn go_to_reply(app: &mut App, ui: &AppWindow, i: usize) {
    let Some(m) = app.messages.row_data(i) else { return };
    if m.reply_id.is_empty() {
        return;
    }
    st(ui).set_back_reply(m.id.clone());
    jump_to(app, ui, &m.reply_id);
}

/// The bar's button (`go`: back to the reply) or its x.
pub fn back_to_reply(app: &mut App, ui: &AppWindow, go: bool) {
    let s = st(ui);
    let id = s.get_back_reply().to_string();
    s.set_back_reply("".into());
    if go && !id.is_empty() {
        jump_to(app, ui, &id);
    }
}

/// A message to go to (`Net::jump`): select it if it's in the chat now, else ask for older
/// history (this runs again when it comes) up to a point.
fn jump_on(app: &mut App, ui: &AppWindow) {
    let Some((id, tries)) = with_net(|n| n.jump.clone()).flatten() else { return };
    let s = st(ui);
    if let Some(i) = app.messages.iter().position(|m| m.id.as_str() == id) {
        with_net(|n| n.jump = None);
        s.set_jump_msg(i as i32);
        s.set_jump_tick(s.get_jump_tick() + 1);
        return;
    }
    // (the messages around it are on their way)
    if with_net(|n| n.at_old).unwrap_or(false) {
        return;
    }
    // Discord: a few pages only, not a run of history requests the client never makes (it
    // asks once, around the message)
    let c = caps(chat_protocol(app));
    if s.get_history_start() || tries >= if c.few_pages { 4 } else { 40 } {
        with_net(|n| n.jump = None);
        let why = match (c.few_pages && !s.get_history_start(), c.own_page) {
            (true, true) => "That message is further back: scroll up to it, or right-click the chat to open it on its own site".into(),
            (true, false) => format!("That message is further back: scroll up to it, or open it in {}", c.name),
            (false, _) => "Couldn't find that message in the chat's history".into(),
        };
        toast(ui, &why);
        return;
    }
    with_net(|n| {
        n.jump = Some((id, tries + 1));
        n.older_asked = None;
    });
    if tries == 0 {
        toast(ui, "Looking for the message in older history…");
    }
    load_older(app, ui);
}

/// Whether the open chat is a real one (not the demo's).
pub fn real_chat(app: &App) -> bool {
    open_key(app).is_some()
}

/// A reaction clicked (or picked) on message `mi`. `true`: handled.
pub fn react(app: &mut App, mi: usize, key: &str) -> bool {
    let Some((account, room)) = open_key(app) else { return false };
    let Some(m) = app.messages.row_data(mi) else { return true };
    account_cmd(&account, AccountCommand::React { room, event: m.id.to_string(), key: key.to_string() });
    true
}

/// Follow these messages of the account's `room` for a notification (none: stop).
pub fn watch(account: &str, room: &str, events: Vec<String>) {
    account_cmd(account, AccountCommand::Watch { room: room.to_string(), events });
}

/// A reaction on a message a notification shows: yours toggled.
pub fn react_to(account: &str, room: &str, event: &str, key: &str) {
    account_cmd(account, AccountCommand::React { room: room.to_string(), event: event.to_string(), key: key.to_string() });
}

/// Into the voice channel `real` of the open server. `true`: handled.
pub fn join(app: &mut App, ui: &AppWindow, real: usize) -> bool {
    if !is_real(app) || app.ws == 0 {
        return false;
    }
    let sd = &app.profiles[0].workspaces[app.ws].servers[app.server];
    let c = caps(&sd.server.protocol);
    if !c.voice {
        st(ui).set_toast(format!("{} calls aren't in Zeux yet: join them in the {0} app", c.name).into());
        let s = st(ui);
        s.set_toast_tick(s.get_toast_tick() + 1);
        return true;
    }
    if sd.channels.get(real).is_none() {
        return true;
    }
    if !talks_freely(ui, &c) {
        return true;
    }
    crate::back::other_call();
    join_at(app, ui, app.ws, app.server, real);
    if c.voice_in_every_channel {
        select_channel(app, ui, real); // every channel is voice and text
    } else {
        refresh_channel_rows(app);
    }
    true
}

/// `false`: push to talk is on, which this platform's calls don't have (you're told). The
/// microphone would be open all the time.
fn talks_freely(ui: &AppWindow, c: &core::Capabilities) -> bool {
    let ok = !(c.own_sound && st(ui).get_ptt());
    if !ok {
        toast(ui, &format!("{} calls have no push to talk: turn it off in Settings → Voice to join one", c.name));
    }
    ok
}

/// The call you're in: (server, room), the server's id with its account's in it.
pub fn call_place() -> Option<(String, String)> {
    with_net(|n| n.voice.as_ref().and_then(|_| Some((n.voice_server.clone()?, n.voice_room.clone()?)))).flatten()
}

/// Who goes by that name in the call you're in, where the platform has its sound itself and can still
/// make one of them louder or quieter: the account, and their id. (Of two with one name, neither.)
pub fn in_call_with(name: &str) -> Option<(String, String)> {
    with_net(|n| {
        let (account, room) = (n.voice.as_ref()?, n.voice_room.as_ref()?);
        let c = caps(account.split('/').next()?);
        if !c.own_sound || !c.person_volumes {
            return None;
        }
        let there = n.servers.get(account).into_iter().flatten().flat_map(|s| &s.channels).filter(|c| c.id == *room).flat_map(|c| &c.users);
        let called = n.dms.get(account).into_iter().flatten().filter(|d| d.room == *room).flat_map(|d| &d.call);
        let mut named = there.chain(called).filter(|u| !u.is_me && u.name == name);
        let one = named.next().filter(|_| named.next().is_none())?;
        Some((account.clone(), one.id.clone()))
    })
    .flatten()
}

/// How loud that person is for you was changed, or that they're muted.
pub fn tell_volume(name: &str, volume: f32, muted: bool) {
    if let Some((account, user)) = in_call_with(name) {
        account_cmd(&account, AccountCommand::PersonVolume { user, volume, muted });
    }
}

/// Back into the call you were in, if its channel is there; what's on screen stays. `true`: you
/// are, or it's one Zeux doesn't join by itself (`own_sound`).
pub fn rejoin(app: &mut App, ui: &AppWindow, (server, room): &(String, String)) -> bool {
    if !is_real(app) {
        return false;
    }
    let at = app.profiles[0].workspaces.iter().enumerate().find_map(|(ws, w)| {
        let sv = w.servers.iter().position(|s| s.server.id.as_str() == server)?;
        Some((ws, sv, w.servers[sv].channels.iter().position(|c| c.id == *room)?))
    });
    let Some((ws, sv, real)) = at else { return false };
    if caps(&app.profiles[0].workspaces[ws].servers[sv].server.protocol).own_sound {
        return true;
    }
    join_at(app, ui, ws, sv, real);
    refresh_channel_rows(app);
    true
}

/// Joins the voice of a channel there is.
fn join_at(app: &App, ui: &AppWindow, ws: usize, server: usize, real: usize) {
    let sd = &app.profiles[0].workspaces[ws].servers[server];
    let account = sd.server.id.split(SEP).next().unwrap_or_default();
    into_call(ui, account, &sd.channels[real].id, Some(sd.server.id.to_string()));
    let s = st(ui);
    s.set_voice_channel(sd.channels[real].name.clone().into());
    s.set_voice_server(sd.server.name.clone());
    s.set_voice_protocol(sd.server.protocol.clone());
}

/// Into the call of the account's `room`: a channel of `server`, or a DM (`None`).
fn into_call(ui: &AppWindow, account: &str, room: &str, server: Option<String>) {
    account_cmd(account, AccountCommand::Join { channel: room.to_string() });
    // in the channel is in its voice: turn it on (and off on another account)
    let prev = with_net(|n| {
        n.voice_server = server;
        n.voice_room = Some(room.to_string());
        n.voice.replace(account.to_string())
    })
    .flatten();
    if prev.as_deref() != Some(account) {
        if let Some(p) = prev {
            account_cmd(&p, AccountCommand::Voice { on: false });
        }
        voice_on(ui, account);
    }
    st(ui).set_in_voice(true);
    // (one that isn't Zeux's own says when it's there)
    st(ui).set_voice_waiting(own_sound(account));
}

// ------------------------------------------------------------------ calls in DMs

thread_local! {
    /// A call that comes in sounds again.
    static RINGING: Timer = Timer::default();
}

/// The DM's call you're in: (account, room).
pub fn direct_call() -> Option<(String, String)> {
    with_net(|n| n.voice.clone().filter(|_| n.voice_server.is_none()).zip(n.voice_room.clone())).flatten()
}

/// Calls whom the account's DM is with, or joins the call that's on there (one that rings: takes it).
fn call_dm(app: &App, ui: &AppWindow, account: &str, room: &str) {
    let Some((protocol, name)) = with_net(|n| {
        let protocol = n.accounts.iter().find(|a| a.id == account)?.protocol;
        Some((protocol, n.dms.get(account)?.iter().find(|d| d.room == room)?.name.clone()))
    })
    .flatten() else {
        return;
    };
    let c = caps(protocol);
    if !c.dm_calls || !talks_freely(ui, &c) {
        return;
    }
    crate::back::other_call();
    with_net(|n| n.rings.retain(|k| (k.0.as_str(), k.1.as_str()) != (account, room)));
    show_ring(ui);
    into_call(ui, account, room, None);
    let s = st(ui);
    s.set_voice_channel(name.into());
    s.set_voice_server(c.name.as_str().into());
    s.set_voice_protocol(protocol.into());
    refresh_channel_rows(app);
    crate::calls::show(app, ui);
}

/// The phone in an open DM's header: into its call, or out of it.
pub fn call_here(app: &App, ui: &AppWindow) {
    let Some((account, room)) = room_key(app) else { return };
    if direct_call().is_some_and(|k| k.0 == account && k.1 == room) {
        leave_voice(ui);
        return crate::calls::show(app, ui);
    }
    call_dm(app, ui, &account, &room);
}

/// Who is in the DM's call, and whom it calls. `mine`: you're in it too, and the one the DM is
/// with has a place there also while they aren't.
pub fn people_of_dm(ui: &AppWindow, (account, room): &(String, String), mine: bool) -> Vec<CallPerson> {
    let s = st(ui);
    with_net(|n| {
        let d = n.dms.get(account)?.iter().find(|d| d.room == *room)?;
        let talk = n.talking.get(account);
        let person = |u: &core::VoiceUserInfo| VoiceUser {
            id: u.id.clone().into(),
            name: u.name.clone().into(),
            avatar: avatar_key(account, &u.avatar),
            initials: initials(&u.name),
            color: colour_of(&u.id, &u.name),
            talking: !u.muted && talk.is_some_and(|t| t.0.contains(&u.id)),
            muted: u.muted,
            deafened: u.deafened,
            streaming: u.live,
            camera: u.camera,
            is_me: false,
        };
        let there = d.call.iter().map(|u| CallPerson { who: person(u), here: true, rings: false });
        let mut all: Vec<CallPerson> = there.chain(d.calls.iter().map(|u| CallPerson { who: person(u), here: false, rings: true })).collect();
        if !mine {
            return Some(all);
        }
        // (a group's `user` is the group)
        if all.is_empty() && d.user != d.room {
            let who = VoiceUser { name: d.name.clone().into(), avatar: avatar_key(account, &d.avatar), initials: initials(&d.name), color: person_color(&d.user), ..Default::default() };
            all.push(CallPerson { who, here: false, rings: false });
        }
        let me = n.accounts.iter().find(|a| a.id == *account)?;
        let name = if me.display_name.is_empty() { &me.handle } else { &me.display_name };
        let muted = s.get_mic_muted();
        let who = VoiceUser {
            id: SharedString::default(),
            name: name.into(),
            avatar: avatar_key(account, &me.avatar),
            initials: initials(name),
            color: s.get_me_color(),
            talking: !muted && s.get_me_talking(),
            muted,
            deafened: s.get_deafened(),
            streaming: s.get_streaming(),
            camera: s.get_camera_on(),
            is_me: true,
        };
        all.push(CallPerson { who, here: true, rings: false });
        Some(all)
    })
    .flatten()
    .unwrap_or_default()
}

/// A DM calls you, or doesn't any longer.
fn ring_in(ui: &AppWindow, account: String, room: String, on: bool) {
    let key = (account, room);
    let new = with_net(|n| {
        let had = n.rings.contains(&key);
        n.rings.retain(|k| *k != key);
        if on {
            n.rings.push(key.clone());
        }
        on && !had
    })
    .unwrap_or(false);
    show_ring(ui);
    let s = st(ui);
    if !new || hushed(&s, &key.0) {
        return;
    }
    RINGING.with(|t| t.start(slint::TimerMode::Repeated, crate::sounds::every(ringtone(&s)), ring_sound));
    ring_sound();
    if ui.global::<crate::Theme>().get_focused() {
        return;
    }
    if s.get_notify_taskbar() {
        use crate::winit_030::{WinitWindowAccessor, winit::window::UserAttentionType};
        ui.window().with_winit_window(|w| w.request_user_attention(Some(UserAttentionType::Critical)));
    }
    if s.get_notify_popups() {
        let (name, avatar, _) = caller(&key);
        let note = crate::notify::Note { title: name.clone(), body: "is calling you".into(), account: key.0, room: key.1, avatar, name, popup: true, fresh: true, call: true, ..Default::default() };
        with_pictures(vec![note], vec![], PICTURE_WAITS);
    }
}

/// Who calls: the DM's name, its picture's address, and whose colour it has.
fn caller((account, room): &(String, String)) -> (String, String, String) {
    with_net(|n| n.dms.get(account)?.iter().find(|d| d.room == *room).map(|d| (d.name.clone(), d.avatar.clone(), d.user.clone()))).flatten().unwrap_or_else(|| ("Somebody".into(), String::new(), String::new()))
}

/// One ring, unless you turned such sounds off, or your call has the other platform's own.
fn ring_sound() {
    let ui = ui();
    let s = st(&ui);
    let talks = with_net(|n| n.voice.clone()).flatten().is_some_and(|a| own_sound(&a));
    let quiet = with_net(|n| n.rings.last().map(|k| k.0.clone())).flatten().is_none_or(|a| hushed(&s, &a));
    if s.get_notify_sound() && !quiet && !talks {
        sound(&s, ringtone(&s), true);
    }
}

/// The latest call's, by its platform.
fn ringtone(s: &crate::AppState) -> &'static str {
    let account = with_net(|n| n.rings.last().map(|k| k.0.clone())).flatten().unwrap_or_default();
    crate::sounds::of(&s.get_sounds(), account.split('/').next().unwrap_or(""), true)
}

/// The card of the call that comes in: the latest one, if there are more.
fn show_ring(ui: &AppWindow) {
    let s = st(ui);
    let Some(key) = with_net(|n| n.rings.last().cloned()).flatten() else {
        // (its tune doesn't play on into the call)
        if RINGING.with(|t| t.running()) {
            RINGING.with(|t| t.stop());
            zeux_voice::stop_sound();
        }
        #[cfg(windows)]
        crate::toasts::call_over();
        return s.set_ringing(false);
    };
    let (name, avatar, user) = caller(&key);
    s.set_ring_from(crate::Caller {
        initials: initials(&name),
        name: name.into(),
        avatar: avatar_key(&key.0, &avatar),
        tone: person_color(&user),
        site: caps(key.0.split('/').next().unwrap_or("")).name.into(),
    });
    s.set_ringing(true);
}

/// The card's buttons: the call is taken, or declined.
pub fn answer(app: &mut App, ui: &AppWindow, yes: bool) {
    let Some((account, room)) = with_net(|n| n.rings.last().cloned()).flatten() else { return };
    if yes {
        zeux_voice::stop_sound();
        crate::open_chat_of(app, ui, &account, &room);
        return call_dm(app, ui, &account, &room);
    }
    with_net(|n| n.rings.retain(|k| *k != (account.clone(), room.clone())));
    show_ring(ui);
    account_cmd(&account, AccountCommand::Decline { room });
}

/// The account's call starts, muted or not as you are now.
fn voice_on(ui: &AppWindow, account: &str) {
    let s = st(ui);
    account_cmd(account, AccountCommand::VoiceConfig(voice_config(ui)));
    account_cmd(account, AccountCommand::SelfState { mute: s.get_mic_muted(), deaf: s.get_deafened() });
    account_cmd(account, AccountCommand::Voice { on: true });
}

/// The account's call is over by itself: nothing of it opens the microphone again.
fn call_over(ui: &AppWindow, account: &str) {
    if with_net(|n| n.voice.take_if(|v| v == account).is_some()).unwrap_or(false) {
        core::voice::leave(account);
        let s = st(ui);
        s.set_in_voice(false);
        crate::share::shown(ui, false);
        crate::callview::over(ui);
        s.set_show_stream_picker(false);
    }
}

// ------------------------------------------------------------------ voice

thread_local! {
    static VOICE_TIMER: slint::Timer = slint::Timer::default();
    /// Measures the microphone while a call has it itself, and its level is on screen.
    static METER: RefCell<Option<zeux_voice::Meter>> = const { RefCell::new(None) };
}

pub fn voice_config(ui: &AppWindow) -> core::VoiceConfig {
    let s = st(ui);
    core::VoiceConfig {
        ptt: s.get_ptt(),
        sensitivity: s.get_input_sensitivity(),
        noise_suppression: s.get_noise_suppression(),
        noise: s.get_noise_kind().clamp(0, 2) as u8,
        auto_gain: s.get_auto_gain(),
        input: s.get_input_device().to_string(),
        output: s.get_output_device().to_string(),
    }
}

/// The voice card's Leave: back to text only. False when no real voice is on.
pub fn leave_voice(ui: &AppWindow) -> bool {
    crate::back::other_call();
    let Some(acc) = with_net(|n| n.voice.take()).flatten() else { return false };
    with_net(|n| n.voice_server = None);
    account_cmd(&acc, AccountCommand::Voice { on: false });
    let s = st(ui);
    s.set_in_voice(false);
    crate::share::shown(ui, false);
    crate::callview::over(ui);
    s.set_show_stream_picker(false);
    true
}

/// The account your call is of.
pub fn call_account() -> Option<String> {
    with_net(|n| n.voice.clone()).flatten()
}

/// The server a real call is on (its id in the profile).
pub fn voice_server() -> Option<String> {
    with_net(|n| n.voice_server.clone()).flatten()
}

/// Mute / deafen changed in the UI.
/// (server id, room, or a DM's index) → (account, room), grouped by account.
fn rooms_by_account(rooms: &[(String, String, Option<usize>)]) -> HashMap<String, Vec<String>> {
    let mut by: HashMap<String, Vec<String>> = HashMap::new();
    for (server, room, dm) in rooms {
        let key = match dm {
            Some(i) => with_net(|n| n.dm_keys.get(*i).cloned()).flatten(),
            None => server.split(SEP).next().map(|a| (a.to_string(), room.clone())),
        };
        if let Some((acc, room)) = key {
            by.entry(acc).or_default().push(room);
        }
    }
    by
}

/// "Mark as read" on a chat, a server, a platform or everything.
pub fn mark_read(app: &App, rooms: &[(String, String, Option<usize>)]) {
    if !is_real(app) {
        return;
    }
    for (acc, rooms) in rooms_by_account(rooms) {
        with_net(|n| rooms.iter().for_each(|r| n.read_now(&(acc.clone(), r.clone()))));
        account_cmd(&acc, AccountCommand::MarkRead { rooms });
    }
}

/// Whether these chats can be marked as unread (Matrix keeps that; the others can't).
pub fn takes_unread(app: &App, rooms: &[(String, String, Option<usize>)]) -> bool {
    let by = if is_real(app) { rooms_by_account(rooms) } else { return false };
    !by.is_empty() && by.iter().all(|(acc, _)| with_net(|n| n.accounts.iter().any(|a| a.id == *acc && a.protocol == "matrix")).unwrap_or(false))
}

pub fn mark_unread(rooms: &[(String, String, Option<usize>)]) {
    for (acc, rooms) in rooms_by_account(rooms) {
        account_cmd(&acc, AccountCommand::MarkUnread { rooms });
    }
}

/// Rooms notify for everything, or only for mentions (Mumble: unmuted, it has no mentions).
pub fn set_notify(app: &App, rooms: &[(String, String, Option<usize>)], mentions_only: bool) {
    if !is_real(app) {
        return;
    }
    for (acc, rooms) in rooms_by_account(rooms) {
        let all_or_nothing = with_net(|n| n.accounts.iter().any(|a| a.id == acc && !caps(a.protocol).mentions_only)).unwrap_or(false);
        account_cmd(&acc, if all_or_nothing { AccountCommand::Mute { rooms, muted: false } } else { AccountCommand::Notify { rooms, mentions_only } });
    }
}

/// `server`: these are all the rooms of that one (its key in the app).
pub fn set_muted(app: &App, rooms: &[(String, String, Option<usize>)], server: Option<&str>, muted: bool) {
    if !is_real(app) {
        return;
    }
    let whole = server.and_then(|s| s.split_once(SEP)).filter(|(acc, _)| mutes_servers(acc));
    for (acc, rooms) in rooms_by_account(rooms) {
        crate::later::forget_mutes(&acc, &rooms);
        if let Some((_, server)) = whole.filter(|w| w.0 == acc) {
            account_cmd(&acc, AccountCommand::MuteServer { server: server.into(), muted });
            continue;
        }
        account_cmd(&acc, AccountCommand::Mute { rooms, muted });
    }
}

/// The account can mute a server whole, not only the rooms it has now.
pub fn mutes_servers(account: &str) -> bool {
    account.split('/').next().is_some_and(|p| caps(p).server_mutes)
}

/// The account's calls have the microphone themselves, not Zeux ([`core::Capabilities::own_sound`]).
fn own_sound(account: &str) -> bool {
    account.split('/').next().is_some_and(|p| caps(p).own_sound)
}

/// You're in a call which has the sound itself: it says by a sound of its own that you're muted.
pub fn call_has_own_sound() -> bool {
    with_net(|n| n.voice.clone()).flatten().is_some_and(|a| own_sound(&a))
}

pub fn self_state(ui: &AppWindow) {
    let s = st(ui);
    if let Some(acc) = with_net(|n| n.voice.clone()).flatten() {
        account_cmd(&acc, AccountCommand::SelfState { mute: s.get_mic_muted(), deaf: s.get_deafened() });
    }
}

/// A voice setting changed: every account with voice follows it, and it's saved.
pub fn voice_settings_changed(app: &mut App, ui: &AppWindow) {
    let cfg = voice_config(ui);
    let ids: Vec<String> = with_net(|n| n.accounts.iter().filter(|a| caps(a.protocol).voice).map(|a| a.id.clone()).collect()).unwrap_or_default();
    for id in ids {
        account_cmd(&id, AccountCommand::VoiceConfig(cfg.clone()));
    }
    // (nobody is heard without the key, now that it's needed)
    if cfg.ptt && call_has_own_sound() && !st(ui).get_mic_muted() {
        crate::menus::toggle_mute(app, ui);
        toast(ui, "This call has no push to talk: you're muted in it");
    }
    crate::features::store_prefs(app, ui);
}

/// The microphones and speakers, for the settings: asked for beside the window, as the system can
/// take its time to say (it's a program of its own on Linux). Those of last time show meanwhile.
pub fn list_devices(ui: &AppWindow) {
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let (ins, outs) = zeux_voice::device_names();
        let _ = weak.upgrade_in_event_loop(move |ui| {
            let s = st(&ui);
            s.set_input_devices(crate::kept(s.get_input_devices(), ins.into_iter().map(SharedString::from).collect()));
            s.set_output_devices(crate::kept(s.get_output_devices(), outs.into_iter().map(SharedString::from).collect()));
        });
    });
}

fn voice_in(ui: &AppWindow, account: &str, status: core::VoiceStatus) {
    if !status.error.is_empty() {
        toast(ui, &format!("Voice: {}", status.error));
    }
    let mine = with_net(|n| n.voice.as_deref() == Some(account)).unwrap_or(false);
    if !mine {
        return;
    }
    let s = st(ui);
    s.set_call_films(caps(account.split('/').next().unwrap_or("")).camera);
    if !status.on && !status.error.is_empty() {
        call_over(ui, account);
        return;
    }
    s.set_voice_waiting(status.waiting);
    s.set_ping(status.ping_ms as i32);
    crate::share::allows(status.share_most, status.share_note);
    crate::share::shown(ui, status.sharing);
    crate::callview::filmed(ui, status.camera);
}

/// The ring on your own picture.
fn show_talking(ui: &AppWindow) {
    st(ui).set_me_talking(with_net(|n| n.voice.as_ref().and_then(|a| n.talking.get(a)).is_some_and(|t| t.1)).unwrap_or(false));
}

/// Who talks changed on an account: light up their rows without rebuilding everything.
fn talking_in(app: &mut App, account: &str) {
    // the rooms where somebody's ring went on or off (workspace, server, room)
    let mut touched: Vec<(usize, usize, usize)> = Vec::new();
    with_net(|n| {
        let none = Default::default();
        let t = n.talking.get(account).unwrap_or(&none);
        let Some(servers) = n.servers.get(account) else { return };
        for (w, ws) in app.profiles[0].workspaces.iter_mut().enumerate() {
            for (s, sd) in ws.servers.iter_mut().enumerate() {
                let mut parts = sd.server.id.split(SEP);
                if parts.next() != Some(account) {
                    continue;
                }
                let sid = parts.next().unwrap_or("");
                let Some(si) = servers.iter().find(|s| s.id == sid) else { continue };
                for (c, (ch, cc)) in sd.channels.iter_mut().zip(si.channels.iter()).enumerate() {
                    for (u, cu) in ch.users.iter_mut().zip(cc.users.iter()) {
                        let on = if cu.is_me { t.1 } else { t.0.contains(&cu.id) };
                        if u.talking != on {
                            u.talking = on;
                            touched.push((w, s, c));
                        }
                    }
                }
            }
        }
    });
    touched.dedup();
    touched.retain(|t| (t.0, t.1) == (app.ws, app.server));
    if touched.is_empty() || !is_real(app) {
        return;
    }
    // (only those rows: the sidebar of a big server is long, and people talk all the time)
    let sd = &app.profiles[0].workspaces[app.ws].servers[app.server];
    for (_, _, c) in touched {
        if let Some(row) = app.visible.iter().position(|&r| r == c) {
            crate::rows::put_row(&app.channels, row, sd.channels[c].to_ui());
        }
    }
}

/// Every 20 ms: the push-to-talk key, binding a new one, the mic meter.
fn voice_poll() {
    let ui = ui();
    let s = st(&ui);
    if s.get_ptt_binding() {
        let r = with_net(|n| n.binder.get_or_insert_with(Default::default).poll());
        match r {
            Some(crate::ptt::Bound::Key(k)) => {
                with_net(|n| n.binder = None);
                s.set_ptt_binding(false);
                s.set_ptt_key(k as i32);
                s.set_ptt_key_name(crate::ptt::name(k).into());
                crate::features::save_prefs(&ui);
            }
            Some(crate::ptt::Bound::Cancelled) => {
                with_net(|n| n.binder = None);
                s.set_ptt_binding(false);
            }
            _ => {}
        }
        return;
    }
    let voice = with_net(|n| n.voice.clone()).flatten();
    let own = voice.as_ref().is_some_and(|a| own_sound(a));
    if s.get_call_own_sound() != own {
        s.set_call_own_sound(own);
    }
    let measured = own && !s.get_mic_muted() && s.get_show_settings() && s.get_settings_page() == 2;
    METER.with_borrow_mut(|m| match m {
        None if measured => *m = Some(zeux_voice::Meter::start()),
        Some(_) if !measured => *m = None,
        _ => {}
    });
    let Some(acc) = voice else {
        if s.get_mic_level() != 0.0 {
            s.set_mic_level(0.0);
        }
        return;
    };
    if s.get_ptt() {
        let down = crate::ptt::down(s.get_ptt_key().max(1) as u32);
        if with_net(|n| std::mem::replace(&mut n.ptt_down, down) != down).unwrap_or(false) {
            account_cmd(&acc, AccountCommand::Ptt(down));
        }
    }
    let level = zeux_voice::mic_level_db().map(|db| ((db + 60.0) / 60.0).clamp(0.0, 1.0)).unwrap_or(0.0);
    if (s.get_mic_level() - level).abs() > 0.01 {
        s.set_mic_level(level);
    }
}

// ------------------------------------------------------------------ accounts and the dialog

/// The add-account dialog's Connect.
pub fn connect(protocol: &str, server: &str, user: &str, password: &str, extra: &str) {
    let ui = ui();
    let s = st(&ui);
    let req = match protocol {
        "matrix" => {
            if user.trim().is_empty() || password.is_empty() {
                s.set_login_error("Enter your user name and password.".into());
                return;
            }
            let user = login_user(user);
            let homeserver = match clean_server(server) {
                hs if hs.is_empty() => server_of_user(&user),
                hs => hs,
            };
            LoginRequest::Matrix { homeserver, user, password: password.to_string(), recovery_key: extra.to_string() }
        }
        "mumble" => {
            // an identity; servers are added to it next (a server given here is added too)
            if user.trim().is_empty() {
                s.set_login_error("Enter a user name.".into());
                return;
            }
            let (host, port) = if server.trim().is_empty() { (String::new(), 0) } else { split_host(server.trim()) };
            LoginRequest::Mumble { host, port, user: user.to_string(), password: password.to_string(), cert: extra.to_string(), cert_password: String::new() }
        }
        _ => return,
    };
    sign_in(&s, req);
}

/// Sends a sign-in off; the dialog waits for its answer.
fn sign_in(s: &AppState, req: LoginRequest) {
    if NET.with(|n| n.borrow().is_none()) {
        s.set_login_error("The network part is off (ZEUX_NO_BACKEND).".into());
        return;
    }
    s.set_login_error("".into());
    s.set_login_busy(true);
    SIGN_IN.with_borrow_mut(|l| l.begin(req.protocol()));
    with_net(|n| n.switch_on_login = true);
    send(Command::Login(req));
}

/// The dialog's Connect on a plugin's platform.
pub fn connect_platform(protocol: &str) {
    let ui = ui();
    let s = st(&ui);
    let Some(m) = plugin(protocol).filter(|_| !s.get_login_busy()) else { return };
    let values: Vec<String> = s.get_login_fields().iter().map(|f| f.value.to_string()).collect();
    match m.login(s.get_login_method().max(0) as usize, &values) {
        Ok(req) => sign_in(&s, req),
        Err(why) => s.set_login_error(why.into()),
    }
}

/// The dialog shows one of the ways to sign in to a plugin's platform.
pub fn pick_login_method(protocol: &str, i: usize) {
    let ui = ui();
    let s = st(&ui);
    let ways = plugin(protocol).map_or(&[][..], |m| &m.login);
    let way = ways.get(i).cloned().unwrap_or_default();
    s.set_login_methods(model(ways.iter().map(|l| l.name.as_str().into()).collect()));
    s.set_login_method(i as i32);
    s.set_login_note(way.note.into());
    s.set_login_fields(model(way.fields.into_iter().map(|f| crate::LoginField { label: f.label.into(), placeholder: f.placeholder.into(), secret: f.secret, value: f.value.into() }).collect()));
    s.set_login_error("".into());
    crate::logins::look(&ui);
    s.set_login_fits(ways.is_empty() || ways.get(i).is_some_and(crate::logins::fits));
}

thread_local! {
    static SIGN_IN: std::cell::RefCell<crate::signin::SignIn> = Default::default();
}

/// A sign-in the user gave up, that hasn't stopped yet.
fn given_up(account: &str) -> bool {
    SIGN_IN.with_borrow(|l| l.is_given_up(account))
}

/// A step of a plugin's sign-in: into the add-account dialog.
fn login_step(s: &AppState, protocol: &str, step: LoginStep) {
    match step {
        LoginStep::Waiting(text) => {
            s.set_login_step("waiting".into());
            s.set_login_step_text(text.into());
        }
        LoginStep::Qr(url) => {
            s.set_login_qr(qr_image(&url));
            s.set_login_step("qr".into());
            s.set_login_step_text("".into());
        }
        LoginStep::Code { code, about } => {
            // (ready to paste on the page that asks for it)
            crate::features::copy_as(&crate::ui(), &code, "The code is copied: paste it in the browser");
            s.set_login_code(code.into());
            s.set_login_step("code".into());
            s.set_login_step_text(about.into());
        }
        LoginStep::Scanned { name, .. } => {
            s.set_login_step("scanned".into());
            s.set_login_step_text(format!("Scanned as {name}. Confirm the sign-in in the {} app on your phone.", caps(protocol).name).into());
        }
    }
}

/// The dialog waits for no sign-in any more.
fn login_over(s: &AppState) {
    s.set_login_busy(false);
    s.set_login_step("".into());
    s.set_login_step_text("".into());
    s.set_login_qr(slint::Image::default());
}

fn login_failed(s: &AppState, protocol: &str, error: &str) {
    login_over(s);
    s.set_login_error(format!("{}: {error}", caps(protocol).name).into());
    with_net(|n| n.switch_on_login = false);
}

/// The add-account dialog closed: a sign-in in progress stops, on any platform.
pub fn cancel_login() {
    let ui = ui();
    let s = st(&ui);
    s.set_login_fields(Default::default());
    crate::logins::forget(&ui);
    if s.get_login_busy() {
        with_net(|n| n.switch_on_login = false);
    }
    login_over(&s);
    if let Some(account) = SIGN_IN.with_borrow_mut(|l| l.give_up()) {
        send(Command::Account { account, cmd: AccountCommand::Logout });
    }
}

/// `text` as a QR code, black on white with a quiet zone, a few pixels a module (the dialog
/// scales it without smoothing).
fn qr_image(text: &str) -> slint::Image {
    let Ok(qr) = qrcodegen::QrCode::encode_text(text, qrcodegen::QrCodeEcc::Medium) else { return slint::Image::default() };
    const BORDER: i32 = 3;
    const SCALE: u32 = 4;
    let modules = (qr.size() + 2 * BORDER) as u32;
    let side = modules * SCALE;
    let mut buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(side, side);
    let px = buf.make_mut_slice();
    for y in 0..side {
        for x in 0..side {
            let dark = qr.get_module((x / SCALE) as i32 - BORDER, (y / SCALE) as i32 - BORDER);
            let v = if dark { 0 } else { 255 };
            px[(y * side + x) as usize] = slint::Rgba8Pixel { r: v, g: v, b: v, a: 255 };
        }
    }
    slint::Image::from_rgba8(buf)
}

/// `@name:server` or `name:server` → `server`; anything else → "".
pub fn server_of_user(u: &str) -> String {
    let u = u.trim().trim_start_matches('@');
    match u.split_once(':') {
        Some((name, server)) if !name.is_empty() && !server.trim().is_empty() && !server.contains(char::is_whitespace) => server.trim().to_string(),
        _ => String::new(),
    }
}

/// The user name as the homeserver wants it: `@name:server` stays, `name:server` gets its
/// `@`, a plain `name` is sent as is (the homeserver field says where).
fn login_user(u: &str) -> String {
    let u = u.trim();
    if !u.starts_with('@') && !server_of_user(u).is_empty() { format!("@{u}") } else { u.to_string() }
}

/// `@name:server` from the two login fields: a plain name takes the homeserver's host.
pub fn login_preview(user: &str, homeserver: &str) -> String {
    let u = login_user(user);
    if u.is_empty() || u.contains(char::is_whitespace) {
        return String::new();
    }
    if !server_of_user(&u).is_empty() {
        return u;
    }
    let hs = clean_server(homeserver);
    let host = hs.split("://").last().unwrap_or("").split(['/', ':']).next().unwrap_or("");
    if host.is_empty() { String::new() } else { format!("@{}:{host}", u.trim_start_matches('@')) }
}

/// "https://matrix.example.org/" → "matrix.example.org" style input is fine as is; only
/// surrounding space and a trailing slash go.
fn clean_server(s: &str) -> String {
    s.trim().trim_end_matches('/').to_string()
}

/// Add account's tab: on Mumble, a server for the identity you have (the one picked before,
/// else the first), unless you asked for a new identity.
pub fn login_protocol(p: &str) {
    let ui = ui();
    let s = st(&ui);
    let ids: Vec<(String, String)> = with_net(|n| n.accounts.iter().filter(|a| a.protocol == "mumble").map(|a| (a.id.clone(), a.handle.clone())).collect()).unwrap_or_default();
    pick_login_method(p, 0);
    if p != "mumble" {
        s.set_add_server_for("".into());
        return;
    }
    let now = s.get_add_server_for().to_string();
    if ids.iter().any(|(id, _)| *id == now) {
        mumble_favourites(&ui);
        return;
    }
    mumble_favourites(&ui);
    let (id, name) = ids.into_iter().next().unwrap_or_default();
    s.set_add_server_name(name.into());
    s.set_add_server_for(id.into());
}

/// The favourite servers of the Mumble client on this computer, to pick one from (read off the
/// UI thread).
fn mumble_favourites(ui: &AppWindow) {
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let v = zeux_mumble::favourites::favourites();
        let _ = weak.upgrade_in_event_loop(move |ui| {
            let port = |p: u16| if p == zeux_mumble::DEFAULT_PORT { String::new() } else { format!(":{p}") };
            let v = v.into_iter().map(|f| MumbleFavourite { address: format!("{}{}", f.host, port(f.port)).into(), name: f.name.into(), password: f.password.into() });
            st(&ui).set_mumble_favourites(ModelRc::new(VecModel::from_iter(v)));
        });
    });
}

/// Add account → a Mumble server for the identity `add-server-for`.
pub fn add_mumble_server(server: &str, password: &str) {
    let ui = ui();
    let s = st(&ui);
    let account = s.get_add_server_for().to_string();
    if server.trim().is_empty() {
        s.set_login_error("Enter the server's address.".into());
        return;
    }
    if account.is_empty() {
        return;
    }
    let (host, port) = split_host(server.trim());
    account_cmd(&account, AccountCommand::AddServer { host: host.clone(), port, password: password.to_string() });
    s.set_login_error("".into());
    s.set_show_add_account(false);
    toast(&ui, &format!("Connecting to {host}…"));
}

/// The open server is a Mumble one that isn't connected (and isn't on its way): connect it.
pub fn open_offline_server(app: &mut App, ui: &AppWindow) {
    let (ws, sv) = (app.ws, app.server);
    let Some(sd) = app.profiles[app.p].workspaces.get(ws).and_then(|w| w.servers.get(sv)) else { return };
    if !sd.offline.is_empty() && !sd.connecting {
        server_link(app, ui, ws, sv, "connect");
    }
}

/// A Mumble server's chat is kept on this computer from now on, or not any more (asked first:
/// what was kept goes).
fn keep_chat(ui: &AppWindow, sd: &mock::ServerData) {
    let Some((account, sid)) = sd.server.id.split_once(SEP) else { return };
    let (account, server, name) = (account.to_string(), sid.to_string(), sd.server.name.to_string());
    if !sd.kept {
        account_cmd(&account, AccountCommand::KeepChat { server, on: true });
        toast(ui, &format!("{name}'s chat stays on this computer from now on, up to 500 messages a channel"));
        return;
    }
    let ask = crate::features::Ask {
        title: "Stop keeping this chat?",
        body: "What was kept is deleted from this computer. New messages are gone when Zeux closes, as Mumble does it.",
        action: "Stop and delete",
        confirm: true,
        danger: true,
        ..Default::default()
    };
    crate::features::ask(ui, ask, move |_, _, _| account_cmd(&account, AccountCommand::KeepChat { server, on: false }));
}

/// A Mumble server: "connect", "disconnect" (remembered: it stays so at the next start) or
/// "remove" (forget it), and "keep" (its chat on this computer, or not).
pub fn server_link(app: &mut App, ui: &AppWindow, ws: usize, server: usize, what: &str) {
    if !is_real(app) || app.p != 0 {
        return;
    }
    let Some(sd) = app.profiles[0].workspaces.get(ws).and_then(|w| w.servers.get(server)) else { return };
    if !caps(&sd.server.protocol).saved_servers {
        return;
    }
    if what == "keep" {
        return keep_chat(ui, sd);
    }
    let Some((account, sid)) = sd.server.id.split_once(SEP) else { return };
    let (account, sid, name) = (account.to_string(), sid.to_string(), sd.server.name.to_string());
    let in_voice_here = st(ui).get_in_voice() && st(ui).get_voice_server() == name.as_str() && with_net(|n| n.voice.as_deref() == Some(account.as_str())).unwrap_or(false);
    let cmd = match what {
        "connect" => AccountCommand::Connect { server: sid, on: true },
        "disconnect" => AccountCommand::Connect { server: sid, on: false },
        "remove" => AccountCommand::RemoveServer { server: sid },
        _ => return,
    };
    if what != "connect" && in_voice_here {
        call_over(ui, &account);
    }
    account_cmd(&account, cmd);
    if what == "remove" {
        toast(ui, &format!("Removed {name}"));
    }
}

/// A Mumble server answered with another certificate than the last time: asks whether to trust
/// it when that server is open, else only says so (opening it connects, and asks).
fn cert_changed(app: &mut App, ui: &AppWindow, account: String, server: String, new: String) {
    let id = format!("{account}{SEP}{server}");
    let find = |ws: usize, sv: usize| app.profiles[0].workspaces.get(ws).and_then(|w| w.servers.get(sv)).filter(|s| s.server.id == id.as_str());
    let open = app.p == 0 && find(app.ws, app.server).is_some();
    let name = app.profiles[0].workspaces.iter().flat_map(|w| &w.servers).find(|s| s.server.id == id.as_str()).map(|s| s.server.name.to_string());
    let name = name.unwrap_or_else(|| "A Mumble server".into());
    if !open || st(ui).get_show_prompt() {
        toast(ui, &format!("{name} has a new certificate: open it to look at it"));
        return;
    }
    let body = format!(
        "Zeux didn't connect: it isn't the certificate this server had before, and nobody vouches for the new one.\n\n\
         That's normal after the server was set up again. If you don't know that it was, ask whoever runs it: \
         someone in between could be posing as it, and would get your password and hear you.\n\n\
         The new one's SHA-256:\n{}",
        grouped(&new)
    );
    let ask = crate::features::Ask { title: &format!("New certificate: {name}"), body: &body, action: "Trust it", confirm: true, danger: true, unasked: true, ..Default::default() };
    crate::features::ask(ui, ask, move |_, _, _| account_cmd(&account, AccountCommand::TrustCert { server, fingerprint: new }));
}

/// A fingerprint in groups of eight, so that it can be read out and wraps.
fn grouped(hex: &str) -> String {
    hex.as_bytes().chunks(8).map(|c| String::from_utf8_lossy(c).into_owned()).collect::<Vec<_>>().join(" ")
}

/// "host", "host:port", "mumble://host:port/…" → (host, port).
fn split_host(s: &str) -> (String, u16) {
    let s = s.trim_start_matches("mumble://");
    let s = s.split('/').next().unwrap_or(s);
    if let Some((h, p)) = s.rsplit_once(':') {
        if let Ok(p) = p.parse() {
            return (h.trim_matches(['[', ']']).to_string(), p);
        }
    }
    (s.to_string(), zeux_mumble::DEFAULT_PORT)
}

/// The name of the site a chat can be opened on ([`core::Capabilities::own_page`]), if there is one.
pub fn site_of(account: &str) -> Option<String> {
    with_net(|n| n.accounts.iter().find(|a| a.id == account && !a.off && caps(a.protocol).own_page).map(|a| a.server.clone())).flatten()
}

/// Opens the account's own site in a window, at a chat ("": wherever it begins).
pub fn own_page(ui: &AppWindow, account: &str, room: &str) {
    let Some(site) = site_of(account) else { return };
    toast(ui, &format!("Opening {site} in a window…"));
    account_cmd(account, AccountCommand::OwnPage { room: room.to_string() });
}

/// Share and Video in your call, where the platform can take that: what to share is picked here, and
/// the camera is only turned on.
pub fn share(ui: &AppWindow, video: bool) {
    if video {
        return crate::callview::camera(ui);
    }
    match call_account().and_then(|a| a.split('/').next().map(caps)).filter(|c| c.shares_screen) {
        Some(c) => crate::share::pick(ui, &c),
        None => toast(ui, "Sharing the screen isn't built yet"),
    }
}

/// Where your call is, in words: "Voice · Some server", or the DM's name.
pub fn call_name(app: &App, ui: &AppWindow) -> String {
    if let Some((account, room)) = direct_call() {
        return with_net(|n| n.dms.get(&account)?.iter().find(|d| d.room == room).map(|d| d.name.clone())).flatten().unwrap_or_default();
    }
    crate::voice_spot(app, ui)
        .map(|(p, ws, sv, ch)| {
            let sd = &app.profiles[p].workspaces[ws].servers[sv];
            format!("{} · {}", sd.channels[ch].name, sd.server.name)
        })
        .unwrap_or_default()
}

/// Settings → Accounts: a row's "⋯".
pub fn account_open(app: &mut App, ui: &AppWindow, account: &str) {
    if !is_real(app) {
        toast(ui, "That's a demo account: add a real one with + Matrix / + Mumble.");
        return;
    }
    let Some(acc) = with_net(|n| {
        n.checks.open(account);
        n.accounts.iter().find(|a| a.id == account).cloned()
    })
    .flatten() else {
        return;
    };
    show_check(ui);
    if caps(acc.protocol).e2ee {
        account_cmd(&acc.id, AccountCommand::E2ee(E2eeAction::Status));
    }
}

/// Settings → Accounts: an account's switch. Off: it stops connecting (Matrix stops syncing,
/// Mumble leaves its servers), also at the next start.
pub fn account_power(app: &mut App, ui: &AppWindow, account: &str, on: bool) {
    if !is_real(app) {
        toast(ui, "That's a demo account: add a real one with + Matrix / + Mumble.");
        return;
    }
    let Some(acc) = with_net(|n| n.accounts.iter().find(|a| a.id == account).cloned()).flatten() else { return };
    if !on && with_net(|n| n.voice.as_deref() == Some(acc.id.as_str())).unwrap_or(false) {
        leave_voice(ui);
    }
    account_cmd(&acc.id, AccountCommand::Connect { server: "*".into(), on });
    // the switch moves now: the account says the same once it has done it (or puts it back),
    // however long it takes to get to the command
    with_net(|n| {
        if let Some(a) = n.accounts.iter_mut().find(|a| a.id == acc.id) {
            a.off = !on;
        }
    });
    rebuild(app, ui);
    // its chat on screen: what it was asked while it was off, it didn't hear
    if let Some((_, room)) = open_key(app).filter(|(a, _)| on && *a == acc.id) {
        account_cmd(&acc.id, AccountCommand::Open { room, read: true });
    }
    toast(ui, &format!("{} {}", acc.handle, if on { "is connecting" } else { "is off" }));
}

/// The open chat's "E2EE" mark, only when its messages really are encrypted, and the "not
/// verified" bar when its account then can't read its history.
fn chat_lock(ui: &AppWindow) {
    let (locked, unverified) = with_net(|n| {
        let (account, key) = n.open.as_ref()?;
        let room = core::split_thread(key).0;
        let in_servers = n.servers.get(account).into_iter().flatten().flat_map(|s| &s.channels).any(|c| c.id == room && c.encrypted);
        let locked = in_servers || n.dms.get(account).into_iter().flatten().any(|d| d.room == room && d.encrypted);
        Some((locked, locked && n.e2ee.get(account).is_some_and(|s| s.identity && !s.verified)))
    })
    .flatten()
    .unwrap_or_default();
    st(ui).set_chat_e2ee(locked);
    st(ui).set_chat_unverified(unverified);
    let stopped = with_net(|n| {
        let (account, _) = n.open.as_ref()?;
        let a = n.accounts.iter().find(|a| a.id == *account)?;
        Some((if a.off { "off" } else if signed_out(a) { "out" } else { "" }, caps(a.protocol).own_page))
    });
    let (stopped, site) = stopped.flatten().unwrap_or_default();
    st(ui).set_stopped_site(site);
    st(ui).set_chat_stopped(stopped.into());
}

/// The button of the bar over a chat whose account is stopped: turns it on, or shows it.
pub fn start_account(app: &mut App, ui: &AppWindow) {
    let Some(account) = with_net(|n| n.open.as_ref().map(|(a, _)| a.clone())).flatten() else { return };
    if st(ui).get_chat_stopped() == "off" {
        account_power(app, ui, &account, true);
    } else {
        sign_in_again(app, ui, &account);
    }
}

/// An account its server signed out: where it's signed in on its own site, that opens. Else the
/// account is shown, to be removed and added again.
pub fn sign_in_again(app: &mut App, ui: &AppWindow, account: &str) {
    if site_of(account).is_some() {
        own_page(ui, account, "");
    } else {
        account_open(app, ui, account);
    }
}

/// The bar's "Verify…": the open chat's account, at the verify step.
pub fn verify_session(app: &mut App, ui: &AppWindow) {
    let Some(account) = with_net(|n| n.open.as_ref().map(|(a, _)| a.clone())).flatten() else { return };
    account_open(app, ui, &account);
    // (unless one is under way)
    if st(ui).get_e2ee_step() == "idle" {
        with_net(|n| n.checks.put(&account, "verify", ""));
        show_check(ui);
    }
}

fn set_status(ui: &AppWindow, st0: &core::E2eeStatus) {
    let s = st(ui);
    s.set_e2ee_verified(st0.verified);
    s.set_e2ee_recovery(st0.recovery);
    s.set_e2ee_identity(st0.identity);
}

/// A step of an account's encryption came (`checks`).
fn e2ee_event(ui: &AppWindow, of: crate::checks::Item, status: core::E2eeStatus, step: E2eeStep) {
    let account = of.account.clone();
    with_net(|n| n.e2ee.insert(account.clone(), status));
    chat_lock(ui);
    let (open, checks) = (st(ui).get_show_account(), st(ui).get_show_checks());
    let now = with_net(|n| n.checks.came(of, step, open, checks)).unwrap_or(Now::Nothing);
    show_checks(ui, now == Now::Checks);
    // (the two lines over the steps follow too)
    if now == Now::Account || (open && (now != Now::Nothing || with_net(|n| n.dialog.as_deref() == Some(account.as_str())).unwrap_or(false))) {
        show_check(ui);
    }
    match now {
        Now::Say(text) => toast(ui, &text),
        Now::GiveUp((account, check)) => account_cmd(&account, AccountCommand::E2ee(E2eeAction::Cancel(check))),
        _ => {}
    }
}

/// The account dialog with what `checks` says it shows; it opens if it's closed.
fn show_check(ui: &AppWindow) {
    let s = st(ui);
    let all = with_net(|n| {
        let now = n.checks.now();
        let row = n.accounts.iter().position(|a| a.id == now.account).map(|i| ui_account(i, &n.accounts[i]))?;
        let handle = |id: &str| n.accounts.iter().find(|a| a.id == id).map(|a| a.handle.clone()).unwrap_or_default();
        let others: Vec<CheckRow> = n.checks.others().into_iter().map(|i| CheckRow { account: i.account.as_str().into(), who: handle(&i.account).into(), what: about(i).into() }).collect();
        let status = n.e2ee.get(&now.account).cloned().unwrap_or_default();
        n.dialog = Some(now.account.clone());
        Some((now, row, others, status))
    });
    let Some((now, row, others, status)) = all.flatten() else { return };
    s.set_account_shown(row);
    set_status(ui, &status);
    s.set_e2ee_text(now.text.into());
    s.set_e2ee_others(model(others));
    s.set_e2ee_step(now.step.into());
    s.set_show_account(true);
}

/// What one of the dialog's list is about.
fn about(i: &crate::checks::Item) -> String {
    match i.step {
        "waiting" => i.text.clone(),
        "key" => "A recovery key to save".into(),
        "setup" => "No recovery key yet".into(),
        _ => "This session isn't verified".into(),
    }
}

/// The verifications' dialog: what it shows, and (`open`) it opens. With none left it closes.
fn show_checks(ui: &AppWindow, open: bool) {
    let cards: Vec<CheckCard> = with_net(|n| n.checks.cards().iter().map(|c| check_card(n, c)).collect()).unwrap_or_default();
    let s = st(ui);
    let any = !cards.is_empty();
    s.set_checks(model(cards));
    s.set_show_checks(any && (open || s.get_show_checks()));
}

fn check_card(n: &Net, c: &crate::checks::Card) -> CheckCard {
    let a = c.sides[0];
    let own = a.with.is_empty();
    let account = |id: &str| n.accounts.iter().position(|x| x.id == id).map(|i| ui_account(i, &n.accounts[i])).unwrap_or_default();
    // "🚀 Rocket" → the symbol, and the name under it
    let emojis = |i: &crate::checks::Item| -> (ModelRc<SharedString>, ModelRc<SharedString>) {
        let split = |e: &String| e.split_once(' ').map(|(a, b)| (SharedString::from(a), SharedString::from(b))).unwrap_or_else(|| (e.into(), SharedString::new()));
        let (symbols, names): (Vec<_>, Vec<_>) = i.emojis.iter().map(split).unzip();
        (model(symbols), model(names))
    };
    let here = |i: &crate::checks::Item| {
        let x = account(&i.account);
        let (emojis, names) = emojis(i);
        let name = if x.name.is_empty() { x.handle.clone() } else { x.name };
        CheckSide { here: true, name, handle: x.handle, place: "In this Zeux".into(), initials: x.initials, color: x.color, avatar: x.avatar, emojis, names }
    };
    let from = here(a);
    let to = match c.sides.get(1) {
        Some(b) => here(b),
        // another session of the same account
        None if own => CheckSide {
            name: if a.session.is_empty() { "Another session".into() } else { a.session.as_str().into() },
            handle: from.handle.clone(),
            place: "Other session".into(),
            ..CheckSide { emojis: Default::default(), names: Default::default(), here: false, ..from.clone() }
        },
        None => {
            let known = n.members.values().flatten().find(|m| m.id == a.who && !m.avatar.is_empty());
            CheckSide {
                name: a.with.as_str().into(),
                handle: a.who.as_str().into(),
                place: "Their device".into(),
                initials: initials(a.with.trim_start_matches('@')),
                color: person_color(&a.who),
                avatar: known.map(|m| m.avatar.clone()).unwrap_or_default(),
                ..Default::default()
            }
        }
    };
    let both = c.sides.len() > 1;
    let (me, them) = (from.name.as_str(), to.name.as_str());
    let (asked, asks) = if c.asked == 0 { (me, them) } else { (them, me) };
    // (a session that isn't verified has nothing to sign somebody's key with)
    let first = c.step == "incoming" && !own && n.e2ee.get(&c.sides[c.asked].account).is_some_and(|s| !s.verified);
    // (the one whose text says how it goes)
    let said = |step: &str| c.sides.iter().find(|i| i.step == step && !i.text.is_empty()).map(|i| i.text.clone());
    let text = match c.step {
        "incoming" if first => format!("{asks} wants to verify {asked}, but this session of {asked} isn't verified itself yet. Do that first, then accept."),
        "incoming" if own => format!("{them} asks to be compared with this session of {me}. After you accept, both show seven emoji."),
        "incoming" if both => format!("{asks} asks {asked} to compare emoji. Both accounts are yours: accept, and you'll see what each of them shows."),
        "incoming" => format!("{them} wants to make sure that {me} is really you. After you accept, you both see seven emoji."),
        "sas" if c.same == Some(false) => "These aren't the same: somebody may be in between. Say that they don't match.".into(),
        "sas" if both => "Both are the same.".into(),
        "sas" if own => format!("Does your other session ({them}) show the same emoji, in the same order?"),
        "sas" => format!("Does {them} see the same emoji, in the same order? Ask them in person or in a call, not in this chat."),
        "done" if both => format!("{me} and {them} have verified each other."),
        "done" | "error" => said(c.step).unwrap_or_default(),
        _ => said("confirmed").or_else(|| said("waiting")).unwrap_or_else(|| format!("Waiting for {them}…")),
    };
    CheckCard {
        check: a.check.as_str().into(),
        step: c.step.into(),
        first,
        text: text.into(),
        differ: c.same == Some(false),
        from,
        to,
    }
}

#[cfg(target_os = "android")]
thread_local! {
    /// What is being done, for a picker in the middle of it (`android::pick`).
    static DOING: RefCell<Option<Rc<dyn Fn()>>> = const { RefCell::new(None) };
}

/// Does `f`, which may ask for a file. On Android it's done again once one was picked.
pub fn with_picker(f: impl Fn() + 'static) {
    #[cfg(target_os = "android")]
    {
        let f: Rc<dyn Fn()> = Rc::new(f);
        DOING.set(Some(f.clone()));
        f();
        DOING.take();
    }
    #[cfg(not(target_os = "android"))]
    f();
}

/// Opens or saves a file with the system's dialog; "" when cancelled. (Android: asked for
/// inside [`with_picker`]; saved to Downloads.)
pub fn pick_file(save: bool, name: &str) -> String {
    // scripted tests: no native dialog (another window), the file named here instead
    if let Some(dir) = std::env::var_os("ZEUX_TEST_FILES") {
        let name = if name.is_empty() { "zeux-test-input" } else { name };
        return std::path::PathBuf::from(dir).join(name).to_string_lossy().into_owned();
    }
    #[cfg(target_os = "android")]
    {
        if save {
            return features::in_downloads(name);
        }
        let Some(doing) = DOING.with_borrow(|d| d.clone()) else { return String::new() };
        return crate::android::pick(false, move || with_picker(move || doing())).pop().unwrap_or_default();
    }
    #[cfg(not(target_os = "android"))]
    {
    let mut d = rfd::FileDialog::new();
    if !name.is_empty() {
        d = d.set_file_name(name);
    }
    if let Some(docs) = std::env::var_os("USERPROFILE").map(|h| std::path::PathBuf::from(h).join("Documents")).filter(|p| p.is_dir()) {
        d = d.set_directory(docs);
    }
    let r = if save { d.save_file() } else { d.pick_file() };
    r.map(|p| p.display().to_string()).unwrap_or_default()
    }
}

/// The account dialog's buttons.
/// What the verifications' dialog asks for; `check`: of which. `false`: it's something else.
fn check_action(ui: &AppWindow, action: &str, check: &str) -> bool {
    // (each side of it that is here has to know)
    let tell = |to: Option<Vec<crate::checks::Of>>, a: fn(String) -> E2eeAction| {
        for (account, check) in to.unwrap_or_default() {
            account_cmd(&account, AccountCommand::E2ee(a(check)));
        }
    };
    match action {
        "show-checks" => return { show_checks(ui, true); true },
        // (the account that was asked isn't verified itself: its dialog has how)
        "verify-first" => {
            let of = with_net(|n| n.checks.cards().iter().find(|c| c.sides[0].check == check).map(|c| c.sides[c.asked].account.clone())).flatten();
            let Some(account) = of else { return true };
            st(ui).set_show_checks(false);
            with_net(|n| n.checks.put(&account, "verify", ""));
            show_check(ui);
            return true;
        }
        "close-checks" => {
            st(ui).set_show_checks(false);
            let left = with_net(|n| n.checks.put_away()).unwrap_or(0);
            if left > 0 {
                toast(ui, &format!("{} under way: it's with the account in Settings → Accounts", if left == 1 { "A verification is".into() } else { format!("{left} verifications are") }));
            }
        }
        "accept" => {
            let to = with_net(|n| n.checks.cards().iter().find(|c| c.sides[0].check == check).map(|c| vec![(c.sides[c.asked].account.clone(), check.to_string())])).flatten();
            tell(to, E2eeAction::AcceptIncoming);
        }
        "confirm" => tell(with_net(|n| n.checks.confirm(check)), E2eeAction::SasConfirm),
        "mismatch" => tell(with_net(|n| n.checks.showing(check)), E2eeAction::SasMismatch),
        "cancel" => tell(with_net(|n| n.checks.cancel(check)), E2eeAction::Cancel),
        _ => return false,
    }
    show_checks(ui, false);
    true
}

pub fn account_action(action: &str, text: &str) {
    let ui = ui();
    let s = st(&ui);
    if action == "close" {
        s.set_show_account(false);
    }
    if check_action(&ui, action, text) {
        return;
    }
    let Some(id) = with_net(|n| n.dialog.clone()).flatten() else { return };
    let e2ee = |a: E2eeAction| account_cmd(&id, AccountCommand::E2ee(a));
    // the account itself is at this step now
    let put = |step: &'static str, text: &str| {
        with_net(|n| n.checks.put(&id, step, text));
        show_check(&ui);
    };
    match action {
        "add-server" => {
            let name = with_net(|n| n.accounts.iter().find(|a| a.id == id).map(|a| a.handle.clone())).flatten().unwrap_or_default();
            s.set_add_server_name(name.into());
            s.set_add_server_for(id.into());
            s.set_add_account_protocol("mumble".into());
            s.set_show_account(false);
            s.set_show_add_account(true);
        }
        "idle" => {
            with_net(|n| n.checks.seen());
            show_check(&ui);
            e2ee(E2eeAction::Status);
        }
        // one of the list
        "show-check" => {
            with_net(|n| n.checks.open(text));
            show_check(&ui);
        }
        "sessions" => {
            s.set_sessions(model(vec![]));
            s.set_sessions_error("".into());
            s.set_sessions_loading(true);
            account_cmd(&id, AccountCommand::Sessions);
        }
        "end-session" => {
            let Some(x) = s.get_sessions().iter().find(|x| x.id == text) else { return };
            let title = format!("Sign out {}?", x.name);
            let body = "The server asks for this account's password. Zeux sends it there and keeps it nowhere.";
            let ask = crate::features::Ask { title: &title, body, placeholder: "Password", action: "Sign it out", secret: true, danger: true, ..Default::default() };
            crate::features::ask(&ui, ask, move |_, ui, password| {
                if password.is_empty() {
                    return;
                }
                let s = st(ui);
                s.set_sessions_error("".into());
                s.set_sessions_loading(true);
                account_cmd(&id, AccountCommand::EndSession { id: x.id.to_string(), password: password.to_string() });
            });
        }
        "own-page" => {
            s.set_show_account(false);
            own_page(&ui, &id, "");
        }
        "show-verify" => put("verify", ""),
        "setup-recovery" => e2ee(E2eeAction::SetupRecovery),
        "new-recovery" => e2ee(E2eeAction::NewRecoveryKey),
        "recover" => {
            if !text.trim().is_empty() {
                e2ee(E2eeAction::Recover(text.to_string()));
            }
        }
        "verify-device" => {
            with_net(|n| {
                n.checks.seen();
                let me = n.accounts.iter().find(|a| a.id == id).map(|a| a.handle.clone()).unwrap_or_default();
                n.checks.ask(&id, &me, "");
            });
            show_check(&ui);
            show_checks(&ui, true);
            e2ee(E2eeAction::VerifyWithDevice);
        }
        "close" => {
            if with_net(|n| n.checks.close()).unwrap_or(false) {
                show_check(&ui);
            }
        }
        "save-key" => {
            // the key on screen, if the caller didn't pass it
            let key = if text.trim().is_empty() { s.get_e2ee_text().to_string() } else { text.to_string() };
            if key.trim().is_empty() {
                return;
            }
            let path = pick_file(true, "zeux-recovery-key.txt");
            if !path.is_empty() {
                match std::fs::write(&path, format!("Matrix recovery key\n\n{key}\n")) {
                    Ok(()) => toast(&ui, &format!("Saved to {path}")),
                    Err(e) => toast(&ui, &format!("Couldn't save: {e}")),
                }
            }
        }
        // the recovery key, from KeePassXC or into it
        #[cfg(not(target_os = "android"))]
        "find-key" | "keep-key" => {
            let Some((user, server)) = with_net(|n| n.accounts.iter().find(|a| a.id == id).map(|a| (a.handle.clone(), a.server.clone()))).flatten() else { return };
            if action == "find-key" {
                crate::logins::find_key(&ui, user, &server, |_, key| account_action("recover", &key));
            } else if !text.trim().is_empty() {
                crate::logins::keep_key(&ui, user, &server, text.to_string());
            }
        }
        "export-keys" => {
            let path = pick_file(true, "element-keys.txt");
            if !path.is_empty() {
                put("waiting", "Exporting room keys…");
                e2ee(E2eeAction::ExportKeys { path, passphrase: text.to_string() });
            }
        }
        "import-keys" => {
            let path = pick_file(false, "");
            if !path.is_empty() {
                put("waiting", "Importing room keys…");
                e2ee(E2eeAction::ImportKeys { path, passphrase: text.to_string() });
            }
        }
        "export-cert" => {
            let path = pick_file(true, "zeux-mumble.p12");
            if !path.is_empty() {
                account_cmd(&id, AccountCommand::ExportIdentity { path });
            }
        }
        "import-cert" => {
            let path = pick_file(false, "");
            if !path.is_empty() {
                account_cmd(&id, AccountCommand::ImportIdentity { path, password: text.to_string() });
            }
        }
        "name" => account_cmd(&id, AccountCommand::Profile(core::ProfileChange::Name(text.into()))),
        "picture" => {
            let path = pick_file(false, "");
            if !path.is_empty() {
                account_cmd(&id, AccountCommand::Profile(core::ProfileChange::Picture(Some(path))));
                toast(&ui, "Sending the picture…");
            }
        }
        "no-picture" => account_cmd(&id, AccountCommand::Profile(core::ProfileChange::Picture(None))),
        "picture-all" => {
            let path = pick_file(false, "");
            if !path.is_empty() {
                picture_everywhere(&ui, path, false);
            }
        }
        "picture-here" => {
            let path = pick_file(false, "");
            if !path.is_empty() {
                picture_everywhere(&ui, path, true);
            }
        }
        "on" | "off" => with_app(|app, ui| account_power(app, ui, &id, action == "on")),
        "sign-out" => {
            s.set_show_account(false);
            account_cmd(&id, AccountCommand::Logout);
            toast(&ui, "Signing out…");
        }
        _ => {}
    }
}

/// One picture for every account that takes one (`here`: that the open profile shows), after
/// saying what each gets.
pub fn picture_everywhere(ui: &AppWindow, path: String, here: bool) {
    let accounts = with_net(|n| n.accounts.iter().filter(|a| !here || n.profiles.here(&a.id)).cloned().collect::<Vec<_>>()).unwrap_or_default();
    // (the others only take it while they're connected; a Mumble identity keeps it for its servers)
    let (takes, never): (Vec<_>, Vec<_>) = accounts.into_iter().partition(|a| takes_picture(a.protocol));
    let (to, not): (Vec<_>, Vec<_>) = takes.into_iter().partition(|a| a.protocol == "mumble" || a.status == core::Status::Connected);
    if to.is_empty() {
        return toast(ui, if here { "None of this profile's accounts is connected" } else { "None of your accounts is connected" });
    }
    let mut body: Vec<String> = to
        .iter()
        .map(|a| match a.protocol {
            "mumble" => format!("{} (Mumble): a small still, on every server of this identity", a.handle),
            "matrix" => format!("{}: up to 1024 px, moving if the file is", a.handle),
            p => format!("{} ({}): up to 512 px, moving if the file is and the server allows it", a.handle, caps(p).name),
        })
        .collect();
    body.extend(not.iter().map(|a| format!("{}: not now, it isn't connected", a.handle)));
    // (said too, or they'd seem forgotten)
    body.extend(never.iter().map(|a| match caps(a.protocol) {
        c if c.own_page => format!("{} ({}): not from here, only on {}", a.handle, c.name, a.server),
        c => format!("{} ({}): has no pictures", a.handle, c.name),
    }));
    let name = std::path::Path::new(&path).file_name().unwrap_or_default().to_string_lossy().into_owned();
    body.insert(0, name);
    let body = body.join("\n");
    let title = if here { "Your picture on this profile's accounts?" } else { "Your picture everywhere?" };
    let a = crate::features::Ask { title, body: &body, action: "Use it", confirm: true, ..Default::default() };
    crate::features::ask(ui, a, move |_, ui, _| {
        for a in &to {
            account_cmd(&a.id, AccountCommand::Profile(core::ProfileChange::Picture(Some(path.clone()))));
        }
        toast(ui, "Sending the picture…");
    });
}

/// Scripted test steps (ZEUX_MEMSTEPS) for the real accounts.
pub fn test_step(app: &mut App, ui: &AppWindow, k: &str, v: &str) {
    let s = st(ui);
    match k {
        // a file as the picture of every account
        "picture-all" => picture_everywhere(ui, v.to_string(), false),
        // open a server of the rail by (part of) its name
        "server" => {
            let pos = app.x.rail.iter().position(|&(w, sv)| w != features::FOLDER && app.prof().workspaces[w].servers[sv].server.name.to_lowercase().contains(&v.to_lowercase()));
            if let Some(i) = pos {
                let (ws, sv) = app.x.rail[i];
                if app.ws != ws {
                    app.ws = ws;
                    s.set_active_workspace(ws as i32);
                    s.set_active_kind(app.prof().workspaces[ws].kind.into());
                }
                select_server(app, ui, sv);
            }
        }
        // open a room of the open server, or a DM, by (part of) its name
        "room" => {
            let q = v.to_lowercase();
            if app.ws > 0 {
                let sd = &app.prof().workspaces[app.ws].servers[app.server];
                if let Some(i) = sd.channels.iter().position(|c| c.kind != "category" && c.name.to_lowercase().contains(&q)) {
                    select_channel(app, ui, i);
                    return;
                }
            }
            if let Some(i) = app.prof().dms.iter().position(|d| d.item.name.to_lowercase().contains(&q)) {
                crate::open_dm(app, ui, i);
            }
        }
        // into the voice of a channel of the open server
        "join" => {
            let q = v.to_lowercase();
            let sd = app.prof().workspaces.get(app.ws).and_then(|w| w.servers.get(app.server));
            if let Some(i) = sd.and_then(|sd| sd.channels.iter().position(|c| c.kind == "voice" && c.name.to_lowercase().contains(&q))) {
                join(app, ui, i);
            }
        }
        "mute" => crate::menus::toggle_mute(app, ui),
        "account" => {
            let account = account_at(app, v.parse().unwrap_or(0)).unwrap_or_default();
            account_open(app, ui, &account);
        }
        // a made-up invite on the first account: "dm:Name" or "room:Name"
        "fake-invite" => {
            let (dm, name) = v.split_once(':').map(|(k, n)| (k == "dm", n)).unwrap_or((true, v));
            with_net(|n| {
                if let Some(acc) = n.accounts.first().map(|a| a.id.clone()) {
                    n.invites.entry(acc).or_default().push(core::InviteInfo {
                        room: format!("!fake-{}:example.org", n.invite_keys.len()),
                        name: name.to_string(),
                        inviter: format!("@{}:example.org", name.to_lowercase().replace(' ', "")),
                        inviter_name: if dm { name.to_string() } else { "Someone".to_string() },
                        is_direct: dm,
                    });
                }
            });
            show_invites(app, ui);
        }
        // a made-up Discord account with one DM, and the friends named ("Ana,Marko") without one;
        // the first is online
        "fake-friends" => {
            let id = "discord/fake".to_string();
            let who = |name: &str, online: bool| core::FriendInfo {
                name: name.to_string(),
                user: name.to_lowercase(),
                presence: if online { "online" } else { "offline" }.into(),
                ..Default::default()
            };
            with_net(|n| {
                n.accounts.push(core::AccountInfo {
                    id: id.clone(),
                    protocol: "discord-web",
                    handle: "tester".into(),
                    display_name: "Tester".into(),
                    avatar: String::new(),
                    server: "discord.com".into(),
                    status: core::Status::Connected,
                    note: String::new(),
                    off: false,
                });
                n.dms.insert(id.clone(), vec![core::DmInfo { room: "1".into(), name: "With a DM".into(), user: "withadm".into(), presence: "idle".into(), ..Default::default() }]);
                n.friends.insert(id, v.split(',').enumerate().map(|(i, name)| who(name.trim(), i == 0)).collect());
            });
            rebuild(app, ui);
            Timer::single_shot(Duration::ZERO, || with_app(|_, ui| st(ui).set_home_page("friends".into())));
        }
        // the first account, signed out by its server
        "fake-out" => {
            with_net(|n| n.accounts[0].status = core::Status::Offline("signed out by the server".into()));
            rebuild(app, ui);
        }
        "fake-gifs" => crate::gifs::pretend(ui),
        // a link's GIF, for a message with that link
        "fake-gif" => {
            let a = crate::gifs::made_up(6, 240, 180);
            with_net(|n| n.pics.links_on = true);
            preview_in(app, v, Some(core::LinkPreview { bare: true, image: a.frames.first().cloned(), animation: Some(a), ..Default::default() }));
        }
        // the picker of what to share, with made-up screens and windows (`all`: in any quality)
        "fake-share" => {
            s.set_show_stream_picker(true);
            let picture = |i: u32| core::media::Picture { width: 320, height: 180, rgba: (0..320 * 180).flat_map(|n| [40 + i as u8 * 20, (n % 320 / 2) as u8, (n / 320) as u8, 255]).collect::<Vec<u8>>().into() };
            let one = |i: u32, id: &str, name: &str, program| Source { id: id.into(), name: name.into(), window: program > 0, picture: Some(picture(i)), program };
            let found = vec![one(0, "screen:0:0", "Screen 1 · 2560 × 1440", 0), one(1, "screen:1:0", "Screen 2 · 1920 × 1080", 0), one(2, "window:1:0", "A film", 7), one(3, "window:2:0", "Some game with a name that is far too long for its tile", 8)];
            let programs = ["mpv", "Some game", "Firefox"].iter().zip(7..).map(|(n, id)| Program { id, name: n.to_string() }).chain((20..40).map(|id| Program { id, name: format!("Program {id}") }));
            let views = [("Firefox", 9), ("Notes", 10), ("Zeux", 11), ("Some game", 8)].map(|(n, id)| Program { id, name: n.into() });
            crate::share::to_pick(ui, found, Some(programs.collect()), views.into());
            let (most, why) = if v == "all" { Default::default() } else { (core::ShareQuality { height: 720, fps: 30 }, "More needs Nitro or a boosted server") };
            crate::share::allows(most, why.into());
            crate::share::qualities(ui, true);
        }
        // a call you're in that shares a made-up picture
        "fake-sharing" => {
            s.set_in_voice(true);
            s.set_streaming(true);
            // (`dm`: in the call of the open DM, over its messages)
            if let Some((account, room)) = room_key(app).filter(|_| v == "dm") {
                with_net(|n| (n.voice, n.voice_server, n.voice_room) = (Some(account), None, Some(room)));
                let mut c = s.get_server_caps();
                c.calls = true;
                s.set_server_caps(c);
                crate::calls::show(app, ui);
            }
            s.set_share_picture(to_image(&core::media::Picture { width: 320, height: 180, rgba: (0..320 * 180).flat_map(|n| [60, (n % 320 / 2) as u8, (n / 320) as u8, 255]).collect::<Vec<u8>>().into() }));
        }
        // a call in the open DM with people who show things, and one of them on screen (`camera`:
        // that; `full`: over the whole window; `loads`: nothing has come yet; `call`: none is)
        "fake-watch" => {
            let Some((account, room)) = room_key(app) else { return };
            with_net(|n| {
                (n.voice, n.voice_server, n.voice_room) = (Some(account.clone()), None, Some(room.clone()));
                if let Some(d) = n.dms.get_mut(&account).and_then(|d| d.iter_mut().find(|d| d.room == room)) {
                    let one = |i: usize, name: &str, live, camera| core::VoiceUserInfo { id: i.to_string(), name: name.into(), live, camera, ..Default::default() };
                    d.call = vec![one(1, "Ana", true, true), one(2, "Somebody with a rather long name", true, false), one(3, "Marko", false, true), one(4, "Luka", false, false)];
                }
            });
            s.set_in_voice(true);
            s.set_camera_on(true);
            s.set_call_films(true);
            let mut c = s.get_server_caps();
            c.calls = true;
            s.set_server_caps(c);
            let picture = |w: u32, h: u32| to_image(&core::media::Picture { width: w, height: h, rgba: (0..w * h).flat_map(|n| [60, (n % w * 200 / w) as u8, (n / w * 200 / h) as u8, 255]).collect::<Vec<u8>>().into() });
            s.set_camera_picture(picture(480, 270));
            crate::calls::show(app, ui);
            if v != "call" {
                crate::callview::pretend(app, ui, &account, "1", v == "camera", (v != "loads").then(|| picture(1280, 720)));
                s.set_stream_full(v == "full");
            }
        }
        "startchat" => start_chat(app, ui, v),
        // a message shown in the open chat only (nothing is sent); `\n` for a line break
        "fake-msg" => {
            let text = v.replace("\\n", "\n");
            let info = core::MessageInfo { id: format!("fake{}", app.messages.row_count()), sender: "tester".into(), sender_id: "@tester:x".into(), ts_ms: core::time::now_ms(), link: core::preview_links(&text).into_iter().next().unwrap_or_default(), text, ..Default::default() };
            let m = with_net(|n| to_messages("", &[info], &mut n.pics)).unwrap_or_default();
            for m in m {
                app.messages.push(m);
            }
            s.set_loading(false);
        }
        "send" => {
            send_message(app, ui, v);
        }
        "addaccount" => {
            s.set_add_account_protocol(if v.is_empty() { "matrix".into() } else { v.into() });
            s.set_show_add_account(true);
        }
        // a plugin's sign-in that shows a code, offline: `fake-code:stoat`
        "fake-code" => {
            s.set_add_account_protocol(v.into());
            s.set_show_add_account(true);
            pick_login_method(v, 0);
            login_step(&s, v, LoginStep::Code { code: "ABCDEF123456".into(), about: "Sign in at https://example.org/login and enter this code there.".into() });
        }
        "action" => {
            let (a, t) = v.split_once('=').unwrap_or((v, ""));
            let (a, t) = (a.to_string(), t.to_string());
            Timer::single_shot(Duration::ZERO, move || account_action(&a, &t));
        }
        "profile" => {
            let i: usize = v.parse().unwrap_or(0);
            crate::select_profile(app, ui, i);
        }
        _ => {}
    }
}

#[cfg(test)]
mod polls {
    #[test]
    fn a_poll_typed_as_a_command() {
        assert_eq!(super::poll_command("/poll Where? | Home"), Some("Where? | Home"));
        assert_eq!(super::poll_command("/poll"), Some(""));
        assert_eq!(super::poll_command("/polls are fun"), None);
        assert_eq!(super::poll_command("a /poll"), None);
        let f = |t: &str| { let (q, a) = super::poll_fields(t); (q, a.iter().map(|s| s.to_string()).collect::<Vec<_>>()) };
        assert_eq!(f(""), (String::new(), vec![String::new(), String::new()]));
        assert_eq!(f("Where? | Home || Kafana"), ("Where?".into(), vec!["Home".into(), "Kafana".into(), String::new()]));
        assert_eq!(f(&format!("q{}", "|a".repeat(30))).1.len(), 20);
    }

    use super::*;

    fn poll(max: u32, mine: &[bool]) -> core::PollInfo {
        let answers = mine.iter().enumerate().map(|(i, m)| core::PollAnswer { id: i.to_string(), votes: *m as u32, mine: *m, ..Default::default() }).collect();
        core::PollInfo { answers, max, voters: 1, shown: true, ..Default::default() }
    }

    #[test]
    fn one_answer_takes_the_others_place() {
        assert_eq!(picked(&poll(1, &[true, false, false]), 1), Some(vec![false, true, false]));
        assert_eq!(picked(&poll(1, &[true, false, false]), 0), Some(vec![false; 3]));
        assert_eq!(picked(&poll(1, &[false]), 4), None);
    }

    #[test]
    fn several_answers_up_to_their_number() {
        assert_eq!(picked(&poll(2, &[true, false, false]), 2), Some(vec![true, false, true]));
        assert_eq!(picked(&poll(2, &[true, false, true]), 1), None);
        assert_eq!(picked(&poll(2, &[true, false, true]), 0), Some(vec![false, false, true]));
    }

    #[test]
    fn a_poll_says_how_to_vote() {
        assert_eq!(poll_note(&poll(1, &[true, false, false])), "1 vote · pick one");
        assert_eq!(poll_note(&poll(3, &[true, false, false])), "1 vote · pick any");
        let hidden = core::PollInfo { shown: false, voters: 5, ..poll(2, &[true, false, false]) };
        assert_eq!(poll_note(&hidden), "5 votes · pick up to 2 · the result shows when it ends");
        assert_eq!(poll_note(&core::PollInfo { ended: true, voters: 0, ..hidden }), "The poll has ended · no votes");
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn joins_left_out_keep_the_new_line() {
        use zeux_core::MessageInfo;
        let m = |id: &str, join: bool, new: bool| MessageInfo { id: id.into(), join_leave: join, first_new: new, ..Default::default() };
        let got = super::without_joins(&[m("a", false, false), m("j", true, true), m("l", true, false), m("b", false, false), m("c", false, false)]);
        let ids: Vec<(&str, bool)> = got.iter().map(|m| (m.id.as_str(), m.first_new)).collect();
        assert_eq!(ids, [("a", false), ("b", true), ("c", false)]);
    }

    #[test]
    fn the_rows_above_a_chats_latest_page() {
        use super::older_rows;
        let rows = ["a", "b", "c", "d"];
        // its latest page only: what was above it stays
        assert_eq!(older_rows(&rows, &["c", "d", "e"]), 2);
        // all of it, or further back
        assert_eq!(older_rows(&rows, &["a", "b", "c", "d", "e"]), 0);
        assert_eq!(older_rows(&rows, &["x", "a", "b", "c", "d"]), 0);
        // the page's first message wasn't here (it could be read only now)
        assert_eq!(older_rows(&rows, &["x", "d", "e"]), 3);
        // nothing in common: nothing to put it after
        assert_eq!(older_rows(&rows, &["x", "y"]), 0);
        assert_eq!(older_rows(&[], &["x", "y"]), 0);
    }

    #[test]
    fn pictures_on_screen_before_those_passed() {
        let mut p = super::Pics::default();
        let ids: Vec<String> = (0..100).map(|i| i.to_string()).collect();
        p.sides.extend(ids.iter().map(|i| (i.clone(), 560)));
        let asked = |p: &mut super::Pics| p.next_wanted().into_iter().map(|w| w.2).collect::<Vec<_>>();
        for i in &ids {
            p.want("a", "r", std::slice::from_ref(i));
            if i == "0" {
                assert_eq!(asked(&mut p), ["0"]);
            }
        }
        // the last to come on screen first, and only so many at once
        assert_eq!(asked(&mut p), ["99", "98", "97", "96", "95"]);
        assert!(asked(&mut p).is_empty());
        // one answered: the next; seen again, it's first
        p.on_way.remove("99");
        p.want("a", "r", &["80".into(), "2".into()]);
        assert_eq!(asked(&mut p), ["80"]);
        p.on_way.clear();
        assert_eq!(asked(&mut p), ["2", "94", "93", "92", "91", "90"]);
        // those far behind aren't fetched at all
        p.on_way.clear();
        p.wanted.retain(|w| w.2 == "10");
        assert!(p.wanted.is_empty() && !p.asked.contains("10"));
    }

    #[test]
    fn one_picture_for_every_account() {
        use super::{avatar_key, shared_key};
        assert_eq!(shared_key(&avatar_key("matrix/a", "mxc://x/1")), shared_key(&avatar_key("matrix/b", "mxc://x/1")));
        assert_ne!(shared_key(&avatar_key("mumble/a", "user:1")), shared_key(&avatar_key("mumble/b", "user:1")));
    }

    #[test]
    fn a_picture_that_failed_is_asked_for_again() {
        let mut a = super::Avatars::default();
        let key = super::avatar_key("matrix/a", "mxc://x/1");
        // (as if a flush were on its way: no timers in a test)
        a.flushing = true;
        a.ask(&key);
        a.ask(&key);
        assert_eq!(a.queue.len(), 1);
        a.miss("mxc://x/1");
        a.ask(&key);
        assert_eq!(a.queue.len(), 1, "not at once");
        a.failed.get_mut("mxc://x/1").unwrap().1 = None;
        a.ask(&key);
        assert_eq!((a.queue.len(), a.failed["mxc://x/1"].0), (2, 1));
    }

    #[test]
    fn pictures_keep_their_shape() {
        use super::{fit, MediaKind};
        let near = |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).abs() < 0.5 && (a.1 - b.1).abs() < 0.5;
        // a wide strip: as wide as it goes, as low as its shape (not 48 px tall, zoomed in)
        assert!(near(fit(MediaKind::Image, 1900, 60), (1400.0, 1400.0 * 60.0 / 1900.0)));
        assert!(near(fit(MediaKind::Image, 2000, 500), (1120.0, 280.0)));
        // up to 2:1, as before
        assert!(near(fit(MediaKind::Image, 1920, 1080), (560.0, 315.0)));
        assert!(near(fit(MediaKind::Image, 1000, 800), (550.0, 440.0)));
        // small ones: as they are; a tiny one 48 px along its longer side
        assert!(near(fit(MediaKind::Image, 100, 50), (100.0, 50.0)));
        assert!(near(fit(MediaKind::Video, 100, 50), (200.0, 100.0)));
        assert!(near(fit(MediaKind::Image, 16, 8), (48.0, 24.0)));
    }
    #[test]
    fn a_chat_as_text() {
        let m = |author: &str, time: &str, text: &str| Message { author: author.into(), time: time.into(), text: text.into(), ..Default::default() };
        let rows = [
            Message { day_divider: "Today".into(), ..m("Ana", "14:05", "one\ntwo") },
            Message { reply_author: "Ana".into(), reply_text: "one\ntwo".into(), edited: true, ..m("Luka", "14:06", "yes") },
            Message { file_name: "a.pdf".into(), ..m("Ana", "14:07", "") },
            Message { system: true, ..m("", "14:08", "Ana left") },
        ];
        let want = "Kino\n\n--- Today ---\n14:05  Ana: one\n      two\n14:06  Luka: (to Ana: one two) yes (edited)\n14:07  Ana: [a.pdf]\n14:08  * Ana left\n";
        assert_eq!(super::as_text("Kino", &rows), want);
    }

    #[test]
    fn hidden_everywhere_is_quiet() {
        let room = |id: &str| core::ChannelInfo { id: id.into(), ..Default::default() };
        let servers = [core::ServerInfo { id: "!games".into(), channels: vec![room("!dice"), room("!cards")], ..Default::default() }];
        let mut p = crate::profiles::Profiles::default();
        assert!(shown_somewhere(&p, "a", &servers, "!dice") && shown_somewhere(&p, "a", &servers, "!a-dm"));
        p.hide_here(&format!("a{SEP}!dice"), true);
        assert!(!shown_somewhere(&p, "a", &servers, "!dice") && shown_somewhere(&p, "a", &servers, "!cards"));
        p.hide_here(&format!("a{SEP}!games"), true);
        assert!(!shown_somewhere(&p, "a", &servers, "!cards"));
        // another profile shows it: a click opens it there
        p.add("Games").unwrap();
        p.active = 1;
        p.set_here("a", true, &[]);
        assert!(shown_somewhere(&p, "a", &servers, "!cards"));
    }

    #[test]
    fn what_cannot_go_out() {
        let account = |protocol, status, off| core::AccountInfo {
            id: "a".into(),
            protocol,
            handle: String::new(),
            display_name: String::new(),
            avatar: String::new(),
            server: String::new(),
            status,
            note: String::new(),
            off,
        };
        let offline = |why: &str| core::Status::Offline(why.into());
        // no network: it goes out later
        assert_eq!(blocked(&account("matrix", offline("no answer"), false), &[], false, "!a"), "");
        assert!(blocked(&account("matrix", offline("turned off"), true), &[], false, "!a").contains("turned off"));
        assert!(blocked(&account("matrix", offline("signed out by the server"), false), &[], false, "!a").contains("signed out"));
        let on = core::ServerInfo { channels: vec![core::ChannelInfo { id: "1/2".into(), ..Default::default() }], ..Default::default() };
        let mumble = account("mumble", core::Status::Connected, false);
        assert_eq!(blocked(&mumble, std::slice::from_ref(&on), false, "1/2"), "");
        // a private chat, by its server
        assert_eq!(blocked(&mumble, std::slice::from_ref(&on), true, "1/3000000000"), "");
        assert!(!blocked(&mumble, std::slice::from_ref(&on), true, "2/3000000000").is_empty());
        let down = core::ServerInfo { offline: "Reconnecting".into(), ..on };
        assert!(!blocked(&mumble, &[down], false, "1/2").is_empty());
    }

    #[test]
    fn previews_are_one_line() {
        use super::one_line;
        assert_eq!(one_line("```\na\n```"), "a");
        assert_eq!(one_line("~~~rust\nfn x() {}\n  y\n~~~"), "fn x() {} y");
        assert_eq!(one_line("first\n\nsecond  line\r\n"), "first second line");
        assert_eq!(one_line("```"), "");
        assert_eq!(one_line("plain"), "plain");
    }

    #[test]
    fn cards_go_under_their_lines() {
        let at = |t: &str| {
            let mut b = crate::rich::blocks_of(t, false, &[]);
            let placed = place_cards(&mut b, &core::preview_links(t));
            (placed, b.iter().map(|b| (b.card, b.cards)).collect::<Vec<_>>())
        };
        assert_eq!(at("https://a.org\nb\nhttps://b.org\nc"), (true, vec![(0, 1), (1, 1), (2, 0)]));
        assert_eq!(at("https://a.org https://b.org\n> https://c.org\nhttps://a.org https://d.org"), (true, vec![(0, 2), (0, 0), (2, 1)]));
        // one link: under the message, however long it is
        assert_eq!(at("https://a.org\nb").0, false);
        assert_eq!(at("no link").0, false);
    }

    #[test]
    fn a_quote_is_the_first_line() {
        assert_eq!(first_line("plain"), "plain");
        assert_eq!(first_line("\n one  two \n\nthree"), "one two …");
        assert_eq!(first_line("```rust\nfn x() {}\n```"), "fn x() {}");
        assert_eq!(first_line("so ||he\ndies||"), "so ██ …");
        assert_eq!(first_line(""), "");
    }

    use super::*;

    #[test]
    fn trusted_cloud_hosts() {
        let hosts = "cloud.example.com, other.org";
        assert!(host_listed("https://cloud.example.com/s/abc", hosts));
        assert!(host_listed("https://a.other.org:8443/s/abc", hosts));
        assert!(!host_listed("https://evilcloud.example.com.attacker.net/s/abc", hosts));
        assert!(!host_listed("https://notother.org/s/x", hosts));
        assert!(!host_listed("https://cloud.example.com/s/abc", ""));
    }

    #[test]
    fn icon_corners_cut() {
        // the middle and the edges' middles stay, the corner tip goes
        assert_eq!(corner_coverage(50.0, 50.0, 100.0, 20.0, 4.0), 1.0);
        assert_eq!(corner_coverage(0.5, 50.0, 100.0, 20.0, 4.0), 1.0);
        assert_eq!(corner_coverage(0.5, 0.5, 100.0, 20.0, 4.0), 0.0);
        // a squarer corner keeps more of it than a round one
        let (round, square) = (corner_coverage(4.0, 4.0, 100.0, 20.0, 2.0), corner_coverage(4.0, 4.0, 100.0, 20.0, 6.0));
        assert!(square > round, "{round} {square}");
        let mut px = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(40, 30);
        for p in px.make_mut_slice() {
            *p = slint::Rgba8Pixel { r: 9, g: 9, b: 9, a: 255 };
        }
        let out = cut_corners(&px, 0.5, 2.0);
        assert_eq!((out.width(), out.height()), (30, 30));
        assert_eq!(out.as_slice()[0].a, 0);
        assert_eq!(out.as_slice()[15 * 30 + 15].a, 255);
    }

    #[test]
    fn hosts() {
        assert_eq!(split_host("voice.example.net"), ("voice.example.net".into(), 64738));
        assert_eq!(split_host("voice.example.net:1234"), ("voice.example.net".into(), 1234));
        assert_eq!(split_host("mumble://h.net:99/Lobby"), ("h.net".into(), 99));
    }

    #[test]
    fn user_names() {
        assert_eq!(server_of_user("@agent:nnstdios.com"), "nnstdios.com");
        assert_eq!(server_of_user("agent:nnstdios.com"), "nnstdios.com");
        assert_eq!(server_of_user("agent"), "");
        assert_eq!(server_of_user("@agent:"), "");
        assert_eq!(login_user("agent:nnstdios.com"), "@agent:nnstdios.com");
        assert_eq!(login_user(" agent "), "agent");
        assert_eq!(login_user("@agent:x.org"), "@agent:x.org");
        assert_eq!(login_preview("agent", "https://nnstdios.com/"), "@agent:nnstdios.com");
        assert_eq!(login_preview("agent:x.org", ""), "@agent:x.org");
        assert_eq!(login_preview("agent", ""), "");
    }

    #[test]
    fn dm_preview_is_the_latest() {
        let kept = Message { text: "e".into(), ..Default::default() };
        let mut d = core::DmInfo { preview: "a".into(), unread: 1, ..Default::default() };
        // what's kept is the latest: it's the line
        assert_eq!(dm_preview(Some(&kept), &d, Some(&kept)), "e");
        // a message came since: the room list's, not the one kept before it
        assert_eq!(dm_preview(None, &d, Some(&kept)), "a");
        // and with no text from the room list: that something came
        d.preview.clear();
        assert_eq!(dm_preview(None, &d, Some(&kept)), "New messages");
        d.unread = 0;
        assert_eq!(dm_preview(None, &d, Some(&kept)), "e");
        // an attachment without a word: what it is
        let sent = |kind: &str, name: &str| Message { media_kind: kind.into(), file_name: name.into(), ..Default::default() };
        assert_eq!(dm_preview(Some(&sent("image", "")), &d, None), "Picture");
        assert_eq!(said(&Message { is_gif: true, ..sent("image", "") }), "GIF");
        assert_eq!(said(&sent("video", "")), "Video");
        assert_eq!(said(&sent("file", "notes.pdf")), "notes.pdf");
        assert_eq!(said(&Message { text: "look".into(), ..sent("image", "") }), "look");
    }

    #[test]
    fn rooms_in_order() {
        let ch = |name: &str, ts_ms: u64| core::ChannelInfo { id: name.into(), name: name.into(), ts_ms, ..Default::default() };
        let cat = core::ChannelInfo { id: "cat".into(), kind: core::ChannelKind::Category, ..Default::default() };
        let mut si = core::ServerInfo { channels: vec![ch("b", 1), ch("C", 3), ch("a", 2), cat, ch("z", 1), ch("y", 9)], ..Default::default() };
        let ids = |s: core::ServerInfo| s.channels.iter().map(|c| c.id.clone()).collect::<Vec<_>>().join(" ");
        assert_eq!(ids(in_order(&si, "space", &[])), "b C a cat z y");
        assert_eq!(ids(in_order(&si, "name", &[])), "a b C cat y z");
        // dragged: one that came since goes last
        let own = ["y", "z", "a", "b"].map(String::from);
        assert_eq!(ids(in_order(&si, "own", &own)), "a b C cat y z");
        let latest = in_order(&si, "activity", &[]);
        // the room to open first is still the same one
        assert_eq!((latest.default_channel, ids(latest)), (2, "C a b cat y z".into()));
        assert_eq!(room_order(&si, None), "space");
        si.bridged = true;
        assert_eq!((room_order(&si, None), room_order(&si, Some(&"name".to_string()))), ("activity", "name"));
    }

    #[test]
    fn dragged_rooms() {
        // a, b, category, c, d
        let cats = [false, false, true, false, false];
        assert_eq!(moved_to(&cats, 0, 1, true), Some(1));
        assert_eq!(moved_to(&cats, 1, 0, false), Some(0));
        assert_eq!(moved_to(&cats, 3, 4, true), Some(4));
        assert_eq!(moved_to(&cats, 4, 3, false), Some(3));
        // where it is already
        assert_eq!((moved_to(&cats, 0, 1, false), moved_to(&cats, 0, 0, true)), (Some(0), Some(0)));
        // the category's name: above it ends the rooms before, under it start its own
        assert_eq!((moved_to(&cats, 0, 2, false), moved_to(&cats, 4, 2, true)), (Some(1), Some(3)));
        // never into another category, and a category stays
        assert_eq!((moved_to(&cats, 0, 3, false), moved_to(&cats, 3, 1, true), moved_to(&cats, 2, 0, false)), (None, None, None));
    }

    #[test]
    fn initials_of_names() {
        assert_eq!(initials("Rust Lang").as_str(), "RL");
        assert_eq!(initials("#general").as_str(), "G");
        assert_eq!(initials("").as_str(), "?");
        assert_eq!(initials("bo 🏳️‍⚧️").as_str(), "B");
        assert_eq!(initials("🦊 Ana May").as_str(), "AM");
    }
}
