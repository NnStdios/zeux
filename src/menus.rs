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
    /// The server a server menu is about (workspace, server).
    static OPEN_SERVER: std::cell::Cell<Option<(usize, usize)>> = const { std::cell::Cell::new(None) };
    /// The rail row a server or folder menu is about.
    static OPEN_ROW: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// The message a message menu is about.
    static OPEN_MSG: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A server menu's server: the rail's `i`th, or the open one.
fn server_at(app: &App, what: &str, i: usize) -> Option<(usize, usize)> {
    let at = match what {
        "server" => app.x.rail.get(i).copied().filter(|&(w, _)| w != features::FOLDER),
        "this-server" => Some((app.ws, app.server)),
        _ => None,
    }?;
    app.prof().workspaces.get(at.0).and_then(|w| w.servers.get(at.1)).map(|_| at)
}

/// Moving a rail row (a server or a folder) and putting servers in folders.
fn order_items(app: &App, i: usize) -> Vec<MenuItem> {
    use crate::rail::Row;
    let Some(row) = app.x.rail_rows.get(i) else { return vec![] };
    let mut v = vec![divider(), item("rail:up", "Move up"), item("rail:down", "Move down")];
    match row {
        Row::Folder { open, .. } => {
            v.insert(0, item("rail:toggle", if *open { "Close folder" } else { "Open folder" }));
            v.insert(1, item("rail:rename", "Rename folder…"));
            v.push(divider());
            v.push(item("rail:ungroup", "Ungroup"));
        }
        Row::Server { folder, .. } => {
            v.push(item("rail:top", "Move to top"));
            v.push(divider());
            match folder {
                Some(_) => v.push(item("rail:out", "Take out of folder")),
                None => v.push(item("rail:new-folder", "New folder…")),
            }
            for (f, name) in app.x.order.folders() {
                if Some(f) != *folder && app.x.rail_rows.iter().any(|r| matches!(r, Row::Folder { id, .. } if *id == f)) {
                    let name = if name.is_empty() { "Folder".to_string() } else { name };
                    v.push(item(&format!("rail:into:{f}"), &format!("Move to {name}")));
                }
            }
            if backend::can_hide(app) {
                v.push(divider());
                v.push(item("hide-server", "Hide in this profile"));
            }
        }
    }
    v
}

/// Connect / Disconnect and Remove for a Mumble server (on the real accounts).
fn link_items(app: &App, at: Option<(usize, usize)>) -> Vec<MenuItem> {
    let Some((ws, sv)) = at else { return vec![] };
    let sd = &app.prof().workspaces[ws].servers[sv];
    if !backend::caps(&sd.server.protocol).saved_servers || app.p != 0 || !backend::is_real(app) {
        return vec![];
    }
    let mut v = Vec::new();
    if sd.offline.is_empty() || sd.connecting {
        v.push(item("link-disconnect", if sd.connecting { "Stop connecting" } else { "Disconnect" }));
    } else {
        v.push(item("link-connect", "Connect"));
    }
    v.push(MenuItem { checked: sd.kept, ..item("link-keep", "Keep its chat on this computer") });
    v.push(item("link-remove", "Remove server"));
    v
}

/// A server's picture, as a person's in their profile card: open it whole, copy or save it.
fn picture_items(app: &App, at: Option<(usize, usize)>) -> Vec<MenuItem> {
    let Some((ws, sv)) = at else { return vec![] };
    if app.prof().workspaces[ws].servers[sv].server.avatar.is_empty() {
        return vec![];
    }
    vec![divider(), icon(item("srv-av:view", "Open picture"), "eye"), icon(item("srv-av:copy", "Copy picture"), "copy"), icon(item("srv-av:save", "Save picture as…"), "download")]
}

fn item(id: &str, label: &str) -> MenuItem {
    MenuItem { id: id.into(), label: label.into(), ..Default::default() }
}

/// A line with an icon left of its label (ui/overlays.slint's `icon-of` has the names).
fn icon(m: MenuItem, name: &str) -> MenuItem {
    MenuItem { icon: name.into(), ..m }
}

/// Puts a menu's lines up. When some have an icon, the rest keep its room, so the labels line up.
fn show_items(s: &AppState, mut items: Vec<MenuItem>) {
    if items.iter().any(|m| !m.icon.is_empty()) {
        for m in items.iter_mut().filter(|m| m.icon.is_empty() && !m.label.is_empty()) {
            m.icon = "none".into();
        }
    }
    s.set_ctx_menu_items(model(items));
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
            if ws == features::FOLDER {
                let chats = features::folder_members(app, i).into_iter().flat_map(|(w, s)| server_chats(app, w, s)).collect();
                let name = app.x.order.folder(server as u32).map(|f| f.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| "Folder".into());
                return (chats, name);
            }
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

/// The open chat, as a menu's chat.
fn open_chat(app: &App) -> Option<Chat> {
    if app.ws == 0 {
        return app.dm.map(Chat::Dm);
    }
    let sd = app.prof().workspaces.get(app.ws)?.servers.get(app.server)?;
    sd.channels.get(app.channel).filter(|c| c.kind != "category").map(|_| Chat::Channel { ws: app.ws, server: app.server, channel: app.channel })
}

/// How the open chat notifies you: "all", "mentions" or "mute".
fn notify_level(app: &App) -> &'static str {
    let p = app.prof();
    let (muted, mentions) = match open_chat(app) {
        Some(Chat::Channel { ws, server, channel }) => p.workspaces[ws].servers[server].channels.get(channel).map_or((false, false), |c| (c.muted, c.mentions_only)),
        Some(Chat::Dm(i)) => p.dms.get(i).map_or((false, false), |d| (d.item.muted, d.mentions_only)),
        None => (false, false),
    };
    if muted {
        "mute"
    } else if mentions {
        "mentions"
    } else {
        "all"
    }
}

/// The header's bell shows how the open chat notifies you.
pub fn show_notify(app: &App, ui: &AppWindow) {
    st(ui).set_chat_notify(notify_level(app).into());
}

/// The bell in a chat's header: when the chat notifies you (Mumble has no mentions).
pub fn open_notify(app: &mut App, ui: &AppWindow, x: f32, y: f32) {
    let Some(c) = open_chat(app) else { return };
    let s = st(ui);
    let level = notify_level(app);
    let mut items = vec![MenuItem { checked: level == "all", ..icon(item("notify:all", "All messages"), "bell") }];
    if backend::caps(&s.get_server_protocol()).mentions_only {
        items.push(MenuItem { checked: level == "mentions", ..icon(item("notify:mentions", "Only @mentions"), "at") });
    }
    items.push(MenuItem { checked: level == "mute", hint: "Muted".into(), ..icon(item("notify:mute", "Nothing"), "bell-off") });
    let title = "Notifications".to_string();
    OPEN.with(|o| *o.borrow_mut() = ("notify".into(), vec![c], title.clone()));
    s.set_ctx_menu_title(title.into());
    show_items(&s, items);
    s.set_ctx_menu_x(x);
    s.set_ctx_menu_y(y);
    s.set_ctx_menu_up(false);
    s.set_show_ctx_menu(true);
}

