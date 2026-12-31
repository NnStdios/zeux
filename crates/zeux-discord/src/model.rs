//! What the gateway says, kept and turned into Zeux's model: READY and the events after it →
//! servers with the channels you can see, DMs, friends, unread marks, mentions and mutes;
//! messages → `MessageInfo`.
//!
//! Nothing here touches the network. READY's fields come in two shapes depending on the
//! capabilities (docs.discord.food, Gateway Capabilities); both are read.

use crate::marked::Mark;
use crate::people::{self, Line, Op};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use zeux_core::{ChannelInfo, ChannelKind, DmInfo, FriendInfo, MediaInfo, MediaKind, MemberCount, MemberInfo, MessageInfo, MsgKind, OrderItem, ReactionInfo, ServerInfo, VoiceUserInfo};

pub const CDN: &str = "https://cdn.discordapp.com";
/// The Discord epoch (2015-01-01), in Unix milliseconds.
pub const EPOCH_MS: u64 = 1_420_070_400_000;

const ADMINISTRATOR: u64 = 1 << 3;
pub const VIEW_CHANNEL: u64 = 1 << 10;
pub const READ_MESSAGE_HISTORY: u64 = 1 << 16;
pub const ADD_REACTIONS: u64 = 1 << 6;
pub const SEND_MESSAGES: u64 = 1 << 11;
pub const MANAGE_MESSAGES: u64 = 1 << 13;
pub const ATTACH_FILES: u64 = 1 << 15;
pub const SEND_MESSAGES_IN_THREADS: u64 = 1 << 38;
/// Writing without a channel's slow mode (its own permission since Feb 2026; before, Manage
/// Messages and Manage Channels had it).
pub const BYPASS_SLOWMODE: u64 = 1 << 52;
/// Pinning, its own permission (before, Manage Messages had it).
pub const PIN_MESSAGES: u64 = 1 << 51;
/// Joining a voice channel.
pub const CONNECT: u64 = 1 << 20;
/// Moving people between voice channels; who may also gets into a full one.
pub const MOVE_MEMBERS: u64 = 1 << 24;
/// `@everyone`, `@here` and every role notify (else only the mentionable roles).
pub const MENTION_EVERYONE: u64 = 1 << 17;

// channel types
pub const GUILD_TEXT: u8 = 0;
pub const DM: u8 = 1;
pub const GUILD_VOICE: u8 = 2;
pub const GROUP_DM: u8 = 3;
pub const GUILD_CATEGORY: u8 = 4;
pub const GUILD_NEWS: u8 = 5;
pub const ANNOUNCEMENT_THREAD: u8 = 10;
pub const PUBLIC_THREAD: u8 = 11;
pub const PRIVATE_THREAD: u8 = 12;
pub const GUILD_STAGE: u8 = 13;
pub const GUILD_FORUM: u8 = 15;
pub const GUILD_MEDIA: u8 = 16;

/// A snowflake, from a string or a number.
pub fn sf(v: Option<&Value>) -> u64 {
    match v {
        Some(Value::String(s)) => s.parse().unwrap_or(0),
        Some(Value::Number(n)) => n.as_u64().unwrap_or(0),
        _ => 0,
    }
}

/// When a snowflake was made, in Unix milliseconds (0 for none).
pub fn ts_of(id: u64) -> u64 {
    if id == 0 { 0 } else { (id >> 22) + EPOCH_MS }
}

pub fn now_ms() -> u64 {
    chrono::Utc::now().timestamp_millis().max(0) as u64
}

/// Days since the Discord epoch (a read state's `last_viewed`).
pub fn days_since_epoch(now_ms: u64) -> u64 {
    now_ms.saturating_sub(EPOCH_MS) / 86_400_000
}

fn s(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(Value::as_str).filter(|x| !x.is_empty()).map(str::to_string)
}

fn id_of(v: &Value, k: &str) -> String {
    match v.get(k) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn arr<'a>(v: &'a Value, k: &str) -> &'a [Value] {
    v.get(k).and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[])
}

/// An ISO 8601 time in Unix milliseconds (0: none).
fn time_of(v: &Value, k: &str) -> u64 {
    s(v, k).and_then(|t| chrono::DateTime::parse_from_rfc3339(&t).ok()).map(|t| t.timestamp_millis().max(0) as u64).unwrap_or(0)
}

/// A versioned list (`{entries: [...], version, partial}`) or a plain one.
fn entries(v: Option<&Value>) -> &[Value] {
    match v {
        Some(Value::Array(a)) => a,
        Some(o) => o.get("entries").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]),
        None => &[],
    }
}

