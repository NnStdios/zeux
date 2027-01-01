//! User settings that outlive a session, and sharing them as a code.
//!
//! Stored in `prefs.toml`: `%LOCALAPPDATA%\Zeux` on Windows, `$XDG_CONFIG_HOME/zeux` (or
//! `~/.config/zeux`) elsewhere. Inside, settings are `group.key` pairs (`caret.blink_ms`); the file
//! puts each group in its own `[table]` with typed values. The same pairs as `key=value` lines,
//! compressed and base64url-encoded, are the share code (`ZEUX1.…`), so a code holds exactly what
//! the file does, minus what only makes sense on one machine (vimrc). An older `prefs.txt` (those
//! lines as they are) is read once and moved aside.

use std::path::PathBuf;

/// The text caret (see `Caret` in ui/theme.slint).
#[derive(Clone, Debug, PartialEq)]
pub struct Caret {
    /// Glides to where it goes instead of jumping.
    pub smooth: bool,
    /// "line" | "block" | "underline"
    pub shape: String,
    /// Shape in Vim's normal mode.
    pub normal_shape: String,
    /// Line width / underline thickness, px.
    pub width: f32,
    /// Height as a share of the line (line shape).
    pub height: f32,
    /// "text", "accent" or a hex color.
    pub color: String,
    pub opacity: f32,
    pub hollow: bool,
    pub rounded: bool,
    /// Corner radius when rounded, px.
    pub radius: f32,
    pub glow: bool,
    /// How strong the glow is (0..1) and how far it reaches (px).
    pub glow_strength: f32,
    pub glow_size: f32,
    /// How fast it fades with distance: an exponent (1 even, higher tighter, lower wider).
    pub glow_falloff: f32,
    /// "caret" (the caret's own color) or a hex color.
    pub glow_color: String,
    pub blink: bool,
    /// One on+off cycle.
    pub blink_ms: u32,
    /// Fade instead of a hard on/off.
    pub blink_fade: bool,
    /// Shapes in the other vim modes ("line" | "block" | "hollow" | "underline").
    pub visual_shape: String,
    pub replace_shape: String,
    pub command_shape: String,
    pub underline_width: f32,
    /// Stays solid this long after moving before it blinks.
    pub blink_delay_ms: u32,
    /// Motion (src/caret.rs, Neovide's model): how long a move takes, and short moves (typing).
    pub anim_ms: u32,
    pub short_ms: u32,
    /// How far the back lags (0..1), bounce (0..1), taper (0 = off), longest stretch in px.
    pub trail_size: f32,
    pub bounce: f32,
    pub taper: f32,
    pub smear_max: f32,
    pub short_override: bool,
    pub easing: String,
    /// Effects: "none" | "railgun" | "torpedo" | "pixiedust" | "sonicboom" | "ripple" | "wireframe"
    pub vfx: String,
    pub vfx_opacity: f32,
    pub vfx_lifetime_ms: u32,
    pub vfx_density: f32,
    pub vfx_speed: f32,
    pub vfx_phase: f32,
    pub vfx_curl: f32,
    /// An outline (no blinking) while Zeux isn't the focused window.
    pub unfocused_outline: bool,
}