/// A chat notifies for everything or only for mentions (and is not muted any more).
fn set_notify(app: &mut App, ui: &AppWindow, chats: &[Chat], mentions: bool) {
    let mut rooms = Vec::new();
    {
        let p = app.prof_mut();
        for &c in chats {
            match c {
                Chat::Channel { ws, server, channel } => {
                    let sd = &mut p.workspaces[ws].servers[server];
                    let id = sd.server.id.to_string();
                    let Some(ch) = sd.channels.get_mut(channel) else { continue };
                    ch.muted = false;
                    ch.mentions_only = mentions;
                    rooms.push((id, ch.id.clone(), None));
                }
                Chat::Dm(i) => {
                    let Some(d) = p.dms.get_mut(i) else { continue };
                    d.item.muted = false;
                    d.mentions_only = mentions;
                    rooms.push((String::new(), String::new(), Some(i)));
                }
            }
        }
    }
    backend::set_notify(app, &rooms, mentions);
    refresh_after(app, ui);
}

/// A menu that opens upward from (x, y): the user panel's (your picture, your name).
pub fn open_up(app: &mut App, ui: &AppWindow, what: &str, x: f32, y: f32) {
    open(app, ui, what, 0, x, y);
    st(ui).set_ctx_menu_up(true);
}

/// What a menu's "settings" line opens: the space's, or its one room's.
fn settings_at(what: &str, chats: &[Chat], server: Option<(usize, usize)>) -> Option<backend::SettingsAt> {
    use backend::SettingsAt;
    match (what, chats) {
        ("server" | "this-server", _) => server.map(|(ws, sv)| SettingsAt::Space(ws, sv)),
        ("channel" | "room", &[Chat::Channel { ws, server, channel }]) => Some(SettingsAt::Room(ws, server, channel)),
        ("dm", &[Chat::Dm(i)]) => Some(SettingsAt::Dm(i)),
        _ => None,
    }
}

/// What a Matrix space's or room's menu has of its own: its settings, and rooms to put in it.
fn space_items(app: &App, what: &str, chats: &[Chat], at: Option<(usize, usize)>) -> Vec<MenuItem> {
    let mut items = Vec::new();
    if !matches!(what, "channel" | "room") && at.is_some_and(|(ws, sv)| backend::takes_rooms(app, ws, sv)) {
        items.push(icon(item("new-room", "New room…"), "hash"));
        items.push(icon(item("add-rooms", "Add rooms you're in…"), "link"));
    }
    if let Some(to) = settings_at(what, chats, at).filter(|&to| backend::has_settings(app, to)) {
        let label = if matches!(to, backend::SettingsAt::Space(..)) { "Space settings…" } else { "Room settings…" };
        items.push(icon(item("room-settings", label), "settings"));
    }
    if let (true, &[Chat::Channel { ws, server, .. }]) = (matches!(what, "channel" | "room"), chats) {
        if backend::takes_rooms(app, ws, server) {
            items.push(icon(item("drop-room", "Take out of the space…"), "x"));
        }
    }
    items
}

/// Your picture's menu: your profile, your addresses to copy, accounts, settings.
fn me_items(app: &App, ui: &AppWindow) -> Vec<MenuItem> {
    let now = st(ui).get_presence_state();
    let mut items = vec![item("profile-me", "View profile"), divider()];
    for (id, label, hint) in [("online", "Online", ""), ("idle", "Away", ""), ("dnd", "Do not disturb", "no notifications"), ("invisible", "Invisible", "look offline")] {
        let until = if id == "dnd" && now == "dnd" { crate::later::dnd_until(&crate::status::whose()) } else { None };
        items.push(MenuItem { checked: now.as_str() == id, keep: true, hint: until.unwrap_or(hint.to_string()).into(), ..item(&format!("pres:{id}"), label) });
        if id == "dnd" {
            items.push(MenuItem { keep: true, ..item("dnd-for:60", "· for an hour") });
            items.push(MenuItem { keep: true, ..item("dnd-for:", "· until tomorrow, 8:00") });
        }
    }
    items.push(divider());
    for (i, a) in app.prof().accounts.iter().enumerate() {
        items.push(item(&format!("copy:{i}"), &format!("Copy {}", a.handle)));
    }
    if !app.prof().accounts.is_empty() {
        items.push(divider());
    }
    items.push(item("saved", "Saved messages"));
    items.push(item("manage-accounts", "Accounts"));
    items.push(item("settings", "Settings"));
    items
}

/// The keys on a message picked in the timeline, each with the action it runs (the message
/// menu's `msg:<action>`, and a few of the keyboard's own). The timeline's keys and the menu's
/// hints both come from here, so a key shown is the key that works. Keys are as typed: a
/// capital means Shift; Ctrl+ combinations are written with the capital letter.
pub const MESSAGE_KEYS: &[(&str, &str)] = &[
    ("r", "reply"),
    ("e", "edit"),
    ("+", "react"),
    ("=", "react"),
    ("f", "forward"),
    ("t", "thread"),
    ("p", "pin"),
    // into vim's own register (`p` in the message box puts it); the system clipboard is Ctrl+Shift+C
    ("y", "yank"),
    ("Ctrl+Shift+C", "copy"),
    ("Ctrl+C", "copy"),
    ("o", "open"),
    ("m", "menu"),
    ("Menu", "menu"),
    // (Backspace comes as this too)
    ("Delete", "delete"),
];

/// The key shown for a message action (the first one in `MESSAGE_KEYS`).
pub fn message_key_for(action: &str) -> Option<&'static str> {
    let action = if action == "unpin" { "pin" } else { action };
    MESSAGE_KEYS.iter().find(|(_, a)| *a == action).map(|(k, _)| *k)
}

/// A key on message `mi` picked in the timeline: true when it is one of `MESSAGE_KEYS`.
pub fn message_key(app: &mut App, ui: &AppWindow, mi: usize, key: &str) -> bool {
    let Some(&(_, action)) = MESSAGE_KEYS.iter().find(|(k, _)| *k == key) else { return false };
    let Some(m) = app.messages.row_data(mi) else { return true };
    if (m.failed || m.waiting) && !matches!(action, "menu" | "yank" | "copy" | "open") {
        return true;
    }
    let s = st(ui);
    // where the picked message is: the menu and the pickers open at it
    let (x, y, h) = (s.get_pick_x(), s.get_pick_y(), s.get_pick_h());
    match action {
        "menu" => open(app, ui, "message", mi as i32, x + 72.0, y + h.min(40.0)),
        "react" => {
            s.set_react_x(x + 380.0);
            s.set_react_y(y + h.min(48.0));
            s.set_react_for(mi as i32);
        }
        "yank" => features::yank(app, ui, &m.text, false, false),
        "pin" => message_action(app, ui, mi, if m.pinned { "unpin" } else { "pin" }),
        // only what its menu offers to delete
        "delete" if !(m.own && backend::chat_caps(ui).redactions || m.may_delete) || m.pending || !backend::real_chat(app) => return false,
        // a picture opens, else whoever sent it
        "open" if m.media_kind.is_empty() => features::open_user(app, ui, &m.author, x + 80.0, y + h.min(48.0)),
        _ => message_action(app, ui, mi, action),
    }
    true
}

