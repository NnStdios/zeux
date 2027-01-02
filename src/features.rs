//! The newer parts of the UI's behaviour, kept apart from the navigation core in lib.rs:
//! the rail's protocol filters, keyboard panes (sidebar / chat / members) with their `/` search
//! and filters, profile cards, the image viewer, the vim engine's wiring (effects, `:` commands
//! for the app, macros, the user's vimrc), and settings: persistence, share codes and the cursor.

use super::*;
use crate::prefs::{Caret as CaretPrefs, Prefs, Sections, Shown};

type PersonPrefs = crate::people::Person;

/// Lives in `App::x`.
#[derive(Default)]
pub struct State {
    /// The open profile's picks (prefs' `shown` keeps each profile's): protocols shown in the
    /// rail (empty: all).
    pub filters: Vec<String>,
    /// Accounts shown (handles; empty: all), on top of `filters`.
    pub accounts_shown: Vec<String>,
    /// The rail's rows: (workspace, server), or (`FOLDER`, the folder's id).
    pub rail: Vec<(usize, usize)>,
    /// The rail's order and folders (rail.toml), the rows it gave, and the servers shown
    /// (UI id, workspace, server) in the accounts' order.
    pub order: crate::rail::Order,
    pub rail_rows: Vec<crate::rail::Row>,
    pub rail_shown: Vec<(String, usize, usize)>,
    pub prefs: Prefs,
    people: HashMap<String, PersonPrefs>,
    /// Accounts you said are one person.
    linked: Vec<crate::people::Linked>,
    /// Messages that match the chat search, and which one is current.
    hits: Vec<usize>,
    hit_pos: usize,
    /// The DM list as shown (filtered): index into the profile's DMs.
    pub dm_rows: Vec<usize>,
    /// The rail's unread DMs, under Home: index into the profile's DMs.
    pub rail_dms: Vec<usize>,
    /// Whose profile is open.
    pub user: String,
    pub vim: Rc<RefCell<vim::Vim>>,
    /// Theme values the user set in Settings ("accent", "radius"…): these win over the theme
    /// and are saved; the rest come from the theme (and its file, live).
    pub overrides: std::collections::BTreeSet<String>,
    /// The saved theme when it is a user theme: picked once its file has been read.
    pub startup_theme: Option<String>,
    /// The font list (src/fontchain.rs) and the font search.
    pub font_chain: Vec<String>,
    pub font_query: String,
    /// Google fonts being downloaded
    pub fonts_coming: Vec<String>,
}

impl State {
    pub fn new(p: &Prefs) -> Self {
        let (people, linked) = load_people();
        State {
            // the real profile's, which opens first
            filters: p.shown.get(crate::profiles::FIRST).map(|v| v.filters.clone()).unwrap_or_default(),
            accounts_shown: p.shown.get(crate::profiles::FIRST).map(|v| v.accounts.clone()).unwrap_or_default(),
            prefs: p.clone(),
            startup_theme: p.theme.preset.clone(),
            order: crate::rail::load(),
            people,
            linked,
            font_chain: fontchain::parse(p.theme.font.as_deref(), theme::default_font(), theme::LEGACY_FONT),
            ..Default::default()
        }
    }
}

// ------------------------------------------------------------------ rail and filters

/// A folder's row in `State::rail`: (FOLDER, its id).
pub const FOLDER: usize = usize::MAX;

pub fn rail_pos(app: &App) -> Option<usize> {
    if app.ws == 0 || app.dm.is_some() {
        return None;
    }
    app.x.rail.iter().position(|&r| r == (app.ws, app.server)).or_else(|| {
        // in a closed folder: the folder
        let id = app.prof().workspaces.get(app.ws)?.servers.get(app.server)?.server.id.to_string();
        let f = app.x.order.folder_of(&id)?;
        app.x.rail.iter().position(|&r| r == (FOLDER, f as usize))
    })
}

/// The servers (workspace, server) of the folder at rail row `i`.
pub fn folder_members(app: &App, i: usize) -> Vec<(usize, usize)> {
    let Some(crate::rail::Row::Folder { members, .. }) = app.x.rail_rows.get(i) else { return vec![] };
    members.iter().filter_map(|m| app.x.rail_shown.iter().find(|(id, _, _)| id == m).map(|&(_, w, s)| (w, s))).collect()
}

fn shown_ids(app: &App) -> Vec<String> {
    app.x.rail_shown.iter().map(|(id, _, _)| id.clone()).collect()
}

/// Rearranging the rail: `what` is "up", "down", "top", "new-folder", "into:{folder}",
/// "out", "toggle", "ungroup" or "rename:{name}", on rail row `i`.
pub fn rail_edit(app: &mut App, ui: &AppWindow, i: usize, what: &str) {
    use crate::rail::{Row, Target};
    let shown = shown_ids(app);
    let target = match app.x.rail_rows.get(i) {
        Some(Row::Server { id, .. }) => Target::Server(id.clone()),
        Some(Row::Folder { id, .. }) => Target::Folder(*id),
        None => return,
    };
    let o = &mut app.x.order;
    match (what, &target) {
        ("up", _) => {
            o.step(&shown, &target, false);
        }
        ("down", _) => {
            o.step(&shown, &target, true);
        }
        ("top", Target::Server(id)) => o.to_top(&shown, id),
        ("new-folder", Target::Server(id)) => {
            let f = o.new_folder(&shown, id, "");
            // named right away (an empty name is fine: it shows as "Folder")
            crate::rail::save(o);
            refresh_rail(app, ui);
            ask_folder_name(app, ui, f);
            return;
        }
        ("out", Target::Server(id)) => o.out_of_folder(id),
        ("toggle", Target::Folder(f)) => o.toggle(*f),
        ("ungroup", Target::Folder(f)) => o.ungroup(*f),
        (w, Target::Server(id)) if w.starts_with("into:") => {
            let Ok(f) = w[5..].parse() else { return };
            o.into_folder(&shown, id, f);
        }
        _ => return,
    }
    crate::rail::save(&app.x.order);
    refresh_rail(app, ui);
    crate::backend::tell_order_soon(ui);
}

type Answer = Box<dyn FnOnce(&mut App, &AppWindow, &str)>;

thread_local! {
    /// What the small dialog's answer goes to.
    static ASKING: RefCell<Option<Answer>> = const { RefCell::new(None) };
}

/// The small dialog: one line of text, or a yes or no.
#[derive(Default)]
pub struct Ask<'a> {
    pub title: &'a str,
    pub body: &'a str,
    pub placeholder: &'a str,
    pub text: &'a str,
    pub action: &'a str,
    /// Only a yes or no, no text.
    pub confirm: bool,
    /// Its button is red: what it does can't be undone.
    pub danger: bool,
    /// It came up by itself: only its button says yes, so an Enter meant for something else
    /// doesn't.
    pub unasked: bool,
    /// What's typed shows as dots (a password).
    pub secret: bool,
}

/// Opens it; `then` gets what was typed ("" for a yes), or nothing at all if it's closed.
pub fn ask(ui: &AppWindow, a: Ask, then: impl FnOnce(&mut App, &AppWindow, &str) + 'static) {
    ASKING.with(|p| *p.borrow_mut() = Some(Box::new(then)));
    let s = st(ui);
    s.set_prompt_title(a.title.into());
    s.set_prompt_body(a.body.into());
    s.set_prompt_placeholder(a.placeholder.into());
    s.set_prompt_text(a.text.into());
    s.set_prompt_action(a.action.into());
    s.set_prompt_confirm(a.confirm);
    s.set_prompt_danger(a.danger);
    s.set_prompt_unasked(a.unasked);
    s.set_prompt_secret(a.secret);
    s.set_show_prompt(true);
}

pub fn ask_folder_name(app: &App, ui: &AppWindow, folder: u32) {
    let name = app.x.order.folder(folder).map(|f| f.name.clone()).unwrap_or_default();
    ask(ui, Ask { title: "Folder name", placeholder: "Games, Work, Friends…", action: "Save", text: &name, ..Default::default() }, move |app, ui, text| {
        app.x.order.rename(folder, text);
        crate::rail::save(&app.x.order);
        refresh_rail(app, ui);
        crate::backend::tell_order_soon(ui);
    });
}

pub fn prompt_done(app: &mut App, ui: &AppWindow, text: &str) {
    st(ui).set_show_prompt(false);
    if let Some(then) = ASKING.with(|p| p.borrow_mut().take()) {
        then(app, ui, text);
    }
}

/// A dragged rail row let go at `at` (the row under the pointer, and how far down it).
pub fn rail_drop(app: &mut App, ui: &AppWindow, from: usize, at: f32) {
    use crate::rail::{Row, Target};
    let rows = app.x.rail_rows.clone();
    let Some(src) = rows.get(from) else { return };
    let what = match src {
        Row::Server { id, .. } => Target::Server(id.clone()),
        Row::Folder { id, .. } => Target::Folder(*id),
    };
    let row = at.floor().max(0.0) as usize;
    let frac = at - at.floor();
    let (before, onto) = if at < 0.0 {
        (Some(0), None)
    } else if row >= rows.len() {
        (Some(rows.len()), None)
    } else if frac < 0.3 {
        (Some(row), None)
    } else if frac > 0.7 {
        (Some(row + 1), None)
    } else {
        (None, Some(row))
    };
    if onto == Some(from) || before == Some(from) || before == Some(from + 1) && !matches!(src, Row::Server { folder: Some(_), .. }) {
        return;
    }
    let shown = shown_ids(app);
    app.x.order.drop(&shown, &rows, &what, before, onto);
    crate::rail::save(&app.x.order);
    refresh_rail(app, ui);
    crate::backend::tell_order_soon(ui);
}

/// An account's own order for its servers, taken while none of them are placed.
pub fn suggest_order(app: &mut App, ui: &AppWindow, account: &str, items: &[zeux_core::OrderItem]) {
    use crate::rail::Suggested;
    let v: Vec<Suggested> = items
        .iter()
        .map(|i| match i {
            zeux_core::OrderItem::Server(s) => Suggested::Server(s.clone()),
            zeux_core::OrderItem::Folder { name, servers } => Suggested::Folder { name: name.clone(), servers: servers.clone() },
        })
        .collect();
    if app.x.order.suggest(&format!("{account}{}", crate::backend::SEP), &v) {
        crate::rail::save(&app.x.order);
        refresh_rail(app, ui);
    }
}

pub fn set_active_rail(app: &App, ui: &AppWindow) {
    let pos = rail_pos(app);
    st(ui).set_active_server(pos.map_or(-1, |i| i as i32));
    // the server itself, wherever it sits: a folder closed round it moves its row onto the
    // folder's, and that opens nothing
    st(ui).set_active_server_id(pos.map_or_else(String::new, |_| format!("{}/{}", app.ws, app.server)).into());
    // where you are decides whose bar the sidebar's foot shows
    crate::backend::show_me(app, ui);
}

// What's shown: the rail's platform filters (only platforms you have an account on count), and
// on top of them the account filter (the user panel's name; only accounts on the platforms
// shown count). Nothing picked: everything.

/// The platforms with an account (the rail shows only these).
fn connected(app: &App, kind: &str) -> bool {
    app.prof().accounts.iter().any(|a| a.protocol == kind)
}

pub fn platform_shown(app: &App, kind: &str) -> bool {
    let on: Vec<&String> = app.x.filters.iter().filter(|f| connected(app, f)).collect();
    on.is_empty() || on.iter().any(|f| *f == kind)
}

/// The accounts the account filter can pick from: those on the platforms shown.
pub fn listed_accounts(app: &App) -> Vec<Account> {
    app.prof().accounts.iter().filter(|a| platform_shown(app, &a.protocol)).cloned().collect()
}

/// The account filter as it applies now (empty: every listed account).
fn picked_accounts(app: &App) -> Vec<String> {
    let listed = listed_accounts(app);
    app.x.accounts_shown.iter().filter(|h| listed.iter().any(|a| a.handle.as_str() == h.as_str())).cloned().collect()
}

/// A chat, server or call of this account on this platform is shown.
pub fn shown(app: &App, protocol: &str, account: &str) -> bool {
    if !platform_shown(app, protocol) {
        return false;
    }
    let picked = picked_accounts(app);
    picked.is_empty() || picked.iter().any(|h| h == account)
}

/// The rail lists the servers of every protocol (each with its badge), or only of the protocols
/// whose filter is on (and of the accounts picked). Opening a room elsewhere doesn't change it.
pub fn refresh_rail(app: &mut App, ui: &AppWindow) {
    use crate::rail::Row;
    let mut listed = Vec::new();
    for (wi, w) in app.prof().workspaces.iter().enumerate().skip(1) {
        for (si, sd) in w.servers.iter().enumerate() {
            if shown(app, &sd.server.protocol, &sd.server.account) {
                listed.push((sd.server.id.to_string(), wi, si));
            }
        }
    }
    let ids: Vec<String> = listed.iter().map(|(id, _, _)| id.clone()).collect();
    if app.x.order.waits() && app.x.order.arrived(&crate::backend::rail_keys(&ids)) {
        crate::rail::save(&app.x.order);
    }
    let rows = app.x.order.arrange(&ids);
    let p = &app.profiles[app.p];
    let at = |id: &str| listed.iter().find(|(i, _, _)| i == id).map(|&(_, w, s)| (w, s));
    let mut rail = Vec::new();
    let mut v: Vec<Server> = Vec::new();
    for r in &rows {
        match r {
            Row::Server { id, folder, last } => {
                let Some((w, s)) = at(id) else { continue };
                rail.push((w, s));
                v.push(Server { in_folder: folder.is_some(), folder_end: *last, ..server_ui(&p.workspaces[w].servers[s]) });
            }
            Row::Folder { id, open, members } => {
                rail.push((FOLDER, *id as usize));
                let ms: Vec<Server> = members.iter().filter_map(|m| at(m)).map(|(w, s)| server_ui(&p.workspaces[w].servers[s])).collect();
                let name = app.x.order.folder(*id).map(|f| f.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| "Folder".into());
                let minis: Vec<MiniIcon> = ms.iter().take(4).map(|m| MiniIcon { avatar: m.avatar.clone(), initials: m.initials.clone(), color: m.color }).collect();
                v.push(Server {
                    id: format!("folder:{id}").into(),
                    name: name.into(),
                    folder: true,
                    open: *open,
                    minis: model(minis),
                    unread: ms.iter().any(|m| m.unread),
                    mentions: ms.iter().map(|m| m.mentions).sum(),
                    live: ms.iter().any(|m| m.live),
                    voice_count: ms.iter().map(|m| m.voice_count).sum(),
                    voice: model(ms.iter().flat_map(|m| m.voice.iter()).take(8).collect()),
                    muted: !ms.is_empty() && ms.iter().all(|m| m.muted),
                    ..Default::default()
                });
            }
        }
    }
    app.x.rail = rail;
    app.x.rail_rows = rows;
    app.x.rail_shown = listed;
    let p = &app.profiles[app.p];
    crate::rows::put(&app.servers, v);
    let s = st(ui);
    s.set_servers(ModelRc::from(app.servers.clone()));
    // Home, then the platforms you have an account on
    let ws: Vec<i32> = (0..p.workspaces.len()).filter(|&i| i == 0 || connected(app, p.workspaces[i].kind)).map(|i| i as i32).collect();
    s.set_filtering(app.x.filters.iter().any(|f| connected(app, f)));
    s.set_rail_ws(crate::kept(s.get_rail_ws(), ws));
    let (picked, listed) = (picked_accounts(app).len(), listed_accounts(app).len());
    s.set_account_filter_label(if picked > 0 { format!("{picked} of {listed} accounts shown").into() } else { "".into() });
    set_active_rail(app, ui);
}

fn toggle_filter(app: &mut App, ui: &AppWindow, i: usize) {
    let Some(kind) = app.prof().workspaces.get(i).map(|w| w.kind.to_string()) else { return };
    // only the platforms you have an account on count (one left on from before doesn't)
    let keep: Vec<String> = app.x.filters.iter().filter(|f| connected(app, f)).cloned().collect();
    app.x.filters = keep;
    if let Some(at) = app.x.filters.iter().position(|f| *f == kind) {
        app.x.filters.remove(at);
    } else {
        app.x.filters.push(kind);
    }
    filters_changed(app, ui);
}

/// The account filter: `handle` in or out ("" clears it).
pub fn toggle_account(app: &mut App, ui: &AppWindow, handle: &str) {
    if handle.is_empty() {
        app.x.accounts_shown.clear();
    } else {
        // picks for accounts the platform filter hides are forgotten
        app.x.accounts_shown = picked_accounts(app);
        if let Some(at) = app.x.accounts_shown.iter().position(|h| h == handle) {
            app.x.accounts_shown.remove(at);
        } else {
            app.x.accounts_shown.push(handle.to_string());
        }
        // every account picked is the same as none
        if app.x.accounts_shown.len() == listed_accounts(app).len() {
            app.x.accounts_shown.clear();
        }
    }
    filters_changed(app, ui);
}

/// The open profile's picks, as `p` keeps them, become the filters in use (each profile
/// shows what it showed last, across restarts too).
pub fn load_shown(app: &mut App, p: &Prefs) {
    let v = p.shown.get(app.prof().profile.name.as_str()).cloned().unwrap_or_default();
    app.x.filters = v.filters;
    app.x.accounts_shown = v.accounts;
}

pub fn filters_changed(app: &mut App, ui: &AppWindow) {
    refresh_workspaces(app, ui);
    refresh_rail(app, ui);
    refresh_dms(app, ui);
    refresh_home(app, ui);
    crate::places::leave_hidden(app, ui);
    store_prefs(app, ui);
}

