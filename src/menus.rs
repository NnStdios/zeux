// Right-click menus: a chat, a DM, a server, a platform, Home, the mic and the headphones.
// The menu's lines come from here; AppState.ctx-menu-pick brings the picked one back.
use crate::*;

/// What a menu is about.
#[derive(Clone, Copy, PartialEq)]
enum Chat {
    Channel { ws: usize, server: usize, channel: usize },
    Dm(usize),
}

thread_local! {
    static OPEN: RefCell<(String, Vec<Chat>, String)> = const { RefCell::new((String::new(), Vec::new(), String::new())) };
}

fn item(id: &str, label: &str) -> MenuItem {
    MenuItem { id: id.into(), label: label.into(), ..Default::default() }
}

fn divider() -> MenuItem {
    MenuItem::default()
}

/// Every chat (not categories, not voice-only rooms) of a server.
fn server_chats(app: &App, ws: usize, server: usize) -> Vec<Chat> {
    let sd = &app.prof().workspaces[ws].servers[server];
    sd.channels.iter().enumerate().filter(|(_, c)| c.kind != "category").map(|(channel, _)| Chat::Channel { ws, server, channel }).collect()
}

fn chats_of(app: &App, what: &str, i: usize) -> (Vec<Chat>, String) {
    let p = app.prof();
    match what {
        "channel" => {
            let Some(&channel) = app.visible.get(i) else { return (vec![], String::new()) };
            let name = p.workspaces[app.ws].servers[app.server].channels.get(channel).map(|c| c.name.clone()).unwrap_or_default();
            (vec![Chat::Channel { ws: app.ws, server: app.server, channel }], name)
        }
        "dm" => (vec![Chat::Dm(i)], p.dms.get(i).map(|d| d.item.name.to_string()).unwrap_or_default()),
        // a room on the open server's page (its index in the server's list)
        "room" => {
            let Some(c) = p.workspaces.get(app.ws).and_then(|w| w.servers.get(app.server)).and_then(|sd| sd.channels.get(i)) else { return (vec![], String::new()) };
            (vec![Chat::Channel { ws: app.ws, server: app.server, channel: i }], c.name.clone())
        }
        "this-server" => {
            if app.prof().workspaces.get(app.ws).and_then(|w| w.servers.get(app.server)).is_none() {
                return (vec![], String::new());
            }
            (server_chats(app, app.ws, app.server), p.workspaces[app.ws].servers[app.server].server.name.to_string())
        }
        "server" => {
            let Some(&(ws, server)) = app.x.rail.get(i) else { return (vec![], String::new()) };
            (server_chats(app, ws, server), p.workspaces[ws].servers[server].server.name.to_string())
        }
        "workspace" => {
            let Some(w) = p.workspaces.get(i) else { return (vec![], String::new()) };
            let mut v = Vec::new();
            for (wi, w2) in p.workspaces.iter().enumerate().skip(1) {
                if i == 0 || wi == i {
                    for si in 0..w2.servers.len() {
                        v.extend(server_chats(app, wi, si));
                    }
                }
            }
            if i == 0 {
                v.extend((0..p.dms.len()).map(Chat::Dm));
            }
            (v, if i == 0 { "Everything".into() } else { w.name.to_string() })
        }
        "inbox" => match p.inbox.get(i).map(|x| x.1) {
            Some(mock::Target::Channel { ws, server, channel }) => (vec![Chat::Channel { ws, server, channel }], p.inbox[i].0.title.to_string()),
            Some(mock::Target::Dm(d)) => (vec![Chat::Dm(d)], p.inbox[i].0.title.to_string()),
            None => (vec![], String::new()),
        },
        _ => (vec![], String::new()),
    }
}

fn is_unread(app: &App, c: Chat) -> bool {
    let p = app.prof();
    match c {
        Chat::Channel { ws, server, channel } => p.workspaces[ws].servers[server].channels.get(channel).is_some_and(|c| c.unread || c.mentions > 0),
        Chat::Dm(i) => p.dms.get(i).is_some_and(|d| d.item.unread > 0 || d.mentions > 0),
    }
}

