//! Settings → Plugins: the platforms Zeux has (its own, then the plugins', then what those share:
//! `zeux_core::parts`), whether each is on,
//! how its program is doing, starting it again, and what it said (its log).

use crate::backend::{self, Shares};
use crate::{App, AppWindow, PlatformEntry, st};
use slint::{Model, ModelRc, VecModel};
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::rc::Rc;
use zeux_core::{Capabilities, PlatformChange, ProgramState, Uploads, process, time};

/// How a platform's program did since Zeux started.
#[derive(Clone, Default)]
struct Health {
    state: Option<ProgramState>,
    /// When it's started again, while it's down.
    again_ms: u64,
    stops: u32,
    /// The last stop: when, and why.
    last: Option<(u64, String)>,
}

#[derive(Default)]
struct Page {
    off: BTreeSet<String>,
    health: HashMap<String, Health>,
    rows: Rc<VecModel<PlatformEntry>>,
    /// The one whose log is open.
    log: Option<String>,
}

thread_local! {
    static PAGE: RefCell<Page> = RefCell::default();
}

/// At the start, from the settings.
pub fn start(off: &[String]) {
    PAGE.with(|p| p.borrow_mut().off = off.iter().cloned().collect());
}

pub fn is_off(protocol: &str) -> bool {
    PAGE.with(|p| p.borrow().off.contains(protocol))
}

fn off_list() -> Vec<String> {
    PAGE.with(|p| p.borrow().off.iter().cloned().collect())
}

/// `Event::Platform`.
pub fn program(ui: &AppWindow, protocol: &str, state: ProgramState) {
    let now = time::now_ms();
    PAGE.with(|p| {
        let mut p = p.borrow_mut();
        let h = p.health.entry(protocol.to_string()).or_default();
        if let ProgramState::Stopped { why, secs } = &state {
            h.stops += 1;
            h.last = Some((now, why.clone()));
            h.again_ms = now + secs * 1000;
        }
        h.state = Some(state);
    });
    show(ui);
}

/// The page's rows, as things are now.
pub fn show(ui: &AppWindow) {
    let s = st(ui);
    let accounts = backend::account_protocols();
    let count = |p: &str| accounts.iter().filter(|a| **a == p).count();
    let new: Vec<PlatformEntry> = PAGE.with(|page| {
        let page = page.borrow();
        let mut v: Vec<PlatformEntry> = backend::platforms()
            .into_iter()
            .map(|(id, version, caps, apart)| {
                let shares = backend::shares(id);
                let on = !page.off.contains(id);
                let health = page.health.get(id).cloned().unwrap_or_default();
                let log = if page.log.as_deref() == Some(id) { Some(log_text(id)) } else { None };
                row(id, version, &caps, apart, on, count(id), &shares, &health, log)
            })
            .collect();
        v.sort_by_key(|r| r.part);
        v.extend(backend::unusable().iter().map(|(dir, why)| PlatformEntry {
            name: dir.file_name().unwrap_or_default().to_string_lossy().as_ref().into(),
            broken: true,
            state: "Can't be used".into(),
            tone: 3,
            problem: format!("{}: {why}", dir.join("plugin.toml").display()).into(),
            ..Default::default()
        }));
        v
    });
    let off: Vec<String> = new.iter().filter(|p| !p.on && !p.broken).map(|p| p.name.to_string()).collect();
    s.set_platforms_off(off.join(", ").into());
    // row by row: a switch that was clicked keeps gliding
    let rows = PAGE.with(|p| p.borrow().rows.clone());
    if rows.row_count() == new.len() {
        for (i, r) in new.into_iter().enumerate() {
            if rows.row_data(i).as_ref() != Some(&r) {
                rows.set_row_data(i, r);
            }
        }
    } else {
        rows.set_vec(new);
        s.set_platforms(ModelRc::from(rows));
    }
}