thread_local! {
    /// Home's inbox is on screen (`AppState.inbox-on-screen`)
    static INBOX_UP: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Home's inbox came on screen or went: its first rows' messages are followed while it's
/// there (their reactions).
pub fn inbox_shown(app: &mut App, ui: &AppWindow, on: bool) {
    INBOX_UP.with(|x| x.set(on));
    refresh_home(app, ui);
}

/// How many of the inbox's first rows have their messages followed while it's on screen.
const INBOX_FOLLOWED: usize = 10;

/// Home's lists: the inbox and the activity (what the filters leave out is hidden, the indices
/// stay), the favorites, and the friends.
pub fn refresh_home(app: &mut App, ui: &AppWindow) {
    let s = st(ui);
    let p = app.prof();
    // the account filter, and the stat picked above the list (mentions, one platform)
    let f = s.get_home_filter().to_string();
    let picked = |i: &InboxItem| f.is_empty() || (f == "mentions" && i.kind == "mention") || i.protocol.as_str() == f;
    // each row's messages as their chat has them now: their reactions, when they're followed;
    // a row has one at least (the preview, if it has none)
    let keys: Vec<Option<(String, String)>> = (0..p.inbox.len()).map(|i| backend::inbox_key(app, i)).collect();
    let now = |i: &InboxItem, k: &Option<(String, String)>| -> Vec<crate::NoticeLine> {
        let mut v: Vec<crate::NoticeLine> = i.lines.iter().collect();
        if v.is_empty() {
            v.push(crate::NoticeLine { text: i.preview.clone(), ..Default::default() });
        }
        if let Some((account, _)) = k {
            for l in v.iter_mut().filter(|l| !l.event.is_empty()) {
                if let Some(m) = crate::notify::inbox_msg(account, &l.event) {
                    l.reactions = m.reactions;
                }
            }
        }
        v
    };
    let inbox: Vec<InboxItem> = p.inbox.iter().zip(&keys).map(|((i, _), k)| InboxItem { hidden: !picked(i) || !shown(app, &i.protocol, &i.account), lines: model(now(i, k)), ..i.clone() }).collect();
    let want: Vec<(String, String, String)> = if INBOX_UP.with(|x| x.get()) {
        inbox
            .iter()
            .zip(&keys)
            .filter(|(i, _)| !i.hidden && i.social)
            .filter_map(|(i, k)| k.clone().map(|k| (i, k)))
            .take(INBOX_FOLLOWED)
            .flat_map(|(i, (a, r))| i.lines.iter().filter(|l| !l.event.is_empty()).map(move |l| (a.clone(), r.clone(), l.event.to_string())))
            .collect()
    } else {
        vec![]
    };
    crate::notify::inbox_watch(want);
    // nothing left to show: the list says so, not an empty box
    s.set_inbox_shown(inbox.iter().filter(|i| !i.hidden).count() as i32);
    s.set_inbox_held(p.inbox.iter().filter(|(i, _)| picked(i) && !shown(app, &i.protocol, &i.account)).count() as i32);
    let account_of = |t: &mock::Target| match *t {
        mock::Target::Channel { ws, server, .. } => p.workspaces.get(ws).and_then(|w| w.servers.get(server)).map(|sd| sd.server.account.to_string()).unwrap_or_default(),
        mock::Target::Dm(d) => p.dms.get(d).map(|d| d.account.clone()).unwrap_or_default(),
    };
    let live: Vec<LiveItem> = p.live.iter().map(|(l, t)| LiveItem { hidden: !shown(app, &l.protocol, &account_of(t)), ..l.clone() }).collect();
    // the rows shown, each with how many lines (and lines with reactions) are above it
    let (mut lines, mut reacts) = (0, 0);
    let slots: Vec<crate::InboxSlot> = inbox
        .iter()
        .enumerate()
        .filter(|(_, i)| !i.hidden)
        .map(|(n, i)| {
            let own = i.lines.row_count() as i32;
            let r = i.lines.iter().filter(|l| l.reactions.row_count() > 0).count() as i32;
            let slot = crate::InboxSlot { i: n as i32, lines, reacts, n: own, r };
            lines += own;
            reacts += r;
            slot
        })
        .collect();
    s.set_inbox_rows(crate::kept(s.get_inbox_rows(), slots));
    s.set_inbox(crate::rows::onto(s.get_inbox(), inbox));
    s.set_live(crate::rows::onto(s.get_live(), live));
    s.set_favorites(crate::kept(s.get_favorites(), p.favorites.iter().map(|(f, _)| f.clone()).collect()));
}

/// A bridge's stand-in for someone on another network (mautrix and most bridges name them
/// `@<network>_<id>:server`): the network's name.
fn bridged_network(user: &str) -> Option<&'static str> {
    let local = user.strip_prefix('@')?.split(':').next()?;
    let nets = [
        ("telegram_", "Telegram"),
        ("discord_", "Discord"),
        ("whatsapp_", "WhatsApp"),
        ("signal_", "Signal"),
        ("instagram_", "Instagram"),
        ("facebook_", "Messenger"),
        ("meta_", "Meta"),
        ("slack_", "Slack"),
        ("gmessages_", "Google Messages"),
        ("twitter_", "X"),
        ("linkedin_", "LinkedIn"),
        ("bluesky_", "Bluesky"),
    ];
    nets.iter().find(|(p, _)| local.starts_with(p)).map(|x| x.1)
}

/// Home → Friends: the people of the DMs shown, a group per account (a bridged network's
/// people in their own group under it), online first, then by name. The Online tab keeps who
/// is around; Pending lists the DM invites (theirs, to answer) and the DMs whose other person
/// hasn't joined yet (yours).
pub fn refresh_friends(app: &App, ui: &AppWindow) {
    let s = st(ui);
    let q = s.get_friend_filter().to_lowercase();
    let tab = s.get_friends_tab().to_string();
    let p = app.prof();
    let rank = |st: &str| match st {
        "online" | "dnd" => 0,
        "idle" => 1,
        "offline" => 3,
        _ => 2,
    };
    let hit = |name: &str, handle: &str| crate::fold::contains(name, &q) > 0 || crate::fold::contains(handle, &q) > 0;
    let acc_at = |h: &str| p.accounts.iter().position(|a| a.handle.as_str() == h).unwrap_or(usize::MAX);
    // (group order, group name, rank, friend)
    let mut v: Vec<((usize, u8, String), String, usize, Friend)> = Vec::new();
    let mut pending = 0;
    for (i, inv) in s.get_invites().iter().enumerate().filter(|(_, x)| x.direct) {
        if !shown(app, &inv.protocol, &inv.account) {
            continue;
        }
        pending += 1;
        if tab != "pending" || !hit(&inv.name, &inv.handle) {
            continue;
        }
        v.push((
            (0, 0, String::new()),
            "WANT TO CHAT".into(),
            0,
            Friend {
                name: inv.name.clone(),
                handle: inv.handle.clone(),
                avatar: "".into(),
                initials: inv.initials.clone(),
                color: inv.color,
                protocol: inv.protocol.clone(),
                account: inv.account.clone(),
                account_color: inv.account_color,
                status: "".into(),
                activity: inv.detail.clone(),
                section: "".into(),
                dm: -1,
                pending: "in".into(),
                invite: i as i32,
            },
        ));
    }
    let mut seen = std::collections::HashSet::new();
    for (row, &di) in app.x.dm_rows.iter().enumerate() {
        let d = &p.dms[di];
        if !seen.insert((d.account.clone(), d.user.clone())) {
            continue;
        }
        if d.pending {
            pending += 1;
        }
        let keep = match tab.as_str() {
            "pending" => d.pending,
            "online" => !d.pending && rank(&d.item.status) < 2,
            _ => !d.pending,
        };
        if !keep || !hit(&d.item.name, &d.user) {
            continue;
        }
        let net = bridged_network(&d.user);
        let (key, group) = if tab == "pending" {
            ((1, 0, String::new()), "SENT".to_string())
        } else {
            let at = acc_at(&d.account);
            match net {
                Some(n) => ((at, 1, n.to_string()), format!("{n} · via {}", d.account)),
                None => ((at, 0, String::new()), d.account.clone()),
            }
        };
        v.push((
            key,
            group,
            rank(&d.item.status),
            Friend {
                name: d.item.name.clone(),
                handle: d.user.clone().into(),
                avatar: d.item.avatar.clone(),
                initials: d.item.initials.clone(),
                color: d.item.color,
                protocol: d.item.protocol.clone(),
                account: d.account.clone().into(),
                account_color: d.account_color,
                status: d.item.status.clone(),
                activity: if d.pending { "Invited, hasn't joined yet".into() } else { d.item.activity.clone() },
                section: "".into(),
                dm: row as i32,
                pending: if d.pending { "out".into() } else { "".into() },
                invite: -1,
            },
        ));
    }
    if tab != "pending" {
        for f in crate::backend::friends_without_dm(app) {
            let r = rank(&f.status);
            if !shown(app, &f.protocol, &f.account) || (tab == "online" && r >= 2) || !hit(&f.name, &f.handle) {
                continue;
            }
            v.push(((acc_at(&f.account), 0, String::new()), f.account.to_string(), r, f));
        }
    }
    v.sort_by(|a, b| a.0.cmp(&b.0).then(a.2.cmp(&b.2)).then_with(|| a.3.name.to_lowercase().cmp(&b.3.name.to_lowercase())));
    for i in 0..v.len() {
        if i == 0 || v[i].0 != v[i - 1].0 {
            let n = v.iter().filter(|x| x.0 == v[i].0).count();
            v[i].3.section = format!("{} — {n}", v[i].1).into();
        }
    }
    s.set_friends_pending(pending);
    s.set_friends(crate::rows::onto(s.get_friends(), v.into_iter().map(|x| x.3).collect()));
}

fn open_friends(app: &mut App, ui: &AppWindow) {
    let s = st(ui);
    if app.ws != 0 {
        select_workspace(app, ui, 0);
    }
    app.dm = None;
    s.set_active_dm(-1);
    s.set_home_page("friends".into());
    crate::player::left_chat(ui);
    refresh_friends(app, ui);
}

// ------------------------------------------------------------------ chat search

/// Marks the messages that contain `q` (text, author, file, link) and selects the newest one.
pub fn chat_search(app: &mut App, ui: &AppWindow, q: &str) {
    let q = q.trim().to_lowercase();
    // filters (from:, has: …) as the whole chat's search reads them
    let filters = zeux_core::search::Search::parse(&q).ok().filter(|f| f.filtered());
    // (`in:` names chats: "Whole chat" searches them, this one's messages aren't the answer)
    let elsewhere = filters.as_ref().is_some_and(|f| !f.rooms.is_empty());
    app.x.hits.clear();
    for i in 0..app.messages.row_count() {
        let Some(mut m) = app.messages.row_data(i) else { continue };
        let hit = !q.is_empty()
            && !elsewhere
            && match &filters {
                Some(f) => f.finds(crate::backend::looked(&m)),
                None => [&m.text, &m.author, &m.file_name].iter().any(|t| crate::fold::contains(t, &q) > 0) || m.embeds.iter().any(|e| crate::fold::contains(&e.title, &q) > 0),
            };
        if m.hit != hit {
            m.hit = hit;
            app.messages.set_row_data(i, m);
        }
        if hit {
            app.x.hits.push(i);
        }
    }
    app.x.hit_pos = app.x.hits.len().saturating_sub(1);
    let s = st(ui);
    if let Some(&last) = app.x.hits.last() {
        s.set_cursor_msg(last as i32);
    }
    show_search_info(app, ui, &q);
}

fn show_search_info(app: &App, ui: &AppWindow, q: &str) {
    let n = app.x.hits.len();
    st(ui).set_chat_search_info(match (q.is_empty(), n) {
        (true, _) => "".into(),
        (false, 0) => "no matches".into(),
        _ => format!("{} of {n}", app.x.hit_pos + 1).into(),
    });
}

fn chat_search_step(app: &mut App, ui: &AppWindow, d: i32) {
    let n = app.x.hits.len();
    if n == 0 {
        return;
    }
    app.x.hit_pos = (app.x.hit_pos as i32 + d).rem_euclid(n as i32) as usize;
    st(ui).set_cursor_msg(app.x.hits[app.x.hit_pos] as i32);
    let q = st(ui).get_chat_search().to_string();
    show_search_info(app, ui, &q);
}

/// New messages on screen: the selection and search start over (but a search keeps its text).
pub fn messages_changed(app: &mut App, ui: &AppWindow) {
    let s = st(ui);
    s.set_cursor_msg(-1);
    s.set_bar_msg(-1);
    let q = s.get_chat_search().to_string();
    if q.is_empty() {
        app.x.hits.clear();
        s.set_chat_search_info("".into());
    } else {
        chat_search(app, ui, &q);
    }
}

// ------------------------------------------------------------------ panes

/// The text the cursor demo starts from (also in ui/settings.slint, CursorTestBar).
const DEMO_TEXT: &str = "Type here, click around, or switch on Demo.\nA jump to another line shows the stretch best.\nWith vim on: Esc, then h j k l w b, o for a new line.";

/// The cursor demo: single steps, a held key, jumps between lines and words, and with vim every
/// mode (visual, line, block, replace, insert, a `:s` preview).
fn demo_steps(vim: bool) -> Vec<crate::DemoStep> {
    let mut v = Vec::new();
    let reset = crate::DemoStep { text: DEMO_TEXT.into(), ms: 700, ..Default::default() };
    if vim {
        fn k(v: &mut Vec<crate::DemoStep>, key: &str, ctrl: bool, ms: i32) {
            v.push(crate::DemoStep { key: key.into(), ctrl, ms, ..Default::default() });
        }
        let esc = "\u{1b}";
        k(&mut v, esc, false, 1);
        for (keys, ms) in [("llll", 260), ("llllllllllllll", 38), ("wwb", 420), ("jjk", 520), ("$0", 480)] {
            for c in keys.chars() {
                k(&mut v, &c.to_string(), false, ms);
            }
        }
        for (keys, ms, end) in [("vewwe", 330, 700), ("Vj", 450, 700)] {
            for c in keys.chars() {
                k(&mut v, &c.to_string(), false, ms);
            }
            v.last_mut().unwrap().ms = end;
            k(&mut v, esc, false, 450);
        }
        k(&mut v, "k", false, 350);
        k(&mut v, "k", false, 350);
        k(&mut v, "v", true, 330);
        for c in "jjllll".chars() {
            k(&mut v, &c.to_string(), false, 260);
        }
        k(&mut v, "l", false, 900);
        k(&mut v, esc, false, 450);
        k(&mut v, "R", false, 380);
        for c in "Zeux".chars() {
            k(&mut v, &c.to_string(), false, 170);
        }
        k(&mut v, esc, false, 500);
        k(&mut v, "u", false, 500);
        k(&mut v, "i", false, 350);
        for c in "hi ".chars() {
            k(&mut v, &c.to_string(), false, 130);
        }
        k(&mut v, esc, false, 450);
        k(&mut v, "u", false, 500);
        // a :s typed: first what it matches, then the text as it will be
        for (c, ms) in [(":", 300), ("%", 220), ("s", 220), ("/", 220), ("e", 1100), ("/", 700), ("E", 1400)] {
            k(&mut v, c, false, ms);
        }
        k(&mut v, esc, false, 450);
        k(&mut v, "g", false, 120);
        k(&mut v, "g", false, 500);
        v.insert(0, reset);
    } else {
        let mut at = |a: usize, c: usize, ms: i32| v.push(crate::DemoStep { anchor: a as i32, cursor: c as i32, ms, ..Default::default() });
        let l2 = DEMO_TEXT.find('\n').unwrap() + 1;
        let l3 = l2 + DEMO_TEXT[l2..].find('\n').unwrap() + 1;
        for i in 1..=4 {
            at(i, i, 260);
        }
        for i in 5..=19 {
            at(i, i, 38);
        }
        for (p, ms) in [(l2 + 10, 520), (l2 + 31, 480), (24, 520), (l3 + 5, 520)] {
            at(p, p, ms);
        }
        at(l2 + 2, l2 + 6, 380);
        at(l2 + 2, l2 + 18, 380);
        at(l2 + 2, l2 + 31, 700);
        at(l2 + 31, l2 + 31, 500);
        at(DEMO_TEXT.len(), DEMO_TEXT.len(), 600);
        v.insert(0, crate::DemoStep { ms: 600, ..reset });
    }
    v
}

pub(crate) fn vim_marks(m: &[(i32, i32, i32, u8)]) -> slint::ModelRc<crate::VimMark> {
    let v: Vec<crate::VimMark> = m.iter().map(|&(dy, from, to, k)| crate::VimMark { dy, from, to, matched: k == 1 }).collect();
    slint::ModelRc::new(slint::VecModel::from(v))
}

pub(crate) fn pane_move(app: &App, ui: &AppWindow, dir: &str) {
    let s = st(ui);
    let home = s.get_active_kind() == "home";
    let chat = !home || s.get_home_page() == "dm";
    // the member list is up: a server's chat, or a group chat at Home (as app.slint shows it)
    let members = s.get_show_members() && ui.global::<Theme>().get_members_fit() && if home { s.get_home_page() == "dm" && s.get_members().row_count() > 0 } else { !s.get_server_home() };
    // Home's overview or a server's page instead of a chat
    let page = (home && matches!(s.get_home_page().as_str(), "overview" | "friends")) || (!home && s.get_server_home());
    let cur = s.get_pane().to_string();
    // into the chat from beside it: the pane of it you left (the message picked stays)
    let back_in = crate::chat_pane(app);
    // the title bar and the panes under it: by where they are across the window
    let cols = pane_cols(ui, members);
    let tops = top_spans(ui);
    let under = tops.get(s.get_top_cursor().max(0) as usize).map_or("main", |&t| {
        let spans: Vec<(f32, f32)> = cols.iter().map(|c| (c.1, c.2)).collect();
        best_match(&spans, t).map_or("main", |i| cols[i].0)
    });
    let next = match (cur.as_str(), dir) {
        // an overlay closed: the keyboard back where it was (the message box at first)
        ("rail" | "sidebar" | "timeline" | "members" | "page" | "top" | "header", "refocus") => cur.as_str(),
        // the title bar: h / l along it (as its own keys do), j back down
        ("top", "h" | "l") => {
            let c = s.get_top_cursor() + if dir == "h" { -1 } else { 1 };
            s.set_top_cursor(c.clamp(0, 3));
            return;
        }
        // j: the pane under the thing its cursor is on (a chat from its header down)
        ("top", "j") => if under == "main" { "header" } else { under },
        ("top", "next") => "rail",
        // the chat's header: over the timeline, under the title bar
        ("header", "k") => "top",
        ("header", "j" | "next") => "timeline",
        ("header", "h") => "sidebar",
        ("header", "l") if members => "members",
        ("header", "l") => return,
        ("timeline", "k") => "header",
        ("rail" | "sidebar" | "members" | "page", "k") => "top",
        ("page", "h") => "sidebar",
        ("page", "next") => "rail",
        (_, "refocus") => "composer",
        (_, "composer") => "composer",
        ("composer" | "timeline", "h") => "sidebar",
        ("sidebar", "h") => "rail",
        ("rail", "l" | "next") => "sidebar",
        ("composer" | "timeline", "l") if members => "members",
        ("composer", "k") => "timeline",
        ("timeline", "j") => "composer",
        // into the chat from the side: where you were in it (its message box at first); from
        // above, the header, then down
        ("sidebar", "l") | ("members", "h") | (_, "chat") => back_in.as_str(),
        ("sidebar", "next") => "timeline",
        ("timeline", "next") => "composer",
        ("composer", "next") if members => "members",
        ("composer" | "members", "next") => "rail",
        _ => return,
    };
    let next = if !members && next == "members" { "timeline" } else { next };
    let next = match next {
        "timeline" | "composer" | "header" if page => "page",
        "page" if !page => "composer",
        n => n,
    };
    let next = if !chat && !page && matches!(next, "timeline" | "composer" | "header") { "sidebar" } else { next };
    // into the title bar from under it: its cursor on the thing over the pane left
    if next == "top" && cur != "top" {
        let col = match cur.as_str() {
            "rail" | "sidebar" | "members" => cur.as_str(),
            _ => "main",
        };
        if let Some(&(_, a, b)) = cols.iter().find(|c| c.0 == col) {
            s.set_top_cursor(best_match(&tops, (a, b)).unwrap_or(1) as i32);
        }
    }
    // the timeline remembers the message picked in it; out of the chat, it remembers which of
    // its panes you were on
    if matches!(cur.as_str(), "timeline" | "composer") && next != cur {
        crate::leave_chat_pane(app, ui, &cur, next);
    }
    // a phone shows one of them at a time (an overlay that closed changes nothing), and its
    // keyboard comes up only for something to write
    let next = if ui.global::<Theme>().get_phone() {
        match next {
            "members" if dir != "refocus" => s.set_phone_page(2),
            "rail" | "sidebar" | "top" => {}
            _ if dir != "refocus" => s.set_phone_page(1),
            _ => {}
        }
        if next == "composer" && s.get_reply_to().is_empty() && !s.get_editing() { "timeline" } else { next }
    } else {
        next
    };
    s.set_pane(next.into());
    s.set_pane_tick(s.get_pane_tick() + 1);
}