/// A message's menu: reply, react, copy, its file, delete.
fn message_items(app: &App, ui: &AppWindow, mi: usize) -> Vec<MenuItem> {
    let Some(m) = app.messages.row_data(mi) else { return vec![] };
    let caps = backend::chat_caps(ui);
    let mut v = Vec::new();
    // not sent: there's nothing yet to answer, forward or pin
    if m.failed || m.waiting {
        if caps.reactions || caps.replies {
            if m.failed && caps.resend {
                v.push(icon(item("msg:resend", "Send again"), "send"));
            }
            v.push(icon(item("msg:unsend", if m.failed { "Delete" } else { "Don't send" }), "x"));
        }
        if !m.text.is_empty() {
            v.push(MenuItem { hint: message_key_for("copy").unwrap_or_default().into(), ..icon(item("msg:copy", "Copy text"), "copy") });
        }
        return v;
    }
    // in text selected by a drag across messages: copy it with their names, first
    if let Some((a, b, _)) = crate::cross_messages().filter(|(a, b, _)| a != b && (*a..=*b).contains(&mi)) {
        let n = b - a + 1;
        v.push(MenuItem { hint: "Ctrl+C".into(), ..icon(item("msg:copy-msgs", &format!("Copy {n} messages")), "copy") });
        v.push(divider());
    }
    if !m.pending {
        if caps.reactions {
            // (a finger has no toolbar to pass on its way to the menu)
            if st(ui).get_touch() {
                v.push(MenuItem { hint: "msg:react-with:".into(), ..item("quick-react", "-") });
            }
            v.push(icon(item("msg:react", "Add reaction…"), "smile"));
        }
        if caps.edits && crate::editable(&m) && backend::real_chat(app) {
            v.push(icon(item("msg:edit", "Edit message"), "edit"));
        }
        if caps.replies {
            v.push(icon(item("msg:reply", "Reply"), "reply"));
        }
        if !m.text.is_empty() && !m.system {
            v.push(icon(item("msg:quote", "Quote"), "reply"));
        }
    }
    // (it goes to chats of the same account)
    if !m.pending && !m.system && !caps.read_only {
        v.push(icon(item("msg:forward", "Forward"), "forward"));
    }
    // its thread (threads don't nest: none inside one)
    let threads = caps.threads && (caps.new_threads || crate::threads::has_one(&m));
    if threads && !m.pending && !m.system && crate::threads::current(app).is_none() {
        v.push(icon(item("msg:thread", if crate::threads::has_one(&m) { "Open thread" } else { "Create thread" }), "thread"));
    }
    if !v.is_empty() {
        v.push(divider());
    }
    if caps.pinning && !m.pending && !m.system {
        v.push(icon(if m.pinned { item("msg:unpin", "Unpin message") } else { item("msg:pin", "Pin message") }, "pin"));
    }
    if m.edited && !m.pending && backend::chat_protocol(app) == "matrix" {
        v.push(icon(item("msg:edits", "Earlier versions"), "edit"));
    }
    if backend::covered(&m) {
        v.push(icon(item("msg:uncover", "Show hidden text"), "eye"));
    }
    if !m.text.is_empty() {
        v.push(icon(item("msg:copy", "Copy text"), "copy"));
    }
    // the links in it: one line each (the site beside it when there are several)
    let links = links_in(&m.text);
    for (i, l) in links.iter().enumerate() {
        let hint = if links.len() > 1 { site_of(l) } else { String::new() };
        v.push(MenuItem { hint: hint.into(), ..icon(item(&format!("msg:copy-link:{i}"), "Copy link"), "link") });
    }
    for (i, l) in links.iter().enumerate() {
        let hint = if links.len() > 1 { site_of(l) } else { "Shift+click".into() };
        v.push(MenuItem { hint: hint.into(), ..icon(item(&format!("msg:private:{i}"), "Open in a private window"), "lock") });
    }
    if (caps.reactions || caps.replies) && backend::real_chat(app) && !m.pending {
        v.push(icon(item("msg:link", "Copy message link"), "link"));
    }
    if !m.pending && !m.system {
        v.push(icon(item("msg:copy-id", "Copy message ID"), "hash"));
    }
    if (caps.reactions || caps.replies) && backend::real_chat(app) && !m.pending && !m.system {
        v.push(icon(item("msg:save-it", if crate::saved::has(&m.id) { "Remove from saved" } else { "Save message" }), "star"));
        v.push(match crate::later::reminder_at(&m.id) {
            Some(at) => MenuItem { hint: at.into(), ..icon(item("msg:unremind", "Forget the reminder"), "bell-off") },
            None => icon(item("msg:remind", "Remind me…"), "bell"),
        });
    }
    if !m.media_kind.is_empty() {
        v.push(divider());
        let picture = m.media_kind == "image" || m.media_kind == "sticker";
        v.push(icon(item("msg:open", if picture { "Open" } else { "Play" }), if picture { "eye" } else { "play" }));
        if m.media_kind == "image" || m.media_kind == "sticker" {
            v.push(icon(item("msg:copy-media", "Copy image"), "copy"));
        }
        v.push(icon(item("msg:save", "Save as…"), "download"));
    }
    if (m.own && caps.redactions || m.may_delete) && backend::real_chat(app) && !m.pending {
        v.push(divider());
        v.push(MenuItem { danger: true, ..icon(item("msg:delete", "Delete message"), "x") });
    }
    if !m.own && !m.system && !m.pending && backend::chat_protocol(app) == "matrix" {
        v.push(divider());
        v.push(MenuItem { danger: true, ..icon(item("msg:report", "Report message…"), "shield") });
    }
    // each action's key, from the one table the keyboard uses
    for it in v.iter_mut() {
        if let Some(k) = it.id.strip_prefix("msg:").and_then(message_key_for) {
            if it.hint.is_empty() {
                it.hint = k.into();
            }
        }
    }
    while v.last().is_some_and(|m| m.id.is_empty()) {
        v.pop();
    }
    v
}

/// The menu of a message in the title bar's notifications: what its menu in the chat has that
/// works without the chat open, and its notification's own.
fn notice_items(p: &crate::notify::Picked) -> Vec<MenuItem> {
    let mut v = Vec::new();
    let text = p.msg.as_ref().map(|m| m.text.to_string()).unwrap_or_else(|| p.text.clone());
    if !p.event.is_empty() {
        // (the menu draws this line as the row of them)
        v.push(MenuItem { hint: "nt:react-with:".into(), ..item("quick-react", "-") });
        v.push(icon(item("nt:react", "Add reaction…"), "smile"));
        if p.msg.is_some() {
            v.push(icon(item("nt:reply", "Reply"), "reply"));
        }
        v.push(divider());
    }
    if !text.is_empty() {
        v.push(icon(item("nt:copy", "Copy text"), "copy"));
    }
    let links = links_in(&text);
    for (i, l) in links.iter().enumerate() {
        let hint = if links.len() > 1 { site_of(l) } else { String::new() };
        v.push(MenuItem { hint: hint.into(), ..icon(item(&format!("nt:copy-link:{i}"), "Copy link"), "link") });
    }
    if !p.event.is_empty() {
        v.push(icon(item("nt:link", "Copy message link"), "link"));
        v.push(icon(item("nt:copy-id", "Copy message ID"), "hash"));
    }
    v.push(divider());
    v.push(icon(item("nt:open", "Open chat"), "eye"));
    v.push(icon(item("nt:read", "Mark as read"), "check"));
    if p.island {
        v.push(icon(item("nt:dismiss", "Dismiss"), "x"));
        v.push(icon(item("nt:away", "Dismiss all"), "x"));
    }
    if v.first().is_some_and(|m| m.id.is_empty()) {
        v.remove(0);
    }
    v
}