impl Default for Caret {
    fn default() -> Self {
        Caret {
            smooth: true,
            shape: "line".into(),
            normal_shape: "block".into(),
            width: 2.0,
            height: 1.0,
            color: "text".into(),
            opacity: 1.0,
            hollow: false,
            rounded: true,
            radius: 3.0,
            glow: false,
            glow_strength: 0.8,
            glow_size: 10.0,
            glow_falloff: 2.0,
            glow_color: "caret".into(),
            blink: true,
            blink_ms: 800,
            blink_fade: true,
            visual_shape: "hollow".into(),
            replace_shape: "underline".into(),
            command_shape: "line".into(),
            underline_width: 3.0,
            blink_delay_ms: 1200,
            anim_ms: 100,
            short_ms: 40,
            trail_size: 0.5,
            bounce: 0.0,
            taper: 0.0,
            smear_max: 0.0,
            short_override: false,
            easing: "spring".into(),
            vfx: "none".into(),
            vfx_opacity: 0.8,
            vfx_lifetime_ms: 500,
            vfx_density: 0.5,
            vfx_speed: 0.5,
            vfx_phase: 1.5,
            vfx_curl: 1.0,
            unfocused_outline: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct ThemePrefs {
    /// Preset name; the rest overrides it.
    pub preset: Option<String>,
    pub accent: Option<String>,
    pub font: Option<String>,
    pub font_size: Option<f32>,
    pub radius: Option<f32>,
    /// The panel color with alpha (`#0000004d`)
    pub panel: Option<String>,
    pub window_alpha: Option<f32>,
    pub popup_alpha: Option<f32>,
    pub popup_blur: Option<f32>,
    pub popup_style: Option<String>,
    pub popup_passes: Option<f32>,
    pub popup_grain: Option<f32>,
    pub rounding_power: Option<f32>,
    pub border_width: Option<f32>,
    /// The outer and the inner shadow's parts set over the theme, `theme::Shadow::parts_text`'s
    /// form (`-` for a part the theme gives)
    pub outer_shadow: Option<String>,
    pub inner_shadow: Option<String>,
    /// The older form of both (all parts at once, with a strength), read but no longer written
    pub outer_shadow_old: Option<String>,
    pub inner_shadow_old: Option<String>,
    /// Rail icons: the window's corners, or their own (all three set together)
    pub icon_follow: Option<bool>,
    pub icon_round: Option<f32>,
    pub icon_power: Option<f32>,
    /// "accent" or a hex color with alpha
    pub selection: Option<String>,
    /// "warning" or a hex color
    pub mention: Option<String>,
    /// The accent gradient's stops, `angle;#rrggbbaa pos;…` (`theme::Grad::to_text`; the
    /// angle there is only used by older settings, where it was set with the stops)
    pub gradient: Option<String>,
    pub gradient_angle: Option<f32>,
    pub compact: Option<bool>,
    pub animations: Option<bool>,
    /// What gets selected (an island, a message the chat goes to) flashes
    pub flash_select: Option<bool>,
    /// The flash's fill and outline opacity (0..1), hold and fade (ms)
    pub flash_fill: Option<f32>,
    pub flash_edge: Option<f32>,
    pub flash_hold: Option<f32>,
    pub flash_fade: Option<f32>,
    /// Looping animations stop while another window has the focus
    pub pause_unfocused: Option<bool>,
    pub translucent: Option<bool>,
}

/// What one profile shows: the rail's platform filters and, on top of them, the account
/// filter (empty: all).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shown {
    /// Protocols shown in the rail.
    pub filters: Vec<String>,
    /// Accounts shown (their handles).
    pub accounts: Vec<String>,
}

/// A comma-separated list.
fn list(v: &str) -> Vec<String> {
    v.split(',').filter(|x| !x.is_empty()).map(String::from).collect()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Prefs {
    pub vim: bool,
    /// Read mappings from the user's own vimrc / init.lua.
    pub vimrc: bool,
    /// Vim registers a–z (macros), in key notation.
    pub macros: Vec<(char, String)>,
    pub caret: Caret,
    /// The system's title bar and frame instead of Zeux's own.
    pub system_titlebar: bool,
    /// Drag the window by Zeux's title bar (off for tiling window managers).
    pub titlebar_drag: bool,
    /// What each profile shows, by the profile's name (a profile not here shows everything).
    pub shown: std::collections::BTreeMap<String, Shown>,
    /// A preview card under messages with a link (the homeserver fetches the page).
    pub link_previews: bool,
    /// the skin tone of hands and people among the emoji: 1 (light) to 5 (dark), "" for none
    pub emoji_tone: String,
    /// photos are sent without where and when they were taken
    pub strip_photos: bool,
    /// Web links without a rule: "system", "first" (asked once for a site) or "always" (asked).
    pub link_mode: String,
    /// The sites whose links have an app (src/linkapps.rs).
    pub link_rules: Vec<crate::linkapps::Rule>,
    /// Cloud share links: 0 plain, 1 looked up when clicked, 2 at once.
    pub cloud_links: i32,
    /// Clouds whose links load at once even when links load when clicked (space separated).
    pub cloud_hosts: String,
    /// The last message under each chat's name in the sidebar.
    pub chat_previews: bool,
    /// The room left on each server is open there again after a restart (src/lastroom.rs).
    pub keep_rooms: bool,
    /// a server lists only its rooms with something new
    pub only_unread: bool,
    /// The rail's order is told to your other Matrix clients (Element, Cinny).
    pub tell_order: bool,
    /// Platforms turned off in Settings → Plugins, by their protocol. Only on this machine.
    pub platforms_off: Vec<String>,
    /// What others are told (zeux_core::Presence): "online" | "idle" | "dnd" | "invisible", a status
    /// message, private read receipts, typing notifications. Only on this machine.
    pub presence: String,
    pub status_msg: String,
    pub private_receipts: bool,
    /// shown as away after ten minutes with nobody here (src/away.rs)
    pub auto_away: bool,
    /// A newer release (src/update.rs): "ask" (a dialog offers it) | "background" (it's fetched, and
    /// there at the next start) | "off" (Zeux doesn't look by itself)
    pub updates: String,
    pub send_typing: bool,
    /// Encrypted chats are kept in a search index on this computer (zeux_core::Indexing).
    pub search_index: bool,
    /// The welcome screen of the first start was there.
    pub welcomed: bool,
    /// Typing effects in the message box (src/typefx.rs): typed letters (0 off, 1 pop, 2
    /// slide), deleted text (0 off, 1 fade, 2 fall, 3 scatter), and how long they take.
    pub type_in: i32,
    pub type_out: i32,
    pub type_ms: i32,
    /// Discord: sending, replies, reactions, edits and deletes from Zeux.
    /// Off until the user turns it on, after the read-only trial (docs/PLAN.md §7.3, Gate B).
    pub discord_writing: bool,
    /// Voice: push-to-talk and its key (a Windows virtual-key code), voice detection,
    /// RNNoise, and the devices ("" for the system's default). Only on this machine.
    pub voice_ptt: bool,
    pub voice_ptt_key: u32,
    pub voice_sensitivity: f32,
    pub voice_noise: bool,
    /// Its kind (`VoiceConfig::noise`): 0 normal, 1 stronger, 2 the network.
    pub voice_noise_kind: i32,
    /// Automatic microphone gain.
    pub voice_gain: bool,
    /// What voice messages are recorded at (kbit/s).
    pub voice_msg_kbps: i32,
    /// The call overlay (src/overlay.rs): on, its corner, its size in %, how dark its rows
    /// are, and only the ones who talk. Only on this machine.
    pub overlay: bool,
    pub overlay_corner: String,
    /// Its screen: "" the main one, "zeux" the one Zeux is on, else a screen's name.
    pub overlay_screen: String,
    pub overlay_size: i32,
    pub overlay_strength: f32,
    pub overlay_talking: bool,
    /// New messages in it too.
    pub overlay_notes: bool,
    pub voice_input: String,
    /// How good a shared screen's picture is, as far as the call allows it: its height, and how many
    /// there are a second.
    pub share_height: u32,
    pub share_fps: u32,
    /// Your camera in calls, by its name (empty: the usual one).
    pub camera: String,
    pub voice_output: String,
    /// The account the last chat or room was started from.
    pub chat_account: String,
    /// What attachments are turned into before sending (each file can change it).
    pub upload_mp4: bool,
    pub upload_png: bool,
    pub upload_ogg: bool,
    pub upload_jxl: bool,
    /// The player's volume (0–150) and mute, kept from video to video.
    pub player_volume: i32,
    pub player_mute: bool,
    /// 0: the player is a box over the app, 1: it fills the window.
    pub player_mode: i32,
    /// The player reads the user's own mpv.conf, scripts and input.conf.
    pub mpv_config: bool,
    /// Which of the user's mpv config folders ("": mpv's own choice).
    pub mpv_config_dir: String,
    /// The player loads the bundled Tachytome (clip cutting).
    pub mpv_tachytome: bool,
    /// Videos play in the chat, in the attachment's place.
    pub player_in_chat: bool,
    /// Scrolled out of view, it goes on in a small window over the chat (else it pauses).
    pub player_float: bool,
    /// Who has read up to a message, under it.
    pub show_seen: bool,
    /// when moving pictures play: "always", "hover" (under the pointer), "never"
    pub moving: String,
    /// times as 2:05 PM, not 14:05
    pub clock_12: bool,
    /// the message box (without vim): Ctrl+Enter sends, Enter is a new line
    pub ctrl_enter_sends: bool,
    /// "Ana joined" / "Ana left" lines in the chat
    pub show_joins: bool,
    /// Every file saved asks where; else pictures go to Pictures/Zeux, the rest to Downloads.
    pub ask_where: bool,
    /// Android: connected while Zeux isn't on screen
    pub stay_connected: bool,
    /// Android: the gallery shows the oldest pictures first
    pub gallery_oldest: bool,
    /// How far a wheel notch scrolls the chat, times the desktop's own setting (1: as set).
    pub scroll_speed: f32,
    /// the chat's smooth scroll: a glide's length (0: none) and its curve (src/easing.rs)
    pub scroll_ms: u32,
    pub scroll_curve: String,
    pub soft_ends: u32,
    /// px between the islands (0: connected panels)
    pub island_gap: u32,
    /// how many recent reactions the hover toolbar offers
    pub quick_reactions: u32,
    /// a finger's tap on a message brings its toolbar up
    pub tap_bar: bool,
    /// the interface size, in percent of the screen's own
    pub zoom: u32,
    pub composer_island: bool,
    /// the title bar as an island like the others
    pub top_island: bool,
    /// the title bar's height (as an island: its islands'), px
    pub top_size: u32,
    /// the search (the quick switcher) opens in the middle of the window, not out of the
    /// title bar's search
    pub search_centered: bool,
    /// Desktop notifications, per kind of account, and sounds.
    pub notify_matrix: bool,
    pub notify_mumble: bool,
    pub notify_sounds: bool,
    /// A DM's notification shows its text
    pub notify_text: bool,
    /// A notification pops up; the app plays its sound; only a chat's first new message does
    pub notify_popups: bool,
    /// a notification lights up the taskbar button
    pub notify_taskbar: bool,
    pub notify_sound: bool,
    /// which sound a message and a call make, by platform (src/sounds.rs)
    pub sounds: String,
    pub notify_first: bool,
    /// no notifications between two times of the day
    pub notify_quiet: bool,
    /// words that notify like a mention, with commas between
    pub notify_words: String,
    /// the two times ("22:00-8:00")
    pub notify_quiet_hours: String,
    /// with Zeux in front, the title bar's search island shows a notification (as islands)
    pub notify_island: bool,
    /// only while Zeux has the focus (the grow is drawn for every message, a cost when it's
    /// in the background); then the desktop's pop-ups say it
    pub notify_island_focused: bool,
    /// how many chats it shows at once, how many messages of each, and the range of how
    /// long (ms)
    pub notify_rows: u32,
    pub notify_per_chat: u32,
    pub notify_min_ms: u32,
    pub notify_max_ms: u32,
    pub theme: ThemePrefs,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            vim: false,
            vimrc: false,
            macros: Vec::new(),
            caret: Caret::default(),
            system_titlebar: false,
            titlebar_drag: true,
            shown: Default::default(),
            strip_photos: true,
            emoji_tone: String::new(),
            link_previews: true,
            link_mode: crate::linkapps::MODE.into(),
            link_rules: Vec::new(),
            cloud_links: 1,
            cloud_hosts: String::new(),
            chat_previews: true,
            only_unread: false,
            keep_rooms: false,
            tell_order: true,
            platforms_off: Vec::new(),
            presence: "online".into(),
            status_msg: String::new(),
            auto_away: false,
            updates: "ask".into(),
            private_receipts: false,
            send_typing: true,
            search_index: false,
            welcomed: false,
            type_in: 0,
            type_out: 0,
            type_ms: 260,
            discord_writing: false,
            voice_ptt: false,
            voice_ptt_key: 5,
            voice_sensitivity: 0.42,
            voice_noise: true,
            voice_noise_kind: 0,
            voice_gain: true,
            voice_msg_kbps: zeux_voice::CLIP_BITRATE / 1000,
            overlay: false,
            overlay_corner: "top-left".into(),
            overlay_screen: String::new(),
            overlay_size: 100,
            overlay_strength: 0.6,
            overlay_talking: false,
            overlay_notes: false,
            voice_input: String::new(),
            share_height: 720,
            share_fps: 30,
            camera: String::new(),
            voice_output: String::new(),
            chat_account: String::new(),
            upload_mp4: false,
            upload_png: false,
            upload_ogg: false,
            upload_jxl: false,
            player_volume: 100,
            player_mute: false,
            player_mode: 0,
            mpv_config: false,
            mpv_config_dir: String::new(),
            mpv_tachytome: true,
            player_in_chat: true,
            player_float: false,
            clock_12: false,
            ctrl_enter_sends: false,
            show_joins: true,
            moving: "always".into(),
            show_seen: true,
            ask_where: false,
            stay_connected: false,
            gallery_oldest: false,
            scroll_speed: 1.0,
            scroll_ms: 400,
            scroll_curve: "out-expo".into(),
            soft_ends: 20,
            island_gap: 10,
            quick_reactions: 8,
            tap_bar: true,
            zoom: 100,
            composer_island: false,
            top_island: true,
            top_size: 40,
            search_centered: false,
            notify_matrix: true,
            notify_mumble: true,
            notify_sounds: true,
            notify_text: true,
            notify_taskbar: true,
            notify_popups: true,
            notify_sound: true,
            sounds: String::new(),
            notify_quiet_hours: "22:00-8:00".into(),
            notify_words: String::new(),
            notify_quiet: false,
            notify_first: true,
            notify_island: true,
            notify_island_focused: false,
            notify_rows: 3,
            notify_per_chat: 3,
            notify_min_ms: 4000,
            notify_max_ms: 10000,
            theme: ThemePrefs::default(),
        }
    }
}

// ------------------------------------------------------------------ key=value

fn esc(v: &str) -> String {
    v.replace('\\', "\\\\").replace('\n', "\\n").replace('\r', "")
}

fn unesc(v: &str) -> String {
    let mut out = String::new();
    let mut it = v.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some('n') => out.push('\n'),
                Some(o) => out.push(o),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Which groups of settings a share code carries.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sections {
    pub theme: bool,
    pub cursor: bool,
    pub vim: bool,
    pub layout: bool,
}

impl Sections {
    pub const ALL: Sections = Sections { theme: true, cursor: true, vim: true, layout: true };
}

impl Prefs {
    /// `local`: also what only makes sense on this machine (vimrc).
    pub fn to_lines(&self, s: Sections, local: bool) -> Vec<(String, String)> {
        let mut v: Vec<(String, String)> = Vec::new();
        let mut put = |k: &str, val: String| v.push((k.to_string(), val));
        if s.vim {
            put("vim", self.vim.to_string());
            if local {
                put("vimrc", self.vimrc.to_string());
            }
            for (r, m) in &self.macros {
                put(&format!("macro.{r}"), m.clone());
            }
        }
        if s.cursor {
            let c = &self.caret;
            put("caret.smooth", c.smooth.to_string());
            put("caret.shape", c.shape.clone());
            put("caret.normal_shape", c.normal_shape.clone());
            put("caret.width", c.width.to_string());
            put("caret.height", c.height.to_string());
            put("caret.color", c.color.clone());
            put("caret.opacity", c.opacity.to_string());
            put("caret.hollow", c.hollow.to_string());
            put("caret.rounded", c.rounded.to_string());
            put("caret.radius", c.radius.to_string());
            put("caret.glow", c.glow.to_string());
            put("caret.glow_strength", c.glow_strength.to_string());
            put("caret.glow_size", c.glow_size.to_string());
            put("caret.glow_falloff", c.glow_falloff.to_string());
            put("caret.glow_color", c.glow_color.clone());
            put("caret.blink", c.blink.to_string());
            put("caret.blink_ms", c.blink_ms.to_string());
            put("caret.blink_fade", c.blink_fade.to_string());
            put("caret.visual_shape", c.visual_shape.clone());
            put("caret.replace_shape", c.replace_shape.clone());
            put("caret.command_shape", c.command_shape.clone());
            put("caret.underline_width", c.underline_width.to_string());
            put("caret.blink_delay_ms", c.blink_delay_ms.to_string());
            put("caret.anim_ms", c.anim_ms.to_string());
            put("caret.short_ms", c.short_ms.to_string());
            put("caret.trail_size", c.trail_size.to_string());
            put("caret.bounce", c.bounce.to_string());
            put("caret.taper", c.taper.to_string());
            put("caret.smear_max", c.smear_max.to_string());
            put("caret.short_override", c.short_override.to_string());
            put("caret.easing", c.easing.clone());
            put("caret.vfx", c.vfx.clone());
            put("caret.vfx_opacity", c.vfx_opacity.to_string());
            put("caret.vfx_lifetime_ms", c.vfx_lifetime_ms.to_string());
            put("caret.vfx_density", c.vfx_density.to_string());
            put("caret.vfx_speed", c.vfx_speed.to_string());
            put("caret.vfx_phase", c.vfx_phase.to_string());
            put("caret.vfx_curl", c.vfx_curl.to_string());
            put("caret.unfocused_outline", c.unfocused_outline.to_string());
        }
        if s.layout {
            put("titlebar", if self.system_titlebar { "system" } else { "zeux" }.into());
            put("titlebar_drag", self.titlebar_drag.to_string());
            for (name, v) in &self.shown {
                put(&format!("shown.{name}.filters"), v.filters.join(","));
                put(&format!("shown.{name}.accounts"), v.accounts.join(","));
            }
            put("link_previews", self.link_previews.to_string());
            put("emoji_tone", self.emoji_tone.clone());
            put("strip_photos", self.strip_photos.to_string());
            put("cloud_links", self.cloud_links.to_string());
            put("cloud_hosts", self.cloud_hosts.clone());
            put("chat_previews", self.chat_previews.to_string());
            if local {
                put("link_mode", self.link_mode.clone());
                for r in &self.link_rules {
                    put(&format!("link_app.{}", r.site), format!("{}\t{}", r.app, r.name));
                }
                put("keep_rooms", self.keep_rooms.to_string());
                put("only_unread", self.only_unread.to_string());
                put("share_order", self.tell_order.to_string());
                put("platforms_off", self.platforms_off.join(","));
                put("presence", self.presence.clone());
                put("status_msg", self.status_msg.clone());
                put("private_receipts", self.private_receipts.to_string());
                put("auto_away", self.auto_away.to_string());
                put("updates", self.updates.clone());
                put("send_typing", self.send_typing.to_string());
                put("search_index", self.search_index.to_string());
                put("welcomed", self.welcomed.to_string());
                put("discord_writing", self.discord_writing.to_string());
                put("voice_ptt", self.voice_ptt.to_string());
                put("voice_ptt_key", self.voice_ptt_key.to_string());
                put("voice_sensitivity", self.voice_sensitivity.to_string());
                put("voice_noise", self.voice_noise.to_string());
                put("voice_noise_kind", self.voice_noise_kind.to_string());
                put("voice_auto_gain", self.voice_gain.to_string());
                put("voice_msg_kbps", self.voice_msg_kbps.to_string());
                put("overlay", self.overlay.to_string());
                put("overlay_corner", self.overlay_corner.clone());
                put("overlay_screen", self.overlay_screen.clone());
                put("overlay_size", self.overlay_size.to_string());
                put("overlay_strength", self.overlay_strength.to_string());
                put("overlay_talking", self.overlay_talking.to_string());
                put("overlay_notes", self.overlay_notes.to_string());
                put("voice_input", self.voice_input.clone());
                put("share_height", self.share_height.to_string());
                put("share_fps", self.share_fps.to_string());
                put("camera", self.camera.clone());
                put("voice_output", self.voice_output.clone());
                put("chat_account", self.chat_account.clone());
            }
            put("type_in", self.type_in.to_string());
            put("type_out", self.type_out.to_string());
            put("type_ms", self.type_ms.to_string());
            put("upload_mp4", self.upload_mp4.to_string());
            put("upload_png", self.upload_png.to_string());
            put("upload_ogg", self.upload_ogg.to_string());
            put("upload_jxl", self.upload_jxl.to_string());
            put("player_volume", self.player_volume.to_string());
            put("player_mute", self.player_mute.to_string());
            put("player_mode", self.player_mode.to_string());
            put("mpv_config", self.mpv_config.to_string());
            put("mpv_config_dir", self.mpv_config_dir.clone());
            put("mpv_tachytome", self.mpv_tachytome.to_string());
            put("player_in_chat", self.player_in_chat.to_string());
            put("player_float", self.player_float.to_string());
            put("show_seen", self.show_seen.to_string());
            put("moving", self.moving.clone());
            put("clock_12", self.clock_12.to_string());
            put("ctrl_enter_sends", self.ctrl_enter_sends.to_string());
            put("show_joins", self.show_joins.to_string());
            put("ask_where", self.ask_where.to_string());
            put("stay_connected", self.stay_connected.to_string());
            put("gallery_oldest", self.gallery_oldest.to_string());
            put("wheel_speed", self.scroll_speed.to_string());
            put("scroll_ms", self.scroll_ms.to_string());
            put("scroll_curve", self.scroll_curve.clone());
            put("soft_end_px", self.soft_ends.to_string());
            put("island_gap", self.island_gap.to_string());
            put("quick_reactions", self.quick_reactions.to_string());
            put("tap_bar", self.tap_bar.to_string());
            put("zoom", self.zoom.to_string());
            put("composer_island", self.composer_island.to_string());
            put("top_island", self.top_island.to_string());
            put("top_size", self.top_size.to_string());
            put("search_centered", self.search_centered.to_string());
            put("notify_matrix", self.notify_matrix.to_string());
            put("notify_mumble", self.notify_mumble.to_string());
            put("notify_sounds", self.notify_sounds.to_string());
            put("notify_text", self.notify_text.to_string());
            put("notify_popups", self.notify_popups.to_string());
            put("notify_taskbar", self.notify_taskbar.to_string());
            put("notify_sound", self.notify_sound.to_string());
            put("sounds", self.sounds.clone());
            put("notify_first", self.notify_first.to_string());
            put("notify_quiet", self.notify_quiet.to_string());
            put("notify_words", self.notify_words.clone());
            put("notify_quiet_hours", self.notify_quiet_hours.clone());
            put("notify_island", self.notify_island.to_string());
            put("notify_island_focused", self.notify_island_focused.to_string());
            put("notify_rows", self.notify_rows.to_string());
            put("notify_per_chat", self.notify_per_chat.to_string());
            put("notify_min_ms", self.notify_min_ms.to_string());
            put("notify_max_ms", self.notify_max_ms.to_string());
        }
        if s.theme {
            let t = &self.theme;
            if let Some(x) = &t.preset {
                put("theme.preset", x.clone());
            }
            if let Some(x) = &t.accent {
                put("theme.accent", x.clone());
            }
            if let Some(x) = &t.font {
                put("theme.font", x.clone());
            }
            if let Some(x) = t.font_size {
                put("theme.font_size", x.to_string());
            }
            if let Some(x) = t.radius {
                put("theme.radius", x.to_string());
            }
            if let Some(x) = &t.panel {
                put("theme.panel", x.clone());
            }
            if let Some(x) = t.popup_alpha {
                put("theme.popup_alpha", x.to_string());
            }
            if let Some(x) = t.popup_blur {
                put("theme.popup_blur", x.to_string());
            }
            if let Some(x) = &t.popup_style {
                put("theme.popup_style", x.clone());
            }
            if let Some(x) = t.popup_grain {
                put("theme.popup_grain", x.to_string());
            }
            if let Some(x) = t.popup_passes {
                put("theme.popup_blur_passes", x.to_string());
            }
            if let Some(x) = t.rounding_power {
                put("theme.rounding_power", x.to_string());
            }
            if let Some(x) = t.border_width {
                put("theme.border_width", x.to_string());
            }
            if let Some(x) = &t.outer_shadow {
                put("theme.shadow", x.clone());
            }
            if let Some(x) = &t.inner_shadow {
                put("theme.shadow_inner", x.clone());
            }
            if let Some(x) = t.icon_follow {
                put("theme.icon_follow", x.to_string());
            }
            if let Some(x) = t.icon_round {
                put("theme.icon_round", x.to_string());
            }
            if let Some(x) = t.icon_power {
                put("theme.icon_power", x.to_string());
            }
            if let Some(x) = &t.selection {
                put("theme.selection", x.clone());
            }
            if let Some(x) = &t.mention {
                put("theme.mention", x.clone());
            }
            if let Some(x) = &t.gradient {
                put("theme.gradient", x.clone());
            }
            if let Some(x) = t.gradient_angle {
                put("theme.gradient_angle", x.to_string());
            }
            if let Some(x) = t.window_alpha {
                put("theme.window_alpha", x.to_string());
            }
            if let Some(x) = t.compact {
                put("theme.compact", x.to_string());
            }
            if let Some(x) = t.animations {
                put("theme.animations", x.to_string());
            }
            if let Some(x) = t.flash_select {
                put("theme.flash_select", x.to_string());
            }
            for (k, x) in [
                ("theme.flash_fill", t.flash_fill),
                ("theme.flash_edge", t.flash_edge),
                ("theme.flash_hold", t.flash_hold),
                ("theme.flash_fade", t.flash_fade),
            ] {
                if let Some(x) = x {
                    put(k, x.to_string());
                }
            }
            if let Some(x) = t.pause_unfocused {
                put("theme.pause_unfocused", x.to_string());
            }
            if let Some(x) = t.translucent {
                put("theme.translucent", x.to_string());
            }
        }
        v
    }

    #[allow(dead_code)] // tests
    pub fn to_text(&self) -> String {
        self.to_lines(Sections::ALL, true).iter().map(|(k, v)| format!("{k}={}\n", esc(v))).collect()
    }

    /// The settings file: `group.key` pairs as `[group]` tables with typed values (true / 12 /
    /// 0.5 / "text"); macros and names stay text whatever they look like.
    pub fn to_toml(&self) -> String {
        use toml::{Table, Value};
        let mut root = Table::new();
        root.insert("version".into(), Value::Integer(PREFS_VERSION));
        for (k, v) in self.to_lines(Sections::ALL, true) {
            let (group, key) = match k.split_once('.') {
                Some((g, key)) => (Some(g), key.to_string()),
                None => (None, k.clone()),
            };
            let text_only = matches!(group, Some("macro")) || matches!(k.as_str(), "theme.preset" | "theme.font" | "theme.accent" | "theme.gradient" | "theme.shadow" | "theme.shadow_inner" | "status_msg" | "presence") || matches!(group, Some("shown"));
            let val = if text_only {
                Value::String(v)
            } else if v == "true" || v == "false" {
                Value::Boolean(v == "true")
            } else if let Ok(i) = v.parse::<i64>() {
                Value::Integer(i)
            } else if let Some(f) = v.parse::<f64>().ok().filter(|f| f.is_finite()) {
                // f32 settings: the shortest text that reads back the same, not f64 noise
                Value::Float(format!("{}", f as f32).parse().unwrap_or(f))
            } else {
                Value::String(v)
            };
            match group {
                Some(g) => {
                    let t = root.entry(g.to_string()).or_insert_with(|| Value::Table(Table::new()));
                    if let Value::Table(t) = t {
                        t.insert(key, val);
                    }
                }
                None => {
                    root.insert(key, val);
                }
            }
        }
        format!(
            "# Zeux settings. Zeux rewrites this file when a setting changes (comments are not kept);\n# edits made while it is closed are read at the next start.\n\n{}",
            toml::to_string(&root).unwrap_or_default()
        )
    }

    /// Reads a settings file over these settings. Err: it isn't valid TOML (nothing changed).
    pub fn merge_toml(&mut self, text: &str) -> Result<Sections, String> {
        use toml::{Table, Value};
        let root: Table = text.parse().map_err(|e: toml::de::Error| e.message().to_string())?;
        fn plain(v: &Value) -> Option<String> {
            Some(match v {
                Value::String(s) => s.clone(),
                Value::Boolean(b) => b.to_string(),
                Value::Integer(i) => i.to_string(),
                Value::Float(f) => format!("{}", *f as f32),
                _ => return None,
            })
        }
        let mut pairs = Vec::new();
        for (k, v) in &root {
            match v {
                Value::Table(t) => {
                    for (k2, v2) in t {
                        if let Some(s) = plain(v2) {
                            pairs.push((format!("{k}.{k2}"), s));
                        }
                    }
                }
                _ if k == "version" => {}
                _ => {
                    if let Some(s) = plain(v) {
                        pairs.push((k.clone(), s));
                    }
                }
            }
        }
        Ok(self.merge_pairs(&pairs))
    }

    /// Applies `key=value` lines over these settings. Returns which groups they touched.
    pub fn merge_text(&mut self, text: &str) -> Sections {
        let pairs: Vec<(String, String)> = text
            .lines()
            .filter_map(|l| l.split_once('='))
            .map(|(k, v)| (k.trim().to_string(), unesc(v.trim_end_matches('\r'))))
            .collect();
        self.merge_pairs(&pairs)
    }

    /// Applies `group.key` = value pairs over these settings. Returns which groups they touched.
    pub fn merge_pairs(&mut self, pairs: &[(String, String)]) -> Sections {
        let mut seen = Sections { theme: false, cursor: false, vim: false, layout: false };
        let mut macros_cleared = false;
        let (mut glow_seen, mut strength_seen) = (false, false);
        for (k, v) in pairs {
            let (k, v) = (k.as_str(), v.clone());
            let b = v == "true";
            let f = v.parse::<f32>().ok();
            let u = v.parse::<u32>().ok();
            let c = &mut self.caret;
            let t = &mut self.theme;
            match k {
                "vim" => self.vim = b,
                "vimrc" => self.vimrc = b,
                // old prefs files
                "smooth_caret" => c.smooth = b,
                "titlebar" => self.system_titlebar = v == "system",
                // was "profile_click", when the profile was the default
                "titlebar_drag" => self.titlebar_drag = b,
                // before each profile had its own, one set for all: the real profile's
                "filters" => self.shown.entry(crate::profiles::FIRST.into()).or_default().filters = list(&v),
                "accounts_shown" => self.shown.entry(crate::profiles::FIRST.into()).or_default().accounts = list(&v),
                _ if k.starts_with("shown.") => {
                    if let Some((name, what)) = k["shown.".len()..].rsplit_once('.') {
                        let e = self.shown.entry(name.to_string()).or_default();
                        match what {
                            "filters" => e.filters = list(&v),
                            "accounts" => e.accounts = list(&v),
                            _ => {}
                        }
                    }
                }
                "link_previews" => self.link_previews = b,
                "link_mode" if matches!(v.as_str(), "system" | "first" | "always") => self.link_mode = v,
                _ if k.starts_with("link_app.") => {
                    let (app, name) = v.split_once('\t').unwrap_or((&v, ""));
                    self.link_rules.push(crate::linkapps::Rule { site: k["link_app.".len()..].into(), app: app.into(), name: name.into() });
                }
                "emoji_tone" => self.emoji_tone = v.clone(),
                "strip_photos" => self.strip_photos = b,
                "cloud_links" => self.cloud_links = v.parse::<i32>().unwrap_or(1).clamp(0, 2),
                "cloud_hosts" => self.cloud_hosts = v.clone(),
                "chat_previews" => self.chat_previews = b,
                "keep_rooms" => self.keep_rooms = b,
                "only_unread" => self.only_unread = b,
                // ("tell_order" and "voice_gain" are left behind: every file has them, off as they
                // were unless picked, and they are on by default now)
                "share_order" => self.tell_order = b,
                "platforms_off" => self.platforms_off = list(&v),
                "presence" if matches!(v.as_str(), "online" | "idle" | "dnd" | "invisible") => self.presence = v.clone(),
                "status_msg" => self.status_msg = v.clone(),
                "private_receipts" => self.private_receipts = b,
                "auto_away" => self.auto_away = b,
                "updates" if matches!(v.as_str(), "ask" | "background" | "off") => self.updates = v.clone(),
                "send_typing" => self.send_typing = b,
                "search_index" => self.search_index = b,
                "welcomed" => self.welcomed = b,
                "type_in" => self.type_in = v.parse().unwrap_or(0),
                "type_out" => self.type_out = v.parse().unwrap_or(0),
                "type_ms" => self.type_ms = v.parse().unwrap_or(self.type_ms),
                "discord_writing" => self.discord_writing = b,
                "voice_ptt" => self.voice_ptt = b,
                "voice_ptt_key" => {
                    if let Ok(x) = v.parse::<u32>() {
                        self.voice_ptt_key = x.clamp(1, 254);
                    }
                }
                "voice_sensitivity" => {
                    if let Some(x) = f {
                        self.voice_sensitivity = x.clamp(0.0, 1.0);
                    }
                }
                "voice_noise" => self.voice_noise = b,
                // (before Dec 24, 2026 there were two)
                "voice_noise_strong" => self.voice_noise_kind = b as i32,
                "voice_noise_kind" => self.voice_noise_kind = v.parse().unwrap_or(0).clamp(0, 2),
                "voice_auto_gain" => self.voice_gain = b,
                "voice_msg_kbps" => self.voice_msg_kbps = v.parse().unwrap_or(zeux_voice::CLIP_BITRATE / 1000).clamp(zeux_voice::LOWEST / 1000, zeux_voice::HIGHEST / 1000),
                "overlay" => self.overlay = b,
                "overlay_corner" if matches!(v.as_str(), "top-left" | "top-right" | "bottom-left" | "bottom-right") => self.overlay_corner = v.clone(),
                "overlay_screen" => self.overlay_screen = v.clone(),
                "overlay_size" => self.overlay_size = v.parse().unwrap_or(100).clamp(50, 300),
                "overlay_strength" => self.overlay_strength = v.parse().unwrap_or(0.6f32).clamp(0.0, 1.0),
                "overlay_talking" => self.overlay_talking = b,
                "overlay_notes" => self.overlay_notes = b,
                "voice_input" => self.voice_input = v.clone(),
                "share_height" => self.share_height = v.parse().unwrap_or(self.share_height),
                "camera" => self.camera = v.clone(),
                "share_fps" => self.share_fps = v.parse().unwrap_or(self.share_fps),
                "voice_output" => self.voice_output = v.clone(),
                "chat_account" => self.chat_account = v.clone(),
                "upload_mp4" => self.upload_mp4 = b,
                "upload_png" => self.upload_png = b,
                "upload_ogg" => self.upload_ogg = b,
                "upload_jxl" => self.upload_jxl = b,
                "player_volume" => {
                    if let Ok(x) = v.parse::<i32>() {
                        self.player_volume = x.clamp(0, 150);
                    }
                }
                "player_mute" => self.player_mute = b,
                "player_mode" => self.player_mode = v.parse::<i32>().unwrap_or(0).clamp(0, 1),
                "mpv_config" => self.mpv_config = b,
                "mpv_config_dir" => self.mpv_config_dir = v.clone(),
                "mpv_tachytome" => self.mpv_tachytome = b,
                "player_in_chat" => self.player_in_chat = b,
                "player_float" => self.player_float = b,
                "show_seen" => self.show_seen = b,
                "moving" => self.moving = v.clone(),
                "clock_12" => self.clock_12 = b,
                "ctrl_enter_sends" => self.ctrl_enter_sends = b,
                "show_joins" => self.show_joins = b,
                "ask_where" => self.ask_where = b,
                "stay_connected" => self.stay_connected = b,
                "gallery_oldest" => self.gallery_oldest = b,
                "notify_matrix" => self.notify_matrix = b,
                "notify_mumble" => self.notify_mumble = b,
                "notify_sounds" => self.notify_sounds = b,
                "notify_text" => self.notify_text = b,
                "notify_popups" => self.notify_popups = b,
                "notify_taskbar" => self.notify_taskbar = b,
                "notify_sound" => self.notify_sound = b,
                "sounds" => self.sounds = v.clone(),
                "notify_first" => self.notify_first = b,
                "notify_quiet" => self.notify_quiet = b,
                "notify_words" => self.notify_words = v.clone(),
                "notify_quiet_hours" => self.notify_quiet_hours = v.clone(),
                "notify_island" => self.notify_island = b,
                "notify_island_focused" => self.notify_island_focused = b,
                "notify_rows" => self.notify_rows = u.unwrap_or(self.notify_rows).clamp(1, 8),
                "notify_per_chat" => self.notify_per_chat = u.unwrap_or(self.notify_per_chat).clamp(1, 6),
                "notify_min_ms" => self.notify_min_ms = u.unwrap_or(self.notify_min_ms).clamp(500, 60000),
                "notify_max_ms" => self.notify_max_ms = u.unwrap_or(self.notify_max_ms).clamp(500, 60000),
                // "player_links" is left behind: a clicked link opens in the system's app, an
                // embed's picture plays in the player
                // "scroll_speed" (times Slint's 60 px) is left behind: a notch is the desktop's
                // lines now, and the old 2 would have been twice that
                "wheel_speed" => {
                    if let Some(x) = f {
                        self.scroll_speed = x.clamp(0.25, 4.0);
                    }
                }
                "scroll_ms" => self.scroll_ms = u.unwrap_or(self.scroll_ms).min(2000),
                "scroll_curve" => self.scroll_curve = crate::easing::normalize(&v),
                // ("soft_ends" was zeux-7's, kept for everyone at its 48 px default: dropped)
                "island_gap" => self.island_gap = u.unwrap_or(self.island_gap).min(40),
                "soft_end_px" => self.soft_ends = u.unwrap_or(self.soft_ends).min(200),
                "tap_bar" => self.tap_bar = b,
                "quick_reactions" => self.quick_reactions = u.unwrap_or(self.quick_reactions).clamp(1, 16),
                "zoom" => self.zoom = u.unwrap_or(self.zoom).clamp(67, 200),
                "composer_island" => self.composer_island = b,
                "top_island" => self.top_island = b,
                "top_size" => self.top_size = u.unwrap_or(self.top_size).clamp(32, 64),
                "search_centered" => self.search_centered = b,
                "caret.smooth" => c.smooth = b,
                "caret.shape" => c.shape = v.clone(),
                "caret.normal_shape" => c.normal_shape = v.clone(),
                "caret.width" => c.width = f.unwrap_or(c.width).clamp(0.5, 40.0),
                "caret.height" => c.height = f.unwrap_or(c.height).clamp(0.05, 3.0),
                "caret.color" => c.color = v.clone(),
                "caret.opacity" => c.opacity = f.unwrap_or(c.opacity).clamp(0.01, 1.0),
                "caret.hollow" => c.hollow = b,
                "caret.rounded" => c.rounded = b,
                "caret.glow" => {
                    c.glow = b;
                    glow_seen = true;
                }
                "caret.glow_falloff" => c.glow_falloff = f.unwrap_or(c.glow_falloff).clamp(0.1, 8.0),
                "caret.glow_color" => c.glow_color = v.clone(),
                "caret.radius" => c.radius = f.unwrap_or(c.radius).clamp(0.0, 40.0),
                "caret.glow_size" => c.glow_size = f.unwrap_or(c.glow_size).clamp(0.0, 200.0),
                "caret.glow_strength" => {
                    c.glow_strength = f.unwrap_or(c.glow_strength).clamp(0.0, 1.0);
                    strength_seen = true;
                }
                "caret.blink" => c.blink = b,
                "caret.blink_ms" => c.blink_ms = u.unwrap_or(c.blink_ms).clamp(50, 20000),
                "caret.blink_fade" => c.blink_fade = b,
                "caret.visual_shape" => c.visual_shape = v.clone(),
                "caret.replace_shape" => c.replace_shape = v.clone(),
                "caret.command_shape" => c.command_shape = v.clone(),
                "caret.underline_width" => c.underline_width = f.unwrap_or(c.underline_width).clamp(0.5, 40.0),
                "caret.blink_delay_ms" => c.blink_delay_ms = u.unwrap_or(c.blink_delay_ms).min(5000),
                "caret.anim_ms" => c.anim_ms = u.unwrap_or(c.anim_ms).min(1000),
                "caret.short_ms" => c.short_ms = u.unwrap_or(c.short_ms).min(2000),
                "caret.trail_size" => c.trail_size = f.unwrap_or(c.trail_size).clamp(0.0, 1.0),
                "caret.bounce" => c.bounce = f.unwrap_or(c.bounce).clamp(0.0, 1.0),
                "caret.taper" => c.taper = f.unwrap_or(c.taper).clamp(0.0, 1.0),
                "caret.smear_max" => c.smear_max = f.unwrap_or(c.smear_max).clamp(0.0, 10000.0),
                "caret.short_override" => c.short_override = b,
                "caret.easing" => c.easing = if v == "spring" { v.clone() } else { crate::easing::normalize(&v) },
                "caret.vfx" => c.vfx = v.clone(),
                "caret.vfx_opacity" => c.vfx_opacity = f.unwrap_or(c.vfx_opacity).clamp(0.0, 1.0),
                "caret.vfx_lifetime_ms" => c.vfx_lifetime_ms = u.unwrap_or(c.vfx_lifetime_ms).clamp(20, 20000),
                "caret.vfx_density" => c.vfx_density = f.unwrap_or(c.vfx_density).clamp(0.0, 10.0),
                "caret.vfx_speed" => c.vfx_speed = f.unwrap_or(c.vfx_speed).clamp(0.0, 10.0),
                "caret.vfx_phase" => c.vfx_phase = f.unwrap_or(c.vfx_phase).clamp(0.0, 50.0),
                "caret.vfx_curl" => c.vfx_curl = f.unwrap_or(c.vfx_curl).clamp(-50.0, 50.0),
                "caret.unfocused_outline" => c.unfocused_outline = b,
                "theme.preset" => t.preset = Some(v.clone()),
                "theme.accent" => t.accent = Some(v.clone()),
                "theme.font" => t.font = Some(v.clone()),
                "theme.font_size" => t.font_size = f,
                "theme.radius" => t.radius = f,
                "theme.panel" => t.panel = Some(v.clone()),
                // before the panel color: only its opacity, over the white the themes had
                "theme.glass" => {
                    if let Some(a) = f {
                        t.panel.get_or_insert(format!("#ffffff{:02x}", (a.clamp(0.0, 1.0) * 255.0).round() as u8));
                    }
                }
                "theme.window_alpha" => t.window_alpha = f,
                "theme.popup_alpha" => t.popup_alpha = f,
                "theme.popup_blur" => t.popup_blur = f,
                "theme.popup_style" => t.popup_style = Some(v.clone()),
                "theme.popup_grain" => t.popup_grain = f,
                "theme.popup_blur_passes" => t.popup_passes = f,
                "theme.rounding_power" => t.rounding_power = f,
                "theme.border_width" => t.border_width = f,
                "theme.shadow" => t.outer_shadow = Some(v.clone()),
                "theme.shadow_inner" => t.inner_shadow = Some(v.clone()),
                "theme.outer_shadow" => t.outer_shadow_old = Some(v.clone()),
                "theme.inner_shadow" => t.inner_shadow_old = Some(v.clone()),
                "theme.icon_follow" => t.icon_follow = Some(b),
                "theme.icon_round" => t.icon_round = f,
                "theme.icon_power" => t.icon_power = f,
                "theme.selection" => t.selection = Some(v.clone()),
                "theme.mention" => t.mention = Some(v.clone()),
                "theme.gradient" => t.gradient = Some(v.clone()),
                "theme.gradient_angle" => t.gradient_angle = f,
                "theme.compact" => t.compact = Some(b),
                "theme.animations" => t.animations = Some(b),
                "theme.translucent" => t.translucent = Some(b),
                "theme.pause_unfocused" => t.pause_unfocused = Some(b),
                "theme.flash_select" => t.flash_select = Some(b),
                "theme.flash_fill" => t.flash_fill = f,
                "theme.flash_edge" => t.flash_edge = f,
                "theme.flash_hold" => t.flash_hold = f,
                "theme.flash_fade" => t.flash_fade = f,
                k if k.starts_with("macro.") => {
                    if !macros_cleared {
                        self.macros.clear();
                        macros_cleared = true;
                    }
                    if let Some(r) = k[6..].chars().next().filter(|c| c.is_ascii_lowercase()) {
                        self.macros.retain(|(x, _)| *x != r);
                        if !v.is_empty() {
                            self.macros.push((r, v.clone()));
                        }
                    }
                }
                _ => continue,
            }
            if k.starts_with("theme.") {
                seen.theme = true;
            } else if k.starts_with("caret.") || k == "smooth_caret" {
                seen.cursor = true;
            } else if k.starts_with("macro.") || k.starts_with("vim") {
                seen.vim = true;
            } else {
                seen.layout = true;
            }
        }
        // a file from when the glow was one slider (0: off) has a strength but no switch
        if strength_seen && !glow_seen {
            self.caret.glow = self.caret.glow_strength > 0.0;
            if !self.caret.glow {
                self.caret.glow_strength = 0.8;
            }
        }
        self.macros.sort();
        seen
    }
}

// ------------------------------------------------------------------ files

pub fn config_dir() -> Option<PathBuf> {
    let dir = dir_named("Zeux", "zeux")?;
    // The app used to be called Facet: move its folder over once.
    if !dir.exists() {
        if let Some(old) = dir_named("Facet", "facet").filter(|o| o.exists()) {
            let _ = std::fs::rename(old, &dir);
        }
    }
    Some(dir)
}

fn dir_named(win: &str, unix: &str) -> Option<PathBuf> {
    Some(if cfg!(windows) {
        PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join(win)
    } else if let Some(x) = std::env::var_os("XDG_CONFIG_HOME").filter(|x| !x.is_empty()) {
        PathBuf::from(x).join(unix)
    } else {
        PathBuf::from(std::env::var_os("HOME")?).join(".config").join(unix)
    })
}

/// The settings file's layout; a later one can read this and move it forward.
const PREFS_VERSION: i64 = 1;

fn path() -> Option<PathBuf> {
    Some(config_dir()?.join("prefs.toml"))
}

pub fn load() -> Prefs {
    let mut p = Prefs::default();
    let Some(f) = path() else { return p };
    match std::fs::read_to_string(&f) {
        Ok(text) => {
            if let Err(e) = p.merge_toml(&text) {
                // keep the file for the user to fix or look at; start from the defaults
                eprintln!("zeux: {} is not valid TOML ({e}); kept as prefs.toml.broken", f.display());
                let _ = std::fs::rename(&f, f.with_extension("toml.broken"));
            }
        }
        Err(_) => {
            // the older key=value file: read it, write the new one, keep the old one aside
            let old = f.with_file_name("prefs.txt");
            if let Ok(text) = std::fs::read_to_string(&old) {
                p.merge_text(&text);
                save(&p);
                if f.exists() {
                    let _ = std::fs::rename(&old, old.with_extension("txt.old"));
                }
            }
        }
    }
    p
}

pub fn save(p: &Prefs) {
    if let Some(f) = path() {
        write_file(&f, &p.to_toml());
    }
}

/// Writes a settings file unless it already holds `text`: into a new file first, then swapped
/// in, so a crash or a full disk mid-write leaves the old one whole.
pub fn write_file(f: &std::path::Path, text: &str) {
    if std::fs::read_to_string(f).is_ok_and(|old| old == text) {
        return;
    }
    if let Some(d) = f.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let mut tmp = f.as_os_str().to_owned();
    tmp.push(".new");
    let tmp = PathBuf::from(tmp);
    if std::fs::write(&tmp, text).is_ok() && std::fs::rename(&tmp, f).is_err() {
        let _ = std::fs::write(f, text);
        let _ = std::fs::remove_file(&tmp);
    }
}

/// The user's Vim / Neovim config, first found: (path, contents, is Lua).
pub fn find_vimrc() -> Option<PathBuf> {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from);
    let mut c: Vec<PathBuf> = Vec::new();
    let nvim = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("nvim"))
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .filter(|x| !x.is_empty())
            .map(PathBuf::from)
            .or_else(|| home.as_ref().map(|h| h.join(".config")))
            .map(|d| d.join("nvim"))
    };
    if let Some(n) = &nvim {
        c.push(n.join("init.lua"));
        c.push(n.join("init.vim"));
    }
    if let Some(h) = &home {
        c.push(h.join(".vimrc"));
        c.push(h.join("_vimrc"));
        c.push(h.join(".vim").join("vimrc"));
        c.push(h.join("vimfiles").join("vimrc"));
    }
    c.into_iter().find(|p| p.is_file())
}