/// The columns of panes across the window, each from where it starts to where it ends
/// (app.slint's pane-cols): the rail, the sidebar, the chat or page, and the member list when
/// it is up.
fn pane_cols(ui: &AppWindow, members: bool) -> Vec<(&'static str, f32, f32)> {
    let v: Vec<f32> = ui.get_pane_cols().iter().collect();
    let names = ["rail", "sidebar", "main", "members"];
    let n = if members { 4 } else { 3 };
    (0..n).filter(|&i| v.len() >= 2 * i + 2).map(|i| (names[i], v[2 * i], v[2 * i + 1])).collect()
}

/// Where each thing on the title bar starts and ends across the window (app.slint's
/// top-spans): the profile, the search, the inbox, Settings.
fn top_spans(ui: &AppWindow) -> Vec<(f32, f32)> {
    let v: Vec<f32> = ui.get_top_spans().iter().collect();
    v.chunks_exact(2).map(|p| (p[0], p[0] + p[1])).collect()
}

/// Of the spans across the window in `cands`, the one that most goes with `to` (the thing
/// above or under it): by how much of each the two share (the part of the candidate over it,
/// and of it under the candidate, added), so a small thing wholly over a pane and a wide one
/// over most of it both count; even, the one whose middle is nearer; with none sharing any,
/// the nearest.
fn best_match(cands: &[(f32, f32)], to: (f32, f32)) -> Option<usize> {
    let share = |(a, b): (f32, f32)| {
        let o = (b.min(to.1) - a.max(to.0)).max(0.0);
        o / (b - a).max(1.0) + o / (to.1 - to.0).max(1.0)
    };
    let gap = |(a, b): (f32, f32)| (to.0 - b).max(a - to.1).max(0.0);
    let mid = |(a, b): (f32, f32)| (a + b) / 2.0;
    let key = |c: (f32, f32)| (-share(c), gap(c), (mid(c) - mid(to)).abs());
    (0..cands.len()).min_by(|&i, &j| key(cands[i]).partial_cmp(&key(cands[j])).unwrap_or(std::cmp::Ordering::Equal))
}

/// Rows of the sidebar list (DMs at Home, channels elsewhere).
fn side_len(app: &App, ui: &AppWindow) -> usize {
    // at Home: Overview, Friends, then the DMs
    if st(ui).get_active_kind() == "home" { app.x.dm_rows.len() + 2 } else { app.channels.row_count() }
}

/// What the page pane's j / k walk: the inbox rows shown (the filter hides some) and the
/// favorites (1000 + i), or a server's rooms.
fn page_items(app: &App, ui: &AppWindow) -> Vec<i32> {
    let s = st(ui);
    if s.get_active_kind() != "home" {
        return (0..s.get_server_rooms().row_count() as i32).collect();
    }
    if s.get_home_page() == "friends" {
        return (0..s.get_friends().row_count() as i32).collect();
    }
    let mut v: Vec<i32> = s.get_inbox().iter().enumerate().filter(|(_, it)| !it.hidden).map(|(i, _)| i as i32).collect();
    v.extend((0..app.prof().favorites.len() as i32).map(|i| 1000 + i));
    v.extend(s.get_live().iter().enumerate().filter(|(_, l)| !l.hidden).map(|(i, _)| 2000 + i as i32));
    v
}

fn page_move(app: &App, ui: &AppWindow, d: i32) {
    let s = st(ui);
    let items = page_items(app, ui);
    if items.is_empty() {
        s.set_page_cursor(-1);
        return;
    }
    let at = items.iter().position(|&x| x == s.get_page_cursor());
    let next = match (at, d) {
        (None, _) => 0,
        (Some(a), d) => (a as i64 + d as i64).clamp(0, items.len() as i64 - 1) as usize,
    };
    s.set_page_cursor(items[next]);
}

fn page_open(_app: &mut App, ui: &AppWindow) {
    let s = st(ui);
    let c = s.get_page_cursor();
    if c < 0 {
        return;
    }
    // these handlers take the app themselves: run them once this one has let go of it
    let open: Box<dyn FnOnce(&AppState)> = if s.get_active_kind() == "home" {
        if s.get_home_page() == "friends" {
            match s.get_friends().row_data(c as usize) {
                // a request to chat: Enter takes it
                Some(f) if f.invite >= 0 => Box::new(move |s| s.invoke_answer_invite(f.invite, true)),
                Some(f) if f.dm < 0 => Box::new(move |s| s.invoke_friend_without_dm(f.name)),
                Some(f) => Box::new(move |s| s.invoke_open_dm(f.dm)),
                None => return,
            }
        } else if c >= 2000 {
            Box::new(move |s| s.invoke_join_live(c - 2000))
        } else if c >= 1000 {
            Box::new(move |s| s.invoke_open_favorite(c - 1000))
        } else {
            Box::new(move |s| s.invoke_open_inbox(c))
        }
    } else if let Some(r) = s.get_server_rooms().row_data(c as usize) {
        Box::new(move |s| s.invoke_open_room_card(r.index))
    } else {
        return;
    };
    s.set_page_cursor(-1);
    later(move |s| {
        open(s);
        s.invoke_pane_move("composer".into());
    });
}

/// The sidebar's cursor on a server's banner (above its first room): Enter opens its page.
pub const SIDE_BANNER: i32 = -2;

/// Another list in the sidebar (Home, another server): its cursor starts on what's open there,
/// not where it was in the last list.
pub fn side_reset(app: &App, ui: &AppWindow) {
    let s = st(ui);
    s.set_side_cursor(-1);
    if s.get_pane() == "sidebar" {
        side_move(app, ui, 0);
    }
}

fn side_move(app: &App, ui: &AppWindow, d: i32) {
    let s = st(ui);
    let n = side_len(app, ui) as i32;
    let cur = s.get_side_cursor();
    let server = s.get_active_kind() != "home";
    // up from the first room (or with none): the banner; down from it: the rooms
    if server && d < 0 && (cur == 0 || cur == SIDE_BANNER || n == 0) {
        s.set_side_cursor(SIDE_BANNER);
        return;
    }
    if server && n == 0 {
        s.set_side_cursor(SIDE_BANNER);
        return;
    }
    if n == 0 {
        return;
    }
    if cur == SIDE_BANNER && d != 0 {
        s.set_side_cursor((d - 1).clamp(0, n - 1));
        return;
    }
    let next = if d == 0 || cur < 0 {
        let active = if s.get_active_kind() != "home" {
            s.get_active_channel()
        } else if s.get_home_page() == "dm" {
            s.get_active_dm() + 1
        } else {
            0
        };
        active.max(0)
    } else {
        cur.saturating_add(d)
    };
    s.set_side_cursor(next.clamp(0, n - 1));
}

fn side_open(app: &mut App, ui: &AppWindow) {
    let s = st(ui);
    let i = s.get_side_cursor();
    if i == SIDE_BANNER && s.get_active_kind() != "home" {
        // as a click on it does: the server's own page, and the keyboard there
        later(|s| {
            s.invoke_open_server_home();
            s.invoke_focus_pane("page".into());
        });
        return;
    }
    if i < 0 {
        return;
    }
    if s.get_active_kind() == "home" {
        if i == 0 {
            app.dm = None;
            s.set_home_page("overview".into());
            crate::player::left_chat(ui);
            pane_move(app, ui, "l");
        } else if i == 1 {
            open_friends(app, ui);
            pane_move(app, ui, "l");
        } else if let Some(&d) = app.x.dm_rows.get(i as usize - 2) {
            open_dm(app, ui, d);
            pane_move(app, ui, "chat");
        }
        return;
    }
    let Some(&real) = app.visible.get(i as usize) else { return };
    let kind = app.prof().workspaces[app.ws].servers[app.server].channels[real].kind;
    match kind {
        "category" => {
            let ch = &mut app.profiles[app.p].workspaces[app.ws].servers[app.server].channels[real];
            ch.collapsed = !ch.collapsed;
            refresh_channels(app, ui);
        }
        "voice" => join_voice(app, ui, real),
        _ => {
            select_channel(app, ui, real);
            pane_move(app, ui, "chat");
        }
    }
}

/// The DM list (of the accounts shown).
pub fn refresh_dms(app: &mut App, ui: &AppWindow) {
    let s = st(ui);
    let dms = &app.profiles[app.p].dms;
    let rows: Vec<usize> = (0..dms.len()).filter(|&i| shown(app, &dms[i].item.protocol, &dms[i].account)).collect();
    s.set_dms(crate::rows::onto(s.get_dms(), rows.iter().map(|&i| dms[i].item.clone()).collect()));
    s.set_active_dm(app.dm.and_then(|d| rows.iter().position(|&r| r == d)).map_or(-1, |p| p as i32));
    app.x.dm_rows = rows;
    // under Home in the rail: the DMs with something unread (not muted, nor the open one), in
    // the list's order (the latest first), whatever the filters show
    let dms = &app.profiles[app.p].dms;
    let rail: Vec<usize> = (0..dms.len()).filter(|&i| (dms[i].item.unread > 0 || dms[i].mentions > 0) && !dms[i].item.muted && app.dm != Some(i)).take(5).collect();
    let unread = |&i: &usize| crate::DmItem { unread: dms[i].item.unread.max(dms[i].mentions), ..dms[i].item.clone() };
    s.set_rail_dms(crate::rows::onto(s.get_rail_dms(), rail.iter().map(unread).collect()));
    app.x.rail_dms = rail;
    refresh_friends(app, ui);
}

/// The member list of the open server, filtered by the members pane's `/` filter.
pub fn refresh_members(app: &App, ui: &AppWindow) {
    let s = st(ui);
    // a DM's members (with their presence and status) come from the account
    let dm;
    let all = if app.ws == 0 {
        dm = crate::backend::open_members(app).unwrap_or_default();
        s.set_member_count(dm.len() as i32);
        &dm
    } else {
        &app.prof().workspaces[app.ws].servers[app.server].members
    };
    let q = s.get_member_filter().to_lowercase();
    if q.is_empty() {
        // (the same people in the same order: only the rows that say something new are drawn
        // again. Any other list is a new one: what names somebody follows it, `pfp`)
        let was = s.get_members();
        let same = was.row_count() == all.len() && was.iter().zip(all).all(|(a, b)| a.id == b.id && a.name == b.name && a.avatar == b.avatar);
        s.set_members(if same { crate::kept(was, all.clone()) } else { model(all.clone()) });
        return;
    }
    // the names as typed first, then those in another alphabet (or without accents)
    let mut v: Vec<(u8, Member)> = all.iter().map(|m| (crate::fold::contains(&m.name, &q), m)).filter(|x| x.0 > 0).map(|(k, m)| (k, m.clone())).collect();
    v.sort_by(|a, b| b.0.cmp(&a.0));
    let mut v: Vec<Member> = v.into_iter().map(|x| x.1).collect();
    for (i, m) in v.iter_mut().enumerate() {
        m.section = if i == 0 { "MATCHES".into() } else { "".into() };
    }
    s.set_members(model(v));
    s.set_member_cursor(0);
}

// ------------------------------------------------------------------ profiles

const ABOUT: &[&str] = &[
    "Rust, synths and too many browser tabs.",
    "I mostly lurk. Ping me if it's urgent.",
    "Building things that are fast. ☕ powered.",
    "Night owl · mechanical keyboards · lo-fi",
    "Here for the memes and the occasional code review.",
    "",
];

fn hash(s: &str) -> usize {
    s.bytes().fold(5381usize, |h, b| h.wrapping_mul(33) ^ b as usize)
}

pub fn profile_for(app: &App, ui: &AppWindow, name: &str) -> UserProfile {
    let s = st(ui);
    let is_me = name == mock::ME || name == s.get_me_name().as_str();
    let protocol = s.get_server_protocol().to_string();
    let handle = match protocol.as_str() {
        "matrix" => format!("@{name}:matrix.org"),
        "mumble" => format!("{name} · registered"),
        _ => format!("{name}#{:04}", hash(name) % 10000),
    };
    let (color, status, activity, initials) = if is_me {
        (s.get_me_color(), s.get_me_status(), SharedString::new(), s.get_me_initials())
    } else {
        let p = mock::person(name);
        (c(p.color), p.status.into(), p.activity.into(), p.initials())
    };
    // role: the section the person is in on the open server (admins, mods …)
    let (mut role, mut role_color) = (String::new(), Color::default());
    if app.ws > 0 {
        let members = &app.prof().workspaces[app.ws].servers[app.server].members;
        if let Some(i) = members.iter().position(|m| m.name == name) {
            let section = members[..=i].iter().rev().find(|m| !m.section.is_empty()).map(|m| m.section.to_string()).unwrap_or_default();
            if section.starts_with("ADMINS") {
                role = "Admin".into();
                role_color = members[i].role_color;
            }
        }
    }
    let in_voice = app.ws > 0
        && app.prof().workspaces[app.ws].servers[app.server].channels.iter().any(|c| c.users.iter().any(|u| u.name == name));
    let h = hash(name);
    let pp = app.x.people.get(name).cloned().unwrap_or_default();
    let months = ["Jan", "Mar", "Apr", "Jun", "Aug", "Sep", "Nov", "Dec"];
    let mut u = UserProfile {
        name: name.into(),
        avatar: "".into(),
        initials,
        color,
        handle: handle.into(),
        protocol: protocol.into(),
        status,
        activity,
        role: role.into(),
        role_color,
        about: if is_me { "This is you.".into() } else { ABOUT[h % ABOUT.len()].into() },
        joined: format!("{} {}", months[h % months.len()], 2019 + h % 7).into(),
        mutual: if is_me { "–".into() } else { format!("{} servers · {} friends", 1 + h % 4, h % 6).into() },
        is_me,
        in_voice,
        volume: pp.volume,
        muted: pp.muted,
        own_sound: false,
        note: pp.note.into(),
        connections: model(demo_connections(app, name, is_me, &u_handle_for(name))),
        may_remove: false,
        may_ban: false,
    };
    if crate::backend::is_real(app) && app.p == 0 {
        real_profile(app, ui, &mut u);
        // (one whose sound isn't Zeux's is set there, in a call with them)
        u.own_sound = crate::backend::caps(&u.protocol).own_sound && crate::backend::in_call_with(name).is_none();
    }
    // removing them: only when the name is one person here (two may have the same)
    let all = if app.ws == 0 { crate::backend::open_members(app).unwrap_or_default() } else { app.prof().workspaces[app.ws].servers[app.server].members.clone() };
    let mut named = all.iter().filter(|m| m.name == name);
    if let (Some(m), None) = (named.next(), named.next()) {
        // (a chat of two has nobody to remove)
        if all.len() > 2 && !m.id.is_empty() {
            u.handle = address(m);
            (u.may_remove, u.may_ban) = (m.may_remove, m.may_ban);
        }
    }
    if !u.is_me {
        let own = account_of(&u);
        let more = crate::people::linked_with(&app.x.linked, &own).iter().filter(|a| (&a.kind, &a.id) != (&own.kind, &own.id));
        let more = more.map(|a| UserConnection { kind: a.kind.as_str().into(), name: a.id.as_str().into(), label: format!("{} · linked by you", proto_label(&a.kind)).into(), verified: false, by_hand: true });
        u.connections = model(u.connections.iter().chain(more).collect());
    }
    u
}

/// The addresses the open profile's person has on Matrix, their linked accounts' too.
pub(crate) fn matrix_ids(app: &App, ui: &AppWindow) -> Vec<String> {
    let own = account_of(&st(ui).get_user());
    let mut all = vec![own.clone()];
    all.extend(crate::people::linked_with(&app.x.linked, &own).iter().cloned());
    let mut ids: Vec<String> = all.into_iter().filter(|a| a.kind == "matrix").map(|a| a.id).collect();
    ids.sort();
    ids.dedup();
    ids
}

fn account_of(u: &UserProfile) -> crate::people::Account {
    crate::people::Account { kind: u.protocol.to_string(), id: u.handle.to_string(), name: u.name.to_string() }
}

/// Whose account `typed` is: a name or address someone has here (another platform's before one
/// of `than`'s own), else any Matrix address.
fn find_account(app: &App, typed: &str, than: &crate::people::Account) -> Option<crate::people::Account> {
    let typed = typed.trim();
    let folded = typed.to_lowercase();
    let of = |name: &str, id: &str, kind: &str| crate::people::Account { kind: kind.into(), id: id.into(), name: name.into() };
    let mut all: Vec<_> = app.prof().workspaces.iter().flat_map(|w| &w.servers).flat_map(|s| s.members.iter()).map(|m| of(&m.name, &address(m), &m.protocol)).collect();
    // (Mumble's people are listed in their channels; a name is all they have)
    let mumble = app.prof().workspaces.iter().flat_map(|w| &w.servers).filter(|s| s.server.protocol == "mumble");
    all.extend(mumble.flat_map(|s| &s.channels).flat_map(|c| &c.users).filter(|u| !u.is_me).map(|u| of(&u.name, &u.name, "mumble")));
    all.extend(crate::backend::all_members().iter().map(|m| of(&m.name, &address(m), &m.protocol)));
    all.extend(app.prof().dms.iter().map(|d| of(&d.item.name, if d.item.protocol == "mumble" { &d.item.name } else { &d.user }, &d.item.protocol)));
    let hit = |a: &&crate::people::Account| !a.kind.is_empty() && !a.id.is_empty() && (&a.kind, &a.id) != (&than.kind, &than.id) && (a.name.to_lowercase() == folded || a.id.to_lowercase() == folded);
    let found = all.iter().filter(hit).find(|a| a.kind != than.kind).or_else(|| all.iter().find(hit)).cloned();
    found.or_else(|| {
        let (name, server) = typed.strip_prefix('@')?.split_once(':')?;
        (!name.is_empty() && !server.is_empty() && !typed.contains(char::is_whitespace) && typed != than.id).then(|| of(name, typed, "matrix"))
    })
}