fn is_muted(app: &App, c: Chat) -> bool {
    let p = app.prof();
    match c {
        Chat::Channel { ws, server, channel } => p.workspaces[ws].servers[server].channels.get(channel).is_some_and(|c| c.muted),
        Chat::Dm(i) => p.dms.get(i).is_some_and(|d| d.item.muted),
    }
}

pub fn open(app: &mut App, ui: &AppWindow, what: &str, i: i32, x: f32, y: f32) {
    let s = st(ui);
    let mut items = Vec::new();
    let mut title = String::new();
    let mut chats = Vec::new();
    match what {
        "mic" => {
            items.push(MenuItem { checked: s.get_mic_muted(), ..item("mute", "Mute microphone") });
            items.push(divider());
            items.push(item("voice-settings", "Voice settings"));
        }
        "deafen" => {
            let (deaf, muted) = (s.get_deafened(), s.get_mic_muted());
            items.push(MenuItem { checked: deaf && muted, hint: "Click".into(), ..item(if deaf { "undeafen" } else { "deafen" }, "Deafen and mute") });
            items.push(MenuItem { checked: deaf && !muted, hint: "Ctrl+click".into(), ..item(if deaf { "undeafen" } else { "deafen-only" }, "Deafen only") });
            items.push(divider());
            items.push(item("voice-settings", "Voice settings"));
        }
        _ => {
            let (c, t) = chats_of(app, what, i.max(0) as usize);
            if c.is_empty() {
                return;
            }
            title = t;
            let unread = c.iter().any(|&c| is_unread(app, c));
            items.push(MenuItem { label: "Mark as read".into(), id: if unread { "read" } else { "" }.into(), hint: if unread { "" } else { "nothing new" }.into(), ..Default::default() });
            // a whole platform or everything: muting all of it is never what you want
            if what != "workspace" {
                let muted = c.iter().all(|&c| is_muted(app, c));
                let label = match (what, muted) {
                    ("server" | "this-server", false) => "Mute every room",
                    ("server" | "this-server", true) => "Unmute every room",
                    (_, false) => "Mute",
                    (_, true) => "Unmute",
                };
                items.push(item(if muted { "unmute" } else { "mute" }, label));
            }
            if what == "dm" {
                items.push(divider());
                items.push(item("profile", "Profile"));
            }
            chats = c;
        }
    }
    OPEN.with(|o| *o.borrow_mut() = (what.to_string(), chats, title.clone()));
    s.set_ctx_menu_title(title.into());
    s.set_ctx_menu_items(model(items));
    s.set_ctx_menu_x(x);
    s.set_ctx_menu_y(y);
    s.set_show_ctx_menu(true);
}