fn perms(v: Option<&Value>) -> u64 {
    sf(v)
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct User {
    pub id: String,
    pub username: String,
    pub global_name: Option<String>,
    pub avatar: Option<String>,
    pub discriminator: Option<String>,
    /// Which Nitro they have, as far as Discord says it (it does of ourselves): 1 Classic, 2 Nitro,
    /// 3 Basic.
    pub nitro: Option<u64>,
}

impl User {
    pub fn from_json(v: &Value) -> Option<User> {
        let id = id_of(v, "id");
        if id.is_empty() {
            return None;
        }
        Some(User { id, username: s(v, "username").unwrap_or_default(), global_name: s(v, "global_name"), avatar: s(v, "avatar"), discriminator: s(v, "discriminator").filter(|d| d != "0"), nitro: v.get("premium_type").and_then(Value::as_u64) })
    }

    pub fn name(&self) -> String {
        self.global_name.clone().filter(|n| !n.is_empty()).unwrap_or_else(|| if self.username.is_empty() { "Unknown user".into() } else { self.username.clone() })
    }

    pub fn avatar_url(&self) -> String {
        avatar_url(&self.id, self.avatar.as_deref(), self.discriminator.as_deref())
    }
}

/// A user's picture on the CDN: their own, else the default one the client picks.
pub fn avatar_url(id: &str, hash: Option<&str>, discriminator: Option<&str>) -> String {
    match hash {
        Some(h) if !h.is_empty() => format!("{CDN}/avatars/{id}/{h}.webp?size=80"),
        _ => {
            let index = match discriminator.and_then(|d| d.parse::<u64>().ok()).filter(|d| *d != 0) {
                Some(d) => d % 5,
                None => (id.parse::<u64>().unwrap_or(0) >> 22) % 6,
            };
            format!("{CDN}/embed/avatars/{index}.png")
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Overwrite {
    pub id: String,
    /// 0 a role, 1 a member.
    pub kind: u8,
    pub allow: u64,
    pub deny: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Chan {
    pub id: String,
    pub kind: u8,
    pub name: String,
    pub topic: String,
    pub position: i64,
    pub parent: Option<String>,
    pub overwrites: Vec<Overwrite>,
    pub last: u64,
    /// A thread: archived (no longer in the active list), locked (only moderators write).
    pub archived: bool,
    pub locked: bool,
    /// A thread: who started it and how many messages it has.
    pub owner: String,
    pub count: u32,
    /// Slow mode: the seconds between two messages of one person (0: off).
    pub slow: u64,
    /// A voice channel: how many may be in it (0: any number).
    pub most: u64,
}

impl Chan {
    pub fn from_json(v: &Value) -> Chan {
        Chan {
            id: id_of(v, "id"),
            kind: v.get("type").and_then(Value::as_u64).unwrap_or(0) as u8,
            name: s(v, "name").unwrap_or_default(),
            topic: s(v, "topic").unwrap_or_default(),
            position: v.get("position").and_then(Value::as_i64).unwrap_or(0),
            parent: s(v, "parent_id"),
            overwrites: arr(v, "permission_overwrites")
                .iter()
                .map(|o| Overwrite {
                    id: id_of(o, "id"),
                    kind: match o.get("type") {
                        Some(Value::String(t)) => (t == "member") as u8,
                        t => t.and_then(Value::as_u64).unwrap_or(0) as u8,
                    },
                    allow: perms(o.get("allow")),
                    deny: perms(o.get("deny")),
                })
                .collect(),
            last: sf(v.get("last_message_id")),
            archived: v.pointer("/thread_metadata/archived").and_then(Value::as_bool).unwrap_or(false),
            locked: v.pointer("/thread_metadata/locked").and_then(Value::as_bool).unwrap_or(false),
            owner: id_of(v, "owner_id"),
            count: v.get("message_count").and_then(Value::as_u64).unwrap_or(0) as u32,
            slow: v.get("rate_limit_per_user").and_then(Value::as_u64).unwrap_or(0),
            most: v.get("user_limit").and_then(Value::as_u64).unwrap_or(0),
        }
    }

    pub fn is_thread(&self) -> bool {
        matches!(self.kind, ANNOUNCEMENT_THREAD | PUBLIC_THREAD | PRIVATE_THREAD)
    }

    pub fn is_voice(&self) -> bool {
        matches!(self.kind, GUILD_VOICE | GUILD_STAGE)
    }

    /// Its threads are its posts, and it has no messages of its own.
    pub fn is_forum(&self) -> bool {
        matches!(self.kind, GUILD_FORUM | GUILD_MEDIA)
    }

    /// Shown in the channel list.
    fn listed(&self) -> bool {
        matches!(self.kind, GUILD_TEXT | GUILD_VOICE | GUILD_CATEGORY | GUILD_NEWS | GUILD_STAGE | GUILD_FORUM | GUILD_MEDIA)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Voice {
    pub user: String,
    pub channel: String,
    pub muted: bool,
    pub deafened: bool,
    /// They share their screen; their camera is on.
    pub live: bool,
    pub camera: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Role {
    pub name: String,
    pub perms: u64,
    /// Anyone may `@` it (else only those who may mention everyone).
    pub mentionable: bool,
    /// Its place in the server's list (higher: above).
    pub position: i64,
}

impl Role {
    fn from_json(r: &Value) -> Role {
        Role {
            name: s(r, "name").unwrap_or_default(),
            perms: perms(r.get("permissions")),
            mentionable: r.get("mentionable").and_then(Value::as_bool).unwrap_or(false),
            position: r.get("position").and_then(Value::as_i64).unwrap_or(0),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Guild {
    pub id: String,
    pub name: String,
    pub icon: Option<String>,
    pub owner: String,
    pub roles: HashMap<String, Role>,
    pub my_roles: Vec<String>,
    /// Until when we're timed out here (Unix ms; 0 or past: not).
    pub timeout_ms: u64,
    pub channels: Vec<Chan>,
    pub joined_ms: u64,
    pub member_count: u64,
    /// The server's default: notify only for mentions.
    pub default_mentions_only: bool,
    pub voice: Vec<Voice>,
    /// Nicknames seen on messages (user id → nick).
    pub nicks: HashMap<String, String>,
    /// Its own custom emoji.
    pub emojis: Vec<GuildEmoji>,
    /// The level its boosts give it, 0 to 3.
    pub boosted: u64,
}

/// A server's custom emoji, for `:name:` typed in its channels.
#[derive(Clone, Debug, Default)]
pub struct GuildEmoji {
    pub id: String,
    pub name: String,
    pub animated: bool,
    /// false: the server lost the boost level it needs
    pub available: bool,
    /// Only members with one of these roles may use it (empty: everyone).
    pub roles: Vec<String>,
}

impl GuildEmoji {
    fn from_json(e: &Value) -> Option<GuildEmoji> {
        let id = e.get("id").and_then(Value::as_str)?.to_string();
        Some(GuildEmoji {
            id,
            name: s(e, "name")?,
            animated: e.get("animated").and_then(Value::as_bool).unwrap_or(false),
            available: e.get("available").and_then(Value::as_bool).unwrap_or(true),
            roles: arr(e, "roles").iter().filter_map(|r| r.as_str().map(str::to_string)).collect(),
        })
    }
}

impl Guild {
    /// A guild from READY or GUILD_CREATE (`member`: our own member object, if known).
    pub fn from_json(g: &Value, me: &str, member: Option<&Value>) -> Guild {
        let p = g.get("properties").filter(|p| p.is_object()).unwrap_or(g);
        let mut guild = Guild {
            id: id_of(g, "id"),
            name: s(p, "name").unwrap_or_default(),
            icon: s(p, "icon"),
            owner: id_of(p, "owner_id"),
            joined_ms: time_of(g, "joined_at"),
            member_count: g.get("member_count").and_then(Value::as_u64).unwrap_or(0),
            default_mentions_only: p.get("default_message_notifications").and_then(Value::as_u64) == Some(1),
            boosted: p.get("premium_tier").and_then(Value::as_u64).unwrap_or(0),
            ..Default::default()
        };
        guild.set_roles(arr(g, "roles"));
        guild.channels = arr(g, "channels").iter().map(Chan::from_json).collect();
        // the active threads you can see, kept with the channels (not listed in the sidebar)
        guild.channels.extend(arr(g, "threads").iter().map(Chan::from_json).filter(|c| c.is_thread() && !c.parent.is_none()));
        guild.voice = arr(g, "voice_states").iter().filter_map(voice_of).collect();
        guild.emojis = arr(g, "emojis").iter().filter_map(GuildEmoji::from_json).collect();
        let member = member.or_else(|| arr(g, "members").iter().find(|m| member_user(m) == me));
        if let Some(m) = member {
            guild.set_member(m);
        }
        guild
    }

    /// Our own member object: our roles, and a timeout.
    fn set_member(&mut self, m: &Value) {
        self.my_roles = arr(m, "roles").iter().filter_map(|r| r.as_str().map(str::to_string)).collect();
        self.timeout_ms = time_of(m, "communication_disabled_until");
    }

    fn set_roles(&mut self, roles: &[Value]) {
        self.roles = roles.iter().map(|r| (id_of(r, "id"), Role::from_json(r))).collect();
    }

    /// What `me` may do in a channel (docs.discord.food, Permissions: base, then the
    /// @everyone, role and member overwrites).
    pub fn permissions(&self, me: &str, ch: &Chan) -> u64 {
        // a thread has no overwrites of its own: its channel's apply
        let ch = match ch.parent.as_ref().filter(|_| ch.is_thread()) {
            Some(p) => self.channels.iter().find(|c| c.id == *p).unwrap_or(ch),
            None => ch,
        };
        if !self.owner.is_empty() && self.owner == me {
            return u64::MAX;
        }
        let mut base = self.roles.get(&self.id).map(|r| r.perms).unwrap_or(0);
        for r in &self.my_roles {
            base |= self.roles.get(r).map(|r| r.perms).unwrap_or(0);
        }
        if base & ADMINISTRATOR != 0 {
            return u64::MAX;
        }
        let mut p = base;
        if let Some(o) = ch.overwrites.iter().find(|o| o.id == self.id) {
            p &= !o.deny;
            p |= o.allow;
        }
        let (mut allow, mut deny) = (0, 0);
        for o in ch.overwrites.iter().filter(|o| o.kind == 0 && self.my_roles.contains(&o.id)) {
            allow |= o.allow;
            deny |= o.deny;
        }
        p &= !deny;
        p |= allow;
        if let Some(o) = ch.overwrites.iter().find(|o| o.kind == 1 && o.id == me) {
            p &= !o.deny;
            p |= o.allow;
        }
        p
    }

    pub fn can_view(&self, me: &str, ch: &Chan) -> bool {
        self.permissions(me, ch) & VIEW_CHANNEL != 0
    }

    /// A thread, new or changed (from READY, a THREAD_* event, a message that started one):
    /// what it already had and a partial object doesn't say is kept.
    pub fn upsert_thread(&mut self, c: Chan) {
        if !c.is_thread() || c.parent.is_none() || c.id.is_empty() {
            return;
        }
        match self.channels.iter_mut().find(|x| x.id == c.id) {
            Some(x) => {
                let (last, count) = (x.last.max(c.last), x.count.max(c.count));
                *x = c;
                x.last = last;
                x.count = count;
            }
            None => self.channels.push(c),
        }
    }

    pub fn icon_url(&self) -> String {
        self.icon.as_ref().map(|h| format!("{CDN}/icons/{}/{h}.webp?size=96", self.id)).unwrap_or_default()
    }
}

fn member_user(m: &Value) -> String {
    match m.get("user") {
        Some(u) => id_of(u, "id"),
        None => id_of(m, "user_id"),
    }
}

fn voice_of(v: &Value) -> Option<Voice> {
    let channel = id_of(v, "channel_id");
    if channel.is_empty() {
        return None;
    }
    Some(Voice {
        user: id_of(v, "user_id"),
        channel,
        muted: v.get("self_mute").and_then(Value::as_bool).unwrap_or(false) || v.get("mute").and_then(Value::as_bool).unwrap_or(false),
        deafened: v.get("self_deaf").and_then(Value::as_bool).unwrap_or(false) || v.get("deaf").and_then(Value::as_bool).unwrap_or(false),
        live: v.get("self_stream").and_then(Value::as_bool).unwrap_or(false),
        camera: v.get("self_video").and_then(Value::as_bool).unwrap_or(false),
    })
}

#[derive(Clone, Debug, Default)]
pub struct Dm {
    pub id: String,
    pub kind: u8,
    pub name: Option<String>,
    pub icon: Option<String>,
    pub recipients: Vec<String>,
    pub last: u64,
}

impl Dm {
    /// A DM with one person where nobody has written yet. Its first message is for the
    /// official app: Discord's anti-spam watches those closely.
    pub fn unstarted(&self) -> bool {
        self.kind == 1 && self.last == 0
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ReadState {
    pub last_read: u64,
    pub mentions: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Notify {
    pub muted: bool,
    /// 0 all messages, 1 only mentions, 2 nothing, 3 the server's default.
    pub level: u8,
}

impl Default for Notify {
    fn default() -> Self {
        Notify { muted: false, level: 3 }
    }
}

fn notify_of(v: &Value) -> Notify {
    let mut muted = v.get("muted").and_then(Value::as_bool).unwrap_or(false);
    // a timed mute that ran out
    if let Some(end) = v.pointer("/mute_config/end_time").and_then(Value::as_str) {
        if let Ok(t) = chrono::DateTime::parse_from_rfc3339(end) {
            if t.timestamp_millis() < chrono::Utc::now().timestamp_millis() {
                muted = false;
            }
        }
    }
    Notify { muted, level: v.get("message_notifications").and_then(Value::as_u64).unwrap_or(3) as u8 }
}

/// An attachment of a message, to fetch its picture when the timeline asks.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Attach {
    pub url: String,
    pub proxy_url: String,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Msg {
    pub info: MessageInfo,
    pub attach: Option<Attach>,
    /// Its text has mentions, channels or custom emoji (`<@id>`…) that Zeux shows written
    /// out: an edit from Zeux puts them back (`State::encode` with `raw`).
    pub tags: bool,
    /// Its text as Discord has it, when it has tags.
    pub raw: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Timeline {
    pub msgs: Vec<Msg>,
    /// Nothing older to load.
    pub at_start: bool,
    /// Up to this message it's from an earlier connection (0: none): what happened to those
    /// meanwhile Zeux wasn't told, so Discord's next page takes their place.
    #[serde(skip)]
    pub before: u64,
}

impl Timeline {
    /// The ID of the last message that Discord has.
    pub fn newest(&self) -> u64 {
        self.msgs.iter().filter(|m| !m.info.pending && !m.info.failed).map(|m| sf_str(&m.info.id)).max().unwrap_or(0)
    }
}

/// What an event changed, for the account to pass on.
#[derive(Debug, Default, PartialEq)]
pub struct Changed {
    pub sidebar: bool,
    /// A channel whose cached timeline changed.
    pub timeline: Option<String>,
    /// The member list that changed.
    pub members: Option<people::Key>,
    /// Someone started typing (channel, their name).
    pub typing: Option<(String, String)>,
    /// Our own account's name or picture changed.
    pub me: bool,
    /// Links whose card (embed) came in or changed.
    pub embeds: Vec<String>,
    /// A server's threads changed, or a post's first message ([`State::lay_out_posts`]).
    pub posts: bool,
}

/// A link's card from the message's own embed: Discord unfurls links itself and sends what it
/// found with the message (or in a MESSAGE_UPDATE soon after), so nothing else is asked.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Embed {
    pub site: String,
    pub title: String,
    pub description: String,
    /// The picture through Discord's media proxy (`proxy_url`), and its size.
    pub image: Option<(String, u32, u32)>,
    /// Where it moves, if it does, the likeliest first.
    pub moves: Vec<String>,
    /// The link is to a picture or a GIF, and nothing else.
    pub bare: bool,
}

/// The addresses at which a card's picture moves: a GIF's of its own (Discord gives them as videos),
/// or the picture as it is, not made smaller by Discord's proxy, which makes it stand still.
fn moves_of(e: &Value) -> Vec<String> {
    let gif = s(e, "type").as_deref() == Some("gifv");
    let mut all: Vec<String> = e.pointer("/video/url").and_then(Value::as_str).filter(|_| gif).and_then(crate::cdn::gif_of).into_iter().collect();
    for i in ["thumbnail", "image"].iter().filter_map(|k| e.get(*k)) {
        let path = s(i, "url").unwrap_or_default().split(['?', '#']).next().unwrap_or("").to_lowercase();
        let says = i.get("flags").and_then(Value::as_u64).unwrap_or(0) & 32 != 0;
        if gif || says || path.ends_with(".gif") {
            all.extend(s(i, "proxy_url").filter(|u| crate::cdn::allowed(u)));
        }
    }
    all
}

/// The GIFs in Discord's answer to a search, each with where its picture may be had.
pub fn gifs_of(v: &Value) -> Vec<(zeux_core::Gif, Vec<String>)> {
    let list = v.as_array().or_else(|| v.get("gifs").and_then(Value::as_array));
    let one = |g: &Value| {
        let url = s(g, "url").filter(|u| u.starts_with("https://"))?;
        let dim = |k| g.get(k).and_then(Value::as_u64).unwrap_or(0) as u32;
        let from = |k| s(g, k).map(|u| if let Some(rest) = u.strip_prefix("//") { format!("https://{rest}") } else { u });
        let still = |u: &String| !u.split(['?', '#']).next().is_some_and(|p| p.ends_with(".mp4") || p.ends_with(".webm"));
        let mut all: Vec<String> = from("gif_src").into_iter().chain(from("src").filter(still)).collect();
        all.extend(from("src").and_then(|u| crate::cdn::gif_of(&u)));
        all.extend(from("preview").filter(still));
        all.retain(|u| crate::cdn::allowed(u) || crate::cdn::gif_host(u));
        all.dedup();
        Some((zeux_core::Gif { url, title: clip(&s(g, "title").unwrap_or_default(), 80), width: dim("width"), height: dim("height") }, all))
    };
    list.map(|l| l.iter().filter_map(one).collect()).unwrap_or_default()
}

/// Past this many cards kept, the oldest go (all of them: the open chat's come back as its
/// messages are read again).
const MAX_EMBEDS: usize = 2000;

/// How many posts' first messages are kept.
const MAX_FIRSTS: usize = 2000;

fn clip(t: &str, n: usize) -> String {
    let t = t.trim();
    if t.chars().count() <= n { t.to_string() } else { format!("{}…", t.chars().take(n).collect::<String>().trim_end()) }
}

/// A message's link cards, each under its own address, and under the one of `links` (those in
/// the text, which the app asks about) it's of when Discord wrote that another way (youtu.be →
/// youtube.com). Embeds a bot wrote (no address) have no card.
pub fn embeds_of(m: &Value, links: &[String]) -> Vec<(String, Embed)> {
    let mut out = Vec::new();
    for e in arr(m, "embeds") {
        let Some(url) = s(e, "url").filter(|u| u.starts_with("https://") || u.starts_with("http://")) else { continue };
        let pic = ["thumbnail", "image"].iter().filter_map(|k| e.get(*k)).find_map(|i| {
            let proxy = s(i, "proxy_url").filter(|u| crate::cdn::allowed(u))?;
            let dim = |k| i.get(k).and_then(Value::as_u64).unwrap_or(0) as u32;
            Some((proxy, dim("width"), dim("height")))
        });
        let site = e.pointer("/provider/name").and_then(Value::as_str).map(str::to_string).or_else(|| {
            let host = url.split("://").nth(1)?.split(['/', '?', '#', ':']).next()?;
            Some(host.trim_start_matches("www.").to_string())
        });
        let card = Embed {
            site: clip(&site.unwrap_or_default(), 60),
            title: clip(&s(e, "title").unwrap_or_default(), 200),
            description: clip(&s(e, "description").unwrap_or_default(), 400),
            bare: pic.is_some() && matches!(s(e, "type").as_deref(), Some("gifv" | "image")),
            moves: if pic.is_some() { moves_of(e) } else { vec![] },
            image: pic,
        };
        if card.title.is_empty() && card.description.is_empty() && card.image.is_none() {
            continue;
        }
        out.push((url, card));
    }
    let of = zeux_core::links_of_cards(links, &out.iter().map(|(u, _)| u.as_str()).collect::<Vec<_>>());
    let more: Vec<_> = of.into_iter().map(|(link, i)| (link, out[i].1.clone())).collect();
    out.extend(more);
    out
}

#[derive(Default)]
pub struct State {
    pub me: User,
    pub users: HashMap<String, User>,
    pub guilds: Vec<Guild>,
    pub dms: Vec<Dm>,
    /// Who is in the calls of DMs.
    pub dm_voice: Vec<Voice>,
    /// Whom a DM's call still rings, by the DM.
    dm_rings: HashMap<String, Vec<String>>,
    pub read: HashMap<String, ReadState>,
    /// Per server ("" for DMs).
    pub guild_notify: HashMap<String, Notify>,
    pub chan_notify: HashMap<String, Notify>,
    /// What the user set in Zeux instead.
    pub own_notify: crate::notify::All,
    pub friends: HashSet<String>,
    /// User id → (status, custom status text).
    pub presence: HashMap<String, (String, String)>,
    pub order: Vec<OrderItem>,
    pub timelines: HashMap<String, Timeline>,
    /// The last few messages that came in channels not opened yet.
    pub heard: HashMap<String, Vec<MessageInfo>>,
    /// The member lists the page has had on screen.
    pub lists: people::Lists,
    /// A custom emoji as reactions show it (":name:") → as the API names it ("name:id").
    pub emoji_ids: HashMap<String, String>,
    /// Link cards from messages read, by address.
    pub embeds: HashMap<String, Embed>,
    /// Channel → when our latest message there went out (Unix ms), for its slow mode.
    pub sent_ms: HashMap<String, u64>,
    /// A forum post (its thread) → its first message, as far as they came.
    pub firsts: HashMap<String, Msg>,
}

impl State {
    /// Everything from READY.
    pub fn from_ready(d: &Value) -> State {
        let mut st = State { me: d.get("user").and_then(User::from_json).unwrap_or_default(), ..Default::default() };
        let me = st.me.id.clone();
        for u in arr(d, "users") {
            st.add_user(u);
        }
        let merged = arr(d, "merged_members");
        for (i, g) in arr(d, "guilds").iter().enumerate() {
            if g.get("unavailable").and_then(Value::as_bool) == Some(true) || g.get("data_mode").and_then(Value::as_str) == Some("unavailable") {
                continue;
            }
            let member = merged.get(i).and_then(Value::as_array).and_then(|ms| ms.iter().find(|m| member_user(m) == me));
            st.guilds.push(Guild::from_json(g, &me, member));
            for e in arr(g, "emojis") {
                st.note_emoji(e);
            }
        }
        for c in arr(d, "private_channels") {
            st.upsert_dm(c);
        }
        for r in arr(d, "relationships") {
            st.relationship(r);
        }
        for e in entries(d.get("read_state")) {
            st.read_entry(e);
        }
        for e in entries(d.get("user_guild_settings")) {
            st.guild_settings(e);
        }
        if let Some(p) = d.get("user_settings_proto").and_then(Value::as_str) {
            st.order = guild_order(p, &st.guilds);
        }
        st.dms.sort_by(|a, b| b.last.max(sf_str(&b.id)).cmp(&a.last.max(sf_str(&a.id))));
        st
    }

    /// READY_SUPPLEMENTAL: the friends' presences and who is in voice.
    pub fn supplemental(&mut self, d: &Value) {
        if let Some(friends) = d.pointer("/merged_presences/friends").and_then(Value::as_array) {
            for p in friends {
                self.presence_of(p);
            }
        }
        for g in arr(d, "guilds") {
            let id = id_of(g, "id");
            let voice: Vec<Voice> = arr(g, "voice_states").iter().filter_map(voice_of).collect();
            if let Some(guild) = self.guilds.iter_mut().find(|x| x.id == id) {
                if !voice.is_empty() {
                    guild.voice = voice;
                }
            }
        }
    }

    fn add_user(&mut self, u: &Value) {
        if let Some(u) = User::from_json(u) {
            self.users.insert(u.id.clone(), u);
        }
    }

    pub fn user_name(&self, id: &str) -> String {
        if id == self.me.id {
            return self.me.name();
        }
        self.users.get(id).map(User::name).unwrap_or_else(|| "Unknown user".into())
    }

    /// Somebody in the call of a channel, as they are there.
    pub fn voice_in(&self, channel: &str, user: &str) -> Option<&Voice> {
        self.guilds.iter().flat_map(|g| &g.voice).chain(&self.dm_voice).find(|v| v.channel == channel && v.user == user)
    }

    /// The others in a call who have no picture of their own.
    pub fn plain_in(&self, channel: &str) -> Vec<String> {
        let all = self.guilds.iter().flat_map(|g| &g.voice).chain(&self.dm_voice);
        let plain = |u: &String| *u != self.me.id && self.users.get(u).is_none_or(|u| u.avatar.as_deref().unwrap_or("").is_empty());
        all.filter(|v| v.channel == channel).map(|v| v.user.clone()).filter(plain).collect()
    }

    /// Someone of a DM's call.
    fn caller(&self, id: &str) -> VoiceUserInfo {
        VoiceUserInfo { id: id.to_string(), name: self.user_name(id), avatar: self.users.get(id).map(User::avatar_url).unwrap_or_default(), ..Default::default() }
    }

    fn presence_of(&mut self, p: &Value) {
        let id = p.get("user").map(|u| id_of(u, "id")).filter(|i| !i.is_empty()).unwrap_or_else(|| id_of(p, "user_id"));
        if id.is_empty() {
            return;
        }
        let status = s(p, "status").unwrap_or_else(|| "offline".into());
        let status = if status == "invisible" { "offline".into() } else { status };
        let custom = arr(p, "activities").iter().find(|a| a.get("type").and_then(Value::as_u64) == Some(4)).and_then(|a| s(a, "state")).unwrap_or_default();
        self.presence.insert(id, (status, custom));
    }

    fn relationship(&mut self, r: &Value) {
        if let Some(u) = r.get("user") {
            self.add_user(u);
        }
        let id = Some(id_of(r, "user_id")).filter(|i| !i.is_empty()).unwrap_or_else(|| id_of(r, "id"));
        if r.get("type").and_then(Value::as_u64) == Some(1) {
            self.friends.insert(id);
        } else {
            self.friends.remove(&id);
        }
    }

    fn read_entry(&mut self, e: &Value) {
        // channels only (not scheduled events or the notification center)
        if e.get("read_state_type").and_then(Value::as_u64).is_some_and(|t| t != 0) {
            return;
        }
        let id = id_of(e, "id");
        if id.is_empty() {
            return;
        }
        self.read.insert(id, ReadState { last_read: sf(e.get("last_message_id")), mentions: e.get("mention_count").and_then(Value::as_u64).unwrap_or(0) as u32 });
    }

    fn guild_settings(&mut self, e: &Value) {
        let gid = id_of(e, "guild_id");
        self.guild_notify.insert(gid, notify_of(e));
        for o in arr(e, "channel_overrides") {
            self.chan_notify.insert(id_of(o, "channel_id"), notify_of(o));
        }
    }

    fn upsert_dm(&mut self, c: &Value) {
        let mut recipients: Vec<String> = arr(c, "recipient_ids").iter().filter_map(|r| r.as_str().map(str::to_string)).collect();
        for u in arr(c, "recipients") {
            self.add_user(u);
            recipients.push(id_of(u, "id"));
        }
        recipients.dedup();
        let dm = Dm { id: id_of(c, "id"), kind: c.get("type").and_then(Value::as_u64).unwrap_or(1) as u8, name: s(c, "name"), icon: s(c, "icon"), recipients, last: sf(c.get("last_message_id")) };
        if dm.id.is_empty() {
            return;
        }
        match self.dms.iter_mut().find(|d| d.id == dm.id) {
            Some(d) => *d = dm,
            None => self.dms.insert(0, dm),
        }
    }

    pub fn guild_of(&self, channel: &str) -> Option<&Guild> {
        self.guilds.iter().find(|g| g.channels.iter().any(|c| c.id == channel))
    }

    /// The most the picture of a shared screen may have in this call, as in Discord's own client: how
    /// high it is, and how many there are a second. More comes with Nitro, or with a server's boosts.
    pub fn share_most(&self, room: &str) -> (u32, u32) {
        let own = match self.me.nitro {
            Some(1) => (1080, 60),
            Some(2) => (2160, 60),
            _ => (720, 30),
        };
        let there = match self.guild_of(room).map_or(0, |g| g.boosted) {
            0 => (720, 30),
            1 => (720, 60),
            _ => (1080, 60),
        };
        (own.0.max(there.0), own.1.max(there.1))
    }

    pub fn chan(&self, channel: &str) -> Option<(&Guild, &Chan)> {
        self.guilds.iter().find_map(|g| g.channels.iter().find(|c| c.id == channel).map(|c| (g, c)))
    }

    pub fn dm(&self, channel: &str) -> Option<&Dm> {
        self.dms.iter().find(|d| d.id == channel)
    }

    fn chan_mut(&mut self, channel: &str) -> Option<&mut Chan> {
        self.guilds.iter_mut().find_map(|g| g.channels.iter_mut().find(|c| c.id == channel))
    }

    /// The channel's latest message.
    pub fn last_of(&self, channel: &str) -> u64 {
        self.chan(channel).map(|(_, c)| c.last).or_else(|| self.dm(channel).map(|d| d.last)).unwrap_or(0)
    }

    /// The channel a message shown in `channel` is in: the one a thread started from is in the
    /// channel above it (a post's is in the post).
    pub fn home_of(&self, channel: &str, event: &str) -> String {
        let above = self.chan(channel).filter(|(_, c)| c.is_thread() && c.id == event && !self.is_post(channel)).and_then(|(_, c)| c.parent.clone());
        above.unwrap_or_else(|| channel.to_string())
    }

    fn set_last(&mut self, channel: &str, id: u64) {
        if let Some(c) = self.chan_mut(channel) {
            c.last = c.last.max(id);
        } else if let Some(d) = self.dms.iter_mut().find(|d| d.id == channel) {
            d.last = d.last.max(id);
        }
    }

    /// A server's member, as an event about something else brings them: their name there.
    fn met(&mut self, guild: &str, member: &Value) {
        let user = member_user(member);
        if let Some(u) = member.get("user").and_then(User::from_json) {
            self.users.entry(u.id.clone()).or_insert(u);
        }
        if let (Some(g), Some(n)) = (self.guilds.iter_mut().find(|g| g.id == guild), s(member, "nick")) {
            g.nicks.insert(user, n);
        }
    }

    /// Where someone is in a server's voice channels now. Whether it's a server that's there.
    fn voice_state(&mut self, guild: &str, v: &Value) -> bool {
        let user = id_of(v, "user_id");
        if let Some(m) = v.get("member") {
            self.met(guild, m);
        }
        if guild.is_empty() {
            let (new, before) = (voice_of(v), self.dm_voice.iter().find(|v| v.user == user).cloned());
            let same = new == before;
            self.dm_voice.retain(|v| v.user != user);
            self.dm_voice.extend(new);
            return !same;
        }
        let Some(g) = self.guilds.iter_mut().find(|g| g.id == guild) else { return false };
        g.voice.retain(|v| v.user != user);
        g.voice.extend(voice_of(v));
        true
    }

    /// Whether the chat is muted, and notifies only for mentions: `there`, on Discord, but for what
    /// the user set in Zeux.
    fn notify(&self, channel: &str, there: (bool, bool)) -> (bool, bool) {
        let own = self.own_notify.get(channel).copied().unwrap_or_default();
        (own.muted.unwrap_or(there.0), own.mentions_only.unwrap_or(there.1))
    }

    /// The user sets that in Zeux (`mentions_only`: None leaves it as it is). What Discord says too
    /// isn't kept: it follows what they change there. (In a DM every message is a mention.)
    pub fn set_notify(&mut self, channel: &str, muted: bool, mentions_only: Option<bool>) {
        let there = match (self.chan(channel), self.dm(channel)) {
            (Some((g, c)), _) => self.notify_but_for(g, c),
            (None, Some(_)) => (self.dm_muted_there(channel), false),
            _ => return,
        };
        let dm = self.dm(channel).is_some();
        let mut own = self.own_notify.remove(channel).unwrap_or_default();
        own.muted = (muted != there.0).then_some(muted);
        if let Some(on) = mentions_only.filter(|_| !dm) {
            own.mentions_only = (on != there.1).then_some(on);
        }
        if own != Default::default() {
            self.own_notify.insert(channel.into(), own);
        }
    }

    /// The user mutes a whole server in Zeux, or hears of it again. A channel of it they hear of all
    /// the same, or don't, can be set after that.
    pub fn mute_server(&mut self, guild: &str, muted: bool) {
        let Some(g) = self.guilds.iter().find(|g| g.id == guild) else { return };
        let there = self.guild_notify.get(guild).is_some_and(|n| n.muted);
        let channels: Vec<String> = g.channels.iter().map(|c| c.id.clone()).collect();
        let key = crate::notify::server(guild);
        self.own_notify.remove(&key);
        if muted != there {
            self.own_notify.insert(key, crate::notify::Own { muted: Some(muted), mentions_only: None });
        }
        // those that were set the other way go along
        for c in channels {
            if let Some(own) = self.own_notify.get_mut(&c).filter(|o| o.muted == Some(!muted)) {
                own.muted = None;
                if *own == Default::default() {
                    self.own_notify.remove(&c);
                }
            }
        }
    }

    fn dm_muted_there(&self, dm: &str) -> bool {
        self.chan_notify.get(dm).is_some_and(|n| n.muted)
    }

    /// The channel's mute and "only mentions" on Discord, as the client works them out.
    fn notify_there(&self, g: &Guild, ch: &Chan) -> (bool, bool) {
        self.notify_in(g, ch, self.guild_notify.get(&g.id).is_some_and(|n| n.muted))
    }

    /// The same in Zeux, before what's set for the channel itself: its server may be muted here, or
    /// heard although it's muted there.
    fn notify_but_for(&self, g: &Guild, ch: &Chan) -> (bool, bool) {
        match self.own_notify.get(&crate::notify::server(&g.id)).and_then(|o| o.muted) {
            Some(muted) => self.notify_in(g, ch, muted),
            None => self.notify_there(g, ch),
        }
    }

    fn notify_in(&self, g: &Guild, ch: &Chan, server_muted: bool) -> (bool, bool) {
        let gn = self.guild_notify.get(&g.id).copied().unwrap_or_default();
        let cn = self.chan_notify.get(&ch.id).copied().unwrap_or_default();
        let pn = ch.parent.as_ref().and_then(|p| self.chan_notify.get(p)).copied().unwrap_or_default();
        let level = [cn.level, pn.level, gn.level].into_iter().find(|l| *l != 3).unwrap_or(if g.default_mentions_only { 1 } else { 0 });
        (server_muted || cn.muted || pn.muted || level == 2, level == 1)
    }

    fn unread(&self, ch: &Chan, joined_ms: u64) -> bool {
        match self.read.get(&ch.id) {
            Some(r) => ch.last > r.last_read,
            None => ch.last != 0 && ts_of(ch.last) > joined_ms,
        }
    }

    /// Whether there's something new in the channel.
    pub fn is_unread(&self, channel: &str) -> bool {
        let read = self.read.get(channel);
        match (self.chan(channel), self.dm(channel)) {
            (Some((g, c)), _) => self.unread(c, g.joined_ms) || read.is_some_and(|r| r.mentions > 0),
            (None, Some(d)) => read.is_some_and(|r| d.last > r.last_read),
            _ => false,
        }
    }

    /// The server's channels with something new, other than those that are muted: the ones that
    /// are read when the server is.
    pub fn unread_of(&self, g: &Guild) -> Vec<String> {
        g.channels
            .iter()
            .filter(|c| c.listed() && !c.is_voice() && g.can_view(&self.me.id, c) && !self.notify_there(g, c).0 && !self.notify(&c.id, self.notify_but_for(g, c)).0 && self.is_unread(&c.id))
            .map(|c| c.id.clone())
            .collect()
    }

    /// Everything in a server that Discord counts something new in, shown or not.
    pub fn all_unread_of(&self, guild: &str) -> Vec<String> {
        self.guilds.iter().filter(|g| g.id == guild).flat_map(|g| &g.channels).filter(|c| self.is_unread(&c.id)).map(|c| c.id.clone()).collect()
    }

    /// The channel is read as far as it goes: how far that is, and the mentions that were counted.
    pub(crate) fn mark(&mut self, channel: &str) -> Mark {
        let last = self.last_of(channel);
        let r = self.read.entry(channel.to_string()).or_default();
        r.last_read = r.last_read.max(last);
        Mark { to: r.last_read, mentions: std::mem::take(&mut r.mentions) }
    }

    /// The channel was marked as read up to there: so it's read that far, unless Discord says so
    /// itself (then: false).
    pub(crate) fn still_marked(&mut self, channel: &str, m: Mark) -> bool {
        let last = self.last_of(channel);
        let Some(r) = self.read.get_mut(channel).filter(|r| r.last_read < m.to || (r.mentions > 0 && last <= m.to)) else { return false };
        r.last_read = r.last_read.max(m.to);
        r.mentions = if last <= m.to { 0 } else { r.mentions.saturating_sub(m.mentions) };
        true
    }

    /// The servers for the sidebar, with the channels you can see in the client's order.
    pub fn servers(&self) -> Vec<ServerInfo> {
        let me = &self.me.id;
        self.guilds
            .iter()
            .map(|g| {
                let visible: Vec<&Chan> = g.channels.iter().filter(|c| c.listed() && (c.kind == GUILD_CATEGORY || g.can_view(me, c))).collect();
                let key = |c: &&Chan| (c.is_voice(), c.position, sf_str(&c.id));
                let mut top: Vec<&Chan> = visible.iter().copied().filter(|c| c.kind != GUILD_CATEGORY && c.parent.as_deref().is_none_or(|p| !visible.iter().any(|x| x.id == p))).collect();
                top.sort_by_key(key);
                let mut cats: Vec<&Chan> = visible.iter().copied().filter(|c| c.kind == GUILD_CATEGORY).collect();
                cats.sort_by_key(|c| (c.position, sf_str(&c.id)));
                let mut list: Vec<ChannelInfo> = top.iter().map(|c| self.channel_info(g, c)).collect();
                for cat in cats {
                    let mut kids: Vec<&Chan> = visible.iter().copied().filter(|c| c.kind != GUILD_CATEGORY && c.parent.as_deref() == Some(cat.id.as_str())).collect();
                    if kids.is_empty() {
                        continue;
                    }
                    kids.sort_by_key(key);
                    list.push(ChannelInfo { id: cat.id.clone(), name: cat.name.to_uppercase(), kind: ChannelKind::Category, ..Default::default() });
                    list.extend(kids.iter().map(|c| self.channel_info(g, c)));
                }
                let default_channel = list.iter().position(|c| c.kind == ChannelKind::Text).unwrap_or(0);
                ServerInfo {
                    id: g.id.clone(),
                    name: g.name.clone(),
                    avatar: g.icon_url(),
                    meta: if g.member_count > 0 { format!("Discord server · {} members", g.member_count) } else { "Discord server".into() },
                    topic: String::new(),
                    channels: list,
                    default_channel,
                    offline: String::new(),
                    connecting: false,
                    bridged: false,
                    kept: false,
                    takes_rooms: false,
                }
            })
            .collect()
    }

    /// What a chat's last message says ("Who: what", except the other's in a chat of two), and its
    /// ID, if it came by: Discord's lists don't have it.
    fn preview(&self, channel: &str, two: bool) -> (String, String) {
        let kept = self.timelines.get(channel).and_then(|tl| tl.msgs.iter().rev().map(|m| &m.info).find(|m| !m.pending && !m.failed));
        let heard = self.heard.get(channel).and_then(|h| h.last());
        let Some(m) = kept.into_iter().chain(heard).max_by_key(|m| sf_str(&m.id)) else { return Default::default() };
        // (a newer one that Zeux wasn't told of: this one isn't its text)
        if sf_str(&m.id) < self.last_of(channel) {
            return Default::default();
        }
        let who = m.kind != MsgKind::System && (!two || m.own);
        (if who { format!("{}: {}", if m.own { "You" } else { &m.sender }, m.said()) } else { m.said() }, m.id.clone())
    }

    fn channel_info(&self, g: &Guild, c: &Chan) -> ChannelInfo {
        let (preview, last_event) = self.preview(&c.id, false);
        let (muted, mentions_only) = self.notify(&c.id, self.notify_but_for(g, c));
        let voice = c.is_voice();
        ChannelInfo {
            id: c.id.clone(),
            name: c.name.clone(),
            avatar: String::new(),
            kind: if voice { ChannelKind::Voice } else { ChannelKind::Text },
            topic: c.topic.clone(),
            unread: !voice && self.unread(c, g.joined_ms),
            count: 0,
            mentions: self.read.get(&c.id).map(|r| r.mentions).unwrap_or(0),
            preview,
            last_event,
            ts_ms: ts_of(c.last),
            muted,
            mentions_only,
            encrypted: false,
            depth: 0,
            users: g
                .voice
                .iter()
                .filter(|v| v.channel == c.id)
                .map(|v| VoiceUserInfo { id: v.user.clone(), name: g.nicks.get(&v.user).cloned().unwrap_or_else(|| self.user_name(&v.user)), avatar: String::new(), muted: v.muted, deafened: v.deafened, live: v.live, camera: v.camera, is_me: v.user == self.me.id })
                .collect(),
        }
    }

    /// Friends without a DM of their own, by name.
    pub fn friends_without_dm(&self) -> Vec<FriendInfo> {
        let with_dm: HashSet<&String> = self.dms.iter().filter(|d| d.kind == DM).flat_map(|d| &d.recipients).collect();
        let mut v: Vec<FriendInfo> = self
            .friends
            .iter()
            .filter(|id| !with_dm.contains(id))
            .filter_map(|id| self.users.get(id))
            .map(|u| {
                let (presence, status) = self.presence.get(&u.id).cloned().unwrap_or_else(|| ("offline".into(), String::new()));
                FriendInfo { name: u.name(), avatar: u.avatar_url(), user: u.username.clone(), presence, status }
            })
            .collect();
        v.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.user.cmp(&b.user)));
        v
    }

    /// DMs and group DMs, the latest first.
    pub fn dm_list(&self) -> Vec<DmInfo> {
        let mut v: Vec<(u64, DmInfo)> = self
            .dms
            .iter()
            .filter(|d| matches!(d.kind, DM | GROUP_DM))
            .map(|d| {
                let other = d.recipients.iter().find(|r| **r != self.me.id).and_then(|r| self.users.get(r));
                let name = match (d.kind, &d.name, other) {
                    (GROUP_DM, Some(n), _) => n.clone(),
                    (GROUP_DM, None, _) => d.recipients.iter().filter(|r| **r != self.me.id).map(|r| self.user_name(r)).collect::<Vec<_>>().join(", "),
                    (_, _, Some(u)) => u.name(),
                    _ => "Unknown user".into(),
                };
                let avatar = match (d.kind, other) {
                    (GROUP_DM, _) => d.icon.as_ref().map(|h| format!("{CDN}/channel-icons/{}/{h}.webp?size=80", d.id)).unwrap_or_default(),
                    (_, Some(u)) => u.avatar_url(),
                    _ => String::new(),
                };
                let (presence, status) = other.and_then(|u| self.presence.get(&u.id)).cloned().unwrap_or_else(|| (if other.is_some_and(|u| self.friends.contains(&u.id)) { "offline".into() } else { String::new() }, String::new()));
                let r = self.read.get(&d.id).copied();
                let unread = match r {
                    Some(r) if d.last > r.last_read => r.mentions.max(1),
                    _ => 0,
                };
                let (muted, _) = self.notify(&d.id, (self.dm_muted_there(&d.id), false));
                let last = if d.last != 0 { d.last } else { sf_str(&d.id) };
                let (preview, last_event) = self.preview(&d.id, d.kind == DM);
                (
                    last,
                    DmInfo {
                        room: d.id.clone(),
                        name,
                        avatar,
                        user: match (d.kind, other) {
                            (DM, Some(u)) => u.username.clone(),
                            _ => d.id.clone(),
                        },
                        preview,
                        last_event,
                        ts_ms: ts_of(last),
                        unread,
                        mentions: 0,
                        muted,
                        mentions_only: false,
                        encrypted: false,
                        presence,
                        status,
                        pending: false,
                        call: self.dm_voice.iter().filter(|v| v.channel == d.id && v.user != self.me.id).map(|v| VoiceUserInfo { muted: v.muted, deafened: v.deafened, live: v.live, camera: v.camera, ..self.caller(&v.user) }).collect(),
                        calls: self
                            .dm_rings
                            .get(&d.id)
                            .into_iter()
                            .flatten()
                            .filter(|u| **u != self.me.id && !self.dm_voice.iter().any(|v| v.channel == d.id && v.user == **u))
                            .map(|u| self.caller(u))
                            .collect(),
                    },
                )
            })
            .collect();
        v.sort_by(|a, b| b.0.cmp(&a.0));
        v.into_iter().map(|(_, d)| d).collect()
    }

    fn note_emoji(&mut self, e: &Value) {
        if let Some((k, api)) = custom_emoji(e) {
            self.emoji_ids.insert(k, api);
        }
    }

    /// What we just sent, shown until Discord's copy comes back with the same `nonce`
    /// (`id` is the nonce meanwhile). false: the channel's timeline isn't loaded.
    pub fn pending(&mut self, channel: &str, nonce: &str, text: &str, file: &str, reply_to: Option<&str>) -> bool {
        let g = self.guild_of(channel);
        let sender = g.and_then(|g| g.nicks.get(&self.me.id).cloned()).unwrap_or_else(|| self.me.name());
        let reply = reply_to.and_then(|r| self.timelines.get(channel).and_then(|tl| tl.msgs.iter().find(|m| m.info.id == r)));
        let (reply_author, reply_text) = reply.map(|m| (m.info.sender.clone(), m.info.text.chars().take(140).collect())).unwrap_or_default();
        let info = MessageInfo {
            id: nonce.to_string(),
            sender_id: self.me.id.clone(),
            sender,
            sender_avatar: self.me.avatar_url(),
            ts_ms: ts_of(sf_str(nonce)),
            text: text.to_string(),
            kind: MsgKind::Text,
            own: true,
            pending: true,
            reply_author,
            reply_text,
            reply_id: reply_to.unwrap_or("").to_string(),
            file_name: file.to_string(),
            ..Default::default()
        };
        let Some(tl) = self.timelines.get_mut(channel) else { return false };
        tl.msgs.push(Msg { info, attach: None, tags: false, raw: String::new() });
        true
    }

    /// Sending `nonce` failed: its copy stays, marked, until it's deleted.
    pub fn failed(&mut self, channel: &str, nonce: &str) -> bool {
        let Some(m) = self.timelines.get_mut(channel).and_then(|tl| tl.msgs.iter_mut().find(|m| m.info.id == nonce && m.info.pending)) else { return false };
        m.info.pending = false;
        m.info.failed = true;
        true
    }

    /// One that failed is sent again.
    pub fn again(&mut self, channel: &str, nonce: &str) -> bool {
        let Some(m) = self.timelines.get_mut(channel).and_then(|tl| tl.msgs.iter_mut().find(|m| m.info.id == nonce && m.info.failed)) else { return false };
        m.info.pending = true;
        m.info.failed = false;
        true
    }

    /// Our copy of one that isn't on Discord goes. false: there's none.
    pub fn forget_sending(&mut self, channel: &str, nonce: &str) -> bool {
        let Some(tl) = self.timelines.get_mut(channel) else { return false };
        let before = tl.msgs.len();
        tl.msgs.retain(|m| m.info.id != nonce || !(m.info.pending || m.info.failed));
        tl.msgs.len() != before
    }

    /// A page of a channel's messages as the API gives it, newest first: its latest ones, or
    /// (`older`) those before the ones that are there. `at_start`: there's nothing before them.
    pub fn add_page(&mut self, channel: &str, raw: &[Value], older: bool, at_start: bool) {
        let mut page: Vec<Msg> = raw.iter().rev().map(|m| self.message(m)).collect();
        let arrived: Vec<String> = raw.iter().filter_map(nonce_of).collect();
        let tl = self.timelines.entry(channel.to_string()).or_default();
        if older {
            page.retain(|m| !tl.msgs.iter().any(|x| x.info.id == m.info.id));
            page.append(&mut tl.msgs);
            tl.msgs = page;
            tl.at_start = at_start;
        } else {
            // (what's still on its way, or couldn't be sent, is only here; what's newer than the
            // page came while it was being fetched)
            let newest = page.last().map_or(0, |m| sf_str(&m.info.id)).max(tl.before);
            for m in tl.msgs.drain(..).filter(|m| if m.info.pending || m.info.failed { !arrived.contains(&m.info.id) } else { sf_str(&m.info.id) > newest }) {
                let at = page.partition_point(|x| sf_str(&x.info.id) <= sf_str(&m.info.id));
                page.insert(at, m);
            }
            *tl = Timeline { msgs: page, at_start, before: 0 };
        }
        if let Some(newest) = tl.msgs.last().map(|m| m.info.id.parse::<u64>().unwrap_or(0)) {
            if let Some(c) = self.guilds.iter_mut().find_map(|g| g.channels.iter_mut().find(|c| c.id == channel)) {
                c.last = c.last.max(newest);
            }
        }
    }

    /// The channel has no messages, or none that can be had: it's shown so. false: it's known what
    /// it has.
    pub fn nothing_in(&mut self, channel: &str) -> bool {
        let new = !self.timelines.contains_key(channel);
        if new {
            self.timelines.insert(channel.to_string(), Timeline { at_start: true, ..Default::default() });
        }
        new
    }

    /// Nobody ever wrote there, by what Discord says of it, or what was written isn't for us. (A
    /// thread has at least what it began with.)
    pub fn is_empty(&self, channel: &str) -> bool {
        let thread = self.chan(channel).is_some_and(|(_, c)| c.is_thread());
        (!thread && self.last_of(channel) == 0) || self.chan(channel).is_some() && self.perms(channel) & READ_MESSAGE_HISTORY == 0
    }

    /// A message of the channel's loaded timeline.
    pub fn msg(&self, channel: &str, id: &str) -> Option<&Msg> {
        self.timelines.get(channel).and_then(|tl| tl.msgs.iter().find(|m| m.info.id == id))
    }

    /// The channel's active threads, the latest first.
    pub fn threads_of(&self, channel: &str) -> Vec<&Chan> {
        let Some(g) = self.guild_of(channel) else { return Vec::new() };
        let mut v: Vec<&Chan> = g.channels.iter().filter(|c| c.is_thread() && !c.archived && c.parent.as_deref() == Some(channel) && g.can_view(&self.me.id, c)).collect();
        v.sort_by_key(|c| std::cmp::Reverse(c.last.max(sf_str(&c.id))));
        v
    }

    /// A thread as a row of the thread list: its name as the text, who started it, its count.
    pub fn thread_row(&self, c: &Chan) -> MessageInfo {
        let ts = ts_of(sf_str(&c.id));
        MessageInfo {
            id: c.id.clone(),
            sender_id: c.owner.clone(),
            sender: if c.owner.is_empty() { String::new() } else { self.user_name(&c.owner) },
            sender_avatar: self.users.get(&c.owner).map(User::avatar_url).unwrap_or_default(),
            ts_ms: ts,
            text: c.name.clone(),
            own: c.owner == self.me.id,
            thread_count: c.count,
            thread_ts_ms: if c.last != 0 { ts_of(c.last) } else { ts },
            ..Default::default()
        }
    }

    /// Puts a forum's posts where another channel has its messages: each as its first message under
    /// its title, in the order they were written. What was answered is the post's thread. false:
    /// that's no forum.
    pub fn lay_out_posts(&mut self, forum: &str) -> bool {
        let Some((g, _)) = self.chan(forum).filter(|(_, c)| c.is_forum()) else { return false };
        let mut posts: Vec<&Chan> = g.channels.iter().filter(|c| c.is_thread() && c.parent.as_deref() == Some(forum) && g.can_view(&self.me.id, c)).collect();
        posts.sort_by_key(|c| sf_str(&c.id));
        let msgs = posts
            .into_iter()
            .map(|c| {
                let row = self.thread_row(c);
                let mut m = self.firsts.get(&c.id).cloned().unwrap_or_else(|| Msg { info: row.clone(), ..Default::default() });
                let said = if self.firsts.contains_key(&c.id) { m.info.text.as_str() } else { "" };
                m.info.text = format!("## {}\n{said}", row.text.replace('\n', " ")).trim_end().to_string();
                (m.info.thread_count, m.info.thread_ts_ms) = (row.thread_count, row.thread_ts_ms);
                m
            })
            .collect();
        self.timelines.insert(forum.to_string(), Timeline { msgs, at_start: true, before: 0 });
        true
    }

    /// What Discord's client was told of a forum's posts: a page of its list (`threads/search`:
    /// archived ones too, with their first messages), or the first messages of some of them
    /// (`post-data`).
    pub fn note_posts(&mut self, forum: &str, d: &Value) {
        let threads: Vec<Chan> = arr(d, "threads").iter().map(Chan::from_json).filter(|c| c.parent.as_deref() == Some(forum)).collect();
        if let Some(g) = self.guilds.iter_mut().find(|g| g.channels.iter().any(|c| c.id == forum)) {
            threads.into_iter().for_each(|t| g.upsert_thread(t));
        }
        let mut firsts: Vec<&Value> = arr(d, "first_messages").iter().collect();
        for (_, post) in d.get("threads").and_then(Value::as_object).into_iter().flatten() {
            if let Some(u) = post.pointer("/owner/user") {
                self.add_user(u);
            }
            firsts.extend(post.get("first_message"));
        }
        for m in firsts.into_iter().filter(|m| m.is_object()) {
            self.note_first(&id_of(m, "channel_id"), m);
        }
    }

    /// What `old` knew of forum posts and a new READY doesn't tell: the archived ones, and first
    /// messages.
    pub fn keep_posts(&mut self, old: State) {
        for g in old.guilds {
            let Some(new) = self.guilds.iter_mut().find(|n| n.id == g.id) else { continue };
            for c in g.channels.into_iter().filter(|c| c.archived) {
                if !new.channels.iter().any(|n| n.id == c.id) {
                    new.upsert_thread(c);
                }
            }
        }
        self.firsts = old.firsts;
    }

    /// The messages of chats from an earlier connection, or from the last time Zeux ran, for those that
    /// are still there: they're on screen at once, until Discord's come.
    pub fn keep_chats(&mut self, chats: HashMap<String, Timeline>) {
        for (id, mut tl) in chats {
            if !self.timelines.contains_key(&id) && (self.chan(&id).is_some() || self.dm(&id).is_some()) {
                tl.before = tl.newest();
                self.timelines.insert(id, tl);
            }
        }
    }

    /// A post's first message, which has the post's own id.
    fn note_first(&mut self, post: &str, m: &Value) {
        let msg = self.message(m);
        if self.firsts.len() >= MAX_FIRSTS {
            self.firsts.clear();
        }
        self.firsts.insert(post.to_string(), msg);
    }

    fn is_post(&self, thread: &str) -> bool {
        self.chan(thread).and_then(|(g, c)| c.parent.as_ref().and_then(|p| g.channels.iter().find(|x| x.id == *p))).is_some_and(Chan::is_forum)
    }

    /// The permission sending needs: in a thread, Send Messages in Threads.
    pub fn send_perm(&self, channel: &str) -> u64 {
        match self.chan(channel) {
            Some((_, c)) if c.is_thread() => SEND_MESSAGES_IN_THREADS,
            _ => SEND_MESSAGES,
        }
    }

    /// Our permissions in a channel (all of them in DMs). In a timeout only looking is left;
    /// the owner and administrators can't be timed out.
    pub fn perms(&self, channel: &str) -> u64 {
        match self.chan(channel) {
            Some((g, c)) => match g.permissions(&self.me.id, c) {
                u64::MAX => u64::MAX,
                p if g.timeout_ms > now_ms() => p & (VIEW_CHANNEL | READ_MESSAGE_HISTORY),
                p => p,
            },
            None => u64::MAX,
        }
    }

    /// What's new in a channel (`AccountCommand::News`), of what is here already.
    pub fn news(&self, channel: &str, most: usize) -> Vec<MessageInfo> {
        let read = self.read.get(channel).map_or(0, |r| r.last_read);
        let seen = |m: &MessageInfo| sf_str(&m.id) <= read;
        match self.timelines.get(channel) {
            Some(t) => zeux_core::news(&t.msgs.iter().map(|m| m.info.clone()).collect::<Vec<_>>(), most, seen),
            None => zeux_core::news(self.heard.get(channel).map_or(&[], |h| h), most, seen),
        }
    }

    /// How many seconds our timeout in the channel's server still lasts.
    pub fn timeout_left(&self, channel: &str) -> Option<u64> {
        let (g, c) = self.chan(channel)?;
        let left = g.timeout_ms.saturating_sub(now_ms());
        (left > 0 && g.permissions(&self.me.id, c) != u64::MAX).then(|| left.div_ceil(1000))
    }

    /// How many seconds the channel's slow mode still keeps us from writing.
    pub fn slow_left(&self, channel: &str, now_ms: u64) -> Option<u64> {
        let (_, c) = self.chan(channel)?;
        if c.slow == 0 || self.perms(channel) & BYPASS_SLOWMODE != 0 {
            return None;
        }
        // the ones still on their way count too
        let sending = self.timelines.get(channel).into_iter().flat_map(|tl| &tl.msgs).filter(|m| m.info.pending).map(|m| m.info.ts_ms).max();
        let last = sending.max(self.sent_ms.get(channel).copied())?;
        let left = (last + c.slow * 1000 + 500).saturating_sub(now_ms);
        (left > 0).then(|| left.div_ceil(1000))
    }

    /// A message from the API or the gateway.
    pub fn message(&mut self, m: &Value) -> Msg {
        // a thread's first message stands for the one it started from: shown as that message
        // (its id is the thread's), as the client shows it
        if m.get("type").and_then(Value::as_u64) == Some(21) {
            if let Some(r) = m.get("referenced_message").filter(|r| r.is_object() && r.get("type").and_then(Value::as_u64) != Some(21)) {
                return self.message(r);
            }
        }
        let guild = s(m, "guild_id").or_else(|| self.guild_of(&id_of(m, "channel_id")).map(|g| g.id.clone()));
        let author = m.get("author").and_then(User::from_json).unwrap_or_default();
        if !author.id.is_empty() && author.id != self.me.id {
            self.users.entry(author.id.clone()).or_insert_with(|| author.clone());
        }
        if !author.id.is_empty() && author.id == self.me.id && matches!(m.get("type").and_then(Value::as_u64), Some(0 | 19)) {
            let at = self.sent_ms.entry(id_of(m, "channel_id")).or_default();
            *at = (*at).max(ts_of(sf(m.get("id"))));
        }
        let nick = m.pointer("/member/nick").and_then(Value::as_str).map(str::to_string);
        if let (Some(g), Some(n)) = (&guild, &nick) {
            if let Some(g) = self.guilds.iter_mut().find(|x| x.id == *g) {
                g.nicks.insert(author.id.clone(), n.clone());
            }
        }
        // mentioned users' names, for the text
        let mut names: HashMap<String, String> = HashMap::new();
        for u in arr(m, "mentions") {
            if let Some(user) = User::from_json(u) {
                let n = u.pointer("/member/nick").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| user.name());
                names.insert(user.id.clone(), n);
            }
        }
        let g = guild.as_ref().and_then(|g| self.guilds.iter().find(|x| x.id == *g));
        let sender = nick.or_else(|| g.and_then(|g| g.nicks.get(&author.id).cloned())).unwrap_or_else(|| author.name());
        let id = id_of(m, "id");
        let kind = m.get("type").and_then(Value::as_u64).unwrap_or(0);
        let content = m.get("content").and_then(Value::as_str).unwrap_or("");
        let tags = ["<@", "<#", "<:", "<a:", "<t:"].iter().any(|t| content.contains(t));
        let mut text = self.render(content, g, &names);
        let named = self.named(content, &names);
        if text.trim().is_empty() {
            let embeds: Vec<String> = arr(m, "embeds").iter().map(|e| [s(e, "title"), s(e, "description")].into_iter().flatten().collect::<Vec<_>>().join("\n")).filter(|t| !t.is_empty()).collect();
            text = embeds.join("\n\n");
        }
        for st in arr(m, "sticker_items") {
            if let Some(n) = s(st, "name") {
                text = if text.is_empty() { format!("[sticker: {n}]") } else { format!("{text}\n[sticker: {n}]") };
            }
        }
        let (msg_kind, text) = match kind {
            0 | 19 | 20 | 23 => (MsgKind::Text, text),
            1 => (MsgKind::System, format!("{sender} added someone to the group.")),
            2 => (MsgKind::System, format!("{sender} left or removed someone from the group.")),
            3 => (MsgKind::System, format!("{sender} started a call.")),
            4 => (MsgKind::System, format!("{sender} changed the channel name: {content}")),
            6 => (MsgKind::System, format!("{sender} pinned a message.")),
            7 => (MsgKind::System, format!("{sender} joined the server.")),
            8..=11 => (MsgKind::System, format!("{sender} boosted the server.")),
            18 => (MsgKind::System, format!("{sender} started a thread: {content}")),
            _ if !text.is_empty() => (MsgKind::Text, text),
            _ => (MsgKind::System, "Something Zeux doesn't show yet (open it in Discord).".into()),
        };
        let reply = m.get("referenced_message").filter(|r| r.is_object());
        let (reply_author, reply_text) = match reply {
            Some(r) => {
                let a = r.get("author").and_then(User::from_json).unwrap_or_default();
                let t: String = self.render(r.get("content").and_then(Value::as_str).unwrap_or(""), g, &HashMap::new()).chars().take(140).collect();
                (g.and_then(|g| g.nicks.get(&a.id).cloned()).unwrap_or_else(|| a.name()), t)
            }
            None if kind == 19 => ("Unknown".into(), "Original message was deleted".into()),
            None => (String::new(), String::new()),
        };
        let reply_id = reply.map(|r| id_of(r, "id")).unwrap_or_default();
        let att = arr(m, "attachments").first();
        let (file_name, file_size, media, attach) = match att {
            Some(a) => {
                let name = s(a, "filename").unwrap_or_else(|| "file".into());
                let mime = s(a, "content_type").unwrap_or_default();
                let kind = if mime.starts_with("image/") || is_image_name(&name) {
                    MediaKind::Image
                } else if mime.starts_with("video/") {
                    MediaKind::Video
                } else if mime.starts_with("audio/") {
                    MediaKind::Audio
                } else {
                    MediaKind::File
                };
                let (w, h) = (a.get("width").and_then(Value::as_u64).unwrap_or(0) as u32, a.get("height").and_then(Value::as_u64).unwrap_or(0) as u32);
                let media = MediaInfo { kind, mime, width: w, height: h, duration_ms: 0, blurhash: String::new(), has_picture: kind == MediaKind::Image, ..Default::default() };
                let attach = Attach { url: s(a, "url").unwrap_or_default(), proxy_url: s(a, "proxy_url").unwrap_or_default(), width: w, height: h };
                (name, human_size(a.get("size").and_then(Value::as_u64).unwrap_or(0)), Some(media), Some(attach))
            }
            None => (String::new(), String::new(), None, None),
        };
        for r in arr(m, "reactions") {
            if let Some(e) = r.get("emoji") {
                self.note_emoji(e);
            }
        }
        let me = &self.me.id;
        let info = MessageInfo {
            seen: vec![],
            sender_avatar: if author.id.is_empty() { String::new() } else { author.avatar_url() },
            sender_id: author.id.clone(),
            own: author.id == *me,
            sender,
            ts_ms: ts_of(sf_str(&id)),
            link: zeux_core::preview_link(&text).unwrap_or_default(),
            text,
            kind: msg_kind,
            edited: m.get("edited_timestamp").is_some_and(|e| !e.is_null()),
            pending: false,
            uploaded: 0.0,
            failed: false,
            send_error: String::new(),
            waiting: false,
            mentions_me: m.get("mention_everyone").and_then(Value::as_bool).unwrap_or(false) || arr(m, "mentions").iter().any(|u| id_of(u, "id") == *me),
            reply_author,
            reply_text,
            reply_id,
            reactions: arr(m, "reactions")
                .iter()
                .map(|r| ReactionInfo {
                    image: emoji_pic(r.get("emoji").unwrap_or(&Value::Null)),
                    key: emoji_key(r.get("emoji").unwrap_or(&Value::Null)),
                    count: r.get("count").and_then(Value::as_u64).unwrap_or(1) as u32,
                    mine: r.get("me").and_then(Value::as_bool).unwrap_or(false),
                    senders: Vec::new(),
                })
                .collect(),
            file_name,
            file_size,
            media,
            pinned: m.get("pinned").and_then(Value::as_bool).unwrap_or(false),
            thread_count: m.pointer("/thread/message_count").and_then(Value::as_u64).unwrap_or(0) as u32,
            thread_latest: String::new(),
            thread_ts_ms: match sf(m.pointer("/thread/last_message_id")) {
                0 => 0,
                last => ts_of(last),
            },
            emoji_pics: emoji_only(content),
            poll: None,
            mentions: named,
            id,
            ..Default::default()
        };
        self.note_embeds(m, &zeux_core::preview_links(&info.text));
        // the thread it started: known from here on, so it opens like the others
        if let (Some(t), Some(gid)) = (m.get("thread").filter(|t| t.is_object()), guild.as_ref()) {
            if let Some(g) = self.guilds.iter_mut().find(|g| g.id == *gid) {
                g.upsert_thread(Chan::from_json(t));
            }
        }
        let raw = if tags { content.to_string() } else { String::new() };
        Msg { info, attach, tags, raw }
    }

    /// Keeps a message's link cards; the addresses that got one.
    pub fn note_embeds(&mut self, m: &Value, links: &[String]) -> Vec<String> {
        let cards = embeds_of(m, links);
        if self.embeds.len() + cards.len() > MAX_EMBEDS {
            self.embeds.clear();
        }
        cards
            .into_iter()
            .map(|(url, card)| {
                self.embeds.insert(url.clone(), card);
                url
            })
            .collect()
    }

    /// Message text as the client shows it: mentions, channels, custom emoji and timestamps
    /// written out.
    fn render(&self, content: &str, g: Option<&Guild>, names: &HashMap<String, String>) -> String {
        let mut out = String::with_capacity(content.len());
        let mut rest = content;
        while let Some(start) = rest.find('<') {
            out.push_str(&rest[..start]);
            let after = &rest[start..];
            let Some(end) = after.find('>') else {
                out.push_str(after);
                rest = "";
                break;
            };
            let tag = &after[1..end];
            let text = if let Some(id) = tag.strip_prefix("@&") {
                g.and_then(|g| g.roles.get(id)).map(|r| format!("@{}", r.name))
            } else if let Some(id) = tag.strip_prefix("@!").or_else(|| tag.strip_prefix('@')) {
                id.parse::<u64>().ok().map(|_| format!("@{}", names.get(id).cloned().unwrap_or_else(|| self.user_name(id))))
            } else if let Some(id) = tag.strip_prefix('#') {
                self.chan(id).map(|(_, c)| format!("#{}", c.name))
            } else if let Some(e) = tag.strip_prefix("a:").or_else(|| tag.strip_prefix(':')) {
                e.split(':').next().filter(|n| !n.is_empty()).map(|n| format!(":{n}:"))
            } else if let Some(t) = tag.strip_prefix("t:") {
                t.split(':').next().and_then(|n| n.parse::<u64>().ok()).map(|secs| zeux_core::time::short(secs * 1000))
            } else {
                None
            };
            match text {
                Some(t) => out.push_str(&t),
                None => out.push_str(&after[..=end]),
            }
            rest = &after[end + 1..];
        }
        out.push_str(rest);
        out
    }

    /// The people a message's text names, as [`Self::render`] writes them.
    fn named(&self, content: &str, names: &HashMap<String, String>) -> Vec<zeux_core::Mention> {
        let ids = content.split("<@").skip(1).filter_map(|p| p.split_once('>')).map(|(id, _)| id.trim_start_matches('!')).filter(|id| id.parse::<u64>().is_ok());
        ids.map(|id| zeux_core::Mention { id: id.into(), name: names.get(id).cloned().unwrap_or_else(|| self.user_name(id)) }).collect()
    }

    /// The roles you may `@` in a channel, the top of the server's list first: the mentionable
    /// ones, or all of them where you may mention everyone. Not @everyone's own.
    fn mentionable_roles(&self, channel: &str) -> Vec<(&String, &Role)> {
        let Some((g, c)) = self.chan(channel) else { return Vec::new() };
        let all = g.permissions(&self.me.id, c) & MENTION_EVERYONE != 0;
        let mut v: Vec<(&String, &Role)> = g.roles.iter().filter(|(id, r)| **id != g.id && !r.name.is_empty() && (all || r.mentionable)).collect();
        v.sort_by(|a, b| b.1.position.cmp(&a.1.position).then_with(|| a.1.name.cmp(&b.1.name)));
        v
    }

    /// Who `@` reaches in a channel beside its people (`GroupMention`): `@everyone` and
    /// `@here` where you may mention everyone, then the roles you may mention. None in a DM.
    pub fn mention_groups(&self, channel: &str) -> Vec<zeux_core::GroupMention> {
        let Some((g, c)) = self.chan(channel) else { return Vec::new() };
        let mut v = Vec::new();
        if g.permissions(&self.me.id, c) & MENTION_EVERYONE != 0 {
            v.push(zeux_core::GroupMention { name: "everyone".into(), about: "Notifies everyone who can see the channel".into() });
            v.push(zeux_core::GroupMention { name: "here".into(), about: "Notifies everyone online who can see it".into() });
        }
        v.extend(self.mentionable_roles(channel).into_iter().map(|(_, r)| zeux_core::GroupMention { name: r.name.clone(), about: "Notifies everyone with this role".into() }));
        v
    }

    /// Text typed in Zeux as the client sends it: `@name`, `#channel` and `:emoji:` that match
    /// someone in the channel, one of its server's channels or one of its server's own emoji
    /// become `<@id>`, `<#id>` and `<:name:id>`, as when you send them from the client without
    /// picking them from its list; so do the roles you may mention (`mention_groups`), as
    /// `<@&id>`. A name two people share, `@everyone`, `@here` (the server reads those as
    /// written) and anything inside backticks stay as typed. `raw`: the text of the message being edited,
    /// whose own tags are put back where their written form still is.
    pub fn encode(&self, channel: &str, text: &str, raw: &str) -> String {
        let mut pairs: Vec<(String, String)> = Vec::new();
        let add = |pairs: &mut Vec<(String, String)>, written: String, tag: String| {
            if written.len() < 2 {
                return;
            }
            match pairs.iter().position(|(w, _)| w.eq_ignore_ascii_case(&written)) {
                // two of the same name: neither is meant for sure
                Some(i) if pairs[i].1 != tag => pairs[i].1.clear(),
                Some(_) => {}
                None => pairs.push((written, tag)),
            }
        };
        let g = self.guild_of(channel);
        // the old message's own tags first (they win a tie: the message meant them)
        let mut own: Vec<(String, String)> = Vec::new();
        let mut rest = raw;
        while let Some(start) = rest.find('<') {
            let after = &rest[start..];
            let Some(end) = after.find('>') else { break };
            let tag = &after[..=end];
            let written = self.render(tag, g, &HashMap::new());
            if written != tag && !own.iter().any(|(w, _)| *w == written) {
                own.push((written, tag.to_string()));
            }
            rest = &after[end + 1..];
        }
        // people: the channel's members and authors, by nick, display name and user name
        let mut people: Vec<String> = Vec::new();
        match (g, self.dm(channel)) {
            (_, Some(d)) => people.extend(d.recipients.iter().cloned()),
            (Some(g), None) => {
                people.extend(self.lists.in_server(&g.id).map(|m| m.id.clone()));
                people.extend(g.nicks.keys().cloned());
            }
            _ => {}
        }
        if let Some(tl) = self.timelines.get(channel) {
            people.extend(tl.msgs.iter().map(|m| m.info.sender_id.clone()).filter(|i| !i.is_empty()));
        }
        people.push(self.me.id.clone());
        people.sort();
        people.dedup();
        for id in &people {
            let tag = format!("<@{id}>");
            let mut names = Vec::new();
            if let Some(n) = g.and_then(|g| g.nicks.get(id)) {
                names.push(n.clone());
            }
            let u = if *id == self.me.id { Some(&self.me) } else { self.users.get(id) };
            if let Some(u) = u {
                names.push(u.username.clone());
                names.extend(u.global_name.clone());
            }
            names.sort();
            names.dedup();
            for n in names.into_iter().filter(|n| !n.trim().is_empty()) {
                add(&mut pairs, format!("@{n}"), tag.clone());
            }
        }
        if let Some(g) = g {
            for (id, r) in self.mentionable_roles(channel) {
                add(&mut pairs, format!("@{}", r.name), format!("<@&{id}>"));
            }
            for c in &g.channels {
                let seen = g.permissions(&self.me.id, c) & VIEW_CHANNEL != 0;
                if seen && c.kind != GUILD_CATEGORY && !c.name.is_empty() {
                    add(&mut pairs, format!("#{}", c.name), format!("<#{}>", c.id));
                }
            }
            // its own still emoji (animated ones and other servers' need Nitro)
            for e in &g.emojis {
                let mine = e.roles.is_empty() || e.roles.iter().any(|r| g.my_roles.contains(r));
                if e.available && !e.animated && mine {
                    add(&mut pairs, format!(":{}:", e.name), format!("<:{}:{}>", e.name, e.id));
                }
            }
        }
        pairs.retain(|(w, t)| !t.is_empty() && w != "@everyone" && w != "@here");
        let mut all = own;
        all.extend(pairs.into_iter().filter(|(w, _)| w.starts_with(['@', '#', ':'])));
        // the longest first, so "@Ana Maria" wins over "@Ana"
        all.sort_by(|a, b| b.0.len().cmp(&a.0.len()));
        let mut out = String::with_capacity(text.len());
        for (i, part) in text.split('`').enumerate() {
            if i > 0 {
                out.push('`');
            }
            if i % 2 == 1 {
                out.push_str(part);
            } else {
                out.push_str(&encode_part(part, &all));
            }
        }
        out
    }

    /// Applies a dispatch (other than READY and READY_SUPPLEMENTAL).
    pub fn apply(&mut self, t: &str, d: &Value) -> Changed {
        let mut ch = Changed::default();
        let me = self.me.id.clone();
        match t {
            // (ours comes twice: with the answer to sending it, and as an event)
            "MESSAGE_CREATE" => {
                let channel = id_of(d, "channel_id");
                let msg = self.message(d);
                let msg_id = msg.info.id.clone();
                let id = sf_str(&msg_id);
                let new = self.last_of(&channel) < id;
                let msg_ts = msg.info.ts_ms;
                self.set_last(&channel, id);
                let is_dm = self.dm(&channel).is_some();
                if msg.info.own {
                    self.read.insert(channel.clone(), ReadState { last_read: id, mentions: 0 });
                } else if msg.info.mentions_me || is_dm {
                    self.read.entry(channel.clone()).or_default().mentions += 1;
                }
                if let Some(tl) = self.timelines.get_mut(&channel) {
                    // our own message: it takes the place of the copy shown while it was sending
                    if let Some(nonce) = nonce_of(d) {
                        if msg.info.own {
                            tl.msgs.retain(|m| !(m.info.pending || m.info.failed) || m.info.id != nonce);
                        }
                    }
                    if !tl.msgs.iter().any(|m| m.info.id == msg.info.id) {
                        tl.msgs.push(msg);
                    }
                    ch.timeline = Some(channel.clone());
                } else {
                    let h = self.heard.entry(channel.clone()).or_default();
                    h.retain(|m| m.id != msg.info.id);
                    h.push(msg.info);
                    if h.len() > 10 {
                        h.remove(0);
                    }
                }
                // a thread's message: its count, and the line under the message that started it
                // (which has the thread's own id, and doesn't count)
                let ts = msg_ts;
                let starts_it = msg_id == channel;
                if starts_it && self.is_post(&channel) {
                    self.note_first(&channel, d);
                    ch.posts = true;
                }
                if let Some(parent) = self.chan_mut(&channel).filter(|c| c.is_thread() && new && !starts_it).map(|c| {
                    c.count += 1;
                    c.parent.clone().unwrap_or_default()
                }) {
                    if let Some(m) = self.timelines.get_mut(&parent).and_then(|tl| tl.msgs.iter_mut().find(|m| m.info.id == channel)) {
                        m.info.thread_count += 1;
                        m.info.thread_ts_ms = ts;
                        if ch.timeline.is_none() {
                            ch.timeline = Some(parent);
                        }
                    }
                }
                ch.sidebar = true;
            }
            "THREAD_CREATE" | "THREAD_UPDATE" => {
                let gid = id_of(d, "guild_id");
                if let Some(g) = self.guilds.iter_mut().find(|g| g.id == gid) {
                    g.upsert_thread(Chan::from_json(d));
                    ch.posts = true;
                }
            }
            "THREAD_DELETE" => {
                let id = id_of(d, "id");
                for g in self.guilds.iter_mut() {
                    g.channels.retain(|c| !(c.is_thread() && c.id == id));
                }
                self.firsts.remove(&id);
                ch.posts = true;
            }
            "THREAD_LIST_SYNC" => {
                // all active threads of these channels (of the server when none are named):
                // the ones not in it were archived
                let gid = id_of(d, "guild_id");
                let parents: Vec<String> = arr(d, "channel_ids").iter().filter_map(|c| c.as_str().map(str::to_string)).collect();
                let threads: Vec<Chan> = arr(d, "threads").iter().map(Chan::from_json).collect();
                if let Some(g) = self.guilds.iter_mut().find(|g| g.id == gid) {
                    for c in g.channels.iter_mut().filter(|c| c.is_thread()) {
                        let synced = parents.is_empty() || c.parent.as_ref().is_some_and(|p| parents.contains(p));
                        if synced && !threads.iter().any(|t| t.id == c.id) {
                            c.archived = true;
                        }
                    }
                    for t in threads {
                        g.upsert_thread(t);
                    }
                    ch.posts = true;
                }
            }
            "MESSAGE_UPDATE" => {
                let channel = id_of(d, "channel_id");
                let id = id_of(d, "id");
                if id == channel && d.get("author").is_some() && self.firsts.contains_key(&id) {
                    self.note_first(&id, d);
                    ch.posts = true;
                }
                let links = self.timelines.get(&channel).and_then(|tl| tl.msgs.iter().find(|m| m.info.id == id)).map(|m| zeux_core::preview_links(&m.info.text));
                if d.get("author").is_some() && links.is_some() {
                    let msg = self.message(d);
                    ch.embeds = embeds_of(d, &zeux_core::preview_links(&msg.info.text)).into_iter().map(|(u, _)| u).collect();
                    if let Some(m) = self.timelines.get_mut(&channel).and_then(|tl| tl.msgs.iter_mut().find(|m| m.info.id == id)) {
                        *m = msg;
                        ch.timeline = Some(channel);
                    }
                } else if d.get("embeds").is_some() {
                    // only the cards Discord made for the message's links (no author, no text)
                    ch.embeds = self.note_embeds(d, &links.unwrap_or_default());
                }
            }
            "MESSAGE_DELETE" | "MESSAGE_DELETE_BULK" => {
                let channel = id_of(d, "channel_id");
                let ids: Vec<String> = if t == "MESSAGE_DELETE" { vec![id_of(d, "id")] } else { arr(d, "ids").iter().filter_map(|i| i.as_str().map(str::to_string)).collect() };
                if let Some(h) = self.heard.get_mut(&channel) {
                    h.retain(|m| !ids.contains(&m.id));
                }
                if ids.contains(&channel) && self.firsts.remove(&channel).is_some() {
                    ch.posts = true;
                }
                if let Some(tl) = self.timelines.get_mut(&channel) {
                    let before = tl.msgs.len();
                    tl.msgs.retain(|m| !ids.contains(&m.info.id));
                    if tl.msgs.len() != before {
                        ch.timeline = Some(channel);
                    }
                }
            }
            "MESSAGE_REACTION_ADD" | "MESSAGE_REACTION_REMOVE" | "MESSAGE_REACTION_REMOVE_ALL" | "MESSAGE_REACTION_REMOVE_EMOJI" | "MESSAGE_REACTION_ADD_MANY" => {
                let channel = id_of(d, "channel_id");
                let id = id_of(d, "message_id");
                let Some(m) = self.timelines.get_mut(&channel).and_then(|tl| tl.msgs.iter_mut().find(|m| m.info.id == id)) else { return ch };
                let rs = &mut m.info.reactions;
                match t {
                    "MESSAGE_REACTION_REMOVE_ALL" => rs.clear(),
                    "MESSAGE_REACTION_ADD_MANY" => {
                        for r in arr(d, "reactions") {
                            let key = emoji_key(r.get("emoji").unwrap_or(&Value::Null));
                            let users = arr(r, "users");
                            let mine = users.iter().any(|u| u.as_str() == Some(me.as_str()));
                            match rs.iter_mut().find(|x| x.key == key) {
                                Some(x) => {
                                    x.count += users.len() as u32;
                                    x.mine |= mine;
                                }
                                None => rs.push(ReactionInfo { key, count: users.len().max(1) as u32, mine, senders: Vec::new(), image: emoji_pic(r.get("emoji").unwrap_or(&Value::Null)) }),
                            }
                        }
                    }
                    _ => {
                        let emoji = d.get("emoji").unwrap_or(&Value::Null);
                        let key = emoji_key(emoji);
                        if let Some((k, api)) = custom_emoji(emoji) {
                            self.emoji_ids.insert(k, api);
                        }
                        let mine = id_of(d, "user_id") == me;
                        match t {
                            "MESSAGE_REACTION_ADD" => match rs.iter_mut().find(|x| x.key == key) {
                                Some(x) => {
                                    x.count += 1;
                                    x.mine |= mine;
                                }
                                None => rs.push(ReactionInfo { key, count: 1, mine, senders: Vec::new(), image: emoji_pic(emoji) }),
                            },
                            "MESSAGE_REACTION_REMOVE" => {
                                if let Some(x) = rs.iter_mut().find(|x| x.key == key) {
                                    x.count = x.count.saturating_sub(1);
                                    if mine {
                                        x.mine = false;
                                    }
                                }
                                rs.retain(|x| x.count > 0);
                            }
                            _ => rs.retain(|x| x.key != key),
                        }
                    }
                }
                ch.timeline = Some(channel);
            }
            "MESSAGE_ACK" => {
                let channel = id_of(d, "channel_id");
                let r = self.read.entry(channel).or_default();
                r.last_read = r.last_read.max(sf(d.get("message_id")));
                r.mentions = d.get("mention_count").and_then(Value::as_u64).unwrap_or(0) as u32;
                ch.sidebar = true;
            }
            "CHANNEL_UNREAD_UPDATE" => {
                for u in arr(d, "channel_unread_updates") {
                    self.set_last(&id_of(u, "id"), sf(u.get("last_message_id")));
                }
                ch.sidebar = true;
            }
            "CHANNEL_CREATE" | "CHANNEL_UPDATE" => {
                let gid = id_of(d, "guild_id");
                if gid.is_empty() {
                    self.upsert_dm(d);
                } else if let Some(g) = self.guilds.iter_mut().find(|g| g.id == gid) {
                    let c = Chan::from_json(d);
                    match g.channels.iter_mut().find(|x| x.id == c.id) {
                        Some(x) => {
                            let last = x.last.max(c.last);
                            *x = c;
                            x.last = last;
                        }
                        None => g.channels.push(c),
                    }
                }
                ch.sidebar = true;
            }
            "CHANNEL_DELETE" => {
                let id = id_of(d, "id");
                for g in self.guilds.iter_mut() {
                    g.channels.retain(|c| c.id != id);
                }
                self.dms.retain(|x| x.id != id);
                ch.sidebar = true;
            }
            "GUILD_CREATE" => {
                if d.get("unavailable").and_then(Value::as_bool) != Some(true) {
                    let g = Guild::from_json(d, &me, None);
                    match self.guilds.iter_mut().find(|x| x.id == g.id) {
                        Some(x) => *x = g,
                        None => self.guilds.push(g),
                    }
                    ch.sidebar = true;
                }
            }
            "GUILD_EMOJIS_UPDATE" => {
                let gid = id_of(d, "guild_id");
                for e in arr(d, "emojis") {
                    self.note_emoji(e);
                }
                if let Some(g) = self.guilds.iter_mut().find(|g| g.id == gid) {
                    g.emojis = arr(d, "emojis").iter().filter_map(GuildEmoji::from_json).collect();
                }
            }
            "GUILD_UPDATE" => {
                let id = id_of(d, "id");
                if let Some(g) = self.guilds.iter_mut().find(|x| x.id == id) {
                    let p = d.get("properties").filter(|p| p.is_object()).unwrap_or(d);
                    if let Some(n) = s(p, "name") {
                        g.name = n;
                    }
                    g.icon = s(p, "icon");
                    g.boosted = p.get("premium_tier").and_then(Value::as_u64).unwrap_or(g.boosted);
                    if !id_of(p, "owner_id").is_empty() {
                        g.owner = id_of(p, "owner_id");
                    }
                    if d.get("roles").is_some() {
                        g.set_roles(arr(d, "roles"));
                    }
                    ch.sidebar = true;
                }
            }
            "GUILD_DELETE" => {
                let id = id_of(d, "id");
                // unavailable for a while (an outage) keeps it; leaving drops it
                if d.get("unavailable").and_then(Value::as_bool) != Some(true) {
                    self.guilds.retain(|g| g.id != id);
                    ch.sidebar = true;
                }
            }
            "GUILD_ROLE_CREATE" | "GUILD_ROLE_UPDATE" | "GUILD_ROLE_DELETE" => {
                let gid = id_of(d, "guild_id");
                if let Some(g) = self.guilds.iter_mut().find(|x| x.id == gid) {
                    match d.get("role") {
                        Some(r) => {
                            g.roles.insert(id_of(r, "id"), Role::from_json(r));
                        }
                        None => {
                            g.roles.remove(&id_of(d, "role_id"));
                        }
                    }
                    ch.sidebar = true;
                }
            }
            "GUILD_MEMBER_UPDATE" => {
                let gid = id_of(d, "guild_id");
                if member_user(d) == me {
                    if let Some(g) = self.guilds.iter_mut().find(|x| x.id == gid) {
                        g.set_member(d);
                        ch.sidebar = true;
                    }
                }
            }
            "RELATIONSHIP_ADD" | "RELATIONSHIP_UPDATE" => {
                self.relationship(d);
                ch.sidebar = true;
            }
            "RELATIONSHIP_REMOVE" => {
                self.friends.remove(&id_of(d, "id"));
                ch.sidebar = true;
            }
            "PRESENCE_UPDATE" => {
                if d.get("guild_id").is_none_or(Value::is_null) {
                    self.presence_of(d);
                    ch.sidebar = true;
                }
            }
            "USER_GUILD_SETTINGS_UPDATE" => {
                self.guild_settings(d);
                ch.sidebar = true;
            }
            // (a DM's call; `Event::Ring` is the connection's)
            "CALL_CREATE" | "CALL_UPDATE" => {
                for v in arr(d, "voice_states") {
                    ch.sidebar |= self.voice_state("", v);
                }
                if d.get("ringing").is_some_and(Value::is_array) {
                    let rings: Vec<String> = arr(d, "ringing").iter().filter_map(Value::as_str).map(str::to_string).collect();
                    ch.sidebar |= self.dm_rings.insert(id_of(d, "channel_id"), rings.clone()).unwrap_or_default() != rings;
                }
            }
            "CALL_DELETE" => {
                let (id, before) = (id_of(d, "channel_id"), self.dm_voice.len());
                self.dm_voice.retain(|v| v.channel != id);
                let rang = self.dm_rings.remove(&id).is_some_and(|r| !r.is_empty());
                ch.sidebar = rang || self.dm_voice.len() != before;
            }
            "VOICE_STATE_UPDATE" => ch.sidebar = self.voice_state(&id_of(d, "guild_id"), d),
            // (many at once: a stage emptied, a big server's calls)
            "VOICE_STATE_UPDATE_BATCH" => {
                for v in arr(d, "voice_states") {
                    ch.sidebar |= self.voice_state(&id_of(v, "guild_id"), v);
                }
            }
            // what happened in a server that isn't on screen, summed up: the messages themselves
            // needn't come for those (a mention always does)
            "PASSIVE_UPDATE_V2" => {
                let gid = id_of(d, "guild_id");
                for c in arr(d, "updated_channels") {
                    self.set_last(&id_of(c, "id"), sf(c.get("last_message_id")));
                }
                for m in arr(d, "updated_members") {
                    self.met(&gid, m);
                }
                for v in arr(d, "updated_voice_states") {
                    self.voice_state(&gid, v);
                }
                if let Some(g) = self.guilds.iter_mut().find(|g| g.id == gid) {
                    let left = arr(d, "removed_voice_states");
                    g.voice.retain(|v| !left.iter().any(|u| u.as_str() == Some(v.user.as_str())));
                }
                ch.sidebar = true;
            }
            "CHANNEL_RECIPIENT_ADD" | "CHANNEL_RECIPIENT_REMOVE" => {
                let user = d.get("user").map(|u| id_of(u, "id")).unwrap_or_default();
                if let Some(u) = d.get("user") {
                    self.add_user(u);
                }
                if let Some(dm) = self.dms.iter_mut().find(|x| x.id == id_of(d, "channel_id")).filter(|_| !user.is_empty()) {
                    dm.recipients.retain(|r| *r != user);
                    // (a group's list is of the others)
                    if t == "CHANNEL_RECIPIENT_ADD" && user != me {
                        dm.recipients.push(user);
                    }
                    ch.sidebar = true;
                }
            }
            "PRESENCES_REPLACE" => {
                for p in d.as_array().into_iter().flatten() {
                    self.presence_of(p);
                }
                ch.sidebar = true;
            }
            "USER_UPDATE" => {
                if let Some(mut u) = User::from_json(d).filter(|u| u.id == me) {
                    u.nitro = u.nitro.or(self.me.nitro);
                    self.me = u;
                    ch.me = true;
                }
            }
            "TYPING_START" => {
                let user = id_of(d, "user_id");
                if user != me {
                    let name = d.pointer("/member/nick").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| {
                        d.pointer("/member/user").and_then(User::from_json).map(|u| u.name()).unwrap_or_else(|| self.user_name(&user))
                    });
                    ch.typing = Some((id_of(d, "channel_id"), name));
                }
            }
            "GUILD_MEMBER_LIST_UPDATE" => {
                let key = (id_of(d, "guild_id"), id_of(d, "id"));
                for op in arr(d, "ops") {
                    if let Some(op) = self.list_op(op) {
                        self.lists.apply(&key, op);
                    }
                }
                if d.get("groups").is_some_and(Value::is_array) {
                    let num = |v: &Value, k: &str| v.get(k).and_then(Value::as_u64).unwrap_or(0) as u32;
                    let groups: Vec<_> = arr(d, "groups").iter().map(|g| (id_of(g, "id"), num(g, "count"))).collect();
                    self.lists.counted(&key, &groups, num(d, "online_count"), num(d, "member_count"));
                }
                ch.members = Some(key);
            }
            _ => {}
        }
        ch
    }

    fn list_line(&mut self, v: &Value) -> Line {
        match v.get("member") {
            Some(m) => {
                let u = m.get("user").and_then(User::from_json).unwrap_or_default();
                let name = s(m, "nick").unwrap_or_else(|| u.name());
                let presence = m.get("presence").map(|p| s(p, "status").unwrap_or_else(|| "offline".into())).unwrap_or_default();
                let status = m.get("presence").map(|p| arr(p, "activities").iter().find(|a| a.get("type").and_then(Value::as_u64) == Some(4)).and_then(|a| s(a, "state")).unwrap_or_default()).unwrap_or_default();
                let info = MemberInfo { id: u.id.clone(), name, avatar: u.avatar_url(), admin: false, presence, status, ..Default::default() };
                if !u.id.is_empty() {
                    self.users.entry(u.id.clone()).or_insert(u);
                }
                Line::Member(info)
            }
            None => Line::Group,
        }
    }

    fn list_op(&mut self, op: &Value) -> Option<Op> {
        let index = op.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
        let range = |i: &str| op.pointer(i).and_then(Value::as_u64).unwrap_or(0) as usize;
        let (from, to) = (range("/range/0"), range("/range/1"));
        let mut item = || self.list_line(op.get("item").unwrap_or(&Value::Null));
        Some(match op.get("op").and_then(Value::as_str)? {
            "SYNC" => Op::Sync { from, to, lines: arr(op, "items").iter().map(|i| self.list_line(i)).collect() },
            "INSERT" => Op::Insert(index, item()),
            "UPDATE" => Op::Update(index, item()),
            "DELETE" => Op::Delete(index),
            "INVALIDATE" => Op::Forget { from, to },
            _ => return None,
        })
    }

    /// Which member list is beside a server's channel (a thread's is its channel's).
    pub fn list_beside(&self, channel: &str) -> Option<people::Key> {
        let (g, c) = self.chan(channel)?;
        let c = c.parent.as_ref().filter(|_| c.is_thread()).and_then(|p| g.channels.iter().find(|x| x.id == *p)).unwrap_or(c);
        self.lists.of(g, c)
    }

    /// How many people a server's channel has, of which `members` are those that came.
    pub fn member_count(&self, channel: &str) -> MemberCount {
        self.list_beside(channel).map(|key| self.lists.count(&key)).unwrap_or_default()
    }

    /// The member list beside a guild channel; a DM's people.
    pub fn members(&self, channel: &str) -> Vec<MemberInfo> {
        if let Some(d) = self.dm(channel) {
            let mut ids = d.recipients.clone();
            ids.push(self.me.id.clone());
            return ids
                .iter()
                .map(|id| {
                    let u = if *id == self.me.id { Some(&self.me) } else { self.users.get(id) };
                    let (presence, status) = self.presence.get(id).cloned().unwrap_or_default();
                    MemberInfo { id: id.clone(), name: self.user_name(id), avatar: u.map(User::avatar_url).unwrap_or_default(), admin: false, presence, status, ..Default::default() }
                })
                .collect();
        }
        match self.list_beside(channel) {
            Some(key) => self.lists.members(&key).cloned().collect(),
            None => Vec::new(),
        }
    }
}

/// One stretch of text outside backticks: each written form (`@name`, `#channel`, `:emoji:`,
/// or an old message's own) that starts a word and ends one becomes its tag.
fn encode_part(text: &str, pairs: &[(String, String)]) -> String {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    'scan: while i < text.len() {
        let here = &text[i..];
        let starts_word = text[..i].chars().next_back().is_none_or(|c| !word(c));
        if starts_word {
            for (w, tag) in pairs {
                let Some(head) = here.get(..w.len()) else { continue };
                // the old message's tags exactly, typed ones in any case
                let same = if w.starts_with(['@', '#', ':']) { head.eq_ignore_ascii_case(w) } else { head == w };
                let ends_word = here[w.len()..].chars().next().is_none_or(|c| !word(c)) || w.ends_with(':');
                if same && ends_word {
                    out.push_str(tag);
                    i += w.len();
                    continue 'scan;
                }
            }
        }
        let c = here.chars().next().unwrap();
        out.push(c);
        i += c.len_utf8();
    }
    out
}

/// What whoever sent the message called it until it had an id.
fn nonce_of(m: &Value) -> Option<String> {
    m.get("nonce").and_then(|n| n.as_str().map(str::to_string).or_else(|| n.as_u64().map(|x| x.to_string())))
}

fn sf_str(id: &str) -> u64 {
    id.parse().unwrap_or(0)
}

/// A custom emoji: (as reactions show it, as the API names it in a reaction's path).
fn custom_emoji(e: &Value) -> Option<(String, String)> {
    let id = e.get("id").and_then(Value::as_str)?;
    let name = s(e, "name")?;
    Some((format!(":{name}:"), format!("{name}:{id}")))
}

/// A custom emoji's picture on the CDN, at the size the client asks for; "" for a Unicode one.
fn emoji_pic(e: &Value) -> String {
    match e.get("id").and_then(Value::as_str) {
        Some(id) if id.bytes().all(|b| b.is_ascii_digit()) => {
            let animated = e.get("animated").and_then(Value::as_bool).unwrap_or(false);
            emoji_url(id, animated)
        }
        _ => String::new(),
    }
}

fn emoji_url(id: &str, animated: bool) -> String {
    if animated { format!("{CDN}/emojis/{id}.webp?size=48&animated=true") } else { format!("{CDN}/emojis/{id}.webp?size=48&quality=lossless") }
}

/// A text of only custom emoji (`<:name:id>`, `<a:name:id>`, spaces between): their pictures,
/// up to the 30 the client draws large; else none.
fn emoji_only(content: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = content.trim();
    while !rest.is_empty() {
        let Some(tag) = rest.strip_prefix('<').and_then(|r| r.split_once('>')) else { return Vec::new() };
        let (inner, after) = tag;
        let (animated, e) = match inner.strip_prefix("a:") {
            Some(e) => (true, e),
            None => match inner.strip_prefix(':') {
                Some(e) => (false, e),
                None => return Vec::new(),
            },
        };
        let Some((_, id)) = e.split_once(':') else { return Vec::new() };
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
            return Vec::new();
        }
        out.push(emoji_url(id, animated));
        rest = after.trim_start();
    }
    if out.len() > 30 { Vec::new() } else { out }
}

fn emoji_key(e: &Value) -> String {
    let name = s(e, "name").unwrap_or_else(|| "?".into());
    if e.get("id").is_some_and(|i| !i.is_null()) { format!(":{name}:") } else { name }
}

fn is_image_name(name: &str) -> bool {
    let n = name.to_lowercase();
    [".png", ".jpg", ".jpeg", ".gif", ".webp"].iter().any(|e| n.ends_with(e))
}

pub fn human_size(bytes: u64) -> String {
    match bytes {
        0 => String::new(),
        b if b < 1024 => format!("{b} B"),
        b if b < 1024 * 1024 => format!("{:.1} KB", b as f64 / 1024.0),
        b if b < 1024 * 1024 * 1024 => format!("{:.1} MB", b as f64 / (1024.0 * 1024.0)),
        b => format!("{:.1} GB", b as f64 / (1024.0 * 1024.0 * 1024.0)),
    }
}

/// The user's server order and folders from `user_settings_proto` (base64 protobuf,
/// PreloadedUserSettings.guild_folders = 14: folders = 1 { guild_ids = 1 packed fixed64,
/// id = 2, name = 3 (StringValue) }). Anything that doesn't add up to the servers we know is
/// dropped, so a wrong guess about the layout only loses the order.
pub fn guild_order(b64: &str, guilds: &[Guild]) -> Vec<OrderItem> {
    use base64::Engine;
    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64.trim()) else { return Vec::new() };
    let known: HashSet<&str> = guilds.iter().map(|g| g.id.as_str()).collect();
    let Some(folders) = pb_fields(&bytes).into_iter().find(|(f, _)| *f == 14).and_then(|(_, v)| v) else { return Vec::new() };
    let mut out = Vec::new();
    for (field, value) in pb_fields(folders) {
        let (1, Some(folder)) = (field, value) else { continue };
        let mut ids: Vec<String> = Vec::new();
        let mut name = String::new();
        let mut has_id = false;
        for (f, v) in pb_fields(folder) {
            match (f, v) {
                (1, Some(packed)) => ids.extend(packed.chunks_exact(8).map(|c| u64::from_le_bytes(c.try_into().unwrap()).to_string())),
                (2, _) => has_id = true,
                (3, Some(sv)) => {
                    if let Some((_, Some(t))) = pb_fields(sv).into_iter().find(|(f, _)| *f == 1) {
                        name = String::from_utf8_lossy(t).into_owned();
                    }
                }
                _ => {}
            }
        }
        ids.retain(|i| known.contains(i.as_str()));
        if ids.is_empty() {
            continue;
        }
        if has_id || ids.len() > 1 {
            out.push(OrderItem::Folder { name, servers: ids });
        } else {
            out.push(OrderItem::Server(ids.remove(0)));
        }
    }
    out
}

/// A protobuf message's fields: (number, bytes for length-delimited ones). Stops at anything
/// it can't read.
fn pb_fields(mut b: &[u8]) -> Vec<(u64, Option<&[u8]>)> {
    fn varint(b: &mut &[u8]) -> Option<u64> {
        let mut v = 0u64;
        for i in 0..10 {
            let (&x, rest) = b.split_first()?;
            *b = rest;
            v |= ((x & 0x7f) as u64) << (7 * i);
            if x & 0x80 == 0 {
                return Some(v);
            }
        }
        None
    }
    let mut out = Vec::new();
    while !b.is_empty() {
        let Some(key) = varint(&mut b) else { break };
        let (field, wire) = (key >> 3, key & 7);
        match wire {
            0 => {
                if varint(&mut b).is_none() {
                    break;
                }
                out.push((field, None));
            }
            1 if b.len() >= 8 => {
                b = &b[8..];
                out.push((field, None));
            }
            2 => {
                let Some(len) = varint(&mut b) else { break };
                let len = len as usize;
                if len > b.len() {
                    break;
                }
                out.push((field, Some(&b[..len])));
                b = &b[len..];
            }
            5 if b.len() >= 4 => {
                b = &b[4..];
                out.push((field, None));
            }
            _ => break,
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A made-up READY in the shape the capabilities give (no real account's data).
    fn ready() -> Value {
        serde_json::from_str(include_str!("../tests/ready.json")).unwrap()
    }

    #[test]
    fn a_dm_starts_with_its_first_message() {
        let mut st = State::from_ready(&ready());
        assert!(!st.dm("400").unwrap().unstarted());
        st.apply("CHANNEL_CREATE", &json!({"id": "410", "type": 1, "recipient_ids": ["202"], "last_message_id": null}));
        assert!(st.dm("410").unwrap().unstarted());
        st.apply("CHANNEL_CREATE", &json!({"id": "411", "type": 3, "recipient_ids": ["201", "202"], "last_message_id": null}));
        assert!(!st.dm("411").unwrap().unstarted());
        // written to from the official app
        st.apply("MESSAGE_CREATE", &json!({"id": "1260000000000000000", "channel_id": "410", "type": 0, "content": "hi",
            "timestamp": "2026-12-20T12:00:00.000000+00:00", "author": {"id": "200", "username": "me"}}));
        assert!(!st.dm("410").unwrap().unstarted());
    }

    #[test]
    fn how_chats_notify_can_be_set_in_zeux() {
        let mut st = State::from_ready(&ready());
        let of = |st: &State, id: &str| st.servers()[0].channels.iter().find(|c| c.id == id).map(|c| (c.muted, c.mentions_only)).unwrap();
        // (general as it is on Discord, memes muted there)
        assert_eq!((of(&st, "110"), of(&st, "111").0), ((false, false), true));
        st.set_notify("110", true, None);
        st.set_notify("111", false, None);
        assert_eq!((of(&st, "110").0, of(&st, "111").0), (true, false));
        // muted here, it's no longer one of those a server is read by, but goes with it
        assert!(st.unread_of(&st.guilds[0]).is_empty());
        assert_eq!(st.all_unread_of("100"), ["110"]);
        // only mentions: heard again, and for those
        st.set_notify("110", false, Some(true));
        assert_eq!(of(&st, "110"), (false, true));
        // as on Discord again: nothing to keep
        st.set_notify("110", false, Some(false));
        st.set_notify("111", true, None);
        assert_eq!(st.own_notify, Default::default());
        // a DM: everything or nothing
        let dm = |st: &State| st.dm_list().iter().find(|d| d.room == "400").map(|d| (d.muted, d.mentions_only)).unwrap();
        st.set_notify("400", true, None);
        assert_eq!(dm(&st), (true, false));
        st.set_notify("400", false, Some(true));
        assert_eq!((dm(&st), st.own_notify.len()), ((false, false), 0));
        // a chat that isn't there
        st.set_notify("999", true, None);
        assert_eq!(st.own_notify.len(), 0);
    }

    #[test]
    fn how_good_a_shared_screen_may_be() {
        let most = |nitro: u64, boosted: u64, room: &str| {
            let mut d = ready();
            d["user"]["premium_type"] = nitro.into();
            let mut st = State::from_ready(&d);
            st.apply("GUILD_UPDATE", &json!({"id": "100", "properties": {"name": "S", "premium_tier": boosted}}));
            // (its other changes leave it as it is, and ours too)
            st.apply("GUILD_UPDATE", &json!({"id": "100", "properties": {"name": "S"}}));
            st.apply("USER_UPDATE", &json!({"id": "200", "username": "me"}));
            st.share_most(room)
        };
        assert_eq!([0, 1, 2, 3].map(|b| most(0, b, "110")), [(720, 30), (720, 60), (1080, 60), (1080, 60)]);
        // (in a DM it's only our own)
        assert_eq!((most(0, 3, "400"), most(3, 0, "400")), ((720, 30), (720, 30)));
        assert_eq!((most(1, 0, "400"), most(2, 0, "110")), ((1080, 60), (2160, 60)));
    }

    #[test]
    fn a_whole_server_can_be_muted() {
        let mut st = State::from_ready(&ready());
        let muted = |st: &State| st.servers()[0].channels.iter().filter(|c| c.kind != ChannelKind::Category).map(|c| (c.id.clone(), c.muted)).collect::<HashMap<_, _>>();
        let before = muted(&st);
        assert!(!before["110"] && before["111"]);
        st.mute_server("100", true);
        assert!(muted(&st).values().all(|m| *m));
        // one that comes later too
        st.apply("CHANNEL_CREATE", &json!({"id": "119", "guild_id": "100", "type": 0, "name": "new"}));
        assert!(muted(&st)["119"]);
        // one of them is heard all the same, until the server is muted again
        st.set_notify("110", false, None);
        assert!(!muted(&st)["110"] && muted(&st)["119"]);
        st.mute_server("100", true);
        assert!(muted(&st)["110"]);
        // heard again: also those that were muted one by one here, but not what Discord mutes
        st.mute_server("100", false);
        st.set_notify("119", true, None);
        st.mute_server("100", false);
        assert_eq!((muted(&st)["119"], muted(&st)["111"]), (false, true));
        // muted on Discord, heard here: that is kept
        st.apply("USER_GUILD_SETTINGS_UPDATE", &json!({"guild_id": "100", "muted": true, "message_notifications": 3, "channel_overrides": []}));
        assert!(muted(&st)["110"]);
        st.mute_server("100", false);
        assert!(!muted(&st)["110"]);
        assert_eq!(st.own_notify[&crate::notify::server("100")].muted, Some(false));
        st.mute_server("100", true);
        assert_eq!(st.own_notify, Default::default());
        st.mute_server("999", true);
        assert_eq!(st.own_notify, Default::default());
    }

    #[test]
    fn ready_to_servers_dms_and_friends() {
        let st = State::from_ready(&ready());
        assert_eq!(st.me.name(), "Tester");
        let servers = st.servers();
        assert_eq!(servers.len(), 1);
        let s = &servers[0];
        assert_eq!(s.name, "Test Server");
        assert!(s.avatar.starts_with("https://cdn.discordapp.com/icons/100/"));
        let names: Vec<&str> = s.channels.iter().map(|c| c.name.as_str()).collect();
        // no category first, text before voice; the hidden channel and the empty category left out
        assert_eq!(names, ["rules", "TEXT", "general", "memes", "VOICE", "Lounge"]);
        assert_eq!(s.channels[s.default_channel].name, "rules");
        let general = s.channels.iter().find(|c| c.name == "general").unwrap();
        assert!(general.unread);
        assert!(st.is_unread("110") && !st.is_unread("111") && st.is_unread("400") && !st.is_unread("401"));
        assert_eq!(st.unread_of(&st.guilds[0]), ["110"]);
        assert_eq!(general.mentions, 2);
        let memes = s.channels.iter().find(|c| c.name == "memes").unwrap();
        assert!(!memes.unread);
        assert!(memes.muted);
        let lounge = s.channels.iter().find(|c| c.name == "Lounge").unwrap();
        assert_eq!(lounge.kind, ChannelKind::Voice);
        assert_eq!(lounge.users.len(), 1);
        assert_eq!(lounge.users[0].name, "Friend One");

        let dms = st.dm_list();
        assert_eq!(dms.len(), 2);
        assert_eq!(dms[0].name, "Friend One");
        assert_eq!(dms[0].unread, 1);
        assert!(dms[0].avatar.contains("/avatars/201/"));
        assert_eq!(dms[1].name, "Group Chat");
        assert!(st.friends.contains("201"));
    }

    #[test]
    fn presences_and_order() {
        let mut st = State::from_ready(&ready());
        st.supplemental(&json!({"merged_presences": {"friends": [{"user_id": "201", "status": "idle", "activities": [{"type": 4, "state": "brb"}]}]}}));
        let dm = &st.dm_list()[0];
        assert_eq!((dm.presence.as_str(), dm.status.as_str()), ("idle", "brb"));
    }

    #[test]
    fn a_server_off_screen_is_summed_up() {
        let mut st = State::from_ready(&ready());
        let find = |st: &State, name: &str| st.servers()[0].channels.iter().find(|c| c.name == name).cloned().unwrap();
        st.apply("MESSAGE_ACK", &json!({"channel_id": "110", "message_id": "1300000000000000000", "mention_count": 0}));
        assert!(!find(&st, "general").unread);
        let lounge = find(&st, "Lounge").id;
        // one came into the call, the one who was there left, and there's something new to read
        let c = st.apply("PASSIVE_UPDATE_V2", &json!({"guild_id": "100",
            "updated_channels": [{"id": "110", "last_message_id": "1310000000000000000", "last_pin_timestamp": null}],
            "updated_members": [{"user": {"id": "203", "username": "three"}, "nick": "Three!", "roles": []}],
            "updated_voice_states": [{"channel_id": lounge, "user_id": "203", "self_mute": true, "mute": false, "deaf": false, "suppress": false, "session_id": "x"}],
            "removed_voice_states": ["201"]}));
        assert!(c.sidebar);
        let general = find(&st, "general");
        assert!(general.unread && general.mentions == 0);
        let there: Vec<(String, bool)> = find(&st, "Lounge").users.iter().map(|u| (u.name.clone(), u.muted)).collect();
        assert_eq!(there, [("Three!".to_string(), true)]);
        // another server's, and one that says nothing: no harm
        st.apply("PASSIVE_UPDATE_V2", &json!({"guild_id": "999", "updated_channels": [], "updated_voice_states": [{"channel_id": "1", "user_id": "2"}]}));
        st.apply("PASSIVE_UPDATE_V2", &json!({"guild_id": "100"}));
        assert_eq!(find(&st, "Lounge").users.len(), 1);
    }

    #[test]
    fn many_come_and_go_at_once() {
        let mut st = State::from_ready(&ready());
        let users = |st: &State| st.servers()[0].channels.iter().find(|c| c.name == "Lounge").unwrap().users.iter().map(|u| u.name.clone()).collect::<Vec<_>>();
        let lounge = st.servers()[0].channels.iter().find(|c| c.name == "Lounge").unwrap().id.clone();
        let c = st.apply("VOICE_STATE_UPDATE_BATCH", &json!({"voice_states": [
            {"guild_id": "100", "channel_id": null, "user_id": "201"},
            {"guild_id": "100", "channel_id": lounge, "user_id": "202", "member": {"nick": "Two", "user": {"id": "202", "username": "two"}}}]}));
        assert!(c.sidebar);
        assert_eq!(users(&st), ["Two"]);
        assert!(!st.apply("VOICE_STATE_UPDATE", &json!({"guild_id": "999", "channel_id": "1", "user_id": "202"})).sidebar);
        assert_eq!(users(&st), ["Two"]);
    }

    #[test]
    fn who_is_in_a_dms_call() {
        let mut st = State::from_ready(&ready());
        let names = |v: Vec<VoiceUserInfo>| v.into_iter().map(|u| u.name).collect::<Vec<_>>();
        let of = |st: &State, room: &str| names(st.dm_list().into_iter().find(|d| d.room == room).unwrap().call);
        let rings = |st: &State| names(st.dm_list().into_iter().find(|d| d.room == "400").unwrap().calls);
        // we call: it rings there, until it's taken or it isn't
        assert!(st.apply("CALL_CREATE", &json!({"channel_id": "400", "ringing": ["201"], "voice_states": []})).sidebar);
        assert_eq!((of(&st, "400"), rings(&st)), (vec![], vec!["Friend One".to_string()]));
        assert!(!st.apply("CALL_UPDATE", &json!({"channel_id": "400", "ringing": ["201"]})).sidebar);
        assert!(st.apply("CALL_UPDATE", &json!({"channel_id": "400", "ringing": []})).sidebar);
        assert!(rings(&st).is_empty());
        st.apply("CALL_UPDATE", &json!({"channel_id": "400", "ringing": ["201"]}));
        assert!(st.apply("CALL_DELETE", &json!({"channel_id": "400"})).sidebar);
        assert!(rings(&st).is_empty());
        // somebody calls us: we aren't one of those it's shown to ring
        assert!(st.apply("CALL_CREATE", &json!({"channel_id": "400", "ringing": ["200"], "voice_states": [{"channel_id": "400", "user_id": "201"}]})).sidebar);
        assert_eq!((of(&st, "400"), of(&st, "401"), rings(&st)), (vec!["Friend One".to_string()], vec![], vec![]));
        // we aren't one of the others, and the same once more is nothing new
        st.apply("VOICE_STATE_UPDATE", &json!({"guild_id": null, "channel_id": "400", "user_id": "200"}));
        assert!(!st.apply("VOICE_STATE_UPDATE", &json!({"channel_id": "400", "user_id": "201"})).sidebar);
        assert_eq!(of(&st, "400"), ["Friend One"]);
        assert!(st.apply("VOICE_STATE_UPDATE", &json!({"channel_id": null, "user_id": "201"})).sidebar);
        assert!(of(&st, "400").is_empty());
        st.apply("VOICE_STATE_UPDATE", &json!({"channel_id": "400", "user_id": "201"}));
        assert!(st.apply("CALL_DELETE", &json!({"channel_id": "400"})).sidebar);
        assert!(st.dm_voice.is_empty());
    }

    #[test]
    fn a_group_gains_and_loses_people() {
        let mut st = State::from_ready(&ready());
        st.apply("CHANNEL_CREATE", &json!({"id": "411", "type": 3, "recipient_ids": ["201"], "last_message_id": null}));
        let name = |st: &State| st.dm_list().into_iter().find(|d| d.room == "411").unwrap().name;
        assert_eq!(name(&st), "Friend One");
        st.apply("CHANNEL_RECIPIENT_ADD", &json!({"channel_id": "411", "user": {"id": "204", "username": "four", "global_name": "Four"}}));
        st.apply("CHANNEL_RECIPIENT_ADD", &json!({"channel_id": "411", "user": {"id": "204", "username": "four", "global_name": "Four"}}));
        st.apply("CHANNEL_RECIPIENT_ADD", &json!({"channel_id": "411", "user": {"id": "200", "username": "tester"}}));
        assert_eq!(name(&st), "Friend One, Four");
        st.apply("CHANNEL_RECIPIENT_REMOVE", &json!({"channel_id": "411", "user": {"id": "201", "username": "friend1"}}));
        assert_eq!(name(&st), "Four");
        // (one that isn't there)
        assert!(!st.apply("CHANNEL_RECIPIENT_REMOVE", &json!({"channel_id": "9", "user": {"id": "201"}})).sidebar);
    }

    #[test]
    fn all_presences_at_once() {
        let mut st = State::from_ready(&ready());
        st.apply("PRESENCES_REPLACE", &json!([{"user": {"id": "201"}, "status": "dnd", "activities": []}]));
        assert_eq!(st.dm_list()[0].presence, "dnd");
    }

    #[test]
    fn a_forum_shows_its_posts() {
        let mut st = State::from_ready(&ready());
        let forum = json!({"id": "140", "guild_id": "100", "type": 15, "name": "help", "position": 7, "parent_id": "120"});
        st.guilds[0].channels.push(Chan::from_json(&forum));
        let post = |id: &str, count: u32, archived: bool| json!({"id": id, "guild_id": "100", "parent_id": "140", "owner_id": "201", "type": 11,
            "name": format!("post {id}"), "message_count": count, "last_message_id": id, "thread_metadata": {"archived": archived, "locked": false}});
        let first = |id: &str, text: &str| json!({"id": id, "channel_id": id, "type": 0, "content": text, "timestamp": "2026-12-20T12:00:00+00:00",
            "author": {"id": "201", "username": "friend1", "global_name": "Friend One"}, "attachments": [], "embeds": [], "mentions": []});
        let rows = |st: &mut State| {
            assert!(st.lay_out_posts("140"));
            st.timelines["140"].msgs.iter().map(|m| (m.info.id.clone(), m.info.text.clone(), m.info.thread_count)).collect::<Vec<_>>()
        };
        assert!(!st.lay_out_posts("110"), "no forum");
        assert!(rows(&mut st).is_empty());
        // (the channels' own list doesn't grow)
        let listed = st.servers()[0].channels.len();
        let (a, b, c) = ("1250000000000000000", "1251000000000000000", "1252000000000000000");
        assert!(st.apply("THREAD_LIST_SYNC", &json!({"guild_id": "100", "threads": [post(b, 2, false)]})).posts);
        assert_eq!(rows(&mut st), [(b.to_string(), format!("## post {b}"), 2)]);
        // what the page was answered: an archived one too, and first messages; in the order they were written
        st.note_posts("140", &json!({"threads": [post(a, 5, true)], "members": [], "has_more": false, "first_messages": [first(a, "how do I …?")]}));
        st.note_posts("140", &json!({"threads": {b: {"owner": {"user": {"id": "201", "username": "friend1"}}, "first_message": first(b, "**it** breaks")}, c: {"owner": null, "first_message": null}}}));
        assert_eq!(rows(&mut st), [(a.to_string(), format!("## post {a}\nhow do I …?"), 5), (b.to_string(), format!("## post {b}\n**it** breaks"), 2)]);
        assert_eq!(st.servers()[0].channels.len(), listed);
        // connected anew: what isn't told again is still there
        let mut again = State::from_ready(&ready());
        again.guilds[0].channels.push(Chan::from_json(&forum));
        again.keep_posts(st);
        st = again;
        assert_eq!(rows(&mut st), [(a.to_string(), format!("## post {a}\nhow do I …?"), 5)]);
        st.apply("THREAD_LIST_SYNC", &json!({"guild_id": "100", "threads": [post(b, 2, false)]}));
        // a new one: its first message is no answer, the next one is
        assert!(st.apply("THREAD_CREATE", &post(c, 0, false)).posts);
        assert!(st.apply("MESSAGE_CREATE", &first(c, "me too")).posts);
        assert_eq!(rows(&mut st)[2], (c.to_string(), format!("## post {c}\nme too"), 0));
        let mut answer = first("1253000000000000000", "same here");
        answer["channel_id"] = json!(c);
        assert_eq!(st.apply("MESSAGE_CREATE", &answer).timeline.as_deref(), Some("140"));
        assert_eq!(st.timelines["140"].msgs[2].info.thread_count, 1);
        assert_eq!(rows(&mut st)[2].2, 1);
        // edited, deleted, and then the whole post
        assert!(st.apply("MESSAGE_UPDATE", &first(c, "me too!")).posts);
        assert_eq!(rows(&mut st)[2].1, format!("## post {c}\nme too!"));
        assert!(st.apply("MESSAGE_DELETE", &json!({"id": c, "channel_id": c, "guild_id": "100"})).posts);
        assert_eq!(rows(&mut st)[2].1, format!("## post {c}"));
        assert!(st.apply("THREAD_DELETE", &json!({"id": c, "guild_id": "100", "parent_id": "140", "type": 11})).posts);
        assert_eq!(rows(&mut st).len(), 2);
    }

    #[test]
    fn threads_are_channels_of_their_own() {
        let mut st = State::from_ready(&ready());
        let t = |id: &str, parent: &str, last: &str| json!({"id": id, "type": 11, "guild_id": "100", "parent_id": parent, "owner_id": "201",
            "name": format!("thread {id}"), "message_count": 3, "last_message_id": last, "thread_metadata": {"archived": false, "locked": false}});
        st.apply("THREAD_CREATE", &t("1250000000000000000", "110", "1260000000000000000"));
        st.apply("THREAD_CREATE", &t("1251000000000000000", "110", "1270000000000000000"));
        st.apply("THREAD_CREATE", &t("1252000000000000000", "112", "1270000000000000000"));
        // not in the sidebar, the latest first, only the channel's
        assert!(st.servers()[0].channels.iter().all(|c| !c.name.starts_with("thread")));
        let ids: Vec<&str> = st.threads_of("110").iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["1251000000000000000", "1250000000000000000"]);
        // a thread in a channel you can't see stays hidden; permissions are the channel's
        assert!(st.threads_of("112").is_empty());
        assert_eq!(st.perms("1250000000000000000"), st.perms("110"));
        assert_eq!(st.send_perm("1250000000000000000"), SEND_MESSAGES_IN_THREADS);
        assert_eq!(st.send_perm("110"), SEND_MESSAGES);
        let row = st.thread_row(st.threads_of("110")[0]);
        assert_eq!((row.text.as_str(), row.thread_count), ("thread 1251000000000000000", 3));
        // a message in a thread counts, and its first message (in the channel) shows it
        st.timelines.insert("110".into(), Timeline::default());
        st.apply("MESSAGE_CREATE", &json!({"id": "1250000000000000000", "channel_id": "110", "guild_id": "100", "type": 0, "content": "start",
            "author": {"id": "201", "username": "friend1"}, "thread": t("1250000000000000000", "110", "1260000000000000000")}));
        let c = st.apply("MESSAGE_CREATE", &json!({"id": "1280000000000000000", "channel_id": "1250000000000000000", "guild_id": "100", "type": 0,
            "content": "reply", "author": {"id": "202", "username": "friend2"}}));
        assert_eq!(c.timeline.as_deref(), Some("110"));
        assert_eq!(st.timelines["110"].msgs[0].info.thread_count, 4);
        assert_eq!(st.chan("1250000000000000000").unwrap().1.count, 4);
        // (the same one again: once is enough)
        st.apply("MESSAGE_CREATE", &json!({"id": "1280000000000000000", "channel_id": "1250000000000000000", "guild_id": "100", "type": 0,
            "content": "reply", "author": {"id": "202", "username": "friend2"}}));
        assert_eq!((st.chan("1250000000000000000").unwrap().1.count, st.heard["1250000000000000000"].len()), (4, 1));
        // what's done to the message it started from is done in the channel
        assert_eq!(st.home_of("1250000000000000000", "1250000000000000000"), "110");
        assert_eq!(st.home_of("1250000000000000000", "1280000000000000000"), "1250000000000000000");
        assert_eq!(st.home_of("110", "1250000000000000000"), "110");
        // a sync of the channel's active threads: the one missing was archived
        st.apply("THREAD_LIST_SYNC", &json!({"guild_id": "100", "channel_ids": ["110"], "threads": [t("1250000000000000000", "110", "1280000000000000000")]}));
        assert_eq!(st.threads_of("110").len(), 1);
        st.apply("THREAD_DELETE", &json!({"id": "1250000000000000000", "guild_id": "100", "parent_id": "110", "type": 11}));
        assert!(st.threads_of("110").is_empty());
        // a thread's first message shows the message it started from
        let starter = json!({"id": "1290000000000000000", "channel_id": "1251000000000000000", "guild_id": "100", "type": 21, "content": "",
            "author": {"id": "201", "username": "friend1"},
            "referenced_message": {"id": "1251000000000000000", "channel_id": "110", "type": 0, "content": "the start", "author": {"id": "201", "username": "friend1"}}});
        let m = st.message(&starter);
        assert_eq!((m.info.id.as_str(), m.info.text.as_str()), ("1251000000000000000", "the start"));
    }

    #[test]
    fn permissions_follow_overwrites() {
        let st = State::from_ready(&ready());
        let g = &st.guilds[0];
        let secret = g.channels.iter().find(|c| c.name == "secret").unwrap();
        assert!(!g.can_view("200", secret));
        let mut owner = g.clone();
        owner.owner = "200".into();
        assert!(owner.can_view("200", secret));
        let mut modded = g.clone();
        modded.my_roles.push("301".into());
        assert!(modded.can_view("200", secret));
    }

    #[test]
    fn friends_without_a_dm() {
        let mut st = State::from_ready(&ready());
        // 201 has a DM, 202 asked to be a friend
        assert_eq!(st.friends_without_dm(), vec![]);
        st.apply("RELATIONSHIP_ADD", &json!({"id": "203", "type": 1, "user": {"id": "203", "username": "three", "global_name": "Three"}}));
        st.apply("RELATIONSHIP_ADD", &json!({"id": "202", "type": 1}));
        let v = st.friends_without_dm();
        assert_eq!(v.iter().map(|f| (f.name.as_str(), f.presence.as_str())).collect::<Vec<_>>(), [("Three", "offline"), ("two", "offline")]);
        st.apply("CHANNEL_CREATE", &json!({"id": "412", "type": 1, "recipient_ids": ["203"], "last_message_id": null}));
        st.apply("RELATIONSHIP_REMOVE", &json!({"id": "202", "type": 1}));
        assert_eq!(st.friends_without_dm(), vec![]);
    }

    #[test]
    fn slow_mode_and_timeouts() {
        let mut st = State::from_ready(&ready());
        // @everyone may write
        st.guilds[0].roles.get_mut("100").unwrap().perms |= SEND_MESSAGES;
        let id = 1_300_000_000_000_000_000u64;
        let at = ts_of(id);
        let mine = json!({"id": id.to_string(), "channel_id": "110", "guild_id": "100", "type": 0, "content": "hi", "author": {"id": "200", "username": "tester"}});
        st.apply("MESSAGE_CREATE", &mine);
        assert_eq!(st.slow_left("110", at), None);
        let chan = json!({"id": "110", "guild_id": "100", "type": 0, "name": "general", "parent_id": "120", "rate_limit_per_user": 60});
        st.apply("CHANNEL_UPDATE", &chan);
        assert_eq!(st.slow_left("110", at + 10_000), Some(51));
        assert_eq!(st.slow_left("110", at + 61_000), None);
        assert_eq!(st.slow_left("111", at), None);
        assert_eq!(st.slow_left("400", at), None);
        // one still on its way counts, a failed one doesn't
        st.timelines.insert("110".into(), Timeline::default());
        let nonce = (id + (100_000u64 << 22)).to_string();
        st.pending("110", &nonce, "again", "", None);
        assert_eq!(st.slow_left("110", at + 100_000), Some(61));
        st.failed("110", &nonce);
        assert_eq!(st.slow_left("110", at + 100_000), None);
        // someone who may skip it
        st.guilds[0].roles.get_mut("100").unwrap().perms |= BYPASS_SLOWMODE;
        assert_eq!(st.slow_left("110", at), None);

        assert_eq!(st.timeout_left("110"), None);
        assert!(st.perms("110") & SEND_MESSAGES != 0);
        let until = |days: i64| (chrono::Utc::now() + chrono::Duration::days(days)).to_rfc3339();
        st.apply("GUILD_MEMBER_UPDATE", &json!({"guild_id": "100", "user": {"id": "200"}, "roles": [], "communication_disabled_until": until(1)}));
        assert!(st.timeout_left("110").is_some_and(|s| s > 86_000));
        assert_eq!(st.perms("110") & (SEND_MESSAGES | VIEW_CHANNEL), VIEW_CHANNEL);
        st.apply("GUILD_MEMBER_UPDATE", &json!({"guild_id": "100", "user": {"id": "200"}, "roles": [], "communication_disabled_until": until(-1)}));
        assert_eq!(st.timeout_left("110"), None);
        assert!(st.perms("110") & SEND_MESSAGES != 0);
    }

    #[test]
    fn messages_and_events() {
        let mut st = State::from_ready(&ready());
        st.timelines.insert("110".into(), Timeline::default());
        let m = json!({"id": "1300000000000000000", "channel_id": "110", "guild_id": "100", "type": 0,
            "content": "hi <@200> see <#111> <:wave:55> <t:1700000000:R>",
            "author": {"id": "201", "username": "friend1", "global_name": "Friend One", "avatar": null},
            "member": {"nick": "F1"},
            "mentions": [{"id": "200", "username": "tester", "global_name": "Tester"}],
            "attachments": [{"id": "9", "filename": "cat.png", "size": 2_500_000, "content_type": "image/png", "width": 800, "height": 600,
                "url": "https://cdn.discordapp.com/attachments/1/2/cat.png?ex=1", "proxy_url": "https://media.discordapp.net/attachments/1/2/cat.png?ex=1"}],
            "reactions": [{"emoji": {"id": null, "name": "👍"}, "count": 2, "me": true}],
            "edited_timestamp": null});
        let c = st.apply("MESSAGE_CREATE", &m);
        assert_eq!(c.timeline.as_deref(), Some("110"));
        let info = &st.timelines["110"].msgs[0].info;
        assert_eq!(info.sender, "F1");
        assert!(info.text.starts_with("hi @Tester see #memes :wave: "), "{}", info.text);
        assert!(info.mentions_me);
        assert_eq!(info.file_size, "2.4 MB");
        assert_eq!(info.media.as_ref().unwrap().kind, MediaKind::Image);
        assert_eq!(info.reactions[0].count, 2);
        assert_eq!(st.read["110"].mentions, 3);
        // the lists say it, for the notification
        let line = |st: &State| st.servers()[0].channels.iter().find(|c| c.id == "110").map(|c| (c.preview.clone(), c.last_event.clone())).unwrap();
        assert!(line(&st).0.starts_with("F1: hi @Tester see #memes") && line(&st).1 == "1300000000000000000");
        st.apply("CHANNEL_CREATE", &json!({"id": "410", "type": 1, "recipient_ids": ["202"], "last_message_id": null}));
        st.apply("MESSAGE_CREATE", &json!({"id": "1300000000000000001", "channel_id": "410", "type": 0, "content": "psst", "author": {"id": "202", "username": "friend2"}}));
        let dm = st.dm_list().into_iter().find(|d| d.room == "410").unwrap();
        assert_eq!((dm.preview.as_str(), dm.last_event.as_str()), ("psst", "1300000000000000001"));
        st.apply("MESSAGE_REACTION_ADD", &json!({"channel_id": "110", "message_id": "1300000000000000000", "user_id": "202", "emoji": {"id": null, "name": "👍"}}));
        assert_eq!(st.timelines["110"].msgs[0].info.reactions[0].count, 3);
        st.apply("MESSAGE_ACK", &json!({"channel_id": "110", "message_id": "1300000000000000000", "mention_count": 0}));
        assert!(!st.servers()[0].channels.iter().find(|c| c.id == "110").unwrap().unread);
        st.apply("MESSAGE_DELETE", &json!({"channel_id": "110", "id": "1300000000000000000"}));
        assert!(st.timelines["110"].msgs.is_empty());
    }

    #[test]
    fn typed_mentions_channels_and_emoji() {
        let mut st = State::from_ready(&ready());
        st.guilds[0].emojis = vec![
            GuildEmoji { id: "55".into(), name: "wave".into(), available: true, ..Default::default() },
            GuildEmoji { id: "56".into(), name: "dance".into(), animated: true, available: true, ..Default::default() },
        ];
        st.timelines.insert("110".into(), Timeline::default());
        let m = json!({"id": "1300000000000000000", "channel_id": "110", "guild_id": "100", "type": 0, "content": "yo",
            "author": {"id": "201", "username": "friend1", "global_name": "Friend One", "avatar": null}, "member": {"nick": "F1"}});
        st.apply("MESSAGE_CREATE", &m);
        let e = |t: &str| st.encode("110", t, "");
        assert_eq!(e("@friend1 and @F1, @Friend One: see #memes :wave:"), "<@201> and <@201>, <@201>: see <#111> <:wave:55>");
        // animated emoji need Nitro; @everyone, mail addresses, code and unknown names stay
        assert_eq!(e(":dance: @everyone a@friend1 `@friend1` @nobody #nowhere"), ":dance: @everyone a@friend1 `@friend1` @nobody #nowhere");
        // the longest name wins, and a name must end where the word does
        assert_eq!(e("@friend1x @Friend Ones @Friend One."), "@friend1x @Friend Ones <@201>.");
        // an edit puts the old message's tags back where they're still written out
        let raw = "hi <@&301> at <t:1700000000:R>";
        let written = st.render(raw, Some(&st.guilds[0]), &HashMap::new());
        assert_eq!(st.encode("110", &format!("{written}!"), raw), format!("{raw}!"));
    }

    #[test]
    fn roles_and_everyone_by_permission() {
        let mut st = State::from_ready(&ready());
        let names = |st: &State| st.mention_groups("110").into_iter().map(|g| g.name).collect::<Vec<_>>();
        // without Mention Everyone: only a mentionable role, as `<@&id>`
        assert!(names(&st).is_empty());
        assert_eq!(st.encode("110", "@Mods hi", ""), "@Mods hi");
        st.guilds[0].roles.get_mut("301").unwrap().mentionable = true;
        assert_eq!(names(&st), ["Mods"]);
        assert_eq!(st.encode("110", "@Mods hi", ""), "<@&301> hi");
        // with it: @everyone and @here too (sent as written), and every role
        st.guilds[0].roles.get_mut("301").unwrap().mentionable = false;
        st.guilds[0].roles.get_mut("100").unwrap().perms |= MENTION_EVERYONE;
        assert_eq!(names(&st), ["everyone", "here", "Mods"]);
        assert_eq!(st.encode("110", "@everyone @Mods", ""), "@everyone <@&301>");
        // none in a DM
        assert!(st.mention_groups(&st.dms[0].id.clone()).is_empty());
    }

    #[test]
    fn our_messages_while_sending() {
        let mut st = State::from_ready(&ready());
        st.timelines.insert("110".into(), Timeline::default());
        assert!(st.pending("110", "1300000000000000001", "hello", "", None));
        assert!(st.timelines["110"].msgs[0].info.pending);
        // Discord's copy, with our nonce, takes its place
        let me = st.me.id.clone();
        let m = json!({"id": "1300000000000000005", "channel_id": "110", "guild_id": "100", "type": 0, "content": "hello", "nonce": "1300000000000000001",
            "author": {"id": me, "username": "tester", "avatar": null}, "edited_timestamp": null});
        st.apply("MESSAGE_CREATE", &m);
        let msgs = &st.timelines["110"].msgs;
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].info.id, "1300000000000000005");
        assert!(!msgs[0].info.pending && msgs[0].info.own);
        // a failed one stays, marked
        st.pending("110", "1300000000000000009", "again", "", None);
        assert!(st.failed("110", "1300000000000000009"));
        assert!(st.timelines["110"].msgs[1].info.failed);
        assert!(st.again("110", "1300000000000000009") && !st.again("110", "1300000000000000009"));
        assert!(st.timelines["110"].msgs[1].info.pending && st.failed("110", "1300000000000000009"));
        assert!(!st.forget_sending("110", "1300000000000000005"));
        // the channel's messages again: what never went, or is on its way, is still there
        st.pending("110", "1300000000000000020", "on its way", "", None);
        let theirs = json!({"id": "1300000000000000012", "channel_id": "110", "type": 0, "content": "hi", "author": {"id": "202", "username": "two"}});
        st.add_page("110", &[theirs, m.clone()], false, false);
        let ids: Vec<&str> = st.timelines["110"].msgs.iter().map(|m| m.info.id.as_str()).collect();
        assert_eq!(ids, ["1300000000000000005", "1300000000000000009", "1300000000000000012", "1300000000000000020"]);
        // so is one that came after Discord put the page together
        st.add_page("110", &[m.clone()], false, false);
        let ids: Vec<&str> = st.timelines["110"].msgs.iter().map(|m| m.info.id.as_str()).collect();
        assert_eq!(ids, ["1300000000000000005", "1300000000000000009", "1300000000000000012", "1300000000000000020"]);
        // from another connection: only what never went, and what came since, stays beside Discord's page
        let mut later = State::from_ready(&ready());
        later.keep_chats(std::mem::take(&mut st.timelines));
        later.keep_chats([("999".to_string(), Timeline::default())].into());
        assert!(later.timelines.len() == 1 && later.timelines["110"].before == 1300000000000000012);
        let new = json!({"id": "1300000000000000030", "channel_id": "110", "guild_id": "100", "type": 0, "content": "new", "author": {"id": "202", "username": "two"}});
        later.apply("MESSAGE_CREATE", &new);
        later.add_page("110", &[m.clone()], false, false);
        let ids: Vec<&str> = later.timelines["110"].msgs.iter().map(|m| m.info.id.as_str()).collect();
        assert_eq!(ids, ["1300000000000000005", "1300000000000000009", "1300000000000000020", "1300000000000000030"]);
        let mut st = later;
        // custom emoji seen on reactions can be named for the API
        st.apply("MESSAGE_REACTION_ADD", &json!({"channel_id": "110", "message_id": "1300000000000000005", "user_id": "202", "emoji": {"id": "77", "name": "blob"}}));
        assert_eq!(st.emoji_ids[":blob:"], "blob:77");
    }

    #[test]
    fn link_cards_from_embeds() {
        let mut st = State::from_ready(&ready());
        st.timelines.insert("110".into(), Timeline::default());
        // the message first, with no card yet: Discord unfurls the link a moment later
        let m = json!({"id": "1300000000000000007", "channel_id": "110", "guild_id": "100", "type": 0, "content": "look https://youtu.be/abc",
            "author": {"id": "202", "username": "two", "avatar": null}, "edited_timestamp": null, "embeds": []});
        st.apply("MESSAGE_CREATE", &m);
        assert_eq!(st.timelines["110"].msgs[0].info.link, "https://youtu.be/abc");
        assert!(st.embeds.is_empty());
        // the card, in a MESSAGE_UPDATE with no author; under Discord's address and the text's
        let up = json!({"id": "1300000000000000007", "channel_id": "110", "guild_id": "100", "embeds": [{
            "type": "video", "url": "https://www.youtube.com/watch?v=abc", "title": "A video", "description": "  About it  ",
            "provider": {"name": "YouTube"},
            "thumbnail": {"url": "https://i.ytimg.com/vi/abc/hq.jpg", "proxy_url": "https://images-ext-1.discordapp.net/external/x/https/i.ytimg.com/vi/abc/hq.jpg", "width": 480, "height": 360}}]});
        let c = st.apply("MESSAGE_UPDATE", &up);
        assert_eq!(c.embeds, ["https://www.youtube.com/watch?v=abc", "https://youtu.be/abc"]);
        let card = &st.embeds["https://youtu.be/abc"];
        assert_eq!((card.site.as_str(), card.title.as_str(), card.description.as_str()), ("YouTube", "A video", "About it"));
        assert_eq!(card.image, Some(("https://images-ext-1.discordapp.net/external/x/https/i.ytimg.com/vi/abc/hq.jpg".into(), 480, 360)));
        // the message itself is unchanged
        assert_eq!(st.timelines["110"].msgs[0].info.text, "look https://youtu.be/abc");
        // a picture from anywhere but Discord's proxy isn't taken; a bot's embed without an
        // address makes no card; the site falls back to the host
        let cards = embeds_of(&json!({"embeds": [
            {"url": "https://example.com/a", "title": "T", "thumbnail": {"proxy_url": "https://evil.example/x.png"}},
            {"title": "Bot", "description": "no url"}]}), &[]);
        assert_eq!(cards.len(), 1);
        assert_eq!((cards[0].1.site.as_str(), cards[0].1.image.is_none()), ("example.com", true));
    }

    #[test]
    fn gifs_move() {
        let pic = |url: &str, flags: u32| json!({"url": url, "proxy_url": format!("https://images-ext-1.discordapp.net/external/x/{}", url.replace("://", "/")), "width": 498, "height": 387, "flags": flags});
        let of = |kind: &str, url: &str, thumbnail: Value, video: &str| {
            let e = json!({"embeds": [{"type": kind, "url": url, "thumbnail": thumbnail, "video": {"url": video}}]});
            embeds_of(&e, &[]).remove(0).1
        };
        // Tenor's own GIF first, then what Discord has of it
        let c = of("gifv", "https://tenor.com/view/hello-gif-1", pic("https://media.tenor.com/xt7EN1zO8C4AAAAe/hello.png", 0), "https://media.tenor.com/xt7EN1zO8C4AAAPo/hello.mp4");
        assert!(c.bare);
        assert_eq!(c.moves, ["https://media1.tenor.com/m/xt7EN1zO8C4AAAAC/hello.gif", "https://images-ext-1.discordapp.net/external/x/https/media.tenor.com/xt7EN1zO8C4AAAAe/hello.png"]);
        // Klipy's: only what Discord has
        let c = of("gifv", "https://klipy.com/gifs/x", pic("https://static.klipy.com/ii/a/b.webp", 0), "https://static.klipy.com/ii/a/c.mp4");
        assert_eq!((c.bare, c.moves), (true, vec!["https://images-ext-1.discordapp.net/external/x/https/static.klipy.com/ii/a/b.webp".to_string()]));
        // a link to a picture: only one that may move
        assert_eq!(of("image", "https://example.com/a.gif?x=1", pic("https://example.com/a.gif?x=1", 0), "").moves.len(), 1);
        assert_eq!(of("image", "https://example.com/a.webp", pic("https://example.com/a.webp", 32), "").moves.len(), 1);
        let c = of("image", "https://example.com/a.png", pic("https://example.com/a.png", 0), "");
        assert!(c.bare && c.moves.is_empty());
        // an article with a picture keeps its card
        assert!(!of("article", "https://example.com/a", pic("https://example.com/a.png", 0), "").bare);
    }

    #[test]
    fn gifs_found() {
        let found = gifs_of(&json!([
            {"id": "1", "title": "Hello", "url": "https://tenor.com/view/hello-gif-1", "src": "https://media.tenor.com/xt7EN1zO8C4AAAPo/hello.mp4", "gif_src": "https://media.tenor.com/xt7EN1zO8C4AAAAC/hello.gif", "width": 498, "height": 387, "preview": "https://media.tenor.com/xt7EN1zO8C4AAAAe/hello.png"},
            {"id": "2", "url": "https://klipy.com/gifs/x", "src": "//static.klipy.com/ii/a/c.webp", "width": 100, "height": 100},
            {"id": "3", "url": "https://example.com/x", "gif_src": "https://evil.example/x.gif"},
            {"id": "4", "url": "javascript:x"}]));
        let short: Vec<_> = found.iter().map(|(g, from)| (g.url.as_str(), g.width, from.len())).collect();
        assert_eq!(short, [("https://tenor.com/view/hello-gif-1", 498, 3), ("https://klipy.com/gifs/x", 100, 1), ("https://example.com/x", 0, 0)]);
        assert_eq!(found[1].1, ["https://static.klipy.com/ii/a/c.webp"]);
        assert_eq!(gifs_of(&json!({"gifs": [{"url": "https://klipy.com/gifs/x"}]})).len(), 1);
        assert!(gifs_of(&Value::Null).is_empty());
    }

    #[test]
    fn member_list_ops() {
        let mut st = State::from_ready(&ready());
        st.apply("GUILD_MEMBER_LIST_UPDATE", &json!({"guild_id": "100", "id": "everyone", "ops": [
            {"op": "SYNC", "range": [0, 99], "items": [{"group": {"id": "online", "count": 1}}, {"member": {"user": {"id": "201", "username": "friend1"}, "nick": "F1", "presence": {"status": "online"}}}]},
            {"op": "INSERT", "index": 2, "item": {"member": {"user": {"id": "202", "username": "two"}, "presence": {"status": "idle"}}}}
        ]}));
        let m = st.members("110");
        assert_eq!(m.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["F1", "two"]);
        assert_eq!(st.members("400").len(), 2);
        // another server's list has its own events, also while this one is on screen
        let c = st.apply("GUILD_MEMBER_LIST_UPDATE", &json!({"guild_id": "900", "id": "everyone", "ops": [{"op": "SYNC", "range": [0, 99], "items": [{"member": {"user": {"id": "203", "username": "three"}}}]}]}));
        assert_eq!((c.members, st.members("110").len()), (Some(("900".into(), "everyone".into())), 2));
    }

    #[test]
    fn folders_from_proto() {
        // guild_folders (14) { folders (1) { guild_ids (1) [100] }, folders { guild_ids [100], id (2) {1}, name (3) {"F"} } }
        let ids = 100u64.to_le_bytes();
        let mut f1 = vec![0x0a, 8];
        f1.extend(ids);
        let mut f2 = f1.clone();
        f2.extend([0x12, 2, 0x08, 1, 0x1a, 3, 0x0a, 1, b'F']);
        let mut folders = vec![0x0a, f1.len() as u8];
        folders.extend(&f1);
        folders.push(0x0a);
        folders.push(f2.len() as u8);
        folders.extend(&f2);
        let mut top = vec![0x72, folders.len() as u8];
        top.extend(&folders);
        use base64::Engine;
        let b64 = base64::engine::general_purpose::STANDARD.encode(&top);
        let st = State::from_ready(&ready());
        let order = guild_order(&b64, &st.guilds);
        assert_eq!(order, vec![OrderItem::Server("100".into()), OrderItem::Folder { name: "F".into(), servers: vec!["100".into()] }]);
        assert!(guild_order("bm90IGEgcHJvdG8=", &st.guilds).is_empty());
    }

    #[test]
    fn custom_emoji_pictures() {
        assert_eq!(emoji_only(" <:wave:55> <a:dance:56>"), vec![format!("{CDN}/emojis/55.webp?size=48&quality=lossless"), format!("{CDN}/emojis/56.webp?size=48&animated=true")]);
        assert!(emoji_only("hi <:wave:55>").is_empty());
        assert!(emoji_only("<@200>").is_empty());
        assert!(emoji_only("").is_empty());
        assert_eq!(emoji_pic(&json!({"id": "77", "name": "blob"})), format!("{CDN}/emojis/77.webp?size=48&quality=lossless"));
        assert_eq!(emoji_pic(&json!({"id": null, "name": "👍"})), "");
    }

    #[test]
    fn small_things() {
        assert_eq!(ts_of(175928847299117063), 1462015105796);
        assert_eq!(avatar_url("80351110224678912", None, None), "https://cdn.discordapp.com/embed/avatars/5.png");
        assert_eq!(days_since_epoch(1_420_070_400_000 + 3 * 86_400_000 + 5), 3);
        assert_eq!(human_size(512), "512 B");
    }
}