/// The open profile's person has the account `typed` too: one volume and one note from now on.
fn link_account(app: &mut App, ui: &AppWindow, typed: &str) -> bool {
    let own = account_of(&st(ui).get_user());
    let Some(other) = find_account(app, typed, &own) else {
        toast(ui, "Nobody here goes by that name. A Matrix address (@name:server) works for anyone.");
        return false;
    };
    let other_name = other.name.clone();
    crate::people::link(&mut app.x.linked, own, other);
    // what one of them has set, both have (the open one's first)
    let names = [app.x.user.clone(), other_name];
    let set = names.iter().filter_map(|n| app.x.people.get(n)).find(|p| !p.is_default()).cloned().unwrap_or_default();
    set_person(app, ui, |p| *p = set);
    let name = app.x.user.clone();
    st(ui).set_user(profile_for(app, ui, &name));
    true
}

fn unlink_account(app: &mut App, ui: &AppWindow, kind: &str, id: &str) {
    crate::people::unlink(&mut app.x.linked, &crate::people::Account { kind: kind.into(), id: id.into(), name: String::new() });
    crate::people::save(&app.x.people, &app.x.linked);
    let name = app.x.user.clone();
    st(ui).set_user(profile_for(app, ui, &name));
}

fn proto_label(p: &str) -> String {
    let name = crate::backend::caps(p).name;
    if name.is_empty() { "Account".into() } else { name }
}

fn u_handle_for(name: &str) -> String {
    name.to_lowercase().replace(' ', "")
}

/// The demo's linked accounts for someone (a real account shows what its server says).
fn demo_connections(app: &App, name: &str, is_me: bool, nick: &str) -> Vec<UserConnection> {
    let conn = |kind: &str, name: String, label: &str, verified: bool| UserConnection { kind: kind.into(), name: name.into(), label: label.into(), verified, by_hand: false };
    if is_me {
        return app.prof().accounts.iter().map(|a| conn(&a.protocol, a.handle.to_string(), &proto_label(&a.protocol), true)).collect();
    }
    let all = [
        conn("matrix", format!("@{nick}:matrix.org"), "Matrix", true),
        conn("discord", nick.to_string(), "Discord", true),
        conn("github", nick.to_string(), "GitHub", true),
        conn("steam", format!("{nick}_plays"), "Steam", false),
        conn("web", format!("{nick}.dev"), "Website", false),
    ];
    let h = hash(name);
    let n = 1 + h % 4;
    (0..n).map(|i| all[(h / 7 + i) % all.len()].clone()).collect()
}

/// A real account's person: what the server said about them, nothing made up.
/// What someone is known by: their user id, or their name where that's all there is (Mumble's
/// id is only a number for as long as they're connected).
fn address(m: &Member) -> SharedString {
    if m.id.is_empty() || m.protocol == "mumble" { m.name.clone() } else { m.id.clone() }
}

fn real_profile(app: &App, ui: &AppWindow, u: &mut UserProfile) {
    let s = st(ui);
    u.about = "".into();
    u.joined = "".into();
    u.mutual = "".into();
    u.activity = "".into();
    if u.is_me {
        let a = app.prof().accounts.first();
        u.handle = s.get_me_handle();
        u.avatar = s.get_me_avatar();
        u.protocol = a.map(|a| a.protocol.clone()).unwrap_or_default();
        // your accounts here: the ones you signed in to
        return;
    }
    // the open chat's member list, else a DM with them
    if let Some(m) = s.get_members().iter().find(|m| m.name == u.name) {
        u.handle = address(&m);
        u.avatar = m.avatar.clone();
        // (as in the list: the same person in one colour)
        (u.color, u.initials) = (m.color, m.initials.clone());
        u.status = m.status.clone();
        if m.activity != m.id {
            u.activity = m.activity.clone();
        }
        u.protocol = m.protocol.clone();
    } else if let Some(d) = app.prof().dms.iter().find(|d| d.item.name == u.name) {
        u.handle = if d.item.protocol == "mumble" { d.item.name.clone() } else { d.user.clone().into() };
        (u.color, u.initials) = (d.item.color, d.item.initials.clone());
        u.avatar = d.item.avatar.clone();
        u.status = d.item.status.clone();
        u.activity = d.item.activity.clone();
        u.protocol = d.item.protocol.clone();
    }
    // linked accounts: for now just the one you see them on (Discord's connected accounts and
    // the other platforms' links come with their profile APIs)
    let one = UserConnection { kind: u.protocol.clone(), name: u.handle.clone(), label: proto_label(&u.protocol).into(), verified: true, by_hand: false };
    u.connections = model(if u.handle.is_empty() { vec![] } else { vec![one] });
}

pub(crate) fn open_user(app: &mut App, ui: &AppWindow, name: &str, x: f32, y: f32) {
    show_user(app, ui, name, x, y, true);
}

/// The menu of somebody of the member list at (x, y).
fn show_member(app: &mut App, ui: &AppWindow, m: &Member, x: f32, y: f32) {
    show_user(app, ui, &m.name, x, y, true);
    // (another with the same name may have come up)
    if !m.id.is_empty() {
        let mut u = st(ui).get_user();
        (u.handle, u.avatar, u.status) = (address(m), m.avatar.clone(), m.status.clone());
        (u.color, u.initials) = (m.color, m.initials.clone());
        (u.may_remove, u.may_ban) = (m.may_remove, m.may_ban);
        st(ui).set_user(u);
    }
    crate::backend::block_state(app, ui);
}

/// The menu of somebody a message names, where its name was clicked.
pub fn open_mentioned(app: &mut App, ui: &AppWindow, id: &str, name: &str) {
    let s = st(ui);
    let (x, y) = (s.get_press_x(), s.get_press_y());
    let here = s.get_members().iter().find(|m| m.id == id).or_else(|| crate::backend::all_members().into_iter().find(|m| m.id == id));
    if let Some(m) = here {
        return show_member(app, ui, &m, x, y);
    }
    // not in this chat (any more): what the message says of them
    show_user(app, ui, name, x, y, true);
    let mut u = s.get_user();
    u.handle = id.into();
    s.set_user(u);
    crate::backend::block_state(app, ui);
}

/// How `@` names somebody in the chat with these members: by name; on Matrix each by address
/// (with the name as a note) when two of them have it, since the name alone says neither.
pub fn mention_names(name: &str, members: &[Member]) -> Vec<(String, String)> {
    let same: Vec<&Member> = members.iter().filter(|m| m.protocol == "matrix" && !m.id.is_empty() && m.name.to_lowercase() == name.to_lowercase()).collect();
    if same.len() < 2 {
        return vec![(name.to_string(), String::new())];
    }
    same.iter().map(|m| (m.id.trim_start_matches('@').to_string(), m.name.to_string())).collect()
}

/// The menu at (x, y), or the full profile card.
pub fn show_user(app: &mut App, ui: &AppWindow, name: &str, x: f32, y: f32, menu: bool) {
    if name.is_empty() {
        return;
    }
    let s = st(ui);
    app.x.user = name.to_string();
    s.set_user(profile_for(app, ui, name));
    s.set_user_common(model(vec![]));
    s.set_user_common_ready(false);
    crate::backend::block_state(app, ui);
    if menu {
        s.set_show_user(false);
        // the menu keeps itself off the pointer
        s.set_user_menu_x(x);
        s.set_user_menu_y(y);
        s.set_show_user_menu(true);
    } else {
        s.set_show_user(true);
    }
}

thread_local! {
    /// The message whose picture the viewer shows.
    static VIEWING: RefCell<String> = const { RefCell::new(String::new()) };
}

/// The chat's picture before (`dir` < 0) or after message `at`: one the viewer shows (not a
/// video's).
fn picture_near(app: &App, at: usize, dir: i32) -> Option<usize> {
    let pic = |j: &usize| app.messages.row_data(*j).is_some_and(|m| m.has_image && m.image_ready && m.media_kind.as_str() != "video");
    if dir < 0 { (0..at).rev().find(pic) } else { (at + 1..app.messages.row_count()).find(pic) }
}

/// Message `i`'s picture in the viewer, with the way to the ones before and after it.
fn show_picture(app: &mut App, ui: &AppWindow, i: usize) {
    let Some(m) = app.messages.row_data(i) else { return };
    if !m.image_ready {
        return;
    }
    let s = st(ui);
    VIEWING.with(|v| *v.borrow_mut() = m.id.to_string());
    s.set_viewer_upload(false);
    s.set_viewer_saving(m.saving);
    s.set_viewer_prev(picture_near(app, i, -1).is_some());
    s.set_viewer_next(picture_near(app, i, 1).is_some());
    s.set_viewer_image(m.image.clone());
    // a moving one plays there with the timeline's frames until its own sharp still
    // comes (its own frames after it)
    s.set_viewer_frames(m.frames.clone());
    s.set_viewer_frame_ms(m.frame_ms);
    // the whole picture's size (it's fetched at most 4096 px on its longer side)
    let (fw, fh) = (m.full_w.max(0) as f32, m.full_h.max(0) as f32);
    let k = if fw > 0.0 && fh > 0.0 { (4096.0 / fw.max(fh)).min(1.0) } else { 0.0 };
    s.set_viewer_w((fw * k).round() as i32);
    s.set_viewer_h((fh * k).round() as i32);
    let what = if m.is_gif { "GIF" } else { "Image" };
    s.set_viewer_title(format!("{what} from {} · {}", m.author, m.time).into());
    s.set_viewer_has_link(!m.media_kind.is_empty());
    s.set_show_image(true);
    // a real one: the whole picture replaces the timeline's when it comes
    crate::backend::open_image(app, ui, i);
}

/// people.toml, and voice told at once (a call can start before any profile card opens).
fn load_people() -> crate::people::People {
    let m = crate::people::load();
    tell_voice(&m.0);
    m
}

/// What voice plays each person at (it reads these as their audio comes in).
fn tell_voice(people: &HashMap<String, PersonPrefs>) {
    zeux_core::set_person_volumes(people.iter().map(|(n, p)| (n.clone(), if p.muted { 0.0 } else { crate::people::gain(p.volume) })).collect());
}

/// Changes what's set for the open profile's person, on all of their linked accounts, and keeps it.
fn set_person(app: &mut App, ui: &AppWindow, f: impl FnOnce(&mut PersonPrefs)) -> PersonPrefs {
    let name = app.x.user.clone();
    let pp = app.x.people.entry(name).or_default();
    f(pp);
    let pp = pp.clone();
    for a in crate::people::linked_with(&app.x.linked, &account_of(&st(ui).get_user())) {
        app.x.people.insert(a.name.clone(), pp.clone());
    }
    tell_voice(&app.x.people);
    crate::people::save(&app.x.people, &app.x.linked);
    pp
}

fn update_person(app: &mut App, ui: &AppWindow, f: impl FnOnce(&mut PersonPrefs)) {
    let pp = set_person(app, ui, f);
    crate::backend::tell_volume(&app.x.user, pp.volume, pp.muted);
    let s = st(ui);
    let mut u = s.get_user();
    u.volume = pp.volume;
    u.muted = pp.muted;
    u.note = pp.note.into();
    s.set_user(u);
}

/// Runs `f` once the current callback is done: for AppState callbacks that would re-enter `with_app`.
pub(crate) fn later(f: impl FnOnce(&AppState) + 'static) {
    Timer::single_shot(Duration::ZERO, move || f(&st(&ui())));
}

pub(crate) fn toast(ui: &AppWindow, text: &str) {
    let s = st(ui);
    s.set_toast(text.into());
    s.set_toast_tick(s.get_toast_tick() + 1);
}

// ------------------------------------------------------------------ clipboard and images

thread_local! {
    static CLIPBOARD: std::cell::RefCell<Option<crate::arboard::Clipboard>> = const { std::cell::RefCell::new(None) };
}

/// The app's one clipboard, kept for its whole life: on Linux what was copied is served by it,
/// so a clipboard dropped right after copying took the copy with it (pasting got nothing, only a
/// clipboard manager's history had it).
pub(crate) fn clipboard<R>(f: impl FnOnce(&mut crate::arboard::Clipboard) -> Result<R, crate::arboard::Error>) -> Result<R, crate::arboard::Error> {
    CLIPBOARD.with(|c| {
        let mut c = c.borrow_mut();
        if c.is_none() {
            *c = Some(crate::arboard::Clipboard::new()?);
        }
        f(c.as_mut().expect("just made"))
    })
}

/// `y` on a message (or a part of it): into vim's register, for `p` in the message box (and the
/// system clipboard too with `clipboard=unnamedplus`). Ctrl+Shift+C copies to the clipboard.
pub fn yank(app: &App, ui: &AppWindow, text: &str, linewise: bool, block: bool) {
    if app.x.vim.borrow_mut().yank_text(text, linewise, block) {
        copy_text(ui, text);
    } else {
        toast(ui, "Yanked");
    }
}

pub fn copy_text(ui: &AppWindow, text: &str) {
    copy_as(ui, text, "Copied");
}

/// Copies `text`, and says so with `done`.
pub fn copy_as(ui: &AppWindow, text: &str, done: &str) {
    match clipboard(|c| c.set_text(text.to_string())) {
        Ok(()) => toast(ui, done),
        Err(e) => toast(ui, &format!("Couldn't copy: {e}")),
    }
}

fn paste_text() -> String {
    clipboard(|c| c.get_text()).unwrap_or_default()
}

/// One of the desktop's folders ("PICTURES", "DOWNLOAD"), else `or` in the home folder.
fn user_folder(what: &str, or: &str) -> Option<std::path::PathBuf> {
    use std::path::PathBuf;
    // (the folders every app may put files in)
    if cfg!(target_os = "android") {
        return Some(PathBuf::from("/storage/emulated/0").join(if what == "PICTURES" { "Pictures" } else { "Download" }));
    }
    let home = PathBuf::from(std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })?);
    let key = format!("XDG_{what}_DIR");
    if let Some(d) = std::env::var_os(&key) {
        return Some(PathBuf::from(d));
    }
    // where a Linux desktop keeps them (not in the environment)
    let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".config"));
    let named = std::fs::read_to_string(config.join("user-dirs.dirs")).ok().and_then(|t| folder_in(&t, &key, &home));
    Some(named.unwrap_or_else(|| home.join(or)))
}

/// `key`'s folder in a user-dirs.dirs (`XDG_PICTURES_DIR="$HOME/Pictures"`).
fn folder_in(text: &str, key: &str, home: &std::path::Path) -> Option<std::path::PathBuf> {
    let v = text.lines().find_map(|l| l.trim().strip_prefix(key)?.trim_start().strip_prefix('='))?.trim().trim_matches('"');
    match v.strip_prefix("$HOME") {
        // (the home folder itself: the desktop has none for it)
        Some(rest) => Some(rest.trim_matches('/')).filter(|r| !r.is_empty()).map(|r| home.join(r)),
        None => Some(std::path::PathBuf::from(v)).filter(|p| p.is_absolute()),
    }
}

/// Where a file named `name` is saved: where the user says if they want to be asked each time
/// (""; they said nowhere), else pictures in Pictures/Zeux and the rest in Downloads, never
/// over a file that's there.
pub fn save_to(ui: &AppWindow, name: &str, picture: bool) -> String {
    if (st(ui).get_ask_where() && cfg!(not(target_os = "android"))) || std::env::var_os("ZEUX_TEST_FILES").is_some() {
        return backend::pick_file(true, name);
    }
    let dir = if picture { user_folder("PICTURES", "Pictures").map(|d| d.join("Zeux")) } else { user_folder("DOWNLOAD", "Downloads") };
    // (no such folder to be had: ask)
    let Some(dir) = dir.filter(|d| std::fs::create_dir_all(d).is_ok()) else { return backend::pick_file(true, name) };
    free_name(&dir, name).to_string_lossy().into_owned()
}

/// A free name for it in Downloads.
#[cfg(target_os = "android")]
pub fn in_downloads(name: &str) -> String {
    user_folder("DOWNLOAD", "").map(|d| free_name(&d, name).to_string_lossy().into_owned()).unwrap_or_default()
}

/// `name` in `dir`, or "name (2).ext" and so on when that's taken.
fn free_name(dir: &std::path::Path, name: &str) -> std::path::PathBuf {
    let (stem, ext) = match name.rfind('.').filter(|&i| i > 0) {
        Some(i) => name.split_at(i),
        None => (name, ""),
    };
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    (2..).map(|n| dir.join(format!("{stem} ({n}){ext}"))).find(|p| !p.exists()).unwrap_or(first)
}

fn rgba(img: &Image) -> Option<(u32, u32, Vec<u8>)> {
    let buf = img.to_rgba8()?;
    Some((buf.width(), buf.height(), buf.as_bytes().to_vec()))
}

