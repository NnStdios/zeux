#![cfg_attr(not(feature = "demo"), allow(dead_code))]
//! Made-up profiles, chats and people, for builds with `--features demo`, and a few helpers every build uses.
//! Nothing here talks to the network: everything is generated locally and deterministically.

use crate::*;
use slint::{Color, ModelRc, SharedString, VecModel};
use std::rc::Rc;

/// Role color: "no role" (0xeef1f8) becomes transparent, so the UI uses Theme.text (works in light themes too).
pub fn role(hex: u32) -> Color {
    if hex == 0xeef1f8 { Color::from_argb_u8(0, 0, 0, 0) } else { c(hex) }
}

/// Adds VS16 (emoji presentation) to old BMP symbols, otherwise the font draws them as text or tofu.
pub fn emoji(e: &str) -> SharedString {
    let mut chars = e.chars();
    match (chars.next(), chars.next()) {
        (Some(ch), None) if (ch as u32) > 0x2000 => format!("{ch}\u{FE0F}").into(),
        _ => e.into(),
    }
}

pub fn c(hex: u32) -> Color {
    Color::from_rgb_u8((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

pub fn model<T: Clone + 'static>(v: Vec<T>) -> ModelRc<T> {
    ModelRc::from(Rc::new(VecModel::from(v)))
}

fn s(v: &str) -> SharedString {
    v.into()
}

// ---------------------------------------------------------------- people
#[derive(Clone)]
pub struct Person {
    pub name: &'static str,
    pub color: u32,
    pub role: u32,
    pub status: &'static str,
    pub activity: &'static str,
}

impl Person {
    pub fn initials(&self) -> SharedString {
        self.name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default().into()
    }
}

pub const ME: &str = "trowe";

pub fn people() -> Vec<Person> {
    let p = |name, color, role, status, activity| Person { name, color, role, status, activity };
    vec![
        p("ana", 0xf472b6, 0xf9a8d4, "online", "Listening to Kanye"),
        p("marko", 0x60a5fa, 0xeef1f8, "online", ""),
        p("jelena", 0x34d399, 0x6ee7b7, "idle", "Away · 12m"),
        p("nikola", 0xf59e0b, 0xeef1f8, "online", "Playing Factorio"),
        p("luka", 0xa78bfa, 0xeef1f8, "dnd", "Focus mode"),
        p("sara", 0xfb7185, 0xfda4af, "online", "Designing in Figma"),
        p("stefan", 0x2dd4bf, 0xeef1f8, "online", ""),
        p("mila", 0xe879f9, 0xeef1f8, "online", "🎧 lo-fi beats"),
        p("vuk", 0xef4444, 0xfca5a5, "online", "Streaming · Raid"),
        p("tea", 0x38bdf8, 0xeef1f8, "idle", ""),
        p("ferris_fan", 0xf97316, 0xfdba74, "online", "cargo build --release"),
        p("async_andy", 0x22c55e, 0x86efac, "online", "Polling futures"),
        p("lifetimes_lena", 0x8b5cf6, 0xc4b5fd, "online", "Reviewing PRs"),
        p("borrowck", 0x06b6d4, 0xeef1f8, "dnd", ""),
        p("cargo_cult", 0xeab308, 0xeef1f8, "online", ""),
        p("unsafe_ulla", 0xec4899, 0xeef1f8, "idle", ""),
        p("filip", 0x84cc16, 0xeef1f8, "offline", ""),
        p("dunja", 0xf43f5e, 0xeef1f8, "offline", ""),
        p("aleksa", 0x14b8a6, 0xeef1f8, "offline", ""),
        p("iva", 0xa3e635, 0xeef1f8, "offline", ""),
    ]
}

pub fn person(name: &str) -> Person {
    people().into_iter().find(|p| p.name == name).unwrap_or_else(|| Person {
        // unknown (bots, integrations): neutral color, the name stays the same
        name: Box::leak(name.to_string().into_boxed_str()),
        color: 0x6366f1,
        role: 0xc4b5fd,
        status: "online",
        activity: "",
    })
}

fn me_person() -> Person {
    Person { name: ME, color: 0x8b7bff, role: 0x56d8f5, status: "online", activity: "" }
}

// ---------------------------------------------------------------- messages
static ID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
pub fn next_id() -> u32 {
    ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1
}

pub fn msg(author: &str, time: &str, text: &str) -> Message {
    let p = if author == ME { me_person() } else { person(author) };
    Message {
        id: format!("m{}", next_id()).into(),
        author: s(p.name),
        initials: p.initials(),
        color: c(p.color),
        role_color: role(p.role),
        time: s(time),
        text: s(text),
        reactions: model(vec![]),
        blocks: model(text_blocks(text)),
        ..Default::default()
    }
}

/// As the real chats draw a message's text (src/backend.rs): formatted, or plain, selectable.
pub fn text_blocks(text: &str) -> Vec<crate::TextBlock> {
    let mut b = crate::rich::blocks_of(text, false, &[]);
    if b.is_empty() && !text.is_empty() {
        b.push(crate::rich::plain(text));
    }
    b
}

pub fn system(text: &str, time: &str) -> Message {
    Message { id: format!("m{}", next_id()).into(), system: true, text: s(text), time: s(time), reactions: model(vec![]), ..Default::default() }
}

pub fn divider(mut m: Message, label: &str) -> Message {
    m.day_divider = s(label);
    m
}

pub fn with_reactions(mut m: Message, r: &[(&str, i32, bool)]) -> Message {
    m.reactions = model(r.iter().map(|(e, n, mine)| Reaction { emoji: emoji(e), pic: "".into(), count: *n, mine: *mine, who: "".into() }).collect());
    m
}

pub fn with_image(mut m: Message, key: &str, w: f32, h: f32, p1: u32, p2: u32) -> Message {
    m.has_image = true;
    m.image_w = w;
    m.image_h = h;
    m.placeholder_1 = c(p1);
    m.placeholder_2 = c(p2);
    m.id = format!("{}|{}", m.id, key).into();
    m
}

pub fn with_reply(mut m: Message, author: &str, text: &str) -> Message {
    m.reply_author = s(author);
    m.reply_text = s(text);
    m
}

pub fn with_embed(mut m: Message, site: &str, title: &str, desc: &str, color: u32) -> Message {
    m.embeds = model(vec![crate::Embed { site: s(site), title: s(title), desc: s(desc), color: c(color), ..Default::default() }]);
    m.embeds_below = true;
    m
}

/// A cloud share link's card, not looked up yet (ZEUX_TEST_CLOUD: one that can be).
pub fn with_cloud(mut m: Message, url: &str) -> Message {
    m.cloud_url = s(url);
    m.cloud_state = s("ask");
    m
}

/// A video link's embed (no picture in the demo: the dark 16:9 box with its play button).
pub fn with_video(mut m: Message, url: &str) -> Message {
    m.embeds = model(m.embeds.iter().map(|e| crate::Embed { url: s(url), wide: true, video: true, ..e }).collect());
    m
}

pub fn with_file(mut m: Message, name: &str, size: &str, cloud: bool) -> Message {
    m.file_name = s(name);
    m.file_size = s(size);
    m.zeux_cloud = cloud;
    m
}

pub fn mention(mut m: Message) -> Message {
    m.mentions_me = true;
    m
}

pub fn bot(mut m: Message) -> Message {
    m.bot = true;
    m.role_color = c(0xc4b5fd);
    m
}

/// So long after somebody's last message, their next one has its own name and time again (min).
const APART: i32 = 7;

/// `b`, right after `a`, goes on under its name: the same author, soon after, no answer.
pub fn goes_on(a: &Message, b: &Message) -> bool {
    !b.system && !a.system && a.author == b.author && b.day_divider.is_empty() && b.reply_author.is_empty() && b.sent_min.saturating_sub(a.sent_min) < APART
}

/// Groups consecutive messages from the same author.
pub fn group(mut v: Vec<Message>) -> Vec<Message> {
    for i in 1..v.len() {
        v[i].grouped = goes_on(&v[i - 1], &v[i]);
    }
    v
}

const GENERIC: &[&str] = &[
    "anyone around?",
    "just pushed the fix, can someone double check?",
    "that's actually a really clean solution",
    "lol",
    "I'll take a look after lunch",
    "the new build feels so much snappier",
    "did the backup job run last night?",
    "can confirm, works on my machine™",
    "who's joining voice later?",
    "brb coffee ☕",
    "shared the doc in the pinned messages",
    "okay that's cursed but I love it",
    "+1 for that idea",
    "we should write this down somewhere",
    "merged 🚀",
];

fn generic(seed: usize, authors: &[&str], n: usize) -> Vec<Message> {
    let mut v = Vec::new();
    let mut h = 14;
    let mut m = 2;
    for i in 0..n {
        let a = authors[(seed * 7 + i * 3 + i / 2) % authors.len()];
        let t = GENERIC[(seed * 5 + i * 11) % GENERIC.len()];
        m += 3 + (seed + i * 7) % 9;
        if m >= 60 {
            m -= 60;
            h += 1;
        }
        let mut msg = msg(a, &format!("{:02}:{:02}", h, m), t);
        if i == 0 {
            msg = divider(msg, "Today");
        }
        if (seed + i) % 5 == 0 {
            msg = with_reactions(msg, &[("👍", 1 + ((seed + i) % 4) as i32, false)]);
        }
        v.push(msg);
    }
    group(v)
}

// ---------------------------------------------------------------- world
#[derive(Clone)]
pub struct ChannelData {
    pub id: String,
    pub name: String,
    pub kind: &'static str,
    pub topic: String,
    /// Its own picture (a Matrix room's), an `AppState.avatar-of` key: "" for none.
    pub avatar: String,
    pub unread: bool,
    pub mentions: i32,
    pub muted: bool,
    /// Notifications only for mentions (the bell's "Only @mentions").
    pub mentions_only: bool,
    /// When its last message came (0: unknown).
    pub ts_ms: u64,
    pub depth: i32,
    pub collapsed: bool,
    pub users: Vec<VoiceUser>,
    pub messages: Vec<Message>,
    pub loaded: bool,
}

impl ChannelData {
    /// Something new in it, and it isn't muted: what a server's mark and the counts go by.
    pub fn news(&self) -> bool {
        self.unread && !self.muted
    }

    /// Its mentions, none when it's muted.
    pub fn pings(&self) -> i32 {
        if self.muted { 0 } else { self.mentions }
    }

    pub fn to_ui(&self) -> Channel {
        Channel {
            id: s(&self.id),
            name: s(&self.name),
            kind: s(self.kind),
            topic: s(&self.topic),
            avatar: s(&self.avatar),
            unread: self.unread,
            mentions: self.mentions,
            muted: self.muted,
            depth: self.depth,
            collapsed: self.collapsed,
            users: model(self.users.clone()),
        }
    }
}

pub struct ServerData {
    pub server: Server,
    pub meta: String,
    pub topic: String,
    pub channels: Vec<ChannelData>,
    pub members: Vec<Member>,
    pub member_count: i32,
    pub default_channel: usize,
    /// Mumble: not connected ("" while it is), and whether it's connecting.
    pub offline: String,
    pub connecting: bool,
    /// Mumble: its chat is kept on this computer.
    pub kept: bool,
}

/// Rooms a demo space has that you aren't in.
pub fn joinable() -> Vec<crate::JoinRoom> {
    let room = |id: &str, topic: &str, members: i32, how: &str| crate::JoinRoom { id: s(id), name: s(id), topic: s(topic), members, how: s(how), ..Default::default() };
    vec![
        room("off-topic", "Anything that fits nowhere else", 214, "join"),
        room("maintainers", "Releases and who does what", 12, "ask"),
        room("moderation", "", 5, "invite"),
    ]
}

pub struct WorkspaceData {
    pub kind: &'static str,
    pub name: &'static str,
    pub servers: Vec<ServerData>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Target {
    Channel { ws: usize, server: usize, channel: usize },
    Dm(usize),
}

pub struct DmData {
    pub item: DmItem,
    /// The other person's address (user id).
    pub user: String,
    pub messages: Vec<Message>,
    pub account: String,
    pub account_color: Color,
    pub mentions: i32,
    /// Notifications only for mentions.
    pub mentions_only: bool,
    /// They were invited and haven't joined yet (a request you sent).
    pub pending: bool,
}

pub struct ProfileData {
    pub profile: Profile,
    pub accounts: Vec<Account>,
    pub workspaces: Vec<WorkspaceData>,
    pub dms: Vec<DmData>,
    pub inbox: Vec<(InboxItem, Target)>,
    pub live: Vec<(LiveItem, Target)>,
    pub favorites: Vec<(FavItem, Target)>,
    pub start: Target,
}

fn vu(name: &str, talking: bool, muted: bool, deaf: bool, streaming: bool) -> VoiceUser {
    let p = person(name);
    VoiceUser { id: s(p.name), name: s(p.name), avatar: Default::default(), initials: p.initials(), color: c(p.color), talking, muted, deafened: deaf, streaming, camera: false, is_me: false }
}

fn cat(name: &str) -> ChannelData {
    ch(name, "category", "")
}

fn ch(name: &str, kind: &'static str, topic: &str) -> ChannelData {
    ChannelData {
        id: format!("c{}", next_id()),
        name: name.into(),
        kind,
        topic: topic.into(),
        avatar: String::new(),
        unread: false,
        mentions: 0,
        muted: false,
        mentions_only: false,
        ts_ms: 0,
        depth: 0,
        collapsed: false,
        users: vec![],
        messages: vec![],
        loaded: false,
    }
}

trait ChExt {
    fn unread(self, m: i32) -> Self;
    fn users(self, u: Vec<VoiceUser>) -> Self;
    fn depth(self, d: i32) -> Self;
    fn msgs(self, m: Vec<Message>) -> Self;
}
impl ChExt for ChannelData {
    fn unread(mut self, m: i32) -> Self {
        self.unread = true;
        self.mentions = m;
        self
    }
    fn users(mut self, u: Vec<VoiceUser>) -> Self {
        self.users = u;
        self
    }
    fn depth(mut self, d: i32) -> Self {
        self.depth = d;
        self
    }
    fn msgs(mut self, m: Vec<Message>) -> Self {
        self.messages = m;
        self
    }
}

fn members(names: &[&str], admins: &[&str], protocol: &str) -> (Vec<Member>, i32) {
    let all: Vec<Person> = names.iter().map(|n| person(n)).collect();
    let mut out = Vec::new();
    let mk = |p: &Person, section: String| Member {
        name: s(p.name),
        avatar: s(""),
        initials: p.initials(),
        color: c(p.color),
        role_color: role(p.role),
        status: s(p.status),
        activity: s(p.activity),
        section: section.into(),
        protocol: s(protocol),
        // (you're the admin of the demo's rooms; who made them stays)
        id: if protocol == "matrix" { format!("@{}:matrix.org", p.name).into() } else { s("") },
        may_remove: protocol == "matrix" && p.name != ME && !admins.contains(&p.name),
        may_ban: protocol == "matrix" && p.name != ME && !admins.contains(&p.name),
    };
    let adm: Vec<&Person> = all.iter().filter(|p| admins.contains(&p.name)).collect();
    let online: Vec<&Person> = all.iter().filter(|p| !admins.contains(&p.name) && p.status != "offline").collect();
    let offline: Vec<&Person> = all.iter().filter(|p| !admins.contains(&p.name) && p.status == "offline").collect();
    for (i, p) in adm.iter().enumerate() {
        out.push(mk(p, if i == 0 { format!("ADMINS — {}", adm.len()) } else { String::new() }));
    }
    for (i, p) in online.iter().enumerate() {
        out.push(mk(p, if i == 0 { format!("ONLINE — {}", online.len()) } else { String::new() }));
    }
    for (i, p) in offline.iter().enumerate() {
        out.push(mk(p, if i == 0 { format!("OFFLINE — {}", offline.len()) } else { String::new() }));
    }
    (out, names.len() as i32 + 120)
}

#[allow(clippy::too_many_arguments)]
fn server(
    id: &str,
    name: &str,
    initials: &str,
    c1: u32,
    c2: u32,
    protocol: &str,
    account: &str,
    acc_color: u32,
    meta: &str,
    channels: Vec<ChannelData>,
    member_names: &[&str],
    admins: &[&str],
    default_channel: usize,
) -> ServerData {
    let unread = channels.iter().any(|c| c.unread);
    let mentions = channels.iter().map(|c| c.mentions).sum();
    let live = channels.iter().any(|c| c.users.iter().any(|u| u.streaming));
    let (members, count) = members(member_names, admins, protocol);
    ServerData {
        server: Server {
            id: s(id),
            name: s(name),
            avatar: s(""),
            initials: s(initials),
            color: c(c1),
            color2: c(c2),
            protocol: s(protocol),
            account: s(account),
            account_color: c(acc_color),
            unread,
            mentions,
            muted: false,
            live,
            ..Default::default()
        },
        meta: meta.into(),
        topic: String::new(),
        channels,
        members,
        member_count: count,
        default_channel,
        offline: String::new(),
        connecting: false,
        kept: false,
    }
}

pub const ACC_A: u32 = 0x56d8f5; // @trowe:matrix.org
pub const ACC_B: u32 = 0xf472b6; // @trowe:tchncs.de
pub const ACC_C: u32 = 0xf5c542; // mumble identities
pub const ACC_D: u32 = 0xa78bfa; // discord

fn rust_general() -> Vec<Message> {
    group(vec![
        divider(with_reactions(msg("ferris_fan", "21:02", "Anyone tried the new Slint release? Drag & drop and tray icons finally landed 🎉"), &[("🎉", 5, true), ("🦀", 3, false)]), "Yesterday"),
        msg("async_andy", "21:05", "yep, ported our internal tool last night. cold start went from ~900 ms (Electron) to ~40 ms"),
        msg("async_andy", "21:05", "not even joking, it's absurd"),
        with_reply(msg("lifetimes_lena", "21:07", "how big is the binary?"), "async_andy", "cold start went from ~900 ms (Electron) to ~40 ms"),
        msg("async_andy", "21:08", "9.8 MB stripped, fonts included"),
        system("borrowck joined the room", "21:30"),
        divider(with_thread(with_embed(msg("borrowck", "09:14", "posting the benchmark here so it doesn't get lost"), "blog.example.dev", "Measuring cold start: native toolkits vs. webviews", "We measured time-to-first-frame for 6 desktop UI stacks on the same machine. Compiled declarative UIs land under 50 ms; webview stacks need 400–1200 ms before anything is painted.", 0xf74c00)), "Today"),
        with_reactions(with_image(msg("cargo_cult", "09:31", "my desktop after switching everything to native apps"), "aurora", 420.0, 262.0, 0x0f1c3a, 0x3df5b0), &[("😍", 7, false), ("🔥", 4, true)]),
        mention(with_reactions(msg("ferris_fan", "10:02", "@trowe you asked about matrix-rust-sdk: sliding sync is native now, the room list comes from cache instantly and syncs in the background"), &[("👀", 2, false)])),
        bot(with_embed(msg("GitHub", "10:15", ""), "github.com · rust-lang/rust", "PR #142857 merged: Stabilize async closures in trait methods", "+1,204 −389 · 23 files changed · approved by 4 reviewers", 0x8b5cf6)),
        with_file(msg("lifetimes_lena", "10:41", "recording of the Belgrade meetup talk (sent as a Zeux Cloud link, way too big for any homeserver)"), "rust-meetup-belgrade-talk.mp4", "2.4 GB", true),
        msg("unsafe_ulla", "10:43", "lol, 2.4 GB and it opened instantly. it streams with range requests?"),
        with_reply(msg("lifetimes_lena", "10:44", "yep, the client just plays it like a normal video"), "unsafe_ulla", "it streams with range requests?"),
        msg("cargo_cult", "10:52", "ok I'm convinced, moving our team over this weekend"),
    ])
}

/// The demo's one thread (under the benchmark in Rust Lang's general): how many replies, the
/// latest.
fn with_thread(mut m: Message) -> Message {
    let r = thread_seed();
    m.thread_count = r.len() as i32;
    if let Some(l) = r.last() {
        m.thread_latest = format!("{}: {}", l.author, l.text).into();
        m.thread_time = l.time.clone();
    }
    m
}

/// The replies in the demo's thread.
pub fn thread_seed() -> Vec<Message> {
    vec![
        msg("lifetimes_lena", "09:20", "nice, which machine was this on?"),
        msg("borrowck", "09:22", "a Ryzen 7 laptop, on battery, power saving on"),
        with_reply(msg("async_andy", "09:25", "the 40 ms number matches what we saw"), "borrowck", "a Ryzen 7 laptop, on battery"),
    ]
}

fn kafeterija() -> Vec<Message> {
    group(vec![
        divider(msg("ana", "18:02", "Hey, who's up for the pub tonight? 🍻"), "Today"),
        msg("marko", "18:04", "I'm there from 9"),
        with_reactions(msg("nikola", "18:05", "I'll be a bit late, finishing a build"), &[("😂", 3, false)]),
        mention(msg("jelena", "18:11", "@trowe you coming? did you bring that HDMI cable?")),
        with_image(msg("nikola", "18:12", ""), "gif:0", 300.0, 188.0, 0xff5d8f, 0x7c3aed),
        with_reply(with_reactions(msg("ana", "18:13", "hahaha this was at my birthday"), &[("🤣", 6, true), ("❤️", 2, false)]), "nikola", "GIF"),
        with_image(msg("mila", "18:20", "sunset from the terrace 🌇"), "ridges", 380.0, 238.0, 0xffd6a5, 0x434e8f),
        msg("marko", "18:26", "I'll hop on Mumble when I head out, Kafana channel"),
    ])
}

fn mumble_lobby() -> Vec<Message> {
    group(vec![
        divider(system("marko connected", "19:40"), "Today"),
        system("jelena moved to CS2 — Team A", "19:41"),
        msg("luka", "19:44", "who has room in team B?"),
        bot(msg("stefan", "19:50", "MOTD: server restart at 04:00 · new default codec Opus 96 kbps, 10 ms frames")),
        with_reactions(msg("mila", "19:52", "96 kbps sounds 🔥 you can really hear the difference"), &[("🔥", 4, false)]),
        msg("vuk", "20:01", "streaming the raid in Gaming → Raid, feel free to come watch"),
    ])
}

fn discord_general() -> Vec<Message> {
    group(vec![
        divider(bot(msg("Zeux Bot", "17:00", "Reminder: game night starts at 21:00 CET. Lobby opens 20:45.")), "Today"),
        with_image(msg("sara", "17:20", "new wallpaper dropped, made it for the server"), "synth", 420.0, 262.0, 0x1a0b3d, 0xff4f8b),
        with_reactions(msg("tea", "17:21", "🫡 this is so good"), &[("💜", 9, true), ("🔥", 5, false)]),
        msg("vuk", "18:40", "I'm streaming the raid in Lounge, come watch"),
        msg("vuk", "18:40", "AV1 at 1440p120 btw, zero smearing"),
        mention(with_reply(msg("filip", "18:45", "@trowe isn't that your new client? the stream looks crazy sharp"), "vuk", "AV1 at 1440p120 btw")),
        with_video(
            with_embed(msg("tea", "19:02", ""), "youtube.com", "Top 10 raid wipes of the season", "Compilation · 12:41 · 1.2M views", 0xff0033),
            "https://www.youtube.com/watch?v=zeux-demo-0",
        ),
        with_cloud(msg("sara", "19:10", "the photos from last week"), &std::env::var("ZEUX_TEST_CLOUD").unwrap_or_else(|_| "https://cloud.example.com/s/AbCdEf123456".into())),
    ])
}

fn clips() -> Vec<Message> {
    group(vec![
        divider(with_image(msg("vuk", "16:02", "clutch from yesterday"), "clip1", 420.0, 236.0, 0x0ea5e9, 0x312e81), "Today"),
        with_reactions(with_image(msg("nikola", "16:30", ""), "clip2", 420.0, 236.0, 0xf59e0b, 0x7c2d12), &[("😮", 3, false)]),
        with_file(msg("vuk", "16:45", "full 4K VOD of the raid"), "raid-night-4k-120fps.mkv", "18.7 GB", true),
    ])
}

fn dm_msgs(name: &str, lines: &[(&str, &str)]) -> Vec<Message> {
    let mut v: Vec<Message> = lines
        .iter()
        .enumerate()
        .map(|(i, (who, t))| msg(if *who == "me" { ME } else { name }, &format!("20:{:02}", 10 + i * 3), t))
        .collect();
    if let Some(f) = v.first_mut() {
        f.day_divider = s("Today");
    }
    group(v)
}

pub fn personal_profile() -> ProfileData {
    let gen_rust = ["ferris_fan", "async_andy", "lifetimes_lena", "borrowck", "cargo_cult", "unsafe_ulla"];
    let friends = ["ana", "marko", "jelena", "nikola", "luka", "mila", "stefan"];
    let gamers = ["vuk", "sara", "tea", "filip", "nikola", "dunja", "aleksa", "iva"];

    let matrix = WorkspaceData {
        kind: "matrix",
        name: "Matrix",
        servers: vec![
            server("rust", "Rust Lang", "Rs", 0xf97316, 0x7c2d12, "matrix", "@trowe:matrix.org", ACC_A, "Space · 14 rooms · 3.2k members",
                vec![
                    cat("INFORMATION"),
                    ch("announcements", "announce", "Release notes and events").msgs(generic(1, &gen_rust, 6)),
                    ch("rules", "rules", "Be kind. Be patient."),
                    cat("TEXT ROOMS"),
                    ch("general", "text", "General Rust talk · be nice · no crypto shilling").unread(2).msgs(rust_general()),
                    ch("async", "text", "Tokio, async-std, futures").msgs(generic(2, &gen_rust, 12)),
                    ch("gui-dev", "text", "Slint, GPUI, iced, egui, everything pixels").unread(0).msgs(generic(3, &gen_rust, 14)),
                    ch("showcase", "text", "Show what you built").msgs(generic(4, &gen_rust, 9)),
                    cat("ELEMENT CALL"),
                    ch("Hangout", "voice", "").users(vec![vu("async_andy", false, false, false, false), vu("ferris_fan", true, false, false, false)]),
                ],
                &["ferris_fan", "async_andy", "lifetimes_lena", "borrowck", "cargo_cult", "unsafe_ulla", "filip", "dunja"], &["lifetimes_lena"], 4),
            server("lgaming", "Linux Gaming", "LG", 0x22c55e, 0x14532d, "matrix", "@trowe:tchncs.de", ACC_B, "Space · 9 rooms · 812 members",
                vec![
                    cat("TEXT ROOMS"),
                    ch("general", "text", "Proton, Wine, drivers, frame times").msgs(generic(5, &gamers, 14)),
                    ch("proton-reports", "text", "").unread(0).msgs(generic(6, &gamers, 10)),
                    ch("hardware", "text", "").msgs(generic(7, &gamers, 8)),
                    ch("screenshots", "text", "").msgs(group(vec![divider(with_image(msg("dunja", "12:00", "HDR on Wayland finally works 😭"), "aurora", 420.0, 262.0, 0x050816, 0x3df5b0), "Today")])),
                    cat("ELEMENT CALL"),
                    ch("Game Night", "voice", "").users(vec![vu("dunja", true, false, false, false), vu("aleksa", false, true, false, false), vu("iva", false, false, false, false)]),
                ],
                &["dunja", "aleksa", "iva", "tea", "sara", "vuk"], &["dunja"], 1),
            server("selfhost", "Self-hosted", "SH", 0x0ea5e9, 0x1e3a8a, "matrix", "@trowe:matrix.org", ACC_A, "Space · 6 rooms · 440 members",
                vec![
                    cat("TEXT ROOMS"),
                    ch("general", "text", "").msgs(generic(8, &gen_rust, 10)),
                    ch("homelab", "text", "Racks, NAS, Proxmox").unread(1).msgs(generic(9, &gen_rust, 12)),
                    ch("synapse-conduit", "text", "Homeserver admins").msgs(generic(10, &gen_rust, 8)),
                    ch("backups", "text", "").msgs(generic(11, &gen_rust, 6)),
                ],
                &["borrowck", "cargo_cult", "unsafe_ulla", "aleksa"], &["borrowck"], 1),
            server("kafeterija", "Kafeterija", "KF", 0xe879f9, 0x7e22ce, "matrix", "@trowe:tchncs.de", ACC_B, "Private space · 4 rooms · 7 members",
                vec![
                    cat("ROOMS"),
                    ch("general", "text", "Plans, the pub, life").unread(1).msgs(kafeterija()),
                    ch("memes", "text", "").unread(0).msgs(generic(12, &friends, 9)),
                    ch("music", "text", "").msgs(generic(13, &friends, 7)),
                ],
                &friends, &["ana"], 1),
        ],
    };

    let mumble = WorkspaceData {
        kind: "mumble",
        name: "Mumble",
        servers: vec![
            server("kafana", "Kafana Voice", "KV", 0xf59e0b, 0x9a3412, "mumble", "trowe@voice.example.net", ACC_C, "mumble://voice.example.net · 23 online · Opus 96k",
                vec![
                    ch("Lobby", "voice", "Welcome to Kafana · be nice").users(vec![vu("marko", false, false, false, false), vu("stefan", false, false, false, false)]).msgs(mumble_lobby()),
                    ch("Gaming", "voice", "").msgs(generic(14, &friends, 6)),
                    ch("CS2 — Team A", "voice", "").depth(1).users(vec![vu("jelena", true, false, false, false), vu("nikola", false, false, false, false), vu("luka", true, false, false, false)]).msgs(generic(15, &friends, 6)),
                    ch("CS2 — Team B", "voice", "").depth(1).msgs(generic(16, &friends, 4)),
                    ch("Raid", "voice", "").depth(1).users(vec![vu("vuk", true, false, false, true), vu("tea", false, false, false, false), vu("sara", false, true, false, false)]).msgs(generic(17, &gamers, 5)),
                    ch("Music", "voice", "").users(vec![vu("mila", false, false, false, false)]).msgs(generic(18, &friends, 4)),
                    ch("AFK", "voice", "").users(vec![vu("ana", false, true, true, false)]).msgs(vec![]),
                ],
                &["marko", "stefan", "jelena", "nikola", "luka", "vuk", "tea", "sara", "mila", "ana", "filip"], &["stefan"], 0),
            server("raidnight", "Raid Night", "RN", 0xef4444, 0x7f1d1d, "mumble", "trowe@raid.example.org", ACC_B, "mumble://raid.example.org · 8 online",
                vec![
                    ch("Root", "voice", "").msgs(generic(19, &gamers, 5)),
                    ch("Raid group 1", "voice", "").depth(1).users(vec![vu("dunja", false, false, false, false), vu("aleksa", true, false, false, false)]).msgs(generic(20, &gamers, 5)),
                    ch("Raid group 2", "voice", "").depth(1).msgs(generic(21, &gamers, 3)),
                ],
                &["dunja", "aleksa", "iva", "vuk"], &["vuk"], 0),
        ],
    };

    let discord = WorkspaceData {
        kind: "discord",
        name: "Discord",
        servers: vec![
            server("gamenight", "Game Night", "GN", 0x6366f1, 0x312e81, "discord", "trowe", ACC_D, "Guild · 2.1k members · Level 3 boost",
                vec![
                    cat("INFO"),
                    ch("welcome", "rules", "Read the rules"),
                    ch("announcements", "announce", "").msgs(generic(22, &gamers, 4)),
                    cat("TEXT CHANNELS"),
                    ch("general", "text", "Chill chat").unread(1).msgs(discord_general()),
                    ch("clips", "text", "Your best moments").unread(0).msgs(clips()),
                    ch("lfg", "text", "Looking for group").msgs(generic(23, &gamers, 10)),
                    cat("VOICE CHANNELS"),
                    ch("Lounge", "voice", "").users(vec![vu("vuk", true, false, false, true), vu("tea", false, false, false, false), vu("filip", false, false, true, false)]),
                    ch("Squad", "voice", "").users(vec![vu("sara", true, false, false, false), vu("iva", false, false, false, false)]),
                ],
                &gamers, &["vuk", "sara"], 4),
            server("design", "Design Club", "DC", 0xec4899, 0x831843, "discord", "trowe", ACC_D, "Guild · 640 members",
                vec![
                    cat("TEXT CHANNELS"),
                    ch("general", "text", "").msgs(generic(24, &["sara", "tea", "mila", "ana"], 10)),
                    ch("inspo", "text", "Things that made you go wow").msgs(group(vec![divider(with_image(msg("sara", "11:00", "glass UI study"), "ridges", 420.0, 262.0, 0xffd6a5, 0x2a2f63), "Today")])),
                    ch("feedback", "text", "").msgs(generic(25, &["sara", "tea", "mila"], 8)),
                    cat("VOICE CHANNELS"),
                    ch("Critique", "voice", ""),
                ],
                &["sara", "tea", "mila", "ana"], &["sara"], 1),
        ],
    };

    let home = WorkspaceData { kind: "home", name: "Home", servers: vec![] };

    let accounts = vec![
        acc("matrix", "@trowe:matrix.org", "matrix.org", ACC_A, "connected", "E2EE · device verified"),
        acc("matrix", "@trowe:tchncs.de", "tchncs.de", ACC_B, "connected", "E2EE · device verified"),
        acc("mumble", "trowe", "voice.example.net", ACC_C, "connected", "certificate: trowe-main"),
        acc("mumble", "trowe_raid", "raid.example.org", ACC_B, "connecting", "certificate: trowe-alt"),
        acc("discord", "trowe", "discord.com", ACC_D, "connected", ""),
    ];

    let dm = |name: &str, protocol: &str, preview: &str, time: &str, unread: i32, account: &str, ac: u32, lines: &[(&str, &str)]| {
        let p = person(name);
        DmData {
            item: DmItem {
                name: s(p.name),
                avatar: s(""),
                initials: p.initials(),
                color: c(p.color),
                protocol: s(protocol),
                preview: s(preview),
                time: s(time),
                unread,
                status: s(p.status),
                account_color: c(ac),
                muted: false,
                activity: s(p.activity),
                account: account.into(),
            },
            messages: dm_msgs(name, lines),
            user: name.into(),
            account: account.into(),
            account_color: c(ac),
            mentions: 0,
            mentions_only: false,
            pending: false,
        }
    };

    let dms = vec![
        dm("ana", "matrix", "see you at 9 😄", "20:31", 2, "@trowe:tchncs.de", ACC_B, &[("ana", "do you need a ride tonight?"), ("me", "sure, thanks! around 9?"), ("ana", "ok"), ("ana", "see you at 9 😄")]),
        dm("vuk", "discord", "did you see the stream?", "20:18", 1, "trowe", ACC_D, &[("vuk", "yo"), ("vuk", "did you see the stream? AV1 holds up insanely well")]),
        dm("lifetimes_lena", "matrix", "thanks for the review!", "19:02", 0, "@trowe:matrix.org", ACC_A, &[("me", "left a few comments on the PR"), ("lifetimes_lena", "thanks for the review! fixing now")]),
        dm("luka", "mumble", "ping me when you join", "18:40", 0, "trowe@voice.example.net", ACC_C, &[("luka", "ping me when you join, we need a 5th")]),
        dm("sara", "discord", "lol", "17:55", 0, "trowe", ACC_D, &[("me", "your wallpaper is everywhere now"), ("sara", "lol")]),
        dm("mila", "matrix", "sending you the file", "16:20", 0, "@trowe:tchncs.de", ACC_B, &[("mila", "sending you the file"), ("mila", "")]),
    ];

    let mut inbox = vec![
        inb("matrix", "mention", "ferris_fan", "in #general · Rust Lang", "@trowe you asked about matrix-rust-sdk: sliding sync is native now…", "10:02", true, "@trowe:matrix.org", ACC_A, Target::Channel { ws: 1, server: 0, channel: 4 }),
        inb("matrix", "mention", "jelena", "in #general · Kafeterija", "@trowe you coming? did you bring that HDMI cable?", "18:11", true, "@trowe:tchncs.de", ACC_B, Target::Channel { ws: 1, server: 3, channel: 1 }),
        inb("discord", "reply", "filip", "replied in #general · Game Night", "@trowe isn't that your new client? the stream looks crazy sharp", "18:45", true, "trowe", ACC_D, Target::Channel { ws: 3, server: 0, channel: 4 }),
        inb("discord", "stream", "vuk", "started streaming in Lounge · Game Night", "Raid · 1440p120 · AV1", "18:40", true, "trowe", ACC_D, Target::Channel { ws: 3, server: 0, channel: 8 }),
        inb("mumble", "call", "luka", "poked you · Kafana Voice", "who has room in team B?", "19:44", false, "trowe", ACC_C, Target::Channel { ws: 2, server: 0, channel: 0 }),
        inb("matrix", "dm", "ana", "direct message", "see you at 9 😄", "20:31", true, "@trowe:tchncs.de", ACC_B, Target::Dm(0)),
        inb("matrix", "reply", "lifetimes_lena", "invited you to #rust-gui-wg", "Working group for native Rust GUI toolkits", "09:12", false, "@trowe:matrix.org", ACC_A, Target::Channel { ws: 1, server: 0, channel: 6 }),
    ];
    // a chat's newest messages, as a notification shows them (the rest show their preview)
    let line = |t: &str, r: &[(&str, i32, bool)]| NoticeLine {
        text: s(t),
        reactions: model(r.iter().map(|(e, n, mine)| Reaction { emoji: s(e), pic: "".into(), count: *n, mine: *mine, who: "".into() }).collect()),
        social: false,
        event: s(""),
    };
    // (not the first: its chat is the one the demo opens, so it's read)
    inbox[1].0.lines = model(vec![
        line("marko: who's coming tonight?", &[]),
        line("ana: me! bringing snacks", &[("👍", 3, false), ("🎉", 1, true)]),
        line(&format!("jelena: {}", inbox[1].0.preview), &[]),
    ]);

    let live = vec![
        (LiveItem { protocol: s("mumble"), server: s("Kafana Voice"), channel: s("CS2 — Team A"), streaming: s(""), users: model(vec![vu("jelena", true, false, false, false), vu("nikola", false, false, false, false), vu("luka", true, false, false, false)]), color: c(0xf59e0b), joinable: true, hidden: false }, Target::Channel { ws: 2, server: 0, channel: 2 }),
        (LiveItem { protocol: s("discord"), server: s("Game Night"), channel: s("Lounge"), streaming: s("vuk"), users: model(vec![vu("vuk", true, false, false, true), vu("tea", false, false, false, false), vu("filip", false, false, true, false)]), color: c(0x6366f1), joinable: true, hidden: false }, Target::Channel { ws: 3, server: 0, channel: 8 }),
        (LiveItem { protocol: s("matrix"), server: s("Linux Gaming"), channel: s("Game Night"), streaming: s(""), users: model(vec![vu("dunja", true, false, false, false), vu("aleksa", false, true, false, false), vu("iva", false, false, false, false)]), color: c(0x22c55e), joinable: true, hidden: false }, Target::Channel { ws: 1, server: 1, channel: 6 }),
    ];

    let fav = |name: &str, sub: &str, initials: &str, c1: u32, c2: u32, protocol: &str, mentions: i32, t: Target| {
        (FavItem { name: s(name), subtitle: s(sub), initials: s(initials), color: c(c1), color2: c(c2), protocol: s(protocol), mentions, unread: mentions > 0 }, t)
    };
    let favorites = vec![
        fav("#general", "Rust Lang · Matrix", "Rs", 0xf97316, 0x7c2d12, "matrix", 2, Target::Channel { ws: 1, server: 0, channel: 4 }),
        fav("#general", "Kafeterija · Matrix", "KF", 0xe879f9, 0x7e22ce, "matrix", 1, Target::Channel { ws: 1, server: 3, channel: 1 }),
        fav("Lobby", "Kafana Voice · Mumble", "KV", 0xf59e0b, 0x9a3412, "mumble", 0, Target::Channel { ws: 2, server: 0, channel: 0 }),
        fav("#general", "Game Night · Discord", "GN", 0x6366f1, 0x312e81, "discord", 1, Target::Channel { ws: 3, server: 0, channel: 4 }),
        fav("#homelab", "Self-hosted · Matrix", "SH", 0x0ea5e9, 0x1e3a8a, "matrix", 1, Target::Channel { ws: 1, server: 2, channel: 2 }),
    ];

    ProfileData {
        profile: Profile { name: s("Personal"), description: s("Friends, gaming, open source"), initials: s("P"), color: c(0x8b7bff), accounts: accounts.len() as i32 },
        accounts,
        workspaces: vec![home, matrix, mumble, discord],
        dms,
        inbox,
        live,
        favorites,
        start: Target::Channel { ws: 1, server: 0, channel: 4 },
    }
}

pub fn work_profile() -> ProfileData {
    let team = ["marko", "stefan", "tea", "filip", "lifetimes_lena", "borrowck"];
    let matrix = WorkspaceData {
        kind: "matrix",
        name: "Matrix",
        servers: vec![
            server("acme", "Acme Corp", "AC", 0x14b8a6, 0x134e4a, "matrix", "@trowe:acme.example", 0x2dd4bf, "Company space · 32 rooms · 210 members",
                vec![
                    cat("COMPANY"),
                    ch("announcements", "announce", "Company news").msgs(generic(30, &team, 5)),
                    ch("general", "text", "").unread(0).msgs(generic(31, &team, 14)),
                    cat("ENGINEERING"),
                    ch("platform", "text", "Infra, CI, deploys").unread(3).msgs(generic(32, &team, 12)),
                    ch("frontend", "text", "").msgs(generic(33, &team, 10)),
                    ch("incidents", "text", "On-call only").msgs(generic(34, &team, 6)),
                ],
                &team, &["stefan"], 4),
            server("platform", "Platform Team", "PT", 0x3b82f6, 0x1e3a8a, "matrix", "@trowe:acme.example", 0x2dd4bf, "Space · 5 rooms · 12 members",
                vec![cat("ROOMS"), ch("standup", "text", "").msgs(generic(35, &team, 9)), ch("design-docs", "text", "").msgs(generic(36, &team, 7))],
                &team, &["marko"], 1),
        ],
    };
    let mumble = WorkspaceData {
        kind: "mumble",
        name: "Mumble",
        servers: vec![server("standup", "Standup Room", "SR", 0xf59e0b, 0x78350f, "mumble", "trowe@voice.acme.example", 0x2dd4bf, "mumble://voice.acme.example · 9 online",
            vec![
                ch("Daily standup", "voice", "").users(vec![vu("marko", true, false, false, false), vu("stefan", false, false, false, false), vu("tea", false, true, false, false)]).msgs(generic(37, &team, 5)),
                ch("Pairing", "voice", "").depth(1).users(vec![vu("filip", false, false, false, true)]).msgs(generic(38, &team, 3)),
                ch("Focus (muted)", "voice", "").msgs(vec![]),
            ],
            &team, &["stefan"], 0)],
    };
    let accounts = vec![
        acc("matrix", "@trowe:acme.example", "matrix.acme.example", 0x2dd4bf, "connected", "E2EE · SSO (OIDC)"),
        acc("mumble", "trowe", "voice.acme.example", 0x2dd4bf, "connected", "certificate: acme"),
    ];
    let f = |n: &str| person(n);
    let dms = vec![DmData {
        item: DmItem { name: s("stefan"), avatar: s(""), initials: f("stefan").initials(), color: c(f("stefan").color), protocol: s("matrix"), preview: s("deploy is green ✅"), time: s("15:02"), unread: 1, status: s("online"), account_color: c(0x2dd4bf), muted: false, activity: s(""), account: s("@trowe:acme.example") },
        messages: dm_msgs("stefan", &[("stefan", "deploy is green ✅")]),
        user: "stefan".into(),
        account: "@trowe:acme.example".into(),
        account_color: c(0x2dd4bf),
        mentions: 0,
        mentions_only: false,
        pending: false,
    }];
    ProfileData {
        profile: Profile { name: s("Work"), description: s("Company Matrix + team Mumble"), initials: s("W"), color: c(0x2dd4bf), accounts: accounts.len() as i32 },
        accounts,
        workspaces: vec![WorkspaceData { kind: "home", name: "Home", servers: vec![] }, matrix, mumble],
        dms,
        inbox: vec![inb("matrix", "mention", "stefan", "in #platform · Acme Corp", "@trowe can you take a look at the flaky CI job?", "14:40", true, "@trowe:acme.example", 0x2dd4bf, Target::Channel { ws: 1, server: 0, channel: 4 })],
        live: vec![(LiveItem { protocol: s("mumble"), server: s("Standup Room"), channel: s("Daily standup"), streaming: s(""), users: model(vec![vu("marko", true, false, false, false), vu("stefan", false, false, false, false)]), color: c(0xf59e0b), joinable: true, hidden: false }, Target::Channel { ws: 2, server: 0, channel: 0 })],
        favorites: vec![(FavItem { name: s("#platform"), subtitle: s("Acme Corp · Matrix"), initials: s("AC"), color: c(0x14b8a6), color2: c(0x134e4a), protocol: s("matrix"), mentions: 3, unread: true }, Target::Channel { ws: 1, server: 0, channel: 4 })],
        start: Target::Channel { ws: 1, server: 0, channel: 4 },
    }
}

fn acc(protocol: &str, handle: &str, server: &str, color: u32, status: &str, note: &str) -> Account {
    Account {
        protocol: s(protocol),
        handle: s(handle),
        server: s(server),
        initials: s(&handle.trim_start_matches('@').chars().next().unwrap_or('?').to_uppercase().to_string()),
        color: c(color),
        status: s(status),
        note: s(note),
        in_profile: true,
        ..Default::default()
    }
}

#[allow(clippy::too_many_arguments)]
fn inb(protocol: &str, kind: &str, who: &str, context: &str, preview: &str, time: &str, unread: bool, account: &str, ac: u32, t: Target) -> (InboxItem, Target) {
    let p = person(who);
    (
        InboxItem {
            protocol: s(protocol),
            kind: s(kind),
            title: s(who),
            context: s(context),
            preview: s(preview),
            time: s(time),
            avatar: s(""),
            initials: p.initials(),
            color: c(p.color),
            unread,
            account: s(account),
            account_color: c(ac),
            hidden: false,
            ..Default::default()
        },
        t,
    )
}

// ---------------------------------------------------------------- misc catalogs
pub fn gifs() -> Vec<GifItem> {
    let g = |t: &str, a: u32, b: u32, c3: u32| GifItem { title: s(t), c1: c(a), c2: c(b), c3: c(c3), ..Default::default() };
    vec![
        g("party", 0xff5d8f, 0x7c3aed, 0xfde047),
        g("mind blown", 0x0ea5e9, 0x312e81, 0xf472b6),
        g("deal with it", 0x111827, 0x374151, 0x56d8f5),
        g("facepalm", 0xf59e0b, 0x7c2d12, 0xfde68a),
        g("ship it", 0x22c55e, 0x14532d, 0xa3e635),
        g("this is fine", 0xef4444, 0x7f1d1d, 0xfbbf24),
        g("hype", 0x8b5cf6, 0x4c1d95, 0x22d3ee),
        g("bye", 0x06b6d4, 0x164e63, 0xe0f2fe),
        g("lol", 0xec4899, 0x831843, 0xfbcfe8),
        g("ok boomer", 0x64748b, 0x1e293b, 0xcbd5e1),
        g("gg", 0x10b981, 0x064e3b, 0x6ee7b7),
        g("cat vibes", 0xf97316, 0x7c2d12, 0xfef3c7),
    ]
}

pub fn plugins() -> Vec<Plugin> {
    let p = |name: &str, author: &str, ver: &str, desc: &str, perms: &[&str], color: u32, glyph: &str, enabled: bool, dl: &str| Plugin {
        name: s(name),
        author: s(author),
        version: s(ver),
        description: s(desc),
        permissions: model(perms.iter().map(|x| s(x)).collect()),
        color: c(color),
        glyph: emoji(glyph),
        enabled,
        installed: true,
        downloads: s(dl),
    };
    vec![
        p("Inline Translate", "zeux", "1.2.0", "Translates messages inline with a click. Works across every protocol.", &["read messages", "net: api.deepl.com"], 0x0ea5e9, "🌐", true, "48k"),
        p("Code Highlight", "zeux", "0.9.1", "Syntax highlighting for 180+ languages in code blocks (tree-sitter).", &["read messages"], 0x8b5cf6, "💻", true, "71k"),
        p("Spoiler Shield", "mila", "0.4.0", "Hides images and links that match your keywords until you click.", &["read messages", "ui: message"], 0xf59e0b, "🛡", false, "9k"),
        p("Now Playing", "nikola", "2.0.3", "Shows what you're listening to (MPRIS / Windows SMTC) as your status.", &["set status", "system: media"], 0x22c55e, "🎵", true, "22k"),
    ]
}

pub fn store_plugins() -> Vec<Plugin> {
    let mut v = vec![];
    let mut p = |name: &str, author: &str, ver: &str, desc: &str, perms: &[&str], color: u32, glyph: &str, dl: &str| {
        v.push(Plugin {
            name: s(name),
            author: s(author),
            version: s(ver),
            description: s(desc),
            permissions: model(perms.iter().map(|x| s(x)).collect()),
            color: c(color),
            glyph: emoji(glyph),
            enabled: false,
            installed: false,
            downloads: s(dl),
        });
    };
    p("Soundboard", "vuk", "1.1.0", "Play short clips into voice (Mumble/Discord), with per-clip hotkeys.", &["voice: send", "files: read"], 0xef4444, "🔊", "130k");
    p("Polls", "zeux", "1.0.0", "Native polls on Matrix (MSC3381), Discord polls and an emulation for Mumble.", &["send messages"], 0x3b82f6, "📊", "88k");
    p("Whisper Captions", "lifetimes_lena", "0.3.2", "Local live captions for voice and streams (whisper.cpp, on-device).", &["voice: receive"], 0x14b8a6, "📝", "15k");
    p("Catppuccin Themes", "community", "4.2.0", "All four Catppuccin flavors as Zeux themes.", &["themes"], 0xf5c2e7, "🎨", "210k");
    p("Twitch Embeds", "tea", "0.8.0", "Live previews of Twitch links with chat overlay.", &["net: api.twitch.tv", "ui: embed"], 0x9146ff, "📺", "31k");
    v
}

pub fn keybinds() -> Vec<Keybind> {
    [
        ("Quick switcher (also / in the rail, sidebar or title bar)", "Ctrl /"),
        ("Quick switcher, without vim", "Ctrl K"),
        ("Home, or the rail's servers 1–8 in order", "Ctrl 1 · Ctrl 2…9"),
        ("Previous / next channel", "Alt ↑ / ↓"),
        ("Previous / next unread channel", "Alt Shift ↑ / ↓"),
        ("Switch app profile", "Ctrl Shift P"),
        ("Toggle mute", "Ctrl Shift M"),
        ("Toggle deafen", "Ctrl Shift D"),
        ("Push to talk (global)", "Mouse 4"),
        ("Settings", "Ctrl ,"),
        ("Close popup / mark as read", "Esc"),
        ("New line in a message (Enter sends)", "Shift Enter"),
        ("Edit your last message (↑ in an empty box; k too in vim normal mode), the one before / after", "↑ · Ctrl Shift ↑ ↓ · Ctrl Shift K J"),
        ("Move between panes: sidebar, chat, box, members", "Ctrl h j k l"),
        ("The island you're in fills the window, and back", "F11"),
        ("In a pane: move, open", "j k · gg G · Enter"),
        ("Search the chat (in the chat pane)", "/ · Ctrl F · n N"),
        ("Filter the member list (in that pane)", "/"),
        ("Search the message text (vim normal mode)", "/ ? n N * #"),
        ("Chat pane: reply, copy, open image / profile", "r · y · o"),
        ("Emoji picker: open / close (arrows, h j k l with vim, Enter)", "Ctrl E"),
    ]
    .iter()
    .map(|(a, k)| Keybind { action: s(a), keys: s(k) })
    .collect()
}

pub fn stream_sources() -> Vec<StreamSource> {
    let src = |n: &str, k: &str, a: u32, b: u32| StreamSource { name: s(n), kind: s(k), c1: c(a), c2: c(b), ..Default::default() };
    vec![
        src("Display 1 · 2560×1440 @ 165 Hz", "screen", 0x1d4ed8, 0x7c3aed),
        src("Display 2 · 1920×1080", "screen", 0x0e7490, 0x134e4a),
        src("Raid — game window", "window", 0xef4444, 0xf59e0b),
        src("Firefox", "window", 0xf97316, 0x7c2d12),
    ]
}

/// A room's (or space's) settings in the demo: you're its admin.
pub fn room_settings(name: &str, topic: &str, space: bool) -> zeux_core::RoomSettings {
    let person = |id: &str, name: &str, level: i64, me: bool| zeux_core::RoomPerson { id: id.into(), name: name.into(), avatar: String::new(), level, me };
    let levels: &[(&str, i64)] = if space {
        &[("rooms", 50), ("invite", 0), ("kick", 50), ("ban", 50), ("name", 50), ("state", 50), ("roles", 100)]
    } else {
        &[("say", 0), ("invite", 0), ("notify", 50), ("pin", 50), ("redact", 50), ("kick", 50), ("ban", 50), ("name", 50), ("state", 75), ("roles", 100)]
    };
    zeux_core::RoomSettings {
        room: "!demo:matrix.org".into(),
        name: name.into(),
        shown: name.into(),
        topic: topic.into(),
        space,
        join: "space".into(),
        history: "shared".into(),
        levels: levels.iter().map(|(k, l)| (k.to_string(), *l)).collect(),
        people: vec![person("@lena:matrix.org", "lifetimes_lena", i64::MAX, false), person("@trowe:matrix.org", "trowe", 100, true), person("@ferris:matrix.org", "ferris_fan", 50, false)],
        level: 100,
        can: ["name", "topic", "picture", "join", "history", "encrypt", "levels", "invite", "unban", "address", "list", "delete"].map(String::from).to_vec(),
        banned: vec![person("@spam:example.org", "Free Crypto", 0, false)],
        address: format!("#{}:matrix.org", name.to_lowercase().replace(' ', "-")),
        listed: Some(false),
        indexed: true,
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_later_message_has_its_time_again() {
        let at = |id: &str, author: &str, min: i32| Message { id: id.into(), author: author.into(), sent_min: min, ..Default::default() };
        let v = group(vec![at("1", "ana", 100), at("2", "ana", 106), at("3", "ana", 113), at("4", "ana", 113), at("5", "bo", 114)]);
        assert_eq!(v.iter().map(|m| m.grouped).collect::<Vec<_>>(), [false, true, false, true, false]);
    }
}
