//! Threads: the list of a chat's threads (the header's thread button), and a thread opened in
//! the chat's place: its first message and its replies, where what you send goes. Matrix (a
//! thread is a room key of its own, see `zeux_core::THREAD`, so it opens, loads and sends like
//! a room; on Discord a thread's id is its first message's, so the same key opens it) and the
//! demo (its threads live here).

use super::*;

thread_local! {
    /// The demo's threads: the replies under each first message (by its id).
    static DEMO: RefCell<HashMap<String, Vec<Message>>> = RefCell::new(HashMap::new());
}

/// The thread on screen: its first message's id. Only while the chat it was opened in is the
/// open one (`chat_key` changes with every chat; a thread's ends in "/thread/<id>").
pub fn current(app: &App) -> Option<&str> {
    let root = app.thread.as_deref()?;
    let key = app.chat_key.as_deref()?;
    key.strip_suffix(root).is_some_and(|k| k.ends_with("/thread/")).then_some(root)
}

/// The chat changed: no thread is open (lib.rs `select_channel` and `open_dm`).
pub fn leave(app: &mut App, ui: &AppWindow) {
    app.thread = None;
    let s = st(ui);
    s.set_thread_root("".into());
    s.set_thread_title("".into());
    s.set_show_threads(false);
}

/// It has a thread, even one where nobody answered yet (a forum's post).
pub fn has_one(m: &Message) -> bool {
    m.thread_count > 0 || !m.thread_time.is_empty()
}

/// Message `mi` of the chat: its thread opens (a new one, for a message that has none).
pub fn open(app: &mut App, ui: &AppWindow, mi: usize) {
    let Some(m) = app.messages.row_data(mi) else { return };
    if m.system || m.pending || current(app).is_some() {
        return;
    }
    let caps = backend::chat_caps(ui);
    if !caps.threads {
        features::toast(ui, &format!("{} has no threads", caps.name));
        return;
    }
    if !caps.new_threads && !has_one(&m) {
        features::toast(ui, &format!("Start threads in the {} app for now", caps.name));
        return;
    }
    show(app, ui, m);
}

/// Back to the chat the thread is in.
pub fn close(app: &mut App, ui: &AppWindow) {
    if st(ui).get_thread_root().is_empty() {
        return;
    }
    match app.dm {
        Some(i) => open_dm(app, ui, i),
        None => select_channel(app, ui, app.channel),
    }
}

/// What the header calls a thread: its first message's first line.
fn title_of(m: &Message) -> String {
    let line = m.text.lines().map(str::trim).map(|l| l.trim_start_matches('#').strip_prefix(' ').unwrap_or(l)).find(|l| !l.is_empty()).unwrap_or("");
    let t = if !line.is_empty() {
        line.to_string()
    } else if !m.file_name.is_empty() {
        m.file_name.to_string()
    } else {
        match m.media_kind.as_str() {
            "image" | "sticker" => "A picture".into(),
            "video" => "A video".into(),
            "audio" => "A voice message".into(),
            _ => "Thread".into(),
        }
    };
    if t.chars().count() > 120 { format!("{}…", t.chars().take(120).collect::<String>()) } else { t }
}

/// The thread of `root` in the chat's place.
fn show(app: &mut App, ui: &AppWindow, root: Message) {
    let s = st(ui);
    s.set_show_threads(false);
    let chat = app.chat_key.clone().unwrap_or_default();
    let chat = chat.split("/thread/").next().unwrap_or("").to_string();
    switch_draft(app, ui, format!("{chat}/thread/{}", root.id));
    app.thread = Some(root.id.to_string());
    s.set_thread_root(root.id.clone());
    s.set_thread_title(title_of(&root).into());
    let real = match app.dm {
        Some(_) => backend::open_dm(app, ui),
        None => backend::open_channel(app, ui),
    };
    if !real {
        let mut first = root.clone();
        first.grouped = false;
        first.day_divider = "".into();
        let mut v = vec![first];
        v.extend(demo_replies(&root));
        for i in 1..v.len() {
            let (a, b) = (&v[i - 1], &v[i]);
            let grouped = !a.system && a.author == b.author && b.reply_author.is_empty();
            v[i].grouped = grouped;
        }
        s.set_loading(false);
        set_messages(app, ui, v);
    }
    s.set_focus_composer(s.get_focus_composer() + 1);
}