fn save_image(ui: &AppWindow) {
    let s = st(ui);
    let Some((w, h, data)) = rgba(&s.get_viewer_image()) else {
        toast(ui, "This image can't be saved yet");
        return;
    };
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let path = save_to(ui, &format!("zeux-{secs}.png"), true);
    if path.is_empty() {
        return;
    }
    let res = (|| -> Result<(), Box<dyn std::error::Error>> {
        let f = std::io::BufWriter::new(std::fs::File::create(&path)?);
        let mut enc = png::Encoder::new(f, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header()?.write_image_data(&data)?;
        Ok(())
    })();
    match res {
        Ok(()) => toast(ui, &format!("Saved to {path}")),
        Err(e) => toast(ui, &format!("Couldn't save: {e}")),
    }
}

fn copy_image(ui: &AppWindow) {
    let s = st(ui);
    let Some((w, h, data)) = rgba(&s.get_viewer_image()) else { return };
    let img = crate::arboard::ImageData { width: w as usize, height: h as usize, bytes: data.into() };
    match clipboard(|c| c.set_image(img)) {
        Ok(()) => toast(ui, "Image copied"),
        Err(e) => toast(ui, &format!("Couldn't copy: {e}")),
    }
}

// ------------------------------------------------------------------ vim

/// A `:` command that isn't the editor's: the app's. Returns what to show in the status line.
fn app_command(app: &mut App, ui: &AppWindow, cmd: &str) -> String {
    let s = st(ui);
    let cmd = cmd.trim();
    let (name, arg) = match cmd.split_once(char::is_whitespace) {
        Some((n, a)) => (n, a.trim()),
        None => (cmd, ""),
    };
    let name = name.trim_end_matches('!');
    match name {
        "e" | "edit" | "b" | "buffer" | "go" | "join" => {
            if arg.is_empty() {
                s.set_show_switcher(true);
                switcher_query(app, ui, "");
                return String::new();
            }
            switcher_query(app, ui, arg.trim_start_matches('#'));
            match app.switcher.first().copied() {
                Some(t) => {
                    open_target(app, ui, t);
                    s.set_focus_composer(s.get_focus_composer() + 1);
                    String::new()
                }
                None => format!("E94: No matching room for {arg}"),
            }
        }
        "theme" | "colo" | "colorscheme" => {
            if arg.is_empty() {
                let names: Vec<String> = app.themes.iter().filter_map(|t| t.name.clone()).collect();
                return names.join("  ");
            }
            let a = arg.to_lowercase();
            match app.themes.iter().position(|t| t.name.as_deref().is_some_and(|n| n.to_lowercase().starts_with(&a))) {
                Some(i) => {
                    later(move |s| {
                        s.invoke_apply_preset(i as i32);
                        s.invoke_caret_changed();
                    });
                    String::new()
                }
                None => format!("E185: Cannot find color scheme '{arg}'"),
            }
        }
        "settings" | "options" | "opt" => {
            let page = match arg {
                "accounts" => 0,
                "voice" => 2,
                "notifications" => 3,
                "keys" | "keybinds" | "vim" => 4,
                "plugins" => 5,
                "about" => 6,
                "cursor" => 7,
                "share" => 8,
                _ => 1,
            };
            open_settings(ui, page);
            // (this page by its name, not the list)
            st(ui).set_settings_in(!arg.is_empty());
            String::new()
        }
        "home" => {
            select_workspace(app, ui, 0);
            String::new()
        }
        "members" => {
            s.set_show_members(!s.get_show_members());
            String::new()
        }
        "filter" => {
            match arg {
                "" | "all" | "none" | "off" => app.x.filters.clear(),
                a => {
                    let Some(i) = app.prof().workspaces.iter().position(|w| w.kind.starts_with(a)) else {
                        return format!("E475: No protocol {a} (matrix, mumble, discord)");
                    };
                    toggle_filter(app, ui, i);
                    return String::new();
                }
            }
            refresh_workspaces(app, ui);
            refresh_rail(app, ui);
            store_prefs(app, ui);
            String::new()
        }
        "search" | "grep" => {
            s.set_chat_search_open(true);
            s.set_chat_search(arg.into());
            chat_search(app, ui, arg);
            s.set_pane("timeline".into());
            s.set_pane_tick(s.get_pane_tick() + 1);
            String::new()
        }
        "reply" => {
            let n = app.messages.row_count();
            if n > 0 {
                later(move |s| s.invoke_reply(n as i32 - 1));
            }
            String::new()
        }
        "mute" => {
            later(|s| s.invoke_toggle_mute());
            String::new()
        }
        "deafen" | "deaf" => {
            later(|s| s.invoke_toggle_deafen());
            String::new()
        }
        "leave" | "hangup" => {
            later(|s| s.invoke_leave_voice());
            String::new()
        }
        "me" => {
            let text = format!("* {} {arg}", s.get_me_name());
            later(move |_| send_text(&text));
            String::new()
        }
        "profile" | "whois" => {
            let who = if arg.is_empty() { s.get_me_name().to_string() } else { arg.trim_start_matches('@').to_string() };
            open_user(app, ui, &who, 300.0, 200.0);
            String::new()
        }
        "set" | "se" => match arg {
            "novim" => {
                later(|s| s.invoke_set_vim(false));
                String::new()
            }
            "titlebar=system" | "titlebar=zeux" => {
                let on = arg.ends_with("system");
                later(move |s| s.invoke_set_titlebar(on));
                String::new()
            }
            a => format!("E518: Unknown option: {a}"),
        },
        _ => format!("E492: Not an editor command: {cmd}"),
    }
}

fn send_text(text: &str) {
    st(&ui()).invoke_send_message(text.into());
}

fn macros_model(app: &App, ui: &AppWindow) {
    let regs = app.x.vim.borrow().registers();
    st(ui).set_macros(model(regs.iter().map(|(r, k)| Macro { reg: r.to_string().into(), keys: k.into() }).collect()));
}

fn load_vimrc(app: &mut App, ui: &AppWindow, on: bool) {
    let s = st(ui);
    let mut v = app.x.vim.borrow_mut();
    v.clear_config();
    if !on {
        s.set_vimrc_info("".into());
        return;
    }
    match prefs::find_vimrc().and_then(|p| Some((v.source_config(&p)?, p))) {
        Some((r, path)) => {
            s.set_vimrc_info(
                format!(
                    "{}{}: {} mappings, {} options{}",
                    path.display(),
                    match r.files {
                        0 | 1 => String::new(),
                        2 => " and a file it reads".into(),
                        n => format!(" and {} files it reads", n - 1),
                    },
                    r.maps,
                    r.options,
                    if r.skipped > 0 { format!(" ({} lines skipped: plugins, functions…)", r.skipped) } else { String::new() }
                )
                .into(),
            );
        }
        None => s.set_vimrc_info("No init.lua, init.vim or .vimrc found.".into()),
    }
}

// ------------------------------------------------------------------ settings

fn hex_of(c: Color) -> String {
    format!("#{:02x}{:02x}{:02x}", c.red(), c.green(), c.blue())
}

fn caret_from_ui(ui: &AppWindow) -> CaretPrefs {
    let k = ui.global::<Caret>();
    CaretPrefs {
        smooth: k.get_smooth(),
        shape: k.get_shape().into(),
        normal_shape: k.get_normal_shape().into(),
        width: k.get_width(),
        height: k.get_height(),
        color: if k.get_use_accent() {
            "accent".into()
        } else if k.get_use_text() {
            "text".into()
        } else {
            hex_of(k.get_color())
        },
        opacity: k.get_opacity(),
        hollow: k.get_hollow(),
        rounded: k.get_rounded(),
        radius: k.get_radius(),
        glow: k.get_glow(),
        glow_strength: k.get_glow_strength(),
        glow_size: k.get_glow_size(),
        glow_falloff: k.get_glow_falloff(),
        glow_color: if k.get_glow_use_caret() { "caret".into() } else { hex_of(k.get_glow_color()) },
        blink: k.get_blink(),
        blink_ms: k.get_blink_time().max(0) as u32,
        blink_fade: k.get_blink_fade(),
        visual_shape: k.get_visual_shape().into(),
        replace_shape: k.get_replace_shape().into(),
        command_shape: k.get_command_shape().into(),
        underline_width: k.get_underline_width(),
        blink_delay_ms: k.get_blink_delay().max(0) as u32,
        anim_ms: k.get_anim_time().max(0) as u32,
        short_ms: k.get_short_time().max(0) as u32,
        trail_size: k.get_trail_size(),
        bounce: k.get_bounce(),
        taper: k.get_taper(),
        smear_max: k.get_smear_max(),
        short_override: k.get_short_override(),
        easing: k.get_easing().into(),
        vfx: k.get_vfx().into(),
        vfx_opacity: k.get_vfx_opacity(),
        vfx_lifetime_ms: k.get_vfx_lifetime().max(0) as u32,
        vfx_density: k.get_vfx_density(),
        vfx_speed: k.get_vfx_speed(),
        vfx_phase: k.get_vfx_phase(),
        vfx_curl: k.get_vfx_curl(),
        unfocused_outline: k.get_unfocused_outline(),
    }
}

/// Tells the "not the default" checks in Settings to look again.
fn bump_rev(ui: &AppWindow) {
    let s = st(ui);
    s.set_settings_rev(s.get_settings_rev().wrapping_add(1));
}

/// A cursor setting's saved form (`caret.width` → "2").
fn caret_value(c: &CaretPrefs, key: &str) -> Option<String> {
    let p = Prefs { caret: c.clone(), ..Prefs::default() };
    let cursor = Sections { theme: false, cursor: true, vim: false, layout: false };
    p.to_lines(cursor, false).into_iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

fn caret_differs(ui: &AppWindow, key: &str) -> bool {
    key.split(',').any(|k| caret_value(&caret_from_ui(ui), k) != caret_value(&CaretPrefs::default(), k))
}

/// Puts cursor settings (comma-separated keys) back to Zeux's default.
fn caret_reset_key(ui: &AppWindow, key: &str) {
    let cur = caret_from_ui(ui);
    let def = CaretPrefs::default();
    let mut p = Prefs { caret: cur.clone(), ..Prefs::default() };
    let pairs: Vec<(String, String)> = key.split(',').filter_map(|k| caret_value(&def, k).map(|v| (k.to_string(), v))).collect();
    p.merge_pairs(&pairs);
    // the strength alone looks like an old file, where 0 meant off: keep the switch
    if !key.split(',').any(|k| k == "caret.glow") {
        p.caret.glow = cur.glow;
    }
    caret_to_ui(ui, &p.caret);
}

fn caret_to_ui(ui: &AppWindow, c: &CaretPrefs) {
    bump_rev(ui);
    let k = ui.global::<Caret>();
    k.set_smooth(c.smooth);
    k.set_shape(c.shape.as_str().into());
    k.set_normal_shape(c.normal_shape.as_str().into());
    k.set_width(c.width);
    k.set_height(c.height);
    let accent = c.color == "accent";
    let text = c.color == "text";
    k.set_use_accent(accent);
    k.set_use_text(text);
    if let Some(col) = (!accent && !text).then(|| theme::hex(&c.color)).flatten() {
        k.set_color(col);
    }
    k.set_opacity(c.opacity);
    k.set_hollow(c.hollow);
    k.set_rounded(c.rounded);
    k.set_radius(c.radius);
    k.set_glow(c.glow);
    k.set_glow_strength(c.glow_strength);
    k.set_glow_size(c.glow_size);
    k.set_glow_falloff(c.glow_falloff);
    let own = (c.glow_color != "caret").then(|| theme::hex(&c.glow_color)).flatten();
    k.set_glow_use_caret(own.is_none());
    if let Some(col) = own {
        k.set_glow_color(col);
    }
    k.set_blink(c.blink);
    k.set_blink_time(c.blink_ms as i64);
    k.set_blink_fade(c.blink_fade);
    k.set_visual_shape(c.visual_shape.as_str().into());
    k.set_replace_shape(c.replace_shape.as_str().into());
    k.set_command_shape(c.command_shape.as_str().into());
    k.set_underline_width(c.underline_width);
    k.set_blink_delay(c.blink_delay_ms as i64);
    k.set_anim_time(c.anim_ms as i64);
    k.set_short_time(c.short_ms as i64);
    k.set_trail_size(c.trail_size);
    k.set_bounce(c.bounce);
    k.set_taper(c.taper);
    k.set_smear_max(c.smear_max);
    k.set_short_override(c.short_override);
    k.set_easing(c.easing.as_str().into());
    k.set_vfx(c.vfx.as_str().into());
    k.set_vfx_opacity(c.vfx_opacity);
    k.set_vfx_lifetime(c.vfx_lifetime_ms as i64);
    k.set_vfx_density(c.vfx_density);
    k.set_vfx_speed(c.vfx_speed);
    k.set_vfx_phase(c.vfx_phase);
    k.set_vfx_curl(c.vfx_curl);
    k.set_unfocused_outline(c.unfocused_outline);
}

/// An accent picked over a theme whose gradient is its accents (no `accent_gradient` of its
/// own, none set in Settings): the gradient starts from the new accent.
pub fn follow_accent(app: &App, ui: &AppWindow) {
    let t = ui.global::<Theme>();
    let own = app.themes.get(st(ui).get_active_preset().max(0) as usize).or(app.themes.first()).is_some_and(|sp| sp.accent_gradient.is_some());
    if !own && !app.x.overrides.contains("accent_gradient") {
        let angle = t.get_grad_angle();
        theme::set_gradient(ui, &theme::Grad { angle, ..theme::Grad::two(t.get_accent(), t.get_accent_2()) });
    }
}

/// Applies a theme, then puts back what the user set over it (and the font, unless the theme
/// names one). Asks for a new popover backdrop.
pub fn apply_theme_keeping_overrides(app: &mut App, ui: &AppWindow, spec: &theme::ThemeSpec) {
    let t = ui.global::<Theme>();
    let keep = (t.get_accent(), t.get_radius(), t.get_glass_alpha(), t.get_window_alpha(), t.get_popup_alpha(), t.get_popup_blur());
    let keep_panel = (t.get_glass_tint(),);
    let keep2 = (t.get_popup_style(), t.get_popup_blur_passes(), t.get_rounding_power(), t.get_border_w());
    let keep_grain = t.get_popup_grain();
    let keep3 = (t.get_selection_custom(), t.get_selection_color());
    let keep_mention = (t.get_mention_custom(), t.get_mention_color());
    let keep_grad = theme::gradient_now(ui);
    let keep_shadows = (theme::shadow_now(ui, false), theme::shadow_now(ui, true));
    let keep_icons = (t.get_icon_follow(), t.get_icon_round(), t.get_icon_power());
    let size = t.get_font_size();
    theme::apply(ui, spec);
    let o = |k: &str| app.x.overrides.contains(k);
    if o("accent") {
        t.set_accent(keep.0);
        t.set_accent_fg(theme::on_color(keep.0));
    }
    if o("radius") {
        t.set_radius(keep.1);
    }
    if o("panel") {
        t.set_glass_tint(keep_panel.0);
        t.set_glass_alpha(keep.2);
    }
    if o("window_alpha") {
        t.set_window_alpha(keep.3);
    }
    if o("popup_alpha") {
        t.set_popup_alpha(keep.4);
    }
    if o("popup_blur") {
        t.set_popup_blur(keep.5);
    }
    if o("popup_style") {
        t.set_popup_style(keep2.0);
    }
    if o("popup_grain") {
        t.set_popup_grain(keep_grain);
    }
    if o("popup_blur_passes") {
        t.set_popup_blur_passes(keep2.1);
    }
    if o("rounding_power") {
        t.set_rounding_power(keep2.2);
    }
    if o("border_width") {
        t.set_border_w(keep2.3);
    }
    for (inner, kept) in [(false, &keep_shadows.0), (true, &keep_shadows.1)] {
        let mut now = theme::shadow_now(ui, inner);
        for (i, k) in theme::shadow_keys(inner).into_iter().enumerate() {
            if o(k) {
                now.take(kept, i);
            }
        }
        theme::set_shadow(ui, inner, &now);
    }
    if o("icon_shape") {
        t.set_icon_follow(keep_icons.0);
        t.set_icon_round(keep_icons.1);
        t.set_icon_power(keep_icons.2);
    }
    if o("selection") {
        t.set_selection_custom(keep3.0);
        t.set_selection_color(keep3.1);
    }
    if o("mention") {
        t.set_mention_custom(keep_mention.0);
        t.set_mention_color(keep_mention.1);
    }
    let angle = if o("gradient_angle") { keep_grad.angle } else { t.get_grad_angle() };
    if o("accent_gradient") {
        theme::set_gradient(ui, &theme::Grad { angle, ..keep_grad });
    } else if spec.accent_gradient.is_none() {
        // the theme's gradient is its accents: an accent set over it moves the gradient too
        theme::set_gradient(ui, &theme::Grad { angle, ..theme::Grad::two(t.get_accent(), t.get_accent_2()) });
    }
    t.set_grad_angle(angle);
    // a theme that names a font puts it first in the list
    if let Some(f) = spec.font.as_deref() {
        let f = if f == theme::LEGACY_FONT { theme::default_font() } else { f };
        fontchain::add(&mut app.x.font_chain, f);
    }
    apply_font_chain(app, ui);
    if spec.font_size.is_none() {
        t.set_font_size(size);
    }
    material::apply(ui.window(), t.get_translucent(), t.get_dark());
    crate::backdrop::request(ui);
}

/// A popover is open (for a new backdrop after a resize).
pub fn popover_open(ui: &AppWindow) -> bool {
    let s = st(ui);
    s.get_show_settings() || s.get_show_switcher() || s.get_show_user() || s.get_show_user_menu()
        || s.get_show_add_account() || s.get_show_stream_picker() || s.get_show_profile_menu()
        || s.get_show_emoji() || s.get_show_gif()
}

/// A font is installed here (or bundled). Before the system's fonts are listed, any is.
fn font_installed(app: &App, f: &str) -> bool {
    f == fontchain::SYSTEM || app.fonts.is_empty() || crate::fonts::family() == Some(f) || app.fonts.iter().any(|x| x.eq_ignore_ascii_case(f))
}

fn font_label(f: &str) -> (String, String) {
    if f == fontchain::SYSTEM {
        let cur = crate::sysfont::current().unwrap_or_else(|| theme::LEGACY_FONT.into());
        (format!("System font ({cur})"), cur)
    } else if crate::fonts::family() == Some(f) {
        (format!("{f} (bundled)"), f.to_string())
    } else if f == crate::fonts::NAME {
        // the bundled font wasn't built: scripts/build-font.ps1 / .sh
        (format!("{f} (bundled, not built)"), f.to_string())
    } else {
        (f.to_string(), f.to_string())
    }
}

/// Uses the first installed font of the list, and shows the list.
pub fn apply_font_chain(app: &mut App, ui: &AppWindow) {
    // at start, before the fonts here are listed: the downloaded ones it names
    if app.fonts.is_empty() {
        app.x.font_chain.iter().for_each(|f| {
            crate::fonts::load(f);
        });
    }
    let used = fontchain::resolve(&app.x.font_chain, |f| font_installed(app, f)).map(String::from);
    match used.as_deref() {
        Some(f) if f != fontchain::SYSTEM => {
            follow_system_font(ui, false);
            ui.global::<Theme>().set_font_family(f.into());
        }
        _ => follow_system_font(ui, true),
    }
    let rows: Vec<FontEntry> = app
        .x
        .font_chain
        .iter()
        .map(|f| {
            let (label, family) = font_label(f);
            FontEntry {
                name: f.into(),
                label: label.into(),
                family: family.into(),
                installed: font_installed(app, f),
                used: used.as_deref() == Some(f.as_str()),
            }
        })
        .collect();
    st(ui).set_font_chain(model(rows));
}

/// The font search: what matches, from the sources that are on.
pub fn font_hits(app: &App, ui: &AppWindow) {
    let s = st(ui);
    let q = app.x.font_query.to_lowercase();
    let hit = |name: &str| name.to_lowercase().contains(&q);
    let bundled = crate::fonts::family();
    let ours = crate::fonts::downloaded();
    let mut v: Vec<FontHit> = Vec::new();
    let mut push = |name: &str, source: &str, installed: bool| {
        let (label, family) = font_label(name);
        let coming = !installed && app.x.fonts_coming.iter().any(|f| f == name);
        v.push(FontHit { name: name.into(), label: label.into(), family: family.into(), source: source.into(), installed, coming, downloaded: installed && ours.iter().any(|f| f == name) });
    };
    if s.get_font_src_bundled() {
        if let Some(b) = bundled.filter(|b| hit(b)) {
            push(b, "bundled", true);
        }
    }
    if s.get_font_src_system() {
        if q.is_empty() || "system".contains(&q) || font_label(fontchain::SYSTEM).0.to_lowercase().contains(&q) {
            push(fontchain::SYSTEM, "system", true);
        }
        for f in app.fonts.iter().filter(|f| Some(f.as_str()) != bundled && hit(f)) {
            push(f, "system", true);
        }
    }
    if s.get_font_src_google() {
        for f in fontchain::GOOGLE.iter().filter(|f| hit(f)) {
            let installed = app.fonts.iter().any(|x| x.eq_ignore_ascii_case(f));
            // (one that is here is among the system's above)
            if !installed || !s.get_font_src_system() {
                push(f, "google", installed);
            }
        }
        // one that isn't in the list: Google is asked for it when it's clicked
        let typed = fontchain::google_name(&app.x.font_query);
        if typed.len() >= 3 && zeux_cloud::fonts::is_name(&typed) && !fontchain::GOOGLE.iter().chain(bundled.iter()).any(|f| f.eq_ignore_ascii_case(&typed)) && !app.fonts.iter().any(|f| f.eq_ignore_ascii_case(&typed)) {
            push(&typed, "google", false);
        }
    }
    s.set_font_hits(model(v));
}

/// A downloaded font goes: its files, and from the fonts in use.
pub fn drop_font(app: &mut App, ui: &AppWindow, name: &str) {
    if let Err(e) = crate::fonts::remove(name) {
        return crate::backend::toast(ui, &format!("Couldn't remove {name}: {e}"));
    }
    app.fonts.retain(|f| f != name);
    st(ui).set_font_count(app.fonts.len() as i32);
    app.x.font_chain.retain(|f| f != name);
    apply_font_chain(app, ui);
    save_soon(ui);
    font_hits(app, ui);
}

/// Downloads a font from Google Fonts and uses it.
pub fn get_font(app: &mut App, ui: &AppWindow, name: &str) {
    let Some(dir) = crate::fonts::downloads() else { return };
    if app.x.fonts_coming.iter().any(|f| f == name) {
        return;
    }
    app.x.fonts_coming.push(name.to_string());
    font_hits(app, ui);
    let asked = name.to_string();
    zeux_cloud::fonts::google(asked.clone(), dir, move |r| {
        let _ = slint::invoke_from_event_loop(move || {
            with_app(|app, ui| {
                app.x.fonts_coming.retain(|f| *f != asked);
                match r {
                    Ok(f) => {
                        crate::fonts::load(&f);
                        if !app.fonts.contains(&f) {
                            app.fonts.push(f.clone());
                            st(ui).set_font_count(app.fonts.len() as i32);
                        }
                        fontchain::add(&mut app.x.font_chain, &f);
                        apply_font_chain(app, ui);
                        save_soon(ui);
                    }
                    Err(e) => crate::backend::toast(ui, &format!("Couldn't get {asked}: {e}")),
                }
                font_hits(app, ui);
            })
        });
    });
}

/// Turns "Use the system font" on or off; on, the font is the desktop's right away.
pub fn follow_system_font(ui: &AppWindow, on: bool) {
    st(ui).set_font_system(on);
    crate::sysfont::set_follow(on);
    // off: back to the app's own font (the bundled one), not left on the system's
    let f = if on { crate::sysfont::current().unwrap_or_else(|| theme::default_font().into()) } else { theme::default_font().into() };
    ui.global::<Theme>().set_font_family(f.into());
}

/// Everything the user set, as it is right now.
fn collect(app: &App, ui: &AppWindow) -> Prefs {
    let s = st(ui);
    let t = ui.global::<Theme>();
    let mut p = app.x.prefs.clone();
    p.vim = s.get_vim_enabled();
    p.vimrc = s.get_vimrc_enabled();
    p.macros = app.x.vim.borrow().registers();
    p.caret = caret_from_ui(ui);
    p.system_titlebar = s.get_system_titlebar();
    p.titlebar_drag = s.get_titlebar_drag();
    // the open profile's picks (the others' are as they were saved)
    let here = Shown { filters: app.x.filters.clone(), accounts: app.x.accounts_shown.clone() };
    let name = app.prof().profile.name.to_string();
    if here == Shown::default() {
        p.shown.remove(&name);
    } else {
        p.shown.insert(name, here);
    }
    p.link_previews = s.get_link_previews();
    p.emoji_tone = s.get_emoji_tone().to_string();
    p.strip_photos = s.get_strip_photos();
    p.link_mode = s.get_link_mode().to_string();
    p.link_rules = crate::linkapps::rules();
    p.cloud_links = s.get_cloud_links();
    p.cloud_hosts = s.get_cloud_hosts().to_string();
    p.chat_previews = s.get_chat_previews();
    p.keep_rooms = s.get_keep_rooms();
    p.only_unread = s.get_only_unread();
    p.tell_order = s.get_tell_order();
    let status = crate::status::shared();
    p.presence = status.state;
    p.status_msg = status.message;
    p.private_receipts = s.get_private_receipts();
    p.auto_away = s.get_auto_away();
    p.updates = s.get_updates().into();
    p.send_typing = s.get_send_typing();
    p.search_index = s.get_search_index();
    p.welcomed = s.get_welcomed();
    p.discord_writing = s.get_discord_writing();
    p.voice_ptt = s.get_ptt();
    p.voice_ptt_key = s.get_ptt_key().clamp(1, 254) as u32;
    p.voice_sensitivity = s.get_input_sensitivity();
    p.voice_noise = s.get_noise_suppression();
    p.voice_noise_kind = s.get_noise_kind();
    p.type_in = s.get_type_in();
    p.type_out = s.get_type_out();
    p.type_ms = s.get_type_ms();
    p.voice_gain = s.get_auto_gain();
    p.voice_msg_kbps = s.get_voice_msg_kbps();
    p.overlay = s.get_call_overlay();
    p.overlay_corner = s.get_overlay_corner().to_string();
    p.overlay_screen = s.get_overlay_screen().to_string();
    p.overlay_size = s.get_overlay_size();
    p.overlay_strength = s.get_overlay_strength();
    p.overlay_talking = s.get_overlay_talking();
    p.overlay_notes = s.get_overlay_notes();
    p.voice_input = s.get_input_device().to_string();
    p.share_height = s.get_share_height().max(0) as u32;
    p.share_fps = s.get_share_fps().max(0) as u32;
    p.camera = s.get_camera_name().to_string();
    p.voice_output = s.get_output_device().to_string();
    p.chat_account = s.get_new_chat_last().to_string();
    p.upload_mp4 = s.get_upload_mp4();
    p.upload_png = s.get_upload_png();
    p.upload_ogg = s.get_upload_ogg();
    p.upload_jxl = s.get_upload_jxl();
    p.player_volume = s.get_player_volume();
    p.player_mute = s.get_player_mute();
    p.player_mode = s.get_player_mode();
    p.mpv_config = s.get_mpv_config();
    p.mpv_config_dir = s.get_mpv_config_dir().to_string();
    p.mpv_tachytome = s.get_mpv_tachytome();
    p.player_in_chat = s.get_player_in_chat();
    p.player_float = s.get_player_float_on();
    p.show_seen = s.get_show_seen();
    p.moving = s.get_moving().to_string();
    p.clock_12 = s.get_clock_12();
    p.ctrl_enter_sends = s.get_ctrl_enter_sends();
    p.show_joins = s.get_show_joins();
    p.ask_where = s.get_ask_where();
    p.stay_connected = s.get_stay_connected();
    p.gallery_oldest = s.get_gallery_oldest();
    p.scroll_speed = s.get_scroll_speed();
    p.scroll_ms = s.get_scroll_time().round().clamp(0.0, 2000.0) as u32;
    p.scroll_curve = crate::easing::normalize(&s.get_scroll_curve());
    p.island_gap = ui.global::<Theme>().get_island_gap().round().clamp(0.0, 40.0) as u32;
    p.soft_ends = s.get_soft_ends().round().clamp(0.0, 200.0) as u32;
    p.quick_reactions = s.get_quick_reactions().clamp(1, 16) as u32;
    p.tap_bar = s.get_tap_bar();
    p.zoom = crate::zoom::clamp(s.get_zoom().max(0) as u32);
    p.composer_island = s.get_composer_island();
    p.top_island = s.get_top_island();
    p.top_size = s.get_top_size().round().clamp(32.0, 64.0) as u32;
    p.search_centered = s.get_search_centered();
    p.notify_matrix = s.get_notify_matrix();
    p.notify_mumble = s.get_notify_mumble();
    p.notify_sounds = s.get_notify_sounds();
    p.notify_text = s.get_notify_text();
    p.notify_popups = s.get_notify_popups();
    p.notify_taskbar = s.get_notify_taskbar();
    p.notify_sound = s.get_notify_sound();
    p.sounds = s.get_sounds().into();
    p.notify_first = s.get_notify_first();
    p.notify_quiet = s.get_notify_quiet();
    p.notify_words = s.get_notify_words().to_string();
    p.notify_quiet_hours = s.get_notify_quiet_hours().to_string();
    p.notify_island = s.get_notify_island();
    p.notify_island_focused = s.get_notify_island_focused();
    p.notify_rows = s.get_notify_rows().clamp(1, 8) as u32;
    p.notify_per_chat = s.get_notify_per_chat().clamp(1, 6) as u32;
    p.notify_min_ms = s.get_notify_min_ms().clamp(500, 60000) as u32;
    p.notify_max_ms = s.get_notify_max_ms().clamp(500, 60000) as u32;
    let th = &mut p.theme;
    th.preset = app.themes.get(s.get_active_preset().max(0) as usize).and_then(|t| t.name.clone());
    let o = |k: &str| app.x.overrides.contains(k);
    th.accent = o("accent").then(|| hex_of(t.get_accent()));
    th.font = Some(fontchain::join(&app.x.font_chain));
    th.font_size = Some(t.get_font_size());
    th.radius = o("radius").then(|| t.get_radius());
    th.panel = o("panel").then(|| {
        let c = t.get_glass_tint();
        format!("#{:02x}{:02x}{:02x}{:02x}", c.red(), c.green(), c.blue(), (t.get_glass_alpha().clamp(0.0, 1.0) * 255.0).round() as u8)
    });
    th.window_alpha = o("window_alpha").then(|| t.get_window_alpha());
    th.popup_alpha = o("popup_alpha").then(|| t.get_popup_alpha());
    th.popup_blur = o("popup_blur").then(|| t.get_popup_blur());
    th.popup_style = o("popup_style").then(|| t.get_popup_style().to_string());
    th.popup_grain = o("popup_grain").then(|| t.get_popup_grain());
    th.popup_passes = o("popup_blur_passes").then(|| t.get_popup_blur_passes() as f32);
    th.rounding_power = o("rounding_power").then(|| t.get_rounding_power());
    th.border_width = o("border_width").then(|| t.get_border_w());
    let shadow = |inner: bool| {
        let set = theme::shadow_keys(inner).map(o);
        set.contains(&true).then(|| theme::shadow_now(ui, inner).parts_text(set))
    };
    th.outer_shadow = shadow(false);
    th.inner_shadow = shadow(true);
    th.outer_shadow_old = None;
    th.inner_shadow_old = None;
    th.icon_follow = o("icon_shape").then(|| t.get_icon_follow());
    th.icon_round = o("icon_shape").then(|| t.get_icon_round());
    th.icon_power = o("icon_shape").then(|| t.get_icon_power());
    th.selection = o("selection").then(|| {
        let c = t.get_selection_color();
        if t.get_selection_custom() {
            format!("#{:02x}{:02x}{:02x}{:02x}", c.red(), c.green(), c.blue(), c.alpha())
        } else {
            "accent".into()
        }
    });
    th.mention = o("mention").then(|| if t.get_mention_custom() { hex_of(t.get_mention_color()) } else { "warning".into() });
    th.gradient = o("accent_gradient").then(|| theme::gradient_now(ui).to_text());
    th.gradient_angle = o("gradient_angle").then(|| t.get_grad_angle());
    th.compact = Some(t.get_compact());
    th.animations = Some(t.get_animations());
    th.pause_unfocused = Some(t.get_pause_unfocused());
    th.flash_select = Some(t.get_flash_select());
    th.flash_fill = Some(t.get_flash_fill());
    th.flash_edge = Some(t.get_flash_edge());
    th.flash_hold = Some(t.get_flash_hold());
    th.flash_fade = Some(t.get_flash_fade());
    th.translucent = Some(t.get_translucent());
    p
}

/// Saves the settings now (inside `with_app`).
pub fn store_prefs(app: &mut App, ui: &AppWindow) {
    let p = collect(app, ui);
    prefs::save(&p);
    app.x.prefs = p;
}

/// Saves the settings once things rest for a moment (sliders send many changes a second).
/// The status the profiles share, from the prefs.
pub fn status_of(p: &Prefs) -> crate::status::Status {
    crate::status::Status { state: p.presence.clone(), message: p.status_msg.clone() }
}

/// Whether encrypted chats are indexed, from the prefs.
pub fn indexing_of(p: &Prefs) -> zeux_core::Indexing {
    if p.search_index { zeux_core::Indexing::On } else { zeux_core::Indexing::Off }
}

/// The search index turned on or off.
fn index_changed(ui: &AppWindow) {
    zeux_core::set_indexing(if st(ui).get_search_index() { zeux_core::Indexing::On } else { zeux_core::Indexing::Off });
    save_soon(ui);
}

/// Deletes the search index, once that's confirmed.
fn index_delete(ui: &AppWindow) {
    let a = Ask {
        title: "Delete the search index?",
        body: "The messages kept for searching are deleted from this computer, and it's turned off. The chats themselves stay as they are.",
        action: "Delete it",
        confirm: true,
        danger: true,
        ..Default::default()
    };
    ask(ui, a, |_, ui, _| {
        st(ui).set_search_index(false);
        zeux_core::set_indexing(zeux_core::Indexing::Deleted);
        save_soon(ui);
    });
}

/// A privacy setting changed: every account follows it, and it's saved.
pub fn privacy_changed(ui: &AppWindow) {
    crate::status::changed(ui);
    set_discord_writing(ui, st(ui).get_discord_writing());
    save_soon(ui);
}

/// Whether Zeux may write to Discord: for its accounts, and for what the open chat offers.
fn set_discord_writing(ui: &AppWindow, on: bool) {
    zeux_core::set_discord_writing(on);
    let s = st(ui);
    let protocol = s.get_server_protocol();
    if !protocol.is_empty() {
        crate::set_chat_protocol(&s, protocol);
    }
}

pub fn save_soon(ui: &AppWindow) {
    thread_local! {
        static SAVE: slint::Timer = slint::Timer::default();
    }
    let weak = ui.as_weak();
    SAVE.with(|t| {
        t.start(slint::TimerMode::SingleShot, std::time::Duration::from_millis(400), move || {
            if let Some(ui) = weak.upgrade() {
                save_prefs(&ui);
            }
        })
    });
}

/// Saves the settings now (outside `with_app`).
pub fn save_prefs(_ui: &AppWindow) {
    with_app(|app, ui| store_prefs(app, ui));
}

/// Puts settings into effect. `startup`: the window's look (translucency) is the launcher's.
pub fn apply_prefs(app: &mut App, ui: &AppWindow, p: &Prefs, seen: Sections, startup: bool) {
    let s = st(ui);
    if seen.vim {
        s.set_vim_enabled(p.vim);
        {
            let mut v = app.x.vim.borrow_mut();
            for (r, _) in v.registers() {
                v.set_register(r, "");
            }
            for (r, k) in &p.macros {
                v.set_register(*r, k);
            }
        }
        macros_model(app, ui);
        if startup {
            s.set_vimrc_enabled(p.vimrc);
            if p.vimrc {
                load_vimrc(app, ui, true);
            }
        }
    }
    if seen.cursor {
        caret_to_ui(ui, &p.caret);
    }
    if seen.layout {
        s.set_system_titlebar(p.system_titlebar);
        material::set_custom_frame(ui.window(), !p.system_titlebar);
        s.set_titlebar_drag(p.titlebar_drag);
        s.set_link_previews(p.link_previews);
        s.set_emoji_tone(p.emoji_tone.clone().into());
        crate::emoji::set_tone(&p.emoji_tone);
        s.set_strip_photos(p.strip_photos);
        zeux_core::details::keep(!p.strip_photos);
        s.set_link_mode(p.link_mode.clone().into());
        crate::linkapps::set_rules(ui, p.link_rules.clone());
        s.set_cloud_links(p.cloud_links);
        s.set_cloud_hosts(p.cloud_hosts.clone().into());
        s.set_chat_previews(p.chat_previews);
        s.set_keep_rooms(p.keep_rooms);
        s.set_only_unread(p.only_unread);
        s.set_tell_order(p.tell_order);
        s.set_private_receipts(p.private_receipts);
        s.set_auto_away(p.auto_away);
        s.set_updates(p.updates.as_str().into());
        s.set_send_typing(p.send_typing);
        crate::status::set_shared(status_of(p));
        crate::status::show(ui);
        crate::status::tell(ui);
        s.set_search_index(p.search_index);
        s.set_welcomed(p.welcomed);
        zeux_core::set_metered_check(crate::metered::now);
        zeux_core::set_indexing(indexing_of(p));
        s.set_discord_writing(p.discord_writing);
        set_discord_writing(ui, p.discord_writing);
        s.set_ptt(p.voice_ptt);
        s.set_ptt_key(p.voice_ptt_key as i32);
        s.set_ptt_key_name(crate::ptt::name(p.voice_ptt_key).into());
        s.set_input_sensitivity(p.voice_sensitivity);
        s.set_noise_suppression(p.voice_noise);
        s.set_noise_kind(p.voice_noise_kind.clamp(0, 2));
        s.set_type_in(p.type_in.clamp(0, 2));
        s.set_type_out(p.type_out.clamp(0, 3));
        s.set_type_ms(p.type_ms.clamp(50, 2000));
        s.set_auto_gain(p.voice_gain);
        s.set_voice_msg_kbps(p.voice_msg_kbps);
        s.set_call_overlay(p.overlay);
        s.set_overlay_corner(p.overlay_corner.clone().into());
        s.set_overlay_screen(p.overlay_screen.clone().into());
        s.set_overlay_size(p.overlay_size);
        s.set_overlay_strength(p.overlay_strength);
        s.set_overlay_talking(p.overlay_talking);
        s.set_overlay_notes(p.overlay_notes);
        s.set_overlay_possible(crate::overlay::possible());
        crate::overlay::settings_changed(ui);
        s.set_input_device(p.voice_input.clone().into());
        s.set_share_height(p.share_height as i32);
        s.set_share_fps(p.share_fps as i32);
        s.set_camera_name(p.camera.clone().into());
        s.set_output_device(p.voice_output.clone().into());
        s.set_new_chat_last(p.chat_account.clone().into());
        s.set_upload_mp4(p.upload_mp4);
        s.set_upload_png(p.upload_png);
        s.set_upload_ogg(p.upload_ogg);
        s.set_upload_jxl(p.upload_jxl);
        s.set_player_volume(p.player_volume);
        s.set_player_mute(p.player_mute);
        s.set_player_mode(p.player_mode);
        s.set_mpv_config(p.mpv_config);
        s.set_mpv_config_dir(p.mpv_config_dir.clone().into());
        s.set_mpv_tachytome(p.mpv_tachytome);
        s.set_player_in_chat(p.player_in_chat);
        s.set_player_float_on(p.player_float);
        s.set_show_seen(p.show_seen);
        s.set_moving(p.moving.clone().into());
        s.set_clock_12(p.clock_12);
        s.set_ctrl_enter_sends(p.ctrl_enter_sends);
        s.set_show_joins(p.show_joins);
        zeux_core::time::set_twelve(p.clock_12);
        s.set_ask_where(p.ask_where);
        s.set_stay_connected(p.stay_connected);
        s.set_gallery_oldest(p.gallery_oldest);
        s.set_scroll_speed(p.scroll_speed);
        s.set_scroll_time(p.scroll_ms as f32);
        s.set_scroll_curve(p.scroll_curve.clone().into());
        s.set_soft_ends(p.soft_ends as f32);
        ui.global::<Theme>().set_island_gap(p.island_gap as f32);
        s.set_quick_reactions(p.quick_reactions as i32);
        s.set_tap_bar(p.tap_bar);
        if s.get_zoom() != p.zoom as i32 {
            s.set_zoom(p.zoom as i32);
            if !startup {
                crate::zoom::apply_soon(ui, p.zoom);
            }
        }
        s.set_composer_island(p.composer_island);
        s.set_top_island(p.top_island);
        s.set_top_size(p.top_size as f32);
        s.set_search_centered(p.search_centered);
        s.set_wheel_lines(crate::wheel::lines());
        s.set_notify_matrix(p.notify_matrix);
        s.set_notify_mumble(p.notify_mumble);
        s.set_notify_sounds(p.notify_sounds);
        s.set_notify_text(p.notify_text);
        s.set_notify_popups(p.notify_popups);
        s.set_notify_taskbar(p.notify_taskbar);
        s.set_notify_sound(p.notify_sound);
        s.set_sounds(p.sounds.as_str().into());
        s.set_notify_first(p.notify_first);
        s.set_notify_quiet(p.notify_quiet);
        s.set_notify_words(p.notify_words.clone().into());
        s.set_notify_quiet_hours(p.notify_quiet_hours.clone().into());
        s.set_notify_island(p.notify_island);
        s.set_notify_island_focused(p.notify_island_focused);
        s.set_notify_rows(p.notify_rows as i32);
        s.set_notify_per_chat(p.notify_per_chat as i32);
        s.set_notify_min_ms(p.notify_min_ms as i32);
        s.set_notify_max_ms(p.notify_max_ms as i32);
        crate::player::list_config_dirs(ui);
        load_shown(app, p);
        refresh_workspaces(app, ui);
        refresh_rail(app, ui);
    }
    if seen.theme {
        let th = &p.theme;
        let t = ui.global::<Theme>();
        if let Some(i) = th.preset.as_ref().and_then(|n| app.themes.iter().position(|t| t.name.as_ref() == Some(n))) {
            let spec = app.themes[i].clone();
            theme::apply(ui, &spec);
            s.set_active_preset(i as i32);
        }
        // what was set over the theme stays an override
        app.x.overrides.clear();
        for (k, on) in [
            ("accent", th.accent.is_some()),
            ("radius", th.radius.is_some()),
            ("panel", th.panel.is_some()),
            ("window_alpha", th.window_alpha.is_some()),
            ("popup_alpha", th.popup_alpha.is_some()),
            ("popup_blur", th.popup_blur.is_some()),
            ("popup_style", th.popup_style.is_some()),
            ("popup_grain", th.popup_grain.is_some()),
            ("popup_blur_passes", th.popup_passes.is_some()),
            ("rounding_power", th.rounding_power.is_some()),
            ("border_width", th.border_width.is_some()),
            ("icon_shape", th.icon_follow.is_some()),
            ("selection", th.selection.is_some()),
            ("mention", th.mention.is_some()),
            ("accent_gradient", th.gradient.is_some()),
            ("gradient_angle", th.gradient_angle.is_some()),
        ] {
            if on {
                app.x.overrides.insert(k.into());
            }
        }
        if let Some(col) = th.accent.as_deref().and_then(theme::hex) {
            t.set_accent(col);
            t.set_accent_fg(theme::on_color(col));
        }
        // the theme's angle unless one of its own was set
        let angle = th.gradient_angle.map(|a| a.rem_euclid(360.0)).unwrap_or(t.get_grad_angle());
        match th.gradient.as_deref().and_then(theme::Grad::from_text) {
            Some(g) => theme::set_gradient(ui, &theme::Grad { angle, ..g }),
            None => follow_accent(app, ui),
        }
        t.set_grad_angle(angle);
        if let Some(v) = th.popup_alpha {
            t.set_popup_alpha(v.clamp(0.0, 1.0));
        }
        if let Some(v) = th.popup_blur {
            t.set_popup_blur(v.clamp(0.0, 400.0));
        }
        if let Some(v) = th.popup_style.as_deref().filter(|v| matches!(*v, "xray" | "blur" | "solid")) {
            t.set_popup_style(v.into());
        }
        if let Some(v) = th.popup_grain {
            t.set_popup_grain(v.clamp(0.0, 1.0));
        }
        if let Some(v) = th.popup_passes {
            t.set_popup_blur_passes((v as i32).clamp(1, 12));
        }
        if let Some(v) = th.rounding_power {
            t.set_rounding_power(v.clamp(1.0, 50.0));
        }
        if let Some(v) = th.border_width {
            t.set_border_w(v.clamp(0.0, 12.0));
        }
        // each part set over the theme stays an override on its own
        for (inner, parts, old) in [(false, &th.outer_shadow, &th.outer_shadow_old), (true, &th.inner_shadow, &th.inner_shadow_old)] {
            let mut sh = theme::shadow_now(ui, inner);
            let set = match (parts, old) {
                (Some(p), _) => sh.read_parts(p),
                (None, Some(o)) => sh.read_old(o),
                _ => continue,
            };
            theme::set_shadow(ui, inner, &sh);
            for (k, on) in theme::shadow_keys(inner).into_iter().zip(set) {
                if on {
                    app.x.overrides.insert(k.into());
                }
            }
        }
        if let Some(v) = th.icon_follow {
            t.set_icon_follow(v);
        }
        if let Some(v) = th.icon_round {
            t.set_icon_round(v.clamp(0.0, 0.5));
        }
        if let Some(v) = th.icon_power {
            t.set_icon_power(v.clamp(1.0, 50.0));
        }
        if let Some(v) = &th.selection {
            match theme::hex(v) {
                Some(c) => {
                    t.set_selection_custom(true);
                    t.set_selection_color(c);
                }
                None => t.set_selection_custom(false),
            }
        }
        if let Some(v) = &th.mention {
            match theme::hex(v) {
                Some(c) => {
                    t.set_mention_custom(true);
                    t.set_mention_color(c);
                }
                None => t.set_mention_custom(false),
            }
        }
        if let Some(f) = &th.font {
            app.x.font_chain = fontchain::parse(Some(f), theme::default_font(), theme::LEGACY_FONT);
            apply_font_chain(app, ui);
        }
        if let Some(v) = th.font_size {
            t.set_font_size(v.clamp(6.0, 48.0));
        }
        if let Some(v) = th.radius {
            t.set_radius(v.clamp(0.0, 200.0));
        }
        if let Some(c) = th.panel.as_deref().and_then(theme::hex) {
            t.set_glass_tint(c.with_alpha(1.0));
            t.set_glass_alpha(c.alpha() as f32 / 255.0);
        }
        if let Some(v) = th.window_alpha {
            t.set_window_alpha(v.clamp(0.0, 1.0));
        }
        if let Some(v) = th.compact {
            t.set_compact(v);
        }
        if let Some(v) = th.animations {
            t.set_animations(v);
        }
        if let Some(v) = th.pause_unfocused {
            t.set_pause_unfocused(v);
        }
        if let Some(v) = th.flash_select {
            t.set_flash_select(v);
        }
        if let Some(v) = th.flash_fill {
            t.set_flash_fill(v.clamp(0.0, 1.0));
        }
        if let Some(v) = th.flash_edge {
            t.set_flash_edge(v.clamp(0.0, 1.0));
        }
        if let Some(v) = th.flash_hold {
            t.set_flash_hold(v.clamp(0.0, 5000.0));
        }
        if let Some(v) = th.flash_fade {
            t.set_flash_fade(v.clamp(16.0, 10000.0));
        }
        if !startup {
            if let Some(v) = th.translucent {
                t.set_translucent(v);
            }
        }
        material::apply(ui.window(), t.get_translucent(), t.get_dark());
    }
}

/// The share code for the current settings (for the Share page).
pub fn share_preview(app: &App, ui: &AppWindow) -> String {
    prefs::share_code(&collect(app, ui), sections(ui))
}

fn sections(ui: &AppWindow) -> Sections {
    let s = st(ui);
    Sections { theme: s.get_share_theme(), cursor: s.get_share_cursor(), vim: s.get_share_vim(), layout: s.get_share_layout() }
}

// ------------------------------------------------------------------ wiring

/// The vim command line's history: `cmdline_history.txt` next to `prefs.toml`, a line each,
/// its kind (`:` or `/`) first. Yours alone: not part of the settings share code.
fn cmd_history_path() -> Option<std::path::PathBuf> {
    Some(crate::prefs::config_dir()?.join("cmdline_history.txt"))
}

fn load_cmd_history() -> Vec<(char, String)> {
    let text = cmd_history_path().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
    text.lines()
        .filter_map(|l| {
            let mut c = l.chars();
            let kind = c.next()?;
            Some((kind, c.as_str().to_string())).filter(|x| !x.1.is_empty())
        })
        .collect()
}

fn save_cmd_history(h: &[(char, String)]) {
    let Some(p) = cmd_history_path() else { return };
    let _ = std::fs::create_dir_all(p.parent().unwrap_or(&p));
    let text: String = h.iter().map(|(k, l)| format!("{k}{l}\n")).collect();
    let _ = std::fs::write(p, text);
}

/// A key for a field's own vim engine (the cursor test box, Settings' one-line fields): only the
/// clipboard reaches outside it.
#[allow(clippy::too_many_arguments)]
fn plain_vim(e: &RefCell<vim::Vim>, text: &str, key: &str, cursor: i32, anchor: i32, ctrl: bool, shift: bool, alt: bool) -> VimResult {
let o = e.borrow_mut().key(text, key, cursor.max(0) as usize, anchor.max(0) as usize, ctrl, shift, alt);
    for e in &o.effects {
        if let vim::Effect::Copy(t) = e {
            let _ = clipboard(|c| c.set_text(t.clone()));
        }
    }
    VimResult {
        handled: o.handled,
        text: o.text.into(),
        anchor: o.anchor as i32,
        cursor: o.cursor as i32,
        mode: o.mode.name().into(),
        action: "".into(),
        pending: o.pending.into(),
        cmdline_pre: o.cmdline.chars().take(o.cmdline_cursor).collect::<String>().into(),
        cmdline: o.cmdline.into(),
        message: o.message.into(),
        recording: o.recording.map(|c| c.to_string()).unwrap_or_default().into(),
        wait: false,
        marks: vim_marks(&o.marks),
    }
}

pub fn wire(win: &AppWindow) {
    let s = st(win);

    // rail
    s.on_toggle_filter(|i| with_app(|app, ui| toggle_filter(app, ui, i as usize)));
    s.on_clear_filters(|| {
        with_app(|app, ui| {
            app.x.filters.clear();
            filters_changed(app, ui);
        })
    });
    s.on_open_friends(|| with_app(open_friends));
    s.on_friend_filter_changed(|_| with_app(|app, ui| refresh_friends(app, ui)));
    s.on_friend_without_dm(|name| {
        with_app(move |_, ui| toast(ui, &format!("Write to {name} on Discord's own page first (right-click a Discord chat → Open on discord.com); the chat is here after that")))
    });
    s.on_friends_tab_changed(|| with_app(|app, ui| refresh_friends(app, ui)));
    s.on_home_filter_changed(|| with_app(refresh_home));
    s.on_me_menu(|x, y| with_app(|app, ui| crate::menus::open_up(app, ui, "me", x, y)));
    s.on_account_menu(|x, y| with_app(|app, ui| crate::menus::open_up(app, ui, "accounts", x, y)));

    // panes, search, filters
    s.on_pane_move(|d| with_app(|app, ui| pane_move(app, ui, &d)));
    s.on_chat_search_changed(|q| with_app(|app, ui| chat_search(app, ui, &q)));
    s.on_chat_search_step(|d| with_app(|app, ui| chat_search_step(app, ui, d)));
    s.on_side_move(|d| with_app(|app, ui| side_move(app, ui, d)));
    s.on_side_open(|| with_app(side_open));
    s.on_page_move(|d| with_app(|app, ui| page_move(app, ui, d)));
    s.on_page_open(|| with_app(page_open));
    s.on_member_filter_changed(|_| with_app(|app, ui| refresh_members(app, ui)));
    s.on_member_move(|d| {
        let ui = ui();
        let s = st(&ui);
        let n = s.get_members().row_count() as i32;
        if n > 0 {
            s.set_member_cursor((s.get_member_cursor().max(0) + d).clamp(0, n - 1));
        }
    });
    s.on_member_open(|| {
        with_app(|app, ui| {
            let s = st(ui);
            if let Some(m) = s.get_members().row_data(s.get_member_cursor().max(0) as usize) {
                open_user(app, ui, &m.name, 900.0, 200.0);
            }
        })
    });

    // profiles
    s.on_open_user(|name, x, y| with_app(|app, ui| open_user(app, ui, &name, x, y)));
    s.on_open_user_menu(|name, x, y| with_app(|app, ui| show_user(app, ui, &name, x, y, true)));
    s.on_open_member_menu(|i, x, y| {
        with_app(|app, ui| {
            let Some(m) = st(ui).get_members().row_data(i.max(0) as usize) else { return };
            show_member(app, ui, &m, x, y);
        })
    });
    s.on_user_block_ask(|| with_app(|app, ui| crate::backend::ask_block(app, ui)));
    s.on_user_verify(|| with_app(|app, ui| crate::backend::verify_user(app, ui)));
    s.on_unblock(|user| with_app(|app, _| crate::backend::block(app, &user, false)));
    s.on_user_remove(|ban| with_app(|app, ui| crate::backend::ask_remove(app, ui, ban)));
    s.on_user_profile(|| {
        let ui = ui();
        st(&ui).set_show_user(true);
    });
    s.on_user_avatar(|what| {
        let what = match what.as_str() {
            "copy" => "copy",
            "save" => "save",
            _ => "view",
        };
        with_app(|_, ui| {
            let u = st(ui).get_user();
            crate::backend::avatar_action(ui, &u.avatar, &u.name, what);
        });
    });
    s.on_user_message(|| {
        with_app(|app, ui| {
            let s = st(ui);
            s.set_show_user(false);
            crate::backend::message_user(app, ui);
        })
    });
    s.on_user_mention(|| {
        with_app(|app, ui| {
            let s = st(ui);
            s.set_show_user(false);
            let d = s.get_draft();
            let sep = if d.is_empty() || d.ends_with(' ') { "" } else { " " };
            // (by address, when others here have the name)
            let members: Vec<Member> = s.get_members().iter().collect();
            let handle = s.get_user().handle;
            let ways = mention_names(&app.x.user, &members);
            let name = ways.iter().find(|w| handle.trim_start_matches('@') == w.0).unwrap_or(&ways[0]).0.clone();
            s.set_draft(format!("{d}{sep}@{name} ").into());
            s.set_focus_composer(s.get_focus_composer() + 1);
        })
    });
    s.on_user_copy_name(|| with_app(|app, ui| copy_text(ui, &app.x.user)));
    s.on_set_user_volume(|v| with_app(|app, ui| update_person(app, ui, |p| p.volume = v.clamp(0.0, 2.0))));
    s.on_toggle_user_mute(|| with_app(|app, ui| update_person(app, ui, |p| p.muted = !p.muted)));
    s.on_set_user_note(|n| {
        // (the field has the text already)
        with_app(|app, ui| {
            set_person(app, ui, |p| p.note = n.into());
        });
    });
    s.on_link_account(|typed| with_app(|app, ui| link_account(app, ui, &typed)));
    s.on_unlink_account(|kind, id| with_app(|app, ui| unlink_account(app, ui, &kind, &id)));

    // images
    s.on_open_image(|i| with_app(|app, ui| show_picture(app, ui, i.max(0) as usize)));
    s.on_image_step(|dir| {
        with_app(|app, ui| {
            if st(ui).get_viewer_upload() {
                return crate::backend::step_pending(app, ui, dir);
            }
            let Some(at) = VIEWING.with(|v| app.messages.iter().position(|m| m.id.as_str() == v.borrow().as_str())) else { return };
            if let Some(j) = picture_near(app, at, dir) {
                show_picture(app, ui, j);
            }
        })
    });
    s.on_save_image(|| {
        // a real attachment: its original file (a JPEG XL stays one), where you pick
        if !with_app(crate::backend::save_viewer_original) {
            save_image(&ui());
        }
    });
    s.on_copy_image(|| copy_image(&ui()));
    s.on_copy_viewer_link(|| with_app(crate::backend::copy_viewer_link));
    s.on_copy_text(|t| copy_text(&ui(), &t));
    s.on_visual_start(|mi, kind| crate::visual::start(&ui(), mi, &kind));
    // asked from a focus change; never inside another `with_app`, but don't panic if it ever is
    s.on_remembered_msg(|| {
        let ui = ui();
        APP.with(|a| match a.try_borrow() {
            Ok(a) => crate::remembered_msg(a.as_ref(), &ui),
            Err(_) => crate::remembered_msg(None, &ui),
        })
    });
    s.on_visual_key(|k| crate::visual::key(&ui(), &k));
    s.on_paste_text(|| paste_text().into());

    // vim
    let v = with_app(|app, _| app.x.vim.clone());
    v.borrow_mut().clipboard = Some(Box::new(|| clipboard(|c| c.get_text()).ok()));
    // the `:` and `/` lines run, kept between runs as Vim keeps them
    v.borrow_mut().set_history(load_cmd_history());
    v.borrow_mut().on_history = Some(Box::new(save_cmd_history));
    let vk = v.clone();
    s.on_vim_key(move |text, key, cursor, anchor, ctrl, shift, alt| {
        // Enter sends files waiting in the composer even when no text goes with them
        let waiting = with_app(|app, _| crate::backend::has_pending(app));
        vk.borrow_mut().files_waiting = waiting;
        // the engine is done before the effects run (they may call back into it)
        let o = vk.borrow_mut().key(&text, &key, cursor.max(0) as usize, anchor.max(0) as usize, ctrl, shift, alt);
        let mut message = o.message.clone();
        let mut action = "";
        for e in &o.effects {
            match e {
                vim::Effect::Send(t) => send_text(t),
                vim::Effect::Copy(t) => {
                    let _ = clipboard(|c| c.set_text(t.clone()));
                }
                vim::Effect::Ex(cmd) => {
                    let m = with_app(|app, ui| app_command(app, ui, cmd));
                    if !m.is_empty() {
                        message = m;
                    }
                }
                vim::Effect::Ui(a) => action = a,
            }
        }
        if o.regs_changed {
            with_app(|app, ui| {
                macros_model(app, ui);
                store_prefs(app, ui);
            });
        }
        VimResult {
            handled: o.handled,
            text: o.text.into(),
            anchor: o.anchor as i32,
            cursor: o.cursor as i32,
            mode: o.mode.name().into(),
            action: action.into(),
            pending: o.pending.into(),
            cmdline_pre: o.cmdline.chars().take(o.cmdline_cursor).collect::<String>().into(),
            cmdline: o.cmdline.into(),
            message: message.into(),
            recording: o.recording.map(|c| c.to_string()).unwrap_or_default().into(),
            wait: o.wait,
            marks: vim_marks(&o.marks),
        }
    });
    // the cursor test box in Settings: its own engine (with your mappings); only Ctrl+Shift+C / V
    // reach outside it, the clipboard
    let test = Rc::new(RefCell::new(v.borrow().twin()));
    test.borrow_mut().clipboard = Some(Box::new(|| clipboard(|c| c.get_text()).ok()));
    s.on_vim_key_test(move |text, key, cursor, anchor, ctrl, shift, alt| plain_vim(&test, &text, &key, cursor, anchor, ctrl, shift, alt));
    // Settings' one-line fields (its search, a code to import): an engine of their own, back in
    // insert mode whenever one of them gets the keyboard. A line break (o, O) is left out.
    let field = Rc::new(RefCell::new(v.borrow().twin()));
    field.borrow_mut().clipboard = Some(Box::new(|| clipboard(|c| c.get_text()).ok()));
    {
        let field = field.clone();
        s.on_vim_field_reset(move || field.borrow_mut().reset());
    }
    s.on_vim_key_field(move |text, key, cursor, anchor, ctrl, shift, alt| {
        let mut r = plain_vim(&field, &text, &key, cursor, anchor, ctrl, shift, alt);
        if r.text.contains('\n') {
            r.text = text;
            r.cursor = cursor;
            r.anchor = anchor;
        }
        r
    });
    // with the opacity as two more digits when it isn't solid
    s.on_color_hex(|c| match c.alpha() {
        255 => hex_of(c).into(),
        a => format!("{}{a:02x}", hex_of(c)).into(),
    });
    s.on_parse_color(|t| match theme::hex(t.trim()) {
        Some(color) => crate::ParsedColor { valid: true, color },
        None => crate::ParsedColor { valid: false, color: Default::default() },
    });
    s.on_cursor_demo(|n, vim| {
        let steps = demo_steps(vim);
        steps[(n.max(0) as usize) % steps.len()].clone()
    });
    s.on_text_insert(|text, at, ins| {
        let mut t = text.to_string();
        let at = (at.max(0) as usize).min(t.len());
        if t.is_char_boundary(at) {
            t.insert_str(at, &ins);
        }
        t.into()
    });
    s.set_curve_keys(ModelRc::new(VecModel::from(crate::easing::ALL.iter().map(|(k, _)| SharedString::from(*k)).collect::<Vec<_>>())));
    s.set_curve_labels(ModelRc::new(VecModel::from(crate::easing::ALL.iter().map(|(_, l)| SharedString::from(*l)).collect::<Vec<_>>())));
    s.on_ease(|name, t| crate::easing::ease(&name, t));
    let t0 = std::time::Instant::now();
    s.on_now_ms(move || (t0.elapsed().as_secs_f64() * 1000.0 % 1_000_000.0) as f32);
    s.on_curve_label(|name| crate::easing::label(&name).into());
    s.on_curve_index(|name| {
        let n = crate::easing::normalize(&name);
        crate::easing::ALL.iter().position(|(k, _)| *k == n).unwrap_or(0) as i32
    });
    s.on_char_at(|text, at| {
        let at = at.max(0) as usize;
        text.get(at..).and_then(|t| t.chars().next()).filter(|c| *c != '\n').map(|c| c.to_string()).unwrap_or_default().into()
    });
    let vs = v.clone();
    s.on_set_vim(move |on| {
        vs.borrow_mut().reset();
        let ui = ui();
        let s = st(&ui);
        s.set_vim_enabled(on);
        s.set_vim_mode("insert".into());
        s.set_vim_pending("".into());
        s.set_vim_cmdline("".into());
        s.set_vim_message("".into());
        s.set_vim_recording("".into());
        save_prefs(&ui);
    });
    s.on_set_macro(|reg, keys| {
        with_app(|app, ui| {
            let Some(r) = reg.chars().next().filter(|c| c.is_ascii_alphabetic()) else {
                toast(ui, "A macro needs a register a–z");
                return;
            };
            app.x.vim.borrow_mut().set_register(r, &keys);
            macros_model(app, ui);
            store_prefs(app, ui);
        })
    });
    s.on_set_vimrc(|on| {
        with_app(|app, ui| {
            st(ui).set_vimrc_enabled(on);
            load_vimrc(app, ui, on);
            store_prefs(app, ui);
        })
    });

    // window
    s.on_set_titlebar(|on| {
        with_app(|app, ui| {
            st(ui).set_system_titlebar(on);
            material::set_custom_frame(ui.window(), !on);
            let t = ui.global::<Theme>();
            material::apply(ui.window(), t.get_translucent(), t.get_dark());
            store_prefs(app, ui);
        })
    });

    // cursor and sharing
    s.on_privacy_changed(|| privacy_changed(&ui()));
    s.on_index_changed(|| index_changed(&ui()));
    s.on_index_delete(|| index_delete(&ui()));
    // (asked while the settings page is made: answered after it)
    s.on_overlay_screens_wanted(|| slint::Timer::single_shot(std::time::Duration::ZERO, || crate::overlay::list_screens(&ui())));
    s.on_overlay_changed(|| {
        crate::overlay::settings_changed(&ui());
        save_soon(&ui());
    });
    s.on_draft_edited(|| {
        with_app(|app, ui| crate::backend::typing(app, ui));
        crate::store_drafts_soon();
    });
    s.on_zoom_press(|dir| crate::zoom::press(&ui(), dir));
    s.on_zoom_pick(|p| {
        let ui = ui();
        st(&ui).set_zoom(p);
        crate::zoom::apply_soon(&ui, p.max(0) as u32);
        save_soon(&ui);
    });
    s.on_caret_changed(|| {
        let ui = ui();
        bump_rev(&ui);
        // where the snapshot stands in for the app (no hole cutting): it shows the change
        crate::backdrop::request_soon(&ui);
        save_soon(&ui);
    });
    s.on_tell_order_changed(|| {
        with_app(crate::backend::share_order_changed);
        crate::backend::tell_order_soon(&ui());
        save_soon(&ui());
    });
    s.on_caret_differs(|key, _| caret_differs(&ui(), &key));
    s.on_caret_reset_key(|key| {
        let ui = ui();
        caret_reset_key(&ui, &key);
        save_soon(&ui);
    });
    // asked while drawing; never inside another `with_app`, but don't panic if it ever is
    s.on_theme_overridden(|key, _| {
        APP.with(|a| a.try_borrow().ok().and_then(|a| a.as_ref().map(|app| app.x.overrides.contains(key.as_str()))).unwrap_or(false))
    });
    s.on_theme_reset_key(|key| {
        with_app(|app, ui| {
            if app.x.overrides.remove(key.as_str()) {
                let p = collect(app, ui);
                apply_prefs(app, ui, &p, Sections { theme: true, cursor: false, vim: false, layout: false }, false);
                crate::backdrop::request_soon(ui);
                store_prefs(app, ui);
                bump_rev(ui);
            }
        })
    });
    s.on_export_cursor(|| {
        with_app(|app, ui| {
            let code = prefs::share_code(&collect(app, ui), Sections { theme: false, cursor: true, vim: false, layout: false });
            copy_text(ui, &code);
            code.into()
        })
    });
    s.on_grad_add(|at| {
        with_app(|_, ui| {
            let mut g = theme::gradient_now(ui);
            if g.stops.len() >= theme::GRAD_STOPS {
                return -1;
            }
            let at = at.clamp(0.0, 1.0);
            let i = g.stops.iter().position(|s| s.1 > at).unwrap_or(g.stops.len());
            g.stops.insert(i, (g.sample(at), at));
            theme::set_gradient(ui, &g);
            i as i32
        })
    });
    s.on_grad_remove(|i| {
        with_app(|_, ui| {
            let mut g = theme::gradient_now(ui);
            let i = i.max(0) as usize;
            if g.stops.len() <= 1 || i >= g.stops.len() {
                return i as i32;
            }
            g.stops.remove(i);
            theme::set_gradient(ui, &g);
            i.min(g.stops.len() - 1) as i32
        })
    });
    s.on_grad_set(|i, c| {
        with_app(|_, ui| {
            let mut g = theme::gradient_now(ui);
            if let Some(s) = g.stops.get_mut(i.max(0) as usize) {
                s.0 = c;
                theme::set_gradient(ui, &g);
            }
        })
    });
    s.on_grad_move(|i, at| {
        with_app(|_, ui| {
            let mut g = theme::gradient_now(ui);
            let i = i.max(0) as usize;
            if i >= g.stops.len() {
                return;
            }
            let lo = if i > 0 { g.stops[i - 1].1 } else { 0.0 };
            let hi = g.stops.get(i + 1).map(|s| s.1).unwrap_or(1.0);
            g.stops[i].1 = at.clamp(lo, hi);
            theme::set_gradient(ui, &g);
        })
    });
    s.on_grad_place(|i, at| {
        with_app(|_, ui| {
            let mut g = theme::gradient_now(ui);
            let i = i.max(0) as usize;
            if i >= g.stops.len() {
                return i as i32;
            }
            let mut stop = g.stops.remove(i);
            stop.1 = at.clamp(0.0, 1.0);
            // after any at the same place, so a stop typed onto another's spot stays the later one
            let j = g.stops.iter().position(|s| s.1 > stop.1).unwrap_or(g.stops.len());
            g.stops.insert(j, stop);
            theme::set_gradient(ui, &g);
            j as i32
        })
    });
    s.on_theme_touched(|k| {
        with_app(|app, ui| {
            // set back to what the theme itself gives: not an override (no reset button), and
            // the theme's own value again if the theme changes
            let spec = app.themes.get(st(ui).get_active_preset().max(0) as usize).or(app.themes.first());
            let same = spec.is_some_and(|sp| theme::key_value_now(ui, &k).is_some_and(|now| theme::key_values(sp).get(k.as_str()) == Some(&now)));
            if same {
                app.x.overrides.remove(k.as_str());
            } else {
                app.x.overrides.insert(k.to_string());
            }
            bump_rev(ui);
            // the tint is drawn live; only the blur itself needs work
            match k.as_str() {
                "popup_blur" | "popup_blur_passes" => crate::backdrop::reblur_soon(ui),
                "popup_style" => crate::backdrop::request(ui),
                // the tint and the popovers' own look are live; the app behind them isn't
                "popup_alpha" | "popup_grain" | "popup_tint" | "popup_border" | "selection" | "mention" => {}
                _ => crate::backdrop::request_soon(ui),
            }
            save_soon(ui);
        })
    });
    s.on_open_themes_folder(|| {
        if let Some(d) = theme::user_dir() {
            theme::ensure_user_dir();
            let _ = std::fs::create_dir_all(&d);
            backend::shell_open(&d.to_string_lossy());
        }
    });
    s.on_export_theme(|| {
        with_app(|app, ui| {
            let Some(dir) = theme::user_dir() else { return };
            let _ = std::fs::create_dir_all(&dir);
            let base = app
                .themes
                .get(st(ui).get_active_preset().max(0) as usize)
                .and_then(|t| t.name.clone())
                .unwrap_or_else(|| "My theme".into());
            // a new file each time: "Frost (mine)", "Frost (mine 2)"…
            let mut n = 1;
            let (name, path) = loop {
                let name = if n == 1 { format!("{base} (mine)") } else { format!("{base} (mine {n})") };
                let file: String = name.chars().map(|c| if c.is_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
                let path = dir.join(format!("{}.toml", file.trim_matches('-').replace("--", "-")));
                if !path.exists() {
                    break (name, path);
                }
                n += 1;
            };
            let text = theme::export(ui, &name, st(ui).get_font_system());
            match std::fs::write(&path, text) {
                Ok(()) => toast(ui, &format!("Saved {}", path.display())),
                Err(e) => toast(ui, &format!("Couldn't save the theme: {e}")),
            }
        })
    });
    s.on_caret_reset(|| {
        with_app(|app, ui| {
            caret_to_ui(ui, &CaretPrefs::default());
            store_prefs(app, ui);
        })
    });
    s.on_import_cursor(|code| {
        with_app(|app, ui| {
            // a Zeux code: only its cursor settings
            if code.trim().starts_with("ZEUX1.") {
                let text = match prefs::read_share_code(&code) {
                    Ok(t) => t,
                    Err(e) => return e.into(),
                };
                let mut p = collect(app, ui);
                let seen = p.merge_text(&text);
                if !seen.cursor {
                    return "That code has no cursor settings.".into();
                }
                caret_to_ui(ui, &p.caret);
                store_prefs(app, ui);
                return "Imported the cursor settings.".into();
            }
            let dark = ui.global::<Theme>().get_dark();
            match prefs::import_cursor_smith(&code, &caret_from_ui(ui), dark) {
                Ok((c, name)) => {
                    caret_to_ui(ui, &c);
                    store_prefs(app, ui);
                    format!(
                        "Imported “{name}”: {} caret, {}, moves in {} ms with a {} % trail.",
                        c.shape,
                        c.color,
                        c.anim_ms,
                        (c.trail_size * 100.0).round()
                    )
                    .into()
                }
                Err(e) => e.into(),
            }
        })
    });
    s.on_make_share_code(|| {
        with_app(|app, ui| {
            st(ui).set_share_code(share_preview(app, ui).into());
        })
    });
    s.on_import_share_code(|code| {
        with_app(|app, ui| {
            let text = match prefs::read_share_code(&code) {
                Ok(t) => t,
                Err(e) => return e.into(),
            };
            let mut p = collect(app, ui);
            let seen = p.merge_text(&text);
            apply_prefs(app, ui, &p, seen, false);
            store_prefs(app, ui);
            let mut what = Vec::new();
            for (on, name) in [(seen.theme, "theme"), (seen.cursor, "cursor"), (seen.vim, "vim and macros"), (seen.layout, "layout")] {
                if on {
                    what.push(name);
                }
            }
            if what.is_empty() { "That code holds no settings.".into() } else { format!("Imported: {}.", what.join(", ")).into() }
        })
    });
}

#[cfg(test)]
mod pane_tests {
    use super::best_match;

    // a 2560 px window: the rail, the sidebar, the chat or page, the member list
    const COLS: [(f32, f32); 4] = [(10.0, 84.0), (94.0, 334.0), (344.0, 2300.0), (2310.0, 2550.0)];
    // the profile, the search, the inbox, Settings (the islands kept to the search, mid-window)
    const TOPS: [(f32, f32); 4] = [(960.0, 1022.0), (1050.0, 1510.0), (1538.0, 1578.0), (1584.0, 1624.0)];

    #[test]
    fn up_goes_to_what_is_most_over_the_pane() {
        // nothing over the rail: the nearest
        assert_eq!(best_match(&TOPS, COLS[0]), Some(0));
        // the search, not the inbox (whose middle is nearer the page's)
        assert_eq!(best_match(&TOPS, COLS[2]), Some(1));
        // a small window: Settings wholly over the member list, the search over part of it
        let tops = [(300.0, 362.0), (390.0, 1250.0), (1278.0, 1318.0), (1324.0, 1364.0)];
        assert_eq!(best_match(&tops, (1230.0, 1470.0)), Some(3));
    }

    #[test]
    fn down_goes_to_the_pane_most_under_it() {
        assert_eq!(best_match(&COLS, TOPS[1]), Some(2));
        assert_eq!(best_match(&COLS, (2400.0, 2440.0)), Some(3));
        // across two panes: the one with more of it
        assert_eq!(best_match(&COLS, (2280.0, 2320.0)), Some(2));
        // over none: the nearest
        assert_eq!(best_match(&COLS[..3], (2400.0, 2440.0)), Some(2));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn where_files_are_saved() {
        // (a whole path, on Windows, has its drive)
        let pics = if cfg!(windows) { "C:/mnt/pics" } else { "/mnt/pics" };
        let t = format!("# made by xdg\nXDG_DOWNLOAD_DIR=\"$HOME/dl\"\nXDG_PICTURES_DIR=\"{pics}\"\nXDG_MUSIC_DIR=\"$HOME/\"\n");
        let f = |k| folder_in(&t, k, Path::new("/home/x"));
        assert_eq!(f("XDG_DOWNLOAD_DIR").unwrap(), Path::new("/home/x/dl"));
        assert_eq!(f("XDG_PICTURES_DIR").unwrap(), Path::new(pics));
        assert_eq!((f("XDG_MUSIC_DIR"), f("XDG_VIDEOS_DIR")), (None, None));

        let d = std::env::temp_dir().join(format!("zeux-save-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        assert_eq!(free_name(&d, "a.tar"), d.join("a.tar"));
        std::fs::write(d.join("a.tar"), "").unwrap();
        std::fs::write(d.join("a (2).tar"), "").unwrap();
        assert_eq!(free_name(&d, "a.tar"), d.join("a (3).tar"));
        let _ = std::fs::remove_dir_all(&d);
    }
}