/// A pick in a notification message's menu.
fn notice_pick(app: &mut App, ui: &AppWindow, what: &str) {
    let s = st(ui);
    let Some(p) = crate::notify::picked() else { return };
    let text = p.msg.as_ref().map(|m| m.text.to_string()).unwrap_or_else(|| p.text.clone());
    match what {
        "react" => {
            // the picker opens where the menu was, and the notification waits for it
            s.set_react_x(s.get_ctx_menu_x() + 340.0);
            s.set_react_y(s.get_ctx_menu_y());
            s.set_react_for(crate::NOTICE_REACT);
            return;
        }
        _ if what.starts_with("react-with:") => {
            crate::notice_react(app, ui, &p, &what[11..]);
            // (it stays a moment, its reaction on it)
        }
        "reply" => {
            if let Some(m) = &p.msg {
                crate::reply_from_notice(app, ui, &p.account, &p.room, &p.event, &m.author, &m.text);
            }
        }
        "copy" => features::copy_text(ui, &text),
        "link" => features::copy_text(ui, &backend::message_link(&p.account, &p.room, &p.event)),
        "copy-id" => features::copy_text(ui, &p.event),
        "open" => {
            crate::open_chat_of(app, ui, &p.account, &p.room);
        }
        "read" => {
            if let Some(t) = backend::target_of(app, &p.account, &p.room) {
                let c = match t {
                    mock::Target::Dm(i) => Chat::Dm(i),
                    mock::Target::Channel { ws, server, channel } => Chat::Channel { ws, server, channel },
                };
                mark_read(app, ui, &[c]);
            }
            crate::notify::dismiss_chat(ui, &p.account, &p.room);
        }
        "dismiss" => crate::notify::dismiss_chat(ui, &p.account, &p.room),
        "away" => crate::notify::away(ui),
        _ if what.starts_with("copy-link:") => {
            if let Some(l) = what[10..].parse::<usize>().ok().and_then(|i| links_in(&text).into_iter().nth(i)) {
                features::copy_text(ui, &l);
            }
        }
        _ => {}
    }
    crate::notify::pick(None);
}

/// Your name's menu: which accounts are shown (those on the platforms the rail shows).
fn account_items(app: &App) -> Vec<MenuItem> {
    let listed = features::listed_accounts(app);
    let picked: Vec<String> = app.x.accounts_shown.iter().filter(|h| listed.iter().any(|a| a.handle.as_str() == h.as_str())).cloned().collect();
    let mut items = vec![MenuItem { checked: picked.is_empty(), keep: true, ..item("acc-all", "All accounts") }, divider()];
    for a in &listed {
        let i = app.prof().accounts.iter().position(|b| b.handle == a.handle).unwrap_or(0);
        items.push(MenuItem {
            checked: picked.iter().any(|h| h.as_str() == a.handle.as_str()),
            keep: true,
            hint: backend::caps(&a.protocol).name.into(),
            copy: a.handle.clone(),
            ..item(&format!("acc:{i}"), &a.handle)
        });
    }
    let hidden = app.prof().accounts.len() - listed.len();
    if hidden > 0 {
        items.push(divider());
        items.push(MenuItem { hint: "rail filter".into(), ..item("", &format!("{hidden} more on hidden platforms")) });
    }
    items
}