#[allow(clippy::too_many_arguments)]
fn row(id: &str, version: &str, caps: &Capabilities, apart: bool, on: bool, accounts: usize, shares: &Shares, h: &Health, log: Option<String>) -> PlatformEntry {
    let mut about = vec![if version.is_empty() { "Part of Zeux".to_string() } else { format!("Version {version}") }];
    if let Some(of) = &shares.part_of {
        about.push(if of.is_empty() { "no platform needs it".into() } else { format!("shared by {}", of.join(", ")) });
    } else if on {
        about.push(match accounts {
            0 => "no accounts".into(),
            1 => "1 account".into(),
            n => format!("{n} accounts"),
        });
    }
    if !apart {
        about.push("runs inside Zeux, so a crash there closes it".into());
    }
    let (state, tone) = match &h.state {
        _ if !on => ("Off", 0),
        _ if shares.missing.is_some() => ("Can't be used", 3),
        Some(ProgramState::Stopped { .. }) => ("Restarting", 2),
        Some(ProgramState::Failed { .. }) => ("Can't start", 3),
        Some(ProgramState::Running) => ("Running", 1),
        None if !apart && accounts > 0 => ("Running", 1),
        _ => ("Not in use", 0),
    };
    let problem = match (&h.state, &h.last, shares.missing) {
        _ if !on => String::new(),
        (.., Some(part)) => format!("It needs the plugin “{part}” too, which isn't in the plugins folder"),
        (Some(ProgramState::Failed { why }), ..) => why.clone(),
        (Some(ProgramState::Stopped { why, .. }), ..) => format!("It stopped ({why}); starting it again at {}", time::clock(h.again_ms)),
        (_, Some((at, why)), _) => {
            let times = if h.stops == 1 { "Stopped once".into() } else { format!("Stopped {} times", h.stops) };
            format!("{times} since Zeux started, last at {} ({why})", time::clock(*at))
        }
        _ => String::new(),
    };
    PlatformEntry {
        id: id.into(),
        name: caps.name.as_str().into(),
        about: about.join(" · ").into(),
        abilities: if shares.part_of.is_some() { String::new() } else { abilities(caps) }.into(),
        state: state.into(),
        tone,
        problem: problem.into(),
        on,
        apart,
        part: shares.part_of.is_some(),
        broken: false,
        log_open: log.is_some(),
        log: log.unwrap_or_default().into(),
    }
}

/// What a platform can do in Zeux, for the user.
fn abilities(c: &Capabilities) -> String {
    let files = match c.uploads {
        Uploads::None => "",
        Uploads::Pictures => "pictures",
        Uploads::Any => "files",
    };
    let all = [
        (c.reactions, "reactions"),
        (c.replies, "replies"),
        (c.edits, "edits"),
        (c.redactions, "deleting"),
        (c.threads, "threads"),
        (c.pins, "pins"),
        (c.search, "search"),
        (!files.is_empty(), files),
        (c.voice_messages, "voice messages"),
        (c.voice, "voice"),
        (c.e2ee, "end-to-end encryption"),
    ];
    let mut v: Vec<&str> = all.iter().filter(|a| a.0).map(|a| a.1).collect();
    if v.is_empty() && !c.read_only {
        return "Text messages".into();
    }
    v.insert(0, if c.read_only { "Messages (only to read)" } else { "Messages" });
    v.join(", ")
}

/// A platform's switch.
pub fn power(app: &mut App, ui: &AppWindow, protocol: &str, on: bool) {
    PAGE.with(|p| {
        let off = &mut p.borrow_mut().off;
        if on { off.remove(protocol) } else { off.insert(protocol.to_string()) }
    });
    app.x.prefs.platforms_off = off_list();
    backend::platform_power(app, ui, protocol, on);
    crate::features::save_soon(ui);
    show(ui);
}

/// Where a new plugin would be seen, Settings → Plugins or Add account, was opened or come back
/// to: looks for one, a moment later (this may come from the middle of drawing that page).
pub fn look() {
    slint::Timer::single_shot(std::time::Duration::ZERO, || crate::with_app(backend::find_new_plugins));
}

pub fn restart(protocol: &str) {
    backend::platform_change(protocol, PlatformChange::Restart);
}

/// Opens a platform's log, or closes it.
pub fn log(ui: &AppWindow, protocol: &str) {
    PAGE.with(|p| {
        let log = &mut p.borrow_mut().log;
        *log = if log.as_deref() == Some(protocol) { None } else { Some(protocol.to_string()) };
    });
    show(ui);
}

/// How much of a log is shown: its end.
const LINES: usize = 40;
const BYTES: u64 = 64 * 1024;

fn log_text(protocol: &str) -> String {
    let Some(data) = crate::prefs::config_dir() else { return String::new() };
    let now = process::log_path(&data, protocol);
    let before = tail(&now.with_extension("old.log"));
    let now = tail(&now);
    match (before.is_empty(), now.is_empty()) {
        (true, true) => "It hasn't said anything.".into(),
        (true, false) => now,
        (false, _) => format!("Before its last start:\n{before}\n\nSince then:\n{}", if now.is_empty() { "nothing" } else { &now }),
    }
}