/// The header's thread button: the chat's threads, in a panel under it (again: it closes).
pub fn open_list(app: &mut App, ui: &AppWindow, x: f32, y: f32) {
    let s = st(ui);
    if s.get_show_threads() {
        s.set_show_threads(false);
        return;
    }
    s.set_show_pins(false);
    s.set_threads_x(x);
    s.set_threads_y(y);
    let caps = backend::chat_caps(ui);
    if !caps.threads {
        features::toast(ui, &format!("{} has no threads", caps.name));
        return;
    }
    if !backend::is_real(app) {
        // the demo: the chat's messages that have threads, the latest first
        let rows: Vec<Message> = chat_msgs(app).map(|v| v.iter().filter(|m| m.thread_count > 0).cloned().collect()).unwrap_or_default();
        s.set_threads(model(rows.into_iter().rev().collect()));
        s.set_threads_loading(false);
        s.set_show_threads(true);
        return;
    }
    if !backend::ask_threads(app) {
        return;
    }
    s.set_threads(model(Vec::new()));
    s.set_threads_loading(true);
    s.set_show_threads(true);
}

/// The account's answer: the chat's threads (`loading`: more are coming).
pub fn list_in(ui: &AppWindow, rows: Vec<Message>, loading: bool) {
    let s = st(ui);
    s.set_threads(model(rows));
    s.set_threads_loading(loading);
}

/// Thread `i` of the panel: it opens.
pub fn pick(app: &mut App, ui: &AppWindow, i: usize) {
    let s = st(ui);
    let Some(m) = s.get_threads().row_data(i) else { return };
    s.set_show_threads(false);
    if current(app) == Some(m.id.as_str()) {
        return;
    }
    show(app, ui, m);
}

// ------------------------------------------------------------------ the demo

/// The demo chat's own messages (where the sidebar keeps them).
fn chat_msgs(app: &mut App) -> Option<&mut Vec<Message>> {
    let p = app.p;
    match app.dm {
        Some(i) => app.profiles[p].dms.get_mut(i).map(|d| &mut d.messages),
        None => {
            let (ws, sv, ch) = (app.ws, app.server, app.channel);
            app.profiles[p].workspaces.get_mut(ws)?.servers.get_mut(sv)?.channels.get_mut(ch).map(|c| &mut c.messages)
        }
    }
}

/// A demo thread's replies (the seeded one's the first time).
fn demo_replies(root: &Message) -> Vec<Message> {
    DEMO.with(|d| {
        let mut d = d.borrow_mut();
        let v = d.entry(root.id.to_string()).or_insert_with(|| {
            let mut seed = if root.thread_count > 0 { mock::thread_seed() } else { Vec::new() };
            seed.truncate(root.thread_count.max(0) as usize);
            seed
        });
        v.clone()
    })
}

/// A message sent in a demo thread: it goes into the thread, and its first message counts it.
/// `false`: no demo thread is open.
pub fn demo_push(app: &mut App, m: &Message) -> bool {
    if backend::is_real(app) {
        return false;
    }
    let Some(root) = current(app).map(str::to_string) else { return false };
    DEMO.with(|d| d.borrow_mut().entry(root.clone()).or_default().push(m.clone()));
    if let Some(r) = chat_msgs(app).and_then(|v| v.iter_mut().find(|x| x.id.as_str() == root)) {
        r.thread_count += 1;
        r.thread_latest = format!("{}: {}", m.author, if m.text.is_empty() { "GIF" } else { m.text.as_str() }).into();
        r.thread_time = m.time.clone();
    }
    true
}

/// A demo thread's message changed (a reaction, an edit, …): kept where it lives. `false`: no
/// demo thread is open.
pub fn demo_store(app: &mut App, m: &Message) -> bool {
    if backend::is_real(app) {
        return false;
    }
    let Some(root) = current(app).map(str::to_string) else { return false };
    if m.id.as_str() == root {
        if let Some(r) = chat_msgs(app).and_then(|v| v.iter_mut().find(|x| x.id == m.id)) {
            // as it stands in the chat: its place there, and its thread's count
            let keep = r.clone();
            *r = m.clone();
            r.grouped = keep.grouped;
            r.day_divider = keep.day_divider;
            (r.thread_count, r.thread_latest, r.thread_time) = (keep.thread_count, keep.thread_latest, keep.thread_time);
        }
        return true;
    }
    DEMO.with(|d| {
        if let Some(x) = d.borrow_mut().get_mut(&root).and_then(|v| v.iter_mut().find(|x| x.id == m.id)) {
            *x = m.clone();
        }
    });
    true
}