thread_local! {
    /// The message of an inbox row its menu is for (`open_inbox_line`; none: its latest).
    static INBOX_LINE: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// The menu of inbox row `i`'s `j`-th message.
pub fn open_inbox_line(app: &mut App, ui: &AppWindow, i: i32, j: i32, x: f32, y: f32) {
    INBOX_LINE.with(|l| l.set(usize::try_from(j).ok()));
    open(app, ui, "inbox", i, x, y);
    INBOX_LINE.with(|l| l.set(None));
}

pub fn open(app: &mut App, ui: &AppWindow, what: &str, i: i32, x: f32, y: f32) {
    let s = st(ui);
    s.set_ctx_menu_up(false);
    // your bar's menus come with its width; the rest have the usual one
    if !matches!(what, "me" | "accounts") {
        s.set_ctx_menu_w(0.0);
    }
    let mut items = Vec::new();
    let mut title = String::new();
    let mut chats = Vec::new();
    // (only a notification's menu is about the message `notify::picked` has)
    if what != "notice" {
        crate::notify::pick(None);
    }
    match what {
        "notice" => {
            let Some(p) = crate::notify::picked() else { return };
            items = notice_items(&p);
        }
        "me" => {
            title = s.get_me_name().to_string();
            items = me_items(app, ui);
        }
        "accounts" => {
            title = "Show accounts".into();
            items = account_items(app);
        }
        // the picture viewer
        "viewer" => {
            items.push(icon(item("vw:copy", "Copy picture"), "copy"));
            if !s.get_viewer_upload() {
                items.push(icon(item("vw:save", "Save picture as…"), "download"));
            }
            if s.get_viewer_has_link() {
                items.push(icon(item("vw:link", "Copy link to message"), "link"));
            }
            items.push(divider());
            items.push(icon(item("vw:fit", "Fit to window"), "fit"));
            items.push(icon(item("vw:actual", "Actual size"), "zoom-in"));
            items.push(MenuItem { hint: "R".into(), ..icon(item("vw:turn-right", "Turn right"), "rotate-cw") });
            items.push(MenuItem { hint: "Shift+R".into(), ..icon(item("vw:turn-left", "Turn left"), "rotate-ccw") });
            items.push(divider());
            items.push(icon(item("vw:close", "Close"), "x"));
        }
        // the profile card's picture
        "user-avatar" => {
            items.push(icon(item("av:view", "Open picture"), "eye"));
            items.push(icon(item("av:copy", "Copy picture"), "copy"));
            items.push(icon(item("av:save", "Save picture as…"), "download"));
        }
        "message" => {
            let mi = i.max(0) as usize;
            OPEN_MSG.with(|o| o.set(mi));
            items = message_items(app, ui, mi);
            if items.is_empty() {
                return;
            }
        }
        // the message box's +
        "plus" => {
            items.push(icon(item("plus:file", "Send files…"), "paperclip"));
            if backend::takes_polls(app) {
                items.push(MenuItem { hint: "/poll".into(), ..icon(item("plus:poll", "New poll…"), "poll") });
            }
            if let Some((account, room)) = backend::open_key(app) {
                items.push(icon(item("plus:later", "Send this later…"), "send"));
                let waiting = crate::later::waiting(&account, &room);
                if !waiting.is_empty() {
                    items.push(divider());
                }
                for (at, text, when) in waiting {
                    let line: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
                    let short: String = line.chars().take(28).collect();
                    let dots = if short.len() < line.len() { "…" } else { "" };
                    items.push(MenuItem { hint: when.into(), ..icon(item(&format!("plus:back:{at}"), &format!("Take back: {short}{dots}")), "x") });
                }
            }
        }
        "mic" => {
            items.push(MenuItem { checked: s.get_mic_muted(), ..icon(item("mute", "Mute microphone"), "mic-off") });
            items.push(divider());
            items.push(icon(item("voice-settings", "Voice settings"), "settings"));
        }
        "camera" => {
            crate::callview::ask_cameras();
            title = "Your camera".into();
            items = camera_items(ui);
        }
        "deafen" => {
            let (deaf, muted) = (s.get_deafened(), s.get_mic_muted());
            items.push(MenuItem { checked: deaf && muted, hint: "Click".into(), ..icon(item(if deaf { "undeafen" } else { "deafen" }, "Deafen and mute"), "headphones-off") });
            items.push(MenuItem { checked: deaf && !muted, hint: "Ctrl+click".into(), ..icon(item(if deaf { "undeafen" } else { "deafen-only" }, "Deafen only"), "headphones-off") });
            items.push(divider());
            items.push(icon(item("voice-settings", "Voice settings"), "settings"));
        }
        _ => {
            let (c, t) = chats_of(app, what, i.max(0) as usize);
            let at = server_at(app, what, i.max(0) as usize);
            OPEN_SERVER.with(|o| o.set(at));
            OPEN_ROW.with(|o| o.set(i.max(0) as usize));
            let link = link_items(app, at);
            let pics = picture_items(app, at);
            let order = if what == "server" { order_items(app, i.max(0) as usize) } else { vec![] };
            // a server that isn't connected has no rooms, only Connect / Remove; a new space none yet
            if c.is_empty() {
                let own = space_items(app, what, &c, at);
                if link.is_empty() && pics.is_empty() && order.is_empty() && own.is_empty() {
                    return;
                }
                title = match at {
                    Some((ws, sv)) => app.prof().workspaces[ws].servers[sv].server.name.to_string(),
                    None => t,
                };
                items = link;
                items.extend(own);
                items.extend(pics);
                if items.first().is_some_and(|m| m.id.is_empty() && m.label.is_empty()) {
                    items.remove(0);
                }
                let lead = items.is_empty();
                items.extend(order.into_iter().skip_while(|m| lead && m.id.is_empty()));
                OPEN.with(|o| *o.borrow_mut() = (what.to_string(), Vec::new(), title.clone()));
                s.set_ctx_menu_title(title.into());
                show_items(&s, items);
                s.set_ctx_menu_x(x);
                s.set_ctx_menu_y(y);
                s.set_show_ctx_menu(true);
                return;
            }
            title = t;
            // Home's inbox: its whole row's menu is its latest message's, as a notification's
            // (reactions, reply, copy, open, mark read), and the chat's mute
            let notice = if what == "inbox" { backend::inbox_picked(app, i.max(0) as usize, INBOX_LINE.with(|l| l.take())) } else { None };
            if let Some(p) = notice {
                items = notice_items(&p);
                crate::notify::pick(Some(p));
                let muted = c.iter().all(|&c| is_muted(app, c));
                items.push(icon(item(if muted { "unmute" } else { "mute" }, if muted { "Unmute chat" } else { "Mute chat" }), if muted { "bell" } else { "bell-off" }));
            } else {
                // a DM: the person first, then the chat, then their volume
                if what == "dm" {
                    items.push(icon(item("profile", "Profile"), "user"));
                    items.push(divider());
                }
                let unread = c.iter().any(|&c| is_unread(app, c));
                if !unread && matches!(what, "dm" | "channel" | "room") && backend::takes_unread(app, &keys_of(app, &c)) {
                    items.push(icon(item("unread", "Mark as unread"), "message"));
                } else {
                    items.push(MenuItem { label: "Mark as read".into(), id: if unread { "read" } else { "" }.into(), icon: "check".into(), ..Default::default() });
                }
                // a whole platform or everything: muting all of it is never what you want. What is
                // muted is the chat's notifications (the person's voice: the volume line's button)
                if what != "workspace" {
                    let muted = c.iter().all(|&c| is_muted(app, c));
                    // (Discord mutes the server itself, so what is added to it later is quiet too)
                    let whole = server_id(app, at).is_some_and(|id| backend::mutes_servers(&id));
                    let label = match (what, muted) {
                        ("server" | "this-server", false) if whole => "Mute server",
                        ("server" | "this-server", true) if whole => "Unmute server",
                        ("server" | "this-server", false) => "Mute every room",
                        ("server" | "this-server", true) => "Unmute every room",
                        (_, false) => "Mute chat",
                        (_, true) => "Unmute chat",
                    };
                    let one = backend::one_chat(&keys_of(app, &c)).filter(|_| backend::is_real(app));
                    let until = one.as_ref().filter(|_| muted).map(|(a, r)| crate::later::muted_until(a, r)).unwrap_or_default();
                    items.push(MenuItem { hint: until.into(), ..icon(item(if muted { "unmute" } else { "mute" }, label), if muted { "bell" } else { "bell-off" }) });
                    if one.is_some() && !muted {
                        items.push(item("mute-for:1", "Mute for an hour"));
                        items.push(item("mute-for:8", "Mute for 8 hours"));
                    }
                }
                if what == "dm" {
                    // their volume, as in their own menu: the menu draws this line as its slider,
                    // which sets the person in AppState.user
                    if !title.is_empty() {
                        let u = features::profile_for(app, ui, &title);
                        if !u.is_me && !u.own_sound {
                            app.x.user = title.clone();
                            s.set_user(u);
                            items.push(divider());
                            items.push(item("person-volume", "Volume"));
                        }
                    }
                }
                if !link.is_empty() {
                    items.push(divider());
                    items.extend(link);
                }
                // the open chat's messages as a file
                if matches!(what, "dm" | "channel" | "room") && backend::can_save_chat(app, &keys_of(app, &c)) {
                    items.push(divider());
                    items.push(icon(item("save-chat", "Save as text…"), "download"));
                }
                // the chat on its platform's site
                let on_site = backend::one_chat(&keys_of(app, &c)).filter(|_| matches!(what, "dm" | "channel" | "room") && backend::is_real(app)).and_then(|(a, _)| backend::site_of(&a));
                if let Some(site) = on_site {
                    items.push(divider());
                    items.push(icon(item("own-page", &format!("Open on {site}")), "link"));
                }
                // a Matrix room's or space's settings
                let own = space_items(app, what, &c, at);
                if !own.is_empty() {
                    items.push(divider());
                    items.extend(own);
                }
                // (a server's own menu)
                if what != "channel" && what != "room" && at.is_some() {
                    items.push(divider());
                    items.push(MenuItem { checked: s.get_only_unread(), ..item("only-unread", "Only unread rooms") });
                }
                // the order of its rooms (a Matrix space's)
                if let Some(now) = at.and_then(|(ws, sv)| backend::order_of(app, ws, sv)) {
                    items.push(divider());
                    for (how, label) in [("space", "Rooms as the space has them"), ("activity", "Rooms by latest message"), ("name", "Rooms by name"), ("own", "My order (drag the rooms)")] {
                        items.push(MenuItem { checked: now == how, ..item(&format!("rooms:{how}"), label) });
                    }
                }
                if let ("channel" | "room", &[Chat::Channel { ws, server, channel }]) = (what, &c[..]) {
                    if backend::can_hide_room(app, ws, server, channel) {
                        items.push(divider());
                        items.push(item("hide-room", "Hide in this profile"));
                    }
                }
                items.extend(pics);
                items.extend(order);
            }
            chats = c;
        }
    }
    OPEN.with(|o| *o.borrow_mut() = (what.to_string(), chats, title.clone()));
    s.set_ctx_menu_title(title.into());
    show_items(&s, items);
    s.set_ctx_menu_x(x);
    s.set_ctx_menu_y(y);
    s.set_show_ctx_menu(true);
}

/// The camera button's menu: on or off, and which one it is.
fn camera_items(ui: &AppWindow) -> Vec<MenuItem> {
    let s = st(ui);
    let on = s.get_camera_on();
    let mut items = vec![icon(item("camera", if on { "Turn camera off" } else { "Turn camera on" }), if on { "video-off" } else { "video" }), divider()];
    items.extend(camera_choices(crate::callview::cameras(), &s.get_camera_name()).into_iter().map(|(id, label, checked)| MenuItem { checked, ..item(&id, &label) }));
    items
}

/// The cameras to pick from (id, name, picked). One that was picked stays in it while it isn't there.
fn camera_choices(there: Option<Vec<String>>, picked: &str) -> Vec<(String, String, bool)> {
    let known = there.is_some();
    let mut all = vec![(String::new(), if known { "Default camera".to_string() } else { "Default camera (looking for others…)".into() })];
    let there = there.unwrap_or_default();
    all.extend(there.iter().map(|n| (n.clone(), n.clone())));
    if !picked.is_empty() && !there.iter().any(|n| n == picked) {
        all.push((picked.into(), if known { format!("{picked} (not connected)") } else { picked.into() }));
    }
    all.into_iter().map(|(name, label)| (format!("camera:{name}"), label, name == picked)).collect()
}

/// Which cameras there are is known now: the menu that's open has them.
pub fn cameras_came(ui: &AppWindow) {
    let s = st(ui);
    if s.get_show_ctx_menu() && OPEN.with(|o| o.borrow().0 == "camera") {
        show_items(&s, camera_items(ui));
    }
}

thread_local! {
    /// The mic was muted when a regular deafen began (undeafening puts it back).
    static MUTED_BEFORE_DEAFEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The headphones button: deafen mutes too, undeafen puts the mic back how it was.
pub fn toggle_deafen(app: &mut App, ui: &AppWindow) {
    let s = st(ui);
    let before = (s.get_mic_muted(), s.get_deafened());
    if s.get_deafened() {
        undeafen(ui);
    } else {
        MUTED_BEFORE_DEAFEN.with(|m| m.set(s.get_mic_muted()));
        s.set_deafened(true);
        s.set_mic_muted(true);
    }
    voice_changed(app, ui, before);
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
    let before = (s.get_mic_muted(), s.get_deafened());
    if s.get_mic_muted() && s.get_deafened() {
        s.set_deafened(false);
        s.set_mic_muted(false);
    } else {
        s.set_mic_muted(!s.get_mic_muted());
    }
    MUTED_BEFORE_DEAFEN.with(|m| m.set(false));
    voice_changed(app, ui, before);
}

/// After mute or deafen changed (`before`: what they were): the call and the people list
/// follow, and a short sound says which way it went (Settings → Notifications → Voice sounds).
fn voice_changed(app: &mut App, ui: &AppWindow, before: (bool, bool)) {
    update_me_in_voice(app, ui);
    backend::self_state(ui);
    crate::calls::show(app, ui);
    let s = st(ui);
    let (muted, deafened) = (s.get_mic_muted(), s.get_deafened());
    use zeux_voice::Cue;
    let cue = if deafened != before.1 {
        Some(if deafened { Cue::Deafen } else { Cue::Undeafen })
    } else if muted != before.0 {
        Some(if muted { Cue::Mute } else { Cue::Unmute })
    } else {
        None
    };
    if let Some(c) = cue.filter(|_| s.get_notify_sounds() && !backend::call_has_own_sound()) {
        let out = s.get_output_device().to_string();
        zeux_voice::play_cue(c, (!out.is_empty()).then_some(out));
    }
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
        "plus:file" => backend::attach(app, ui),
        "plus:later" => crate::later::ask_send(app, ui),
        _ if id.starts_with("plus:back:") => crate::later::take_back(ui, id[10..].parse().unwrap_or(0)),
        "plus:poll" => backend::open_new_poll(app, ui, ""),
        "deafen" => {
            if !s.get_deafened() {
                toggle_deafen(app, ui);
            }
        }
        "deafen-only" => {
            let before = (s.get_mic_muted(), s.get_deafened());
            MUTED_BEFORE_DEAFEN.with(|m| m.set(s.get_mic_muted()));
            s.set_deafened(true);
            voice_changed(app, ui, before);
        }
        "undeafen" => {
            if s.get_deafened() {
                let before = (s.get_mic_muted(), true);
                undeafen(ui);
                voice_changed(app, ui, before);
            }
        }
        "voice-settings" => open_settings(ui, 2),
        "camera" => crate::callview::camera(ui),
        _ if id.starts_with("camera:") => crate::callview::take_camera(ui, &id[7..]),
        _ if id.starts_with("msg:") => message_pick(app, ui, &id[4..]),
        _ if id.starts_with("nt:") => notice_pick(app, ui, &id[3..]),
        "rail:rename" => {
            if let Some(&(features::FOLDER, f)) = app.x.rail.get(OPEN_ROW.with(|o| o.get())) {
                features::ask_folder_name(app, ui, f as u32);
            }
        }
        _ if id.starts_with("rail:") => features::rail_edit(app, ui, OPEN_ROW.with(|o| o.get()), &id[5..]),
        "hide-room" => {
            if let &[Chat::Channel { ws, server, channel }] = &chats[..] {
                backend::hide_room(app, ui, ws, server, channel);
            }
        }
        "hide-server" => {
            if let Some((ws, sv)) = OPEN_SERVER.with(|o| o.get()) {
                backend::hide_server(app, ui, ws, sv);
            }
        }
        "link-connect" | "link-disconnect" | "link-keep" | "link-remove" => {
            if let Some((ws, sv)) = OPEN_SERVER.with(|o| o.get()) {
                backend::server_link(app, ui, ws, sv, &id[5..]);
            }
        }
        "room-settings" => {
            if let Some(to) = settings_at(&what, &chats, OPEN_SERVER.with(|o| o.get())) {
                backend::open_room_settings(app, ui, to);
            }
        }
        "new-room" => {
            if let Some((ws, sv)) = OPEN_SERVER.with(|o| o.get()) {
                backend::open_new_room(app, ui, Some((ws, sv)), false);
            }
        }
        "add-rooms" => {
            if let Some((ws, sv)) = OPEN_SERVER.with(|o| o.get()) {
                crate::forward::open_rooms(app, ui, ws, sv);
            }
        }
        "drop-room" => {
            if let &[Chat::Channel { ws, server, channel }] = &chats[..] {
                backend::ask_drop_room(app, ui, ws, server, channel);
            }
        }
        "only-unread" => crate::set_only_unread(app, ui, !s.get_only_unread()),
        _ if id.starts_with("rooms:") => {
            if let Some((ws, sv)) = OPEN_SERVER.with(|o| o.get()) {
                backend::set_order(app, ui, ws, sv, &id[6..]);
            }
        }
        "read" => mark_read(app, ui, &chats),
        "save-chat" => backend::save_chat(app, ui, &title),
        "own-page" => {
            if let Some((account, room)) = backend::one_chat(&keys_of(app, &chats)) {
                backend::own_page(ui, &account, &room);
            }
        }
        _ if id.starts_with("mute-for:") => {
            set_muted(app, ui, &chats, None, true);
            if let (Some((account, room)), Ok(hours)) = (backend::one_chat(&keys_of(app, &chats)), id[9..].parse()) {
                crate::later::unmute_in(&account, &room, hours);
            }
        }
        "unread" => mark_unread(app, ui, &chats),
        "mute" | "unmute" => {
            let server = matches!(what.as_str(), "server" | "this-server").then(|| server_id(app, OPEN_SERVER.with(|o| o.get()))).flatten();
            set_muted(app, ui, &chats, server.as_deref(), id == "mute");
        }
        "notify:mute" => set_muted(app, ui, &chats, None, true),
        "notify:all" | "notify:mentions" => set_notify(app, ui, &chats, id == "notify:mentions"),
        "profile" => {
            let (x, y) = (s.get_ctx_menu_x(), s.get_ctx_menu_y());
            features::show_user(app, ui, &title, x, y, false);
        }
        "profile-me" => {
            let name = s.get_me_name().to_string();
            features::show_user(app, ui, &name, 0.0, 0.0, false);
        }
        "saved" => {
            // (by the menu; the panel keeps itself in the window)
            s.set_pins_x(s.get_ctx_menu_x() + 440.0);
            s.set_pins_y(80.0);
            crate::saved::open(ui);
        }
        "manage-accounts" => open_settings(ui, 0),
        _ if id.starts_with("pres:") => {
            crate::later::forget_status(&crate::status::whose());
            s.set_presence_state(id[5..].into());
            features::privacy_changed(ui);
            show_items(&s, me_items(app, ui));
            // the menu stays: the app behind it (a snapshot in xray style) shows the change now
            crate::backdrop::request(ui);
        }
        _ if id.starts_with("dnd-for:") => {
            crate::later::dnd_for(ui, id[8..].parse().ok());
            show_items(&s, me_items(app, ui));
            crate::backdrop::request(ui);
        }
        "settings" => open_settings(ui, 1),
        // (these take the app themselves: once this has let go of it)
        "vw:copy" => features::later(|s| s.invoke_copy_image()),
        "vw:save" => features::later(|s| s.invoke_save_image()),
        "vw:link" => features::later(|s| s.invoke_copy_viewer_link()),
        "vw:fit" | "vw:actual" | "vw:turn-right" | "vw:turn-left" => {
            s.set_viewer_cmd(id[3..].into());
            s.set_viewer_cmd_tick(s.get_viewer_cmd_tick() + 1);
        }
        "vw:close" => s.set_show_image(false),
        "av:view" | "av:copy" | "av:save" => {
            let u = s.get_user();
            let what = match id {
                "av:view" => "view",
                "av:copy" => "copy",
                _ => "save",
            };
            crate::backend::avatar_action(ui, &u.avatar, &u.name, what);
        }
        "srv-av:view" | "srv-av:copy" | "srv-av:save" => {
            if let Some((ws, sv)) = OPEN_SERVER.with(|o| o.get()) {
                if let Some(sd) = app.prof().workspaces.get(ws).and_then(|w| w.servers.get(sv)) {
                    let what = match id {
                        "srv-av:view" => "view",
                        "srv-av:copy" => "copy",
                        _ => "save",
                    };
                    let (key, name) = (sd.server.avatar.to_string(), sd.server.name.to_string());
                    crate::backend::avatar_action(ui, &key, &name, what);
                }
            }
        }
        "acc-all" => {
            features::toggle_account(app, ui, "");
            show_items(&s, account_items(app));
            crate::backdrop::request(ui);
        }
        _ if id.starts_with("copy:") => {
            if let Some(a) = id[5..].parse::<usize>().ok().and_then(|i| app.prof().accounts.get(i)) {
                let h = a.handle.to_string();
                features::copy_text(ui, &h);
            }
        }
        _ if id.starts_with("acc:") => {
            if let Some(a) = id[4..].parse::<usize>().ok().and_then(|i| app.prof().accounts.get(i)) {
                let h = a.handle.to_string();
                features::toggle_account(app, ui, &h);
                show_items(&s, account_items(app));
                crate::backdrop::request(ui);
            }
        }
        _ => {}
    }
}

/// The links in a message's text, each once, at most five.
fn links_in(text: &str) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    let mut rest = text;
    while v.len() < 5 {
        let Some(at) = [rest.find("https://"), rest.find("http://")].into_iter().flatten().min() else { break };
        rest = &rest[at..];
        // (that word only: first_link takes an https link anywhere before an http one)
        let word = &rest[..rest.find(char::is_whitespace).unwrap_or(rest.len())];
        match zeux_core::first_link(word) {
            Some(l) => {
                rest = &rest[l.len()..];
                if !v.contains(&l) {
                    v.push(l);
                }
            }
            // (an address without a site: past its scheme)
            None => rest = &rest[4..],
        }
    }
    v
}