/// A file's last lines, without terminal colours. "": there's nothing, or no file.
fn tail(path: &Path) -> String {
    use std::io::{Read, Seek, SeekFrom};
    let read = || -> std::io::Result<(Vec<u8>, bool)> {
        let mut f = std::fs::File::open(path)?;
        let from = f.metadata()?.len().saturating_sub(BYTES);
        f.seek(SeekFrom::Start(from))?;
        let mut v = Vec::new();
        f.take(BYTES).read_to_end(&mut v)?;
        Ok((v, from > 0))
    };
    let Ok((bytes, cut)) = read() else { return String::new() };
    let text = plain(&String::from_utf8_lossy(&bytes));
    // (cut in the middle of a line)
    let lines: Vec<&str> = text.trim_end().lines().skip(cut as usize).collect();
    lines[lines.len().saturating_sub(LINES)..].join("\n")
}

/// Without escape sequences (`ESC [ … letter`) and other control characters.
fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut it = text.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\u{1b}' {
            if it.next_if_eq(&'[').is_some() {
                while it.next().is_some_and(|c| !('@'..='~').contains(&c)) {}
            }
        } else if !c.is_control() || c == '\n' || c == '\t' {
            out.push(c);
        }
    }
    out
}

/// Zeux's folder of plugins, or of logs, in the file manager.
pub fn open_folder(logs: bool) {
    let Some(data) = crate::prefs::config_dir() else { return };
    let dir = if logs { data.join("logs") } else { zeux_core::manifest::plugins_dir(&data) };
    let _ = std::fs::create_dir_all(&dir);
    backend::shell_open(&dir.to_string_lossy());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_says_how_it_is() {
        let caps = Capabilities { name: "IRC".into(), replies: true, uploads: Uploads::Pictures, ..Default::default() };
        let of = |apart, on, accounts, h: &Health| {
            let r = row("irc", "0.1.0", &caps, apart, on, accounts, &Shares::default(), h, None);
            (r.state.to_string(), r.tone, r.problem.to_string())
        };
        let mut h = Health::default();
        assert_eq!(of(true, true, 0, &h).0, "Not in use");
        assert_eq!(of(false, true, 1, &h).0, "Running");
        assert_eq!(row("irc", "0.1.0", &caps, true, true, 1, &Shares::default(), &h, None).about.as_str(), "Version 0.1.0 · 1 account");
        assert_eq!(abilities(&caps), "Messages, replies, pictures");
        assert_eq!(abilities(&Capabilities::default()), "Text messages");
        assert_eq!(abilities(&Capabilities { read_only: true, threads: true, ..Default::default() }), "Messages (only to read), threads");
        h.state = Some(ProgramState::Stopped { why: "signal: 6".into(), secs: 1 });
        h.stops = 1;
        h.last = Some((1000, "signal: 6".into()));
        let (state, tone, problem) = of(true, true, 1, &h);
        assert_eq!((state.as_str(), tone), ("Restarting", 2));
        assert!(problem.contains("signal: 6") && problem.contains("again at"), "{problem}");
        // back: it still says that it happened
        h.state = Some(ProgramState::Running);
        let (state, _, problem) = of(true, true, 1, &h);
        assert!(state == "Running" && problem.starts_with("Stopped once"), "{problem}");
        // off: nothing is wrong with it
        assert_eq!(of(true, false, 0, &h), ("Off".into(), 0, String::new()));
        h.state = Some(ProgramState::Failed { why: "no such file".into() });
        assert_eq!(of(true, true, 1, &h), ("Can't start".into(), 3, "no such file".into()));
    }

    #[test]
    fn what_plugins_share_has_a_row_too() {
        let of = |shares: Shares, h: &Health| row("web", "0.1.0", &Capabilities { name: "Browser".into(), ..Default::default() }, true, true, 0, &shares, h, None);
        let mut h = Health::default();
        let r = of(Shares { part_of: Some(vec!["Discord (web)"]), missing: None }, &h);
        assert!(r.part && r.about == "Version 0.1.0 · shared by Discord (web)" && r.abilities.is_empty() && r.state == "Not in use", "{r:?}");
        // one that has all it needs but the browser
        h.state = Some(ProgramState::Running);
        let r = of(Shares { part_of: None, missing: Some("web") }, &h);
        assert!(!r.part && r.state == "Can't be used" && r.tone == 3 && r.problem.contains("“web”"), "{r:?}");
    }

    #[test]
    fn a_logs_end() {
        let p = std::env::temp_dir().join(format!("zeux-log-test-{}.log", std::process::id()));
        assert_eq!(tail(&p), "");
        std::fs::write(&p, "\u{1b}[31mred\u{1b}[0m\r\nplain\n").unwrap();
        assert_eq!(tail(&p), "red\nplain");
        let many: String = (0..20_000).map(|i| format!("line {i}\n")).collect();
        std::fs::write(&p, many).unwrap();
        let t = tail(&p);
        assert_eq!(t.lines().count(), LINES);
        assert!(t.starts_with("line 19960") && t.ends_with("line 19999"), "{t}");
        let _ = std::fs::remove_file(&p);
    }
}