// ------------------------------------------------------------------ share codes

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn b64(data: &[u8]) -> String {
    let mut s = String::new();
    for ch in data.chunks(3) {
        let n = (ch[0] as u32) << 16 | (*ch.get(1).unwrap_or(&0) as u32) << 8 | *ch.get(2).unwrap_or(&0) as u32;
        for i in 0..=ch.len() {
            s.push(B64[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    s
}

fn unb64(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let vals: Vec<u32> = s
        .bytes()
        .filter(|c| !c.is_ascii_whitespace() && *c != b'=')
        .map(|c| B64.iter().position(|&x| x == c).or_else(|| match c {
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }).map(|v| v as u32))
        .collect::<Option<_>>()?;
    for ch in vals.chunks(4) {
        let mut n = 0u32;
        for (i, v) in ch.iter().enumerate() {
            n |= v << (18 - 6 * i);
        }
        for i in 0..ch.len().saturating_sub(1) {
            out.push((n >> (16 - 8 * i) & 255) as u8);
        }
    }
    Some(out)
}

/// A share code for these settings: `ZEUX1.` + base64url(deflate(lines)).
pub fn share_code(p: &Prefs, s: Sections) -> String {
    let text: String = p.to_lines(s, false).iter().map(|(k, v)| format!("{k}={}\n", esc(v))).collect();
    let packed = miniz_oxide::deflate::compress_to_vec(text.as_bytes(), 9);
    format!("ZEUX1.{}", b64(&packed))
}

/// What a share code holds, as `key=value` text.
pub fn read_share_code(code: &str) -> Result<String, String> {
    let code = code.trim();
    // FACET1. is the same format from before the app was renamed.
    let body = code.strip_prefix("ZEUX1.").or_else(|| code.strip_prefix("FACET1.")).ok_or("Not a Zeux settings code (it starts with ZEUX1.)")?;
    let packed = unb64(body).ok_or("The code is damaged (not base64)")?;
    let raw = miniz_oxide::inflate::decompress_to_vec_with_limit(&packed, 256 * 1024).map_err(|_| "The code is damaged")?;
    String::from_utf8(raw).map_err(|_| "The code is damaged".into())
}

// ------------------------------------------------------------------ cursor-smith

/// `LOOK_KEYS` indices of the cursor-smith settings Zeux understands
/// (github.com/sadsnake1/cursor-smith, src/settings/settings.ts).
const CS_KEYS: &[(usize, &str)] = &[
    (0, "cursorStyle"),
    (1, "colorDark"),
    (2, "colorLight"),
    (13, "crtEffect"),
    (14, "glow"),
    (28, "caretWidthPx"),
    (31, "flameTrail"),
    (52, "boxHollow"),
    (54, "underlineWidthPx"),
    (70, "cursorOpacity"),
    (74, "trailLength"),
    (75, "trailFadeMs"),
    (76, "blinkingEnabled"),
    (77, "blinkSpeed"),
    (79, "blinkDelayMs"),
    (80, "blinkFade"),
    (85, "smear"),
    (86, "smearStiffness"),
    (87, "smearTrailingStiffness"),
    (88, "smearDamping"),
    (89, "smearTaper"),
    (90, "smearTaperAmount"),
    (91, "smoothEnabled"),
    (93, "smoothness"),
    (94, "catchUpSpeed"),
    (117, "cursorRounded"),
    (120, "smearMaxLength"),
    (121, "smearConserveVolume"),
    (122, "smearVolumeStrength"),
    (123, "caretHeightPct"),
    (145, "smoothStyle"),
];

fn cs_default(key: &str) -> &'static str {
    // cursor-smith's DEFAULT_SETTINGS
    match key {
        "cursorStyle" => "Box",
        "colorDark" => "39ff14",
        "colorLight" => "333333",
        "crtEffect" => "0",
        // off unless the code says so (cursor-smith shows no glow without it)
        "glow" => "0",
        "flameTrail" => "0",
        "caretWidthPx" => "2",
        "boxHollow" => "0",
        "cursorOpacity" => "1",
        "trailLength" => "10",
        "trailFadeMs" => "450",
        "blinkingEnabled" => "1",
        "blinkSpeed" => "1.2",
        "blinkFade" => "0.15",
        "smear" => "1",
        "smearStiffness" => "0.6",
        "smearTrailingStiffness" => "0.4",
        "smoothEnabled" => "0",
        "smoothness" => "0.15",
        "cursorRounded" => "0",
        "caretHeightPct" => "100",
        "smoothStyle" => "ease",
        "underlineWidthPx" => "0",
        "blinkDelayMs" => "0",
        "smearDamping" => "0.8",
        "smearTaper" => "0",
        "smearTaperAmount" => "0.7",
        "catchUpSpeed" => "0.55",
        "smearMaxLength" => "0",
        "smearConserveVolume" => "0",
        "smearVolumeStrength" => "0.3",
        _ => "",
    }
}

fn pct_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// One cursor-smith look body (`0sLine~1cff0000~…`): key → raw value (tag dropped).
fn cs_body(body: &str) -> std::collections::HashMap<&'static str, String> {
    let mut m = std::collections::HashMap::new();
    for field in body.split('~').filter(|f| !f.is_empty()) {
        let digits = field.bytes().take_while(|c| c.is_ascii_digit()).count();
        let Ok(idx) = field[..digits].parse::<usize>() else { continue };
        let Some(&(_, key)) = CS_KEYS.iter().find(|(i, _)| *i == idx) else { continue };
        let rest = &field[digits..];
        let (tag, val) = rest.split_at(1.min(rest.len()));
        let val = match tag {
            "s" | "j" => pct_decode(val),
            _ => val.to_string(),
        };
        m.insert(key, val);
    }
    m
}

/// The shape of one cursor-smith look ("Box" + hollow is our "hollow").
fn cs_shape(m: &std::collections::HashMap<&'static str, String>) -> String {
    let get = |k: &str| m.get(k).cloned().unwrap_or_else(|| cs_default(k).to_string());
    match get("cursorStyle").as_str() {
        "Line" => "line",
        "Underline" => "underline",
        _ if matches!(get("boxHollow").as_str(), "1" | "true") => "hollow",
        _ => "block",
    }
    .into()
}

/// Underline thickness of a look: its own width, or the caret width.
fn cs_underline(m: &std::collections::HashMap<&'static str, String>) -> f32 {
    let get = |k: &str| m.get(k).cloned().unwrap_or_else(|| cs_default(k).to_string()).parse::<f32>().unwrap_or(0.0);
    let u = get("underlineWidthPx");
    (if u > 0.0 { u } else { get("caretWidthPx") }).clamp(1.0, 8.0)
}

fn cs_look(c: &mut Caret, m: &std::collections::HashMap<&'static str, String>, dark: bool) {
    let get = |k: &str| m.get(k).cloned().unwrap_or_else(|| cs_default(k).to_string());
    let num = |k: &str| get(k).parse::<f32>().unwrap_or(0.0);
    let on = |k: &str| matches!(get(k).as_str(), "1" | "true");
    c.shape = cs_shape(m);
    c.hollow = false;
    c.color = format!("#{}", get(if dark { "colorDark" } else { "colorLight" }).trim_start_matches('#'));
    c.width = num("caretWidthPx").clamp(1.0, 6.0);
    c.underline_width = cs_underline(m);
    c.height = (num("caretHeightPct") / 100.0).clamp(0.3, 1.2);
    c.opacity = num("cursorOpacity").clamp(0.1, 1.0);
    c.rounded = on("cursorRounded");
    c.glow = on("glow");
    c.blink = on("blinkingEnabled");
    c.blink_ms = (num("blinkSpeed") * 1000.0).clamp(300.0, 3000.0) as u32;
    c.blink_fade = num("blinkFade") > 0.08;
    c.blink_delay_ms = (num("blinkDelayMs") as u32).min(5000);
    // Motion, translated to Neovide's model (src/caret.rs) rather than copied: cursor-smith
    // glides a box at a catch-up rate and drags a smear behind it (a spring front, a lagging
    // back). Here every corner is a spring; the stiffer the back, the shorter the move, and
    // the more the front outruns the back, the longer the trail.
    let glide = on("smoothEnabled");
    let smear = on("smear");
    c.smooth = glide || smear;
    let rate = 10.0 * 9f32.powf((num("catchUpSpeed").clamp(0.0, 1.0) - 0.3) / 0.5);
    c.short_ms = ((2.3 / rate * 1000.0).round() as u32).clamp(10, 120);
    c.short_override = true;
    if smear {
        let lead = num("smearStiffness").clamp(0.0, 1.0);
        let tail = num("smearTrailingStiffness").clamp(0.0, 1.0);
        c.anim_ms = (60.0 + (1.0 - tail) * 240.0).round() as u32;
        c.trail_size = (0.4 + (lead - tail) * 1.5).clamp(0.0, 1.0);
        let zeta = 0.15 + num("smearDamping").clamp(0.0, 1.0) * 1.15;
        c.bounce = ((1.0 - zeta) / 0.8).clamp(0.0, 1.0);
    } else {
        c.anim_ms = ((2.3 / rate * 2000.0).round() as u32).clamp(40, 400);
        c.trail_size = 0.0;
        c.bounce = 0.0;
    }
    if get("smoothStyle") == "springy" {
        c.bounce = c.bounce.max(0.45);
    }
    c.taper = if on("smearTaper") { num("smearTaperAmount").clamp(0.0, 1.0) } else { 0.0 };
    c.smear_max = num("smearMaxLength").clamp(0.0, 1000.0);
    if on("flameTrail") {
        c.vfx = "torpedo".into();
    }
}

/// Imports a cursor-smith share code (`1|name|…` look, or `2|name|normal|insert|…` Vim preset).
/// Returns the caret and the preset's name.
pub fn import_cursor_smith(code: &str, base: &Caret, dark: bool) -> Result<(Caret, String), String> {
    let code = code.trim();
    let parts: Vec<&str> = code.split('|').collect();
    let err = || "Not a cursor-smith code (it starts with 1| or 2|)".to_string();
    if parts.len() < 3 {
        return Err(err());
    }
    let name = pct_decode(parts[1]);
    let mut c = base.clone();
    match parts[0] {
        "1" => cs_look(&mut c, &cs_body(parts[2]), dark),
        "2" => {
            // normal | insert | visual | replace | command: insert is the everyday caret, the
            // other modes bring their shape
            let insert = parts.get(3).copied().unwrap_or("");
            cs_look(&mut c, &cs_body(insert), dark);
            let mode = |i: usize| parts.get(i).map(|b| cs_body(b));
            if let Some(m) = mode(2) {
                c.normal_shape = cs_shape(&m);
            }
            if let Some(m) = mode(4) {
                c.visual_shape = cs_shape(&m);
            }
            if let Some(m) = mode(5) {
                c.replace_shape = cs_shape(&m);
                if c.replace_shape == "underline" {
                    c.underline_width = cs_underline(&m);
                }
            }
            if let Some(m) = mode(6) {
                c.command_shape = cs_shape(&m);
            }
        }
        _ => return Err(err()),
    }
    Ok((c, name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_share() {
        let mut p = Prefs::default();
        p.vim = true;
        p.macros = vec![('a', "ciwhi<Esc>\nx=1".into())];
        p.caret.vfx = "railgun".into();
        p.theme.preset = Some("Frost".into());
        p.shown.insert("Main".into(), Shown { filters: vec!["matrix".into(), "discord".into()], accounts: vec!["@nn:matrix.org".into()] });
        p.shown.insert("Work.bots".into(), Shown { filters: vec!["mumble".into()], accounts: vec![] });
        let mut q = Prefs::default();
        q.merge_text(&p.to_text());
        assert_eq!(p, q);

        let code = share_code(&p, Sections::ALL);
        assert!(code.starts_with("ZEUX1."));
        let mut r = Prefs::default();
        let seen = r.merge_text(&read_share_code(&code).unwrap());
        assert_eq!(seen, Sections::ALL);
        assert_eq!(r.macros, p.macros);
        assert_eq!(r.caret, p.caret);
        assert!(read_share_code("ZEUX1.@@@").is_err());
        assert_eq!(unb64(&b64(b"hello!?")).unwrap(), b"hello!?");
    }

    #[test]
    fn toml_file() {
        let mut p = Prefs::default();
        p.vim = true;
        p.vimrc = true;
        p.macros = vec![('a', "ciwhi<Esc>\nx=1".into()), ('b', "12".into())];
        p.caret.opacity = 0.8;
        p.caret.width = 2.5;
        p.theme.preset = Some("Frost".into());
        p.theme.font = Some("1984".into());
        p.theme.font_size = Some(16.0);
        p.theme.selection = Some("#56d8f559".into());
        p.theme.mention = Some("#7dd3fc".into());
        p.shown.insert("Main".into(), Shown { filters: vec!["matrix".into()], accounts: vec![] });
        let text = p.to_toml();
        // typed values in [tables], text stays text
        assert!(text.contains("[caret]") && text.contains("opacity = 0.8") && text.contains("blink_ms = 800"), "{text}");
        assert!(text.contains("vim = true") && text.contains("font = \"1984\"") && text.contains("b = \"12\""), "{text}");
        assert!(text.contains("version = 1"));
        let mut q = Prefs::default();
        assert_eq!(q.merge_toml(&text).unwrap(), Sections::ALL);
        assert_eq!(p, q);
        // a hand edit with comments and its own layout reads too
        let mut r = Prefs::default();
        r.merge_toml("# mine\nvim = true\n[caret]\nblink_ms = 500 # faster\nshape = 'block'\n").unwrap();
        assert!(r.vim && r.caret.blink_ms == 500 && r.caret.shape == "block");
        assert!(Prefs::default().merge_toml("[caret\nx = ").is_err());
        // from before each profile had its own: the real profile's
        let mut r = Prefs::default();
        r.merge_toml("filters = \"matrix,discord\"\naccounts_shown = \"\"\n").unwrap();
        assert_eq!(r.shown.get("Main").map(|v| v.filters.len()), Some(2));
    }

    #[test]
    fn cursor_smith() {
        // the "Typer" code from cursor-smith's sources
        let typer = "1|Typer|0sLine~1c31edae~2c147133~3b1~5cededed~6cc2c2c2~9c949494~10c000000~21n0.7~22n0.1~24b0~28n2.7~29b0~31b0~41n4~72n1.4~77n0.8~78n0.55~79n550~80n0.35~85b0~86n0.65~87n0.15~88n0.4~91b1~94n0.6~95n0.9~103b0~119n3~124b1~125b1~126b1~127b1~128b1~129b1~130n14~131n0.7~132n10~133n170~135n1.15~142n1~144b1";
        let (c, name) = import_cursor_smith(typer, &Caret::default(), true).unwrap();
        assert_eq!(name, "Typer");
        assert_eq!(c.shape, "line");
        assert_eq!(c.color, "#31edae");
        assert_eq!(c.width, 2.7);
        assert!(c.smooth && c.blink && c.blink_fade);
        assert_eq!(c.blink_ms, 800);
        assert_eq!(c.trail_size, 0.0);
        let (c, _) = import_cursor_smith("1|My%20cursor|0sLine~1cff0000", &Caret::default(), true).unwrap();
        assert_eq!((c.shape.as_str(), c.color.as_str()), ("line", "#ff0000"));
        assert!(c.smooth && c.trail_size > 0.0);
        assert!(import_cursor_smith("hello", &Caret::default(), true).is_err());
    }

    #[test]
    fn cursor_smith_vim_preset() {
        // a five-mode preset: box / line / hollow box / 3 px underline / line, smear and glide
        let code = "2|%CE%B5%E1%BD%94%CF%81%CE%BF%CE%B9%CE%B1|1cffffff~2c000000~21n0.7~22n0.1~24b0~29b0~31b0~76b0~86n1~87n0.6~88n0.6~91b1~94n0.8~103b0~117b1|0sLine~1cffffff~2c000000~21n0.7~22n0.1~24b0~29b0~31b0~76b0~77n0.9~79n1200~86n1~87n0.6~88n0.6~91b1~94n0.8~103b0~117b1|1cffffff~2c000000~21n0.7~22n0.1~24b0~29b0~31b0~52b1~76b0~86n1~87n0.6~88n0.6~91b1~94n0.8~103b0~117b1|0sUnderline~1cffffff~2c000000~21n0.7~22n0.1~24b0~28n3~29b0~31b0~76b0~86n1~87n0.6~88n0.6~91b1~94n0.8~103b0~117b1|0sLine~1cffffff~2c000000~21n0.7~22n0.1~24b0~29b0~31b0~77n1~86n1~87n0.6~88n0.6~91b1~94n0.8~103b0~117b1";
        let (c, name) = import_cursor_smith(code, &Caret::default(), true).unwrap();
        assert_eq!(name, "εὔροια");
        assert_eq!((c.shape.as_str(), c.normal_shape.as_str(), c.visual_shape.as_str()), ("line", "block", "hollow"));
        assert_eq!((c.replace_shape.as_str(), c.command_shape.as_str()), ("underline", "line"));
        assert_eq!(c.underline_width, 3.0);
        assert_eq!(c.color, "#ffffff");
        // no glow: the code doesn't ask for it
        assert!(c.rounded && !c.glow && c.smooth && !c.blink);
        // a quick move with a long trail and a little bounce, typing near instant
        assert_eq!(c.anim_ms, 156);
        assert_eq!(c.trail_size, 1.0);
        assert!(c.bounce > 0.1 && c.bounce < 0.3, "{}", c.bounce);
        assert!(c.short_ms < 40, "{}", c.short_ms);
        assert_eq!(c.blink_delay_ms, 1200);
    }
}