/// A link's site, for telling several apart: `youtube.com`.
fn site_of(url: &str) -> String {
    let host = url.split("://").nth(1).unwrap_or(url).split(['/', '?', '#']).next().unwrap_or("");
    host.trim_start_matches("www.").to_string()
}

/// A message's menu action from the keyboard, without the menu (`p` on a picked message).
pub fn message_action(app: &mut App, ui: &AppWindow, mi: usize, what: &str) {
    OPEN_MSG.with(|o| o.set(mi));
    message_pick(app, ui, what);
}

/// The message box with `text` quoted at its top (each line behind "> "), a blank line after
/// it, and where the caret goes: there, before what was in the box already.
fn quoted(text: &str, draft: &str) -> (String, usize) {
    let q: Vec<String> = text.trim_end().lines().map(|l| if l.is_empty() { ">".to_string() } else { format!("> {l}") }).collect();
    let head = format!("{}\n\n", q.join("\n"));
    let caret = head.len();
    (format!("{head}{draft}"), caret)
}

#[cfg(test)]
mod lock_tests {
    // a picked line has the app in hand, and most of AppState's callbacks take it: called from
    // here and now that is a crash ("RefCell already borrowed"), as a reaction in the menu was
    #[test]
    fn no_callback_while_the_app_is_taken() {
        let call = concat!(".invoke", "_");
        let bad: Vec<&str> = include_str!("menus.rs").lines().filter(|l| l.contains(call) && !l.contains("later(")).collect();
        assert!(bad.is_empty(), "{bad:#?}");
    }
}