thread_local! {
    /// The mic was muted when a regular deafen began (undeafening puts it back).
    static MUTED_BEFORE_DEAFEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The headphones button: deafen mutes too, undeafen puts the mic back how it was.
pub fn toggle_deafen(app: &mut App, ui: &AppWindow) {
    let s = st(ui);
    if s.get_deafened() {
        undeafen(ui);
    } else {
        MUTED_BEFORE_DEAFEN.with(|m| m.set(s.get_mic_muted()));
        s.set_deafened(true);
        s.set_mic_muted(true);
    }
    voice_changed(app, ui);
}

fn undeafen(ui: &AppWindow) {
    let s = st(ui);
    s.set_deafened(false);
    s.set_mic_muted(MUTED_BEFORE_DEAFEN.with(|m| m.get()));
}

/// The mic button. Unmuting while deafened (and muted by it) undeafens too, as you can't
/// talk to people you can't hear; after a deafen-only the mic is free.
pub fn toggle_mute(app: &mut App, ui: &AppWindow) {
    let s = st(ui);
    if s.get_mic_muted() && s.get_deafened() {
        s.set_deafened(false);
        s.set_mic_muted(false);
    } else {
        s.set_mic_muted(!s.get_mic_muted());
    }
    MUTED_BEFORE_DEAFEN.with(|m| m.set(false));
    voice_changed(app, ui);
}

fn voice_changed(app: &mut App, ui: &AppWindow) {
    update_me_in_voice(app, ui);
    backend::self_state(ui);
}

/// A menu's action without showing the menu ("Mark all as read" on a server's page).
pub fn pick_on(app: &mut App, ui: &AppWindow, what: &str, i: usize, id: &str) {
    let (chats, title) = chats_of(app, what, i);
    OPEN.with(|o| *o.borrow_mut() = (what.to_string(), chats, title));
    pick(app, ui, id);
}

pub fn pick(app: &mut App, ui: &AppWindow, id: &str) {
    let s = st(ui);
    let (what, chats, title) = OPEN.with(|o| o.borrow().clone());
    match id {
        "mute" if what == "mic" => toggle_mute(app, ui),
        "deafen" => {
            if !s.get_deafened() {
                toggle_deafen(app, ui);
            }
        }
        "deafen-only" => {
            MUTED_BEFORE_DEAFEN.with(|m| m.set(s.get_mic_muted()));
            s.set_deafened(true);
            voice_changed(app, ui);
        }
        "undeafen" => {
            if s.get_deafened() {
                undeafen(ui);
                voice_changed(app, ui);
            }
        }
        "voice-settings" => open_settings(ui, 2),
        "read" => mark_read(app, ui, &chats),
        "mute" | "unmute" => set_muted(app, ui, &chats, id == "mute"),
        "profile" => {
            let (x, y) = (s.get_ctx_menu_x(), s.get_ctx_menu_y());
            features::show_user(app, ui, &title, x, y, false);
        }
        _ => {}
    }
}

fn mark_read(app: &mut App, ui: &AppWindow, chats: &[Chat]) {
    let mut rooms = Vec::new();
    {
        let p = app.prof_mut();
        for &c in chats {
            match c {
                Chat::Channel { ws, server, channel } => {
                    let sd = &mut p.workspaces[ws].servers[server];
                    let id = sd.server.id.to_string();
                    let Some(ch) = sd.channels.get_mut(channel) else { continue };
                    if ch.unread || ch.mentions > 0 {
                        ch.unread = false;
                        ch.mentions = 0;
                        rooms.push((id, ch.id.clone(), None));
                    }
                }
                Chat::Dm(i) => {
                    let Some(d) = p.dms.get_mut(i) else { continue };
                    if d.item.unread > 0 || d.mentions > 0 {
                        d.item.unread = 0;
                        d.mentions = 0;
                        rooms.push((String::new(), String::new(), Some(i)));
                    }
                }
            }
        }
        p.inbox.retain(|(_, t)| {
            !chats.iter().any(|&c| match (c, *t) {
                (Chat::Channel { ws, server, channel }, mock::Target::Channel { ws: w, server: s, channel: ch }) => (ws, server, channel) == (w, s, ch),
                (Chat::Dm(a), mock::Target::Dm(b)) => a == b,
                _ => false,
            })
        });
    }
    backend::mark_read(app, &rooms);
    refresh_after(app, ui);
}

fn set_muted(app: &mut App, ui: &AppWindow, chats: &[Chat], muted: bool) {
    let mut rooms = Vec::new();
    {
        let p = app.prof_mut();
        for &c in chats {
            match c {
                Chat::Channel { ws, server, channel } => {
                    let sd = &mut p.workspaces[ws].servers[server];
                    let id = sd.server.id.to_string();
                    let Some(ch) = sd.channels.get_mut(channel) else { continue };
                    ch.muted = muted;
                    if muted {
                        ch.unread = false;
                    }
                    rooms.push((id, ch.id.clone(), None));
                }
                Chat::Dm(i) => {
                    let Some(d) = p.dms.get_mut(i) else { continue };
                    d.item.muted = muted;
                    rooms.push((String::new(), String::new(), Some(i)));
                }
            }
        }
    }
    backend::set_muted(app, &rooms, muted);
    refresh_after(app, ui);
}

fn refresh_after(app: &mut App, ui: &AppWindow) {
    let s = st(ui);
    s.set_inbox(model(app.prof().inbox.iter().map(|(i, _)| i.clone()).collect()));
    refresh_workspaces(app, ui);
    refresh_servers(app, ui);
    if app.ws > 0 {
        refresh_channels(app, ui);
    }
    features::refresh_dms(app, ui);
}
