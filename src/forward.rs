//! Forward a message to other chats of the same account: the dialog's list (with its search),
//! what is picked, and the sending.

use super::*;

/// A chat the message can go to.
struct Pick {
    target: Target,
    item: ForwardTarget,
    /// What the search looks through: its name and its server's.
    hay: String,
    picked: bool,
}

/// The open dialog: the message (its index in the chat and its id) and every chat it can go to,
/// with those the search shows.
struct Fwd {
    mi: usize,
    id: SharedString,
    all: Vec<Pick>,
    shown: Vec<usize>,
}

thread_local! {
    static FWD: RefCell<Option<Fwd>> = const { RefCell::new(None) };
}

/// The account handle of the open chat ("" when none is open).
fn chat_account(app: &App) -> String {
    let p = app.prof();
    if app.ws == 0 {
        return app.dm.and_then(|d| p.dms.get(d)).map(|d| d.account.clone()).unwrap_or_default();
    }
    p.workspaces.get(app.ws).and_then(|w| w.servers.get(app.server)).map(|s| s.server.account.to_string()).unwrap_or_default()
}

/// "Forward" in a message's menu: the dialog, with the chats of the account the message is in
/// (unread ones and DMs first, as the switcher has them).
pub(crate) fn open(app: &mut App, ui: &AppWindow, mi: usize) {
    let Some(m) = app.messages.row_data(mi) else { return };
    let account = chat_account(app);
    if account.is_empty() {
        return;
    }
    let p = app.prof();
    let mut all = Vec::new();
    for (wi, w) in p.workspaces.iter().enumerate().skip(1) {
        for (si, sd) in w.servers.iter().enumerate().filter(|(_, sd)| sd.server.account.as_str() == account) {
            for (ci, ch) in sd.channels.iter().enumerate() {
                if matches!(ch.kind, "category" | "voice") {
                    continue;
                }
                all.push(Pick {
                    target: Target::Channel { ws: wi, server: si, channel: ci },
                    item: ForwardTarget {
                        name: ch.name.clone().into(),
                        context: sd.server.name.clone(),
                        kind: ch.kind.into(),
                        protocol: w.kind.into(),
                        initials: sd.server.initials.clone(),
                        color: sd.server.color,
                        ..Default::default()
                    },
                    hay: format!("{} {}", ch.name, sd.server.name).to_lowercase(),
                    picked: false,
                });
            }
        }
    }
    for (di, d) in p.dms.iter().enumerate().filter(|(_, d)| d.account == account) {
        all.push(Pick {
            target: Target::Dm(di),
            item: ForwardTarget {
                name: d.item.name.clone(),
                context: "Direct message".into(),
                kind: "dm".into(),
                protocol: d.item.protocol.clone(),
                avatar: d.item.avatar.clone(),
                initials: d.item.initials.clone(),
                color: d.item.color,
                ..Default::default()
            },
            hay: d.item.name.to_lowercase(),
            picked: false,
        });
    }
    // DMs first (the latest on top, as the sidebar has them), then the rooms
    all.sort_by_key(|p| !matches!(p.target, Target::Dm(_)));
    FWD.with(|f| *f.borrow_mut() = Some(Fwd { mi, id: m.id.clone(), all, shown: vec![] }));
    let s = st(ui);
    s.set_forward_msg(m);
    s.set_forward_picked(0);
    search(ui, "");
    s.set_show_forward(true);
}

/// The dialog's search: the chats whose name (or server) has all of its letters, in order.
pub(crate) fn search(ui: &AppWindow, q: &str) {
    let q = q.to_lowercase();
    let fuzzy = |hay: &str| {
        let mut it = hay.chars();
        q.chars().filter(|c| !c.is_whitespace()).all(|c| it.any(|h| h == c))
    };
    let rows = FWD.with(|f| {
        let mut f = f.borrow_mut();
        let f = f.as_mut()?;
        let mut shown: Vec<usize> = (0..f.all.len()).filter(|&i| q.is_empty() || fuzzy(&f.all[i].hay)).collect();
        // names that start with it first
        shown.sort_by_key(|&i| !f.all[i].item.name.to_lowercase().starts_with(&q));
        f.shown = shown;
        Some(f.shown.iter().map(|&i| ForwardTarget { picked: f.all[i].picked, ..f.all[i].item.clone() }).collect::<Vec<_>>())
    });
    let Some(rows) = rows else { return };
    let s = st(ui);
    s.set_forward_index(if rows.is_empty() || q.is_empty() { -1 } else { 0 });
    s.set_forward_targets(model(rows));
}

/// A chat in the list clicked (or Enter on it): picked, or not any more.
pub(crate) fn toggle(ui: &AppWindow, i: usize) {
    let s = st(ui);
    let Some(picked) = FWD.with(|f| {
        let mut f = f.borrow_mut();
        let f = f.as_mut()?;
        let k = *f.shown.get(i)?;
        f.all[k].picked = !f.all[k].picked;
        Some((f.all[k].picked, f.all.iter().filter(|p| p.picked).count()))
    }) else {
        return;
    };
    let rows = s.get_forward_targets();
    if let Some(mut r) = rows.row_data(i) {
        r.picked = picked.0;
        rows.set_row_data(i, r);
    }
    s.set_forward_picked(picked.1 as i32);
}

/// Send: the message (and the note, if there is one) goes to every chat picked.
pub(crate) fn send(app: &mut App, ui: &AppWindow, note: &str) {
    let Some(f) = FWD.with(|f| f.borrow_mut().take()) else { return };
    let s = st(ui);
    s.set_show_forward(false);
    // the chat may have changed under the dialog: the message is found by its id
    let mi = if app.messages.row_data(f.mi).is_some_and(|m| m.id == f.id) {
        f.mi
    } else {
        match app.messages.iter().position(|m| m.id == f.id) {
            Some(i) => i,
            None => return,
        }
    };
    let to: Vec<Target> = f.all.iter().filter(|p| p.picked).map(|p| p.target).collect();
    if to.is_empty() {
        return;
    }
    let n = to.len();
    if backend::forward(app, ui, mi, &to, note.trim()) {
        features::toast(ui, &if n == 1 { "Forwarded".to_string() } else { format!("Forwarded to {n} chats") });
    }
}