#[cfg(test)]
mod quote_tests {
    #[test]
    fn a_quote_goes_on_top() {
        assert_eq!(super::quoted("hi\n\nthere\n", ""), ("> hi\n>\n> there\n\n".to_string(), 16));
        assert_eq!(super::quoted("hi", "mine").0, "> hi\n\nmine");
    }
}

fn message_pick(app: &mut App, ui: &AppWindow, what: &str) {
    let s = st(ui);
    let mi = OPEN_MSG.with(|o| o.get());
    let Some(m) = app.messages.row_data(mi) else { return };
    match what {
        _ if what.starts_with("react-with:") => crate::quick_react(app, ui, mi as i32, what[11..].into()),
        "reply" => crate::reply_to(app, ui, mi),
        "quote" => {
            let (text, caret) = quoted(&m.text, &s.get_draft());
            s.set_draft(text.into());
            s.set_draft_anchor(caret as i32);
            s.set_draft_cursor(caret as i32);
            s.set_draft_epoch(s.get_draft_epoch() + 1);
            features::pane_move(app, ui, "composer");
        }
        "edit" => crate::start_edit(app, ui, mi),
        "react" => {
            // the picker opens where the menu was
            s.set_react_x(s.get_ctx_menu_x() + 340.0);
            s.set_react_y(s.get_ctx_menu_y());
            s.set_react_for(mi as i32);
        }
        "uncover" => backend::uncover(app, mi),
        "copy" => features::copy_text(ui, &m.text),
        "copy-msgs" => {
            crate::copy_messages(app, ui);
        }
        "link" => backend::copy_link(app, ui, mi),
        "open" => backend::play_media(app, ui, mi),
        "copy-media" => {
            backend::save_media(app, ui, mi, zeux_core::AfterSave::Copy);
        }
        "save" => {
            backend::save_media(app, ui, mi, zeux_core::AfterSave::Toast);
        }
        "delete" => backend::ask_redact(app, ui, mi),
        "edits" => {
            // (where the menu was, its right edge as the panel's)
            s.set_pins_x(s.get_ctx_menu_x() + 440.0);
            s.set_pins_y(s.get_ctx_menu_y().min(ui.global::<Theme>().get_win_h() - 320.0).max(60.0));
            backend::open_edits(app, ui, mi);
        }
        "save-it" => crate::saved::toggle(app, ui, mi),
        "remind" => crate::later::ask_reminder(app, ui, mi),
        "unremind" => crate::later::forget_reminder(ui, &m.id),
        "report" => backend::ask_report(app, ui, mi),
        "resend" | "unsend" => backend::unsent(app, mi, what == "resend"),
        "pin" | "unpin" => backend::pin(app, mi, what == "pin"),
        "forward" if !backend::takes_messages(app, ui) => {}
        "forward" => crate::forward::open(app, ui, mi),
        "thread" => crate::threads::open(app, ui, mi),
        "copy-id" => features::copy_text(ui, &m.id),
        _ if what.starts_with("copy-link:") => {
            if let Some(l) = what[10..].parse::<usize>().ok().and_then(|i| links_in(&m.text).into_iter().nth(i)) {
                features::copy_text(ui, &l);
            }
        }
        _ if what.starts_with("private:") => {
            if let Some(l) = what[8..].parse::<usize>().ok().and_then(|i| links_in(&m.text).into_iter().nth(i)) {
                backend::open_link_private(ui, &l);
            }
        }
        _ => {}
    }
}

/// The inbox's rows `rows` (indices into it), marked read: its button on a row, or its
/// header's for all it shows.
pub fn inbox_read(app: &mut App, ui: &AppWindow, rows: &[usize]) {
    let chats: Vec<Chat> = rows.iter().flat_map(|&i| chats_of(app, "inbox", i).0).collect();
    mark_read(app, ui, &chats);
}

/// These chats, as the backend's calls name them: server and channel, or a DM.
fn keys_of(app: &App, chats: &[Chat]) -> Vec<(String, String, Option<usize>)> {
    let p = app.prof();
    chats
        .iter()
        .filter_map(|&c| match c {
            Chat::Channel { ws, server, channel } => {
                let sd = p.workspaces.get(ws)?.servers.get(server)?;
                Some((sd.server.id.to_string(), sd.channels.get(channel)?.id.clone(), None))
            }
            Chat::Dm(i) => Some((String::new(), String::new(), Some(i))),
        })
        .collect()
}

/// To come back to: unread again until opened. (The server says so to the sidebar too.)
fn mark_unread(app: &mut App, ui: &AppWindow, chats: &[Chat]) {
    backend::mark_unread(&keys_of(app, chats));
    let p = app.prof_mut();
    for &c in chats {
        match c {
            Chat::Channel { ws, server, channel } => p.workspaces[ws].servers[server].channels[channel].unread = true,
            Chat::Dm(i) => p.dms[i].item.unread = p.dms[i].item.unread.max(1),
        }
    }
    refresh_after(app, ui);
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

/// A server's key in the app, on the real accounts.
fn server_id(app: &App, at: Option<(usize, usize)>) -> Option<String> {
    let (ws, sv) = at.filter(|_| backend::is_real(app))?;
    Some(app.prof().workspaces.get(ws)?.servers.get(sv)?.server.id.to_string())
}

/// `server`: the chats are all of that one's.
fn set_muted(app: &mut App, ui: &AppWindow, chats: &[Chat], server: Option<&str>, muted: bool) {
    let mut rooms = Vec::new();
    {
        let p = app.prof_mut();
        // out of the inbox at once, what came before too
        if muted {
            p.inbox.retain(|(_, t)| {
                !chats.iter().any(|&c| match (c, t) {
                    (Chat::Channel { ws, server, channel }, crate::mock::Target::Channel { ws: w, server: s, channel: c }) => (ws, server, channel) == (*w, *s, *c),
                    (Chat::Dm(i), crate::mock::Target::Dm(d)) => i == *d,
                    _ => false,
                })
            });
        }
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
    backend::set_muted(app, &rooms, server, muted);
    refresh_after(app, ui);
}

fn refresh_after(app: &mut App, ui: &AppWindow) {
    show_notify(app, ui);
    refresh_workspaces(app, ui);
    refresh_servers(app, ui);
    if app.ws > 0 {
        refresh_channels(app, ui);
    }
    features::refresh_dms(app, ui);
    features::refresh_home(app, ui);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cameras_to_pick_from() {
        let all = |there: Option<&[&str]>, picked: &str| camera_choices(there.map(|t| t.iter().map(|n| n.to_string()).collect()), picked).into_iter().map(|(id, label, on)| format!("{id}|{label}{}", if on { "|on" } else { "" })).collect::<Vec<_>>();
        assert_eq!(all(None, ""), ["camera:|Default camera (looking for others…)|on"]);
        assert_eq!(all(Some(&["A", "B"]), "B"), ["camera:|Default camera", "camera:A|A", "camera:B|B|on"]);
        assert_eq!(all(Some(&["A"]), "B"), ["camera:|Default camera", "camera:A|A", "camera:B|B (not connected)|on"]);
    }

    #[test]
    fn links_in_a_message() {
        let t = "see https://youtube.com/watch?v=1, and (http://www.example.org/a) or https://youtube.com/watch?v=1 again; not http://x";
        assert_eq!(links_in(t), vec!["https://youtube.com/watch?v=1", "http://www.example.org/a"]);
        assert_eq!(site_of("http://www.example.org/a"), "example.org");
        assert!(links_in("no links here").is_empty());
    }
}
