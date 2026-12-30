//! Zeux brings itself up to date from its releases on GitHub (Settings → About).
//!
//! It looks right after the start and every few hours, and a dialog offers a newer release. "Update"
//! does the rest: its files are fetched, checked against the release's SHA-256, unpacked beside
//! Zeux, and put in place as Zeux closes (what runs is renamed, which Windows allows, and deleted
//! at the next start); then the new one opens. If a file can't be put in place, all of them go
//! back to what they were. Settings → About can also have it done in the background: then it's
//! fetched without asking, and put in place as Zeux closes, or else at its next start.
//!
//! Only files the release has are touched: your own themes, plugins and settings stay. The
//! browser plugins (`zeux-web-…`) come along when they're installed. A Zeux built from source
//! doesn't look by itself, and one in a folder it can't write to only says there is a new one.
//!
//! `ZEUX_UPDATE_API=http://127.0.0.1:…`: another server's list of releases, to try it out.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime};
use zeux_cloud::release::{self, File, Release};

#[cfg(windows)]
const SYSTEM: (&str, &str, &str, &str) = ("Windows", "zeux-windows-x86_64.zip", "zeux-web-windows-x86_64.zip", "zeux-windows");
#[cfg(not(windows))]
const SYSTEM: (&str, &str, &str, &str) = ("Linux", "zeux-linux-x86_64.tar.gz", "zeux-web-linux-x86_64.tar.gz", "zeux-linux");
const MAIN: &str = if cfg!(windows) { "zeux.exe" } else { "zeux" };

/// After the start, and between two looks.
const FIRST: Duration = Duration::from_secs(2);
const AGAIN: Duration = Duration::from_secs(6 * 3600);
/// A release just made has no files yet: GitHub builds them.
const BUILDING: Duration = Duration::from_secs(20 * 60);

/// This Zeux's program, as it was at the start (once it's replaced, the system says otherwise).
static EXE: OnceLock<PathBuf> = OnceLock::new();
/// Zeux starts again once it has closed.
static RESTART: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

thread_local! {
    static TIMER: slint::Timer = slint::Timer::default();
    /// The release there is, while it isn't here yet.
    static FOUND: RefCell<Option<Release>> = const { RefCell::new(None) };
    /// The version the dialog came up for: not again until the next start.
    static OFFERED: RefCell<String> = const { RefCell::new(String::new()) };
}

/// When this one was built for a release (0: it was built from source).
fn released() -> u64 {
    env!("ZEUX_RELEASED").parse().unwrap_or(0)
}

fn api() -> Option<String> {
    std::env::var("ZEUX_UPDATE_API").ok().filter(|a| !a.is_empty())
}

/// It looks by itself: built for a release, and not told not to.
fn by_itself(s: &crate::AppState) -> bool {
    s.get_updates() != "off" && !crate::DEMO && (released() > 0 || api().is_some())
}

/// The newest release, when it's newer than this Zeux: a later version, or the same one put out
/// anew after this was built.
fn newer(all: &[Release], version: &str, built: u64) -> Option<Release> {
    let r = all.first()?;
    let anew = built > 0 && r.version == version && r.published > built;
    (anew || release::after(&r.version, version)).then(|| r.clone())
}

/// A folder's new files: the pack they come in, where that is unpacked, what of it goes where.
#[derive(Clone, Debug, PartialEq)]
struct Part {
    pack: &'static str,
    stage: PathBuf,
    from: PathBuf,
    to: PathBuf,
}

/// What there is to bring up to date: Zeux, and the browser plugins if they're installed.
fn parts(exe: &Path, config: Option<&Path>) -> Vec<Part> {
    let Some(dir) = exe.parent() else { return vec![] };
    let stage = dir.join(".update");
    let mut v = vec![Part { pack: SYSTEM.1, from: stage.join("new").join(SYSTEM.3), stage, to: dir.to_path_buf() }];
    if let Some(plugins) = config.map(|c| c.join("plugins")).filter(|p| p.join("web").join("plugin.toml").is_file()) {
        let stage = config.unwrap_or(dir).join(".update");
        v.push(Part { pack: SYSTEM.2, from: stage.join("new"), stage, to: plugins });
    }
    v
}

fn here() -> Vec<Part> {
    EXE.get().map(|e| parts(e, crate::prefs::config_dir().as_deref())).unwrap_or_default()
}

/// The mark on a stage that is whole: all its files are there, checked. It says which release.
const READY: &str = "ready";
const FAILED: &str = "failed";
/// Files put out of the way, to delete at the next start.
const OLD: &str = "update-old.txt";

/// The version that waits to be put in place.
fn staged(parts: &[Part]) -> Option<(String, u64)> {
    let first = std::fs::read_to_string(parts.first()?.stage.join(READY)).ok()?;
    let whole = parts.iter().all(|p| std::fs::read_to_string(p.stage.join(READY)).is_ok_and(|t| t == first));
    let (v, at) = first.split_once(' ')?;
    whole.then(|| Some((v.to_string(), at.parse().ok()?)))?
}

fn clear(parts: &[Part]) {
    for p in parts {
        let _ = std::fs::remove_dir_all(&p.stage);
    }
}

/// It isn't what runs already.
fn is_new((v, at): &(String, u64)) -> bool {
    release::after(v, env!("ZEUX_VERSION")) || (released() > 0 && v == env!("ZEUX_VERSION") && *at > released())
}

/// Before anything else: a new version that still waits (Zeux didn't get to close by itself: the
/// computer was turned off) is put in place and opened. True: this one is to end.
pub fn at_start() -> bool {
    if crate::DEMO {
        return false;
    }
    if let Ok(e) = std::env::current_exe() {
        let _ = EXE.set(e);
    }
    let parts = here();
    // (once: never one that opens the next without end)
    let again = std::env::var_os(UPDATED).is_some() || parts.first().is_none_or(|p| p.stage.join(FAILED).exists());
    if again || !staged(&parts).is_some_and(|s| is_new(&s)) {
        return false;
    }
    RESTART.store(true, std::sync::atomic::Ordering::SeqCst);
    finish();
    true
}

/// In what an update opens.
const UPDATED: &str = "ZEUX_UPDATED";

/// At the start: what an update left is cleared away, and it looks for a new one a moment later.
pub fn start(ui: &crate::AppWindow) {
    if crate::DEMO {
        return;
    }
    let parts = here();
    let s = crate::st(ui);
    s.set_update_source(released() == 0);
    if let Some(p) = parts.first() {
        if let Ok(why) = std::fs::read_to_string(p.stage.join(FAILED)) {
            clear(&parts);
            show(ui, "failed", "", &format!("The new version couldn't be put in place: {why}"));
        }
    }
    match staged(&parts) {
        Some(s) if is_new(&s) => ready(ui, &s.0),
        _ => clear(&parts),
    }
    // (what ran before may take a moment to end)
    slint::Timer::single_shot(Duration::from_secs(15), sweep);
    slint::Timer::single_shot(FIRST, || {
        let ui = crate::ui();
        if by_itself(&crate::st(&ui)) && crate::st(&ui).get_update_state() != "ready" {
            check();
        } else {
            again(AGAIN);
        }
    });
}

/// Looks again after `t`, if it's to look by itself.
fn again(t: Duration) {
    TIMER.with(|x| {
        x.stop();
        x.start(slint::TimerMode::SingleShot, t, || {
            let ui = crate::ui();
            let s = crate::st(&ui);
            let busy = matches!(s.get_update_state().as_str(), "ready" | "getting" | "checking");
            if by_itself(&s) && !busy { check() } else { again(AGAIN) }
        });
    });
}

fn show(ui: &crate::AppWindow, state: &str, version: &str, note: &str) {
    let s = crate::st(ui);
    s.set_update_state(state.into());
    s.set_update_version(version.into());
    s.set_update_note(note.into());
}

/// Back on the UI's thread, with the window.
fn on_ui(f: impl FnOnce(&crate::AppWindow) + Send + 'static) {
    let _ = slint::invoke_from_event_loop(move || f(&crate::ui()));
}

/// Asks GitHub whether there's a newer one ("Check now" too).
pub fn check() {
    let ui = crate::ui();
    if matches!(crate::st(&ui).get_update_state().as_str(), "checking" | "getting" | "ready") {
        return;
    }
    show(&ui, "checking", "", "");
    release::list(api(), |res| on_ui(move |ui| found(ui, res)));
}

fn found(ui: &crate::AppWindow, res: Result<Vec<Release>, String>) {
    again(AGAIN);
    let r = match res {
        Ok(all) => newer(&all, env!("ZEUX_VERSION"), released()),
        Err(e) => return show(ui, "failed", "", &format!("{e}.")),
    };
    let Some(r) = r else { return show(ui, "newest", "", "") };
    crate::st(ui).set_update_page(r.page.as_str().into());
    let parts = here();
    if !can_write(&parts) {
        return show(ui, "manual", &r.version, "Zeux can't change the folder it's in, so get this one the way you got Zeux.");
    }
    if parts.iter().any(|p| r.file(p.pack).is_none()) {
        again(BUILDING);
        return show(ui, "building", &r.version, &format!("Its files for {} aren't there yet: they're being built.", SYSTEM.0));
    }
    show(ui, "found", &r.version, "");
    if crate::st(ui).get_updates() == "background" {
        FOUND.with(|f| f.replace(Some(r)));
        return fetch();
    }
    if OFFERED.with(|o| o.replace(r.version.clone())) != r.version {
        crate::st(ui).set_show_update(true);
    }
    FOUND.with(|f| f.replace(Some(r)));
}

/// Zeux is in a folder of its own that it can write to (not a program the system's packages put
/// among others).
fn can_write(parts: &[Part]) -> bool {
    let Some(p) = parts.first() else { return false };
    let own = if cfg!(windows) { p.to.join("zeux_ui.dll").is_file() } else { p.to.join("themes").is_dir() };
    own && parts.iter().all(|p| {
        let _ = std::fs::remove_dir_all(&p.stage);
        std::fs::create_dir_all(&p.stage).is_ok()
    })
}

/// "Update": fetches the release that was found, one pack after another, unpacks them, and opens
/// Zeux again as that one (or, with the dialog put away meanwhile, leaves it for the next start).
pub fn get() {
    crate::st(&crate::ui()).set_show_update(true);
    fetch();
}

fn fetch() {
    let Some(r) = FOUND.with(|f| f.borrow().clone()) else { return };
    let ui = crate::ui();
    if matches!(crate::st(&ui).get_update_state().as_str(), "getting" | "ready") {
        return;
    }
    let parts = here();
    let files: Vec<File> = parts.iter().filter_map(|p| r.file(p.pack).cloned()).collect();
    if files.len() != parts.len() {
        return;
    }
    show(&ui, "getting", &r.version, "");
    crate::st(&ui).set_update_part(0.0);
    let total = files.iter().map(|f| f.size).sum::<u64>().max(1);
    crate::st(&ui).set_update_size(zeux_core::media::size_text(total).into());
    next(r, parts, files, 0, 0, total);
}

fn next(r: Release, parts: Vec<Part>, files: Vec<File>, i: usize, before: u64, total: u64) {
    if i == parts.len() {
        // (off the UI's thread: it's a lot of files)
        std::thread::spawn(move || {
            let res = parts.iter().try_for_each(|p| unpack(p, &r));
            if res.is_err() {
                clear(&parts);
            }
            on_ui(move |ui| match res {
                Ok(()) => {
                    ready(ui, &r.version);
                    if crate::st(ui).get_show_update() {
                        return restart(ui);
                    }
                    crate::backend::toast(ui, &format!("Zeux {} is ready: it's there the next time Zeux starts", r.version));
                }
                Err(e) => show(ui, "failed", &r.version, &format!("{e}.")),
            });
        });
        return;
    }
    let (file, path) = (files[i].clone(), parts[i].stage.join(parts[i].pack));
    let size = file.size;
    let so_far = move |n: u64| on_ui(move |ui| crate::st(ui).set_update_part((before + n) as f32 / total as f32));
    release::fetch(file, api(), path, so_far, move |res| {
        on_ui(move |ui| match res {
            Ok(()) => next(r, parts, files, i + 1, before + size, total),
            Err(e) => {
                clear(&parts);
                show(ui, "failed", &r.version, &format!("{e}."));
            }
        })
    });
}

/// Unpacks a pack that came (with the system's `tar`: Windows has one, and it reads .zip too),
/// and marks it whole.
fn unpack(p: &Part, r: &Release) -> Result<(), String> {
    let new = p.stage.join("new");
    std::fs::create_dir_all(&new).map_err(|e| e.to_string())?;
    let tar = if cfg!(windows) { PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into())).join("System32\\tar.exe") } else { "tar".into() };
    let mut c = std::process::Command::new(tar);
    // (names without a folder: they go over whatever letters the folder's name has)
    c.current_dir(&p.stage).args(["-xf", p.pack, "-C", "new"]).stdin(std::process::Stdio::null());
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000); // no console window
    let out = c.output().map_err(|e| format!("{} couldn't be unpacked: {e}", p.pack))?;
    if !out.status.success() || files_in(&p.from).is_empty() || (p.pack == SYSTEM.1 && !p.from.join(MAIN).is_file()) {
        return Err(format!("{} couldn't be unpacked: {}", p.pack, String::from_utf8_lossy(&out.stderr).lines().next().unwrap_or("it isn't what it should be")));
    }
    let _ = std::fs::remove_file(p.stage.join(p.pack));
    std::fs::write(p.stage.join(READY), format!("{} {}", r.version, r.published)).map_err(|e| e.to_string())
}

fn ready(ui: &crate::AppWindow, version: &str) {
    show(ui, "ready", version, "");
}

/// "Restart": Zeux closes, and opens again as the new one.
pub fn restart(ui: &crate::AppWindow) {
    RESTART.store(true, std::sync::atomic::Ordering::SeqCst);
    crate::st(ui).invoke_window_close();
}

/// Zeux has closed: a new version that waits is put in place.
pub fn finish() {
    let parts = here();
    if staged(&parts).is_some() {
        let old = crate::prefs::config_dir().map(|c| c.join(OLD));
        match swap(&parts, old.as_deref()) {
            Ok(()) => clear(&parts),
            Err(e) => {
                eprintln!("zeux: the new version couldn't be put in place: {e}");
                let _ = std::fs::write(parts[0].stage.join(FAILED), e);
            }
        }
    }
    if RESTART.load(std::sync::atomic::Ordering::SeqCst) {
        if let Some(e) = EXE.get() {
            if let Err(e) = std::process::Command::new(e).env(UPDATED, "1").spawn() {
                eprintln!("zeux: couldn't start again: {e}");
            }
        }
    }
}

/// Every file under `dir`, by its path in it.
fn files_in(dir: &Path) -> Vec<PathBuf> {
    let (mut out, mut todo) = (vec![], vec![PathBuf::new()]);
    while let Some(d) = todo.pop() {
        for e in std::fs::read_dir(dir.join(&d)).into_iter().flatten().flatten() {
            let at = d.join(e.file_name());
            match e.file_type() {
                Ok(t) if t.is_dir() => todo.push(at),
                Ok(_) => out.push(at),
                Err(_) => {}
            }
        }
    }
    out.sort();
    out
}

fn same(a: &Path, b: &Path) -> bool {
    let len = |p: &Path| std::fs::metadata(p).map(|m| m.len()).ok();
    len(a).is_some() && len(a) == len(b) && std::fs::read(a).ok() == std::fs::read(b).ok()
}

/// Puts the new files where they belong; what was there is renamed, and written down in `old`.
/// All of them or none: after an error everything is as it was.
fn swap(parts: &[Part], old: Option<&Path>) -> Result<(), String> {
    // (where it was, where it is now), in the order it was done
    let mut moved: Vec<(PathBuf, PathBuf)> = vec![];
    let mut out_of_way: Vec<PathBuf> = vec![];
    let res = (|| {
        for p in parts {
            for f in files_in(&p.from) {
                let (from, mut to) = (p.from.join(&f), p.to.join(&f));
                // (Zeux's own program goes by the name it was started by)
                if p.pack == SYSTEM.1 && f == Path::new(MAIN) {
                    if let Some(e) = EXE.get().filter(|e| e.parent() == Some(p.to.as_path())) {
                        to = e.clone();
                    }
                }
                if same(&from, &to) {
                    continue;
                }
                if let Some(d) = to.parent() {
                    std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
                }
                if to.symlink_metadata().is_ok() {
                    let away = free_name(&to);
                    rename(&to, &away).map_err(|e| format!("{}: {e}", to.display()))?;
                    moved.push((to.clone(), away.clone()));
                    out_of_way.push(away);
                }
                rename(&from, &to).map_err(|e| format!("{}: {e}", to.display()))?;
                moved.push((from, to));
            }
        }
        Ok(())
    })();
    if res.is_err() {
        for (was, is) in moved.iter().rev() {
            let _ = rename(is, was);
        }
    } else if let Some(old) = old {
        let mut all = std::fs::read_to_string(old).unwrap_or_default();
        for p in &out_of_way {
            all.push_str(&format!("{}\n", p.display()));
        }
        let _ = std::fs::write(old, all);
    }
    res
}

/// A virus scanner, or a program that is just ending, can hold a file for a moment.
fn rename(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut tries = 0;
    loop {
        match std::fs::rename(from, to) {
            Err(e) if cfg!(windows) && tries < 10 && matches!(e.raw_os_error(), Some(5 | 32)) => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(100));
            }
            r => return r,
        }
    }
}

fn free_name(p: &Path) -> PathBuf {
    let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    (0..).map(|i| p.with_file_name(format!("{name}.{}.old", now + i))).find(|p| !p.exists()).unwrap_or_default()
}

/// Deletes what an update put out of the way; what still runs is left for the next time.
fn sweep() {
    if let Some(list) = crate::prefs::config_dir().map(|c| c.join(OLD)) {
        sweep_list(&list);
    }
}

fn sweep_list(list: &Path) {
    let Ok(all) = std::fs::read_to_string(list) else { return };
    let left: Vec<&str> = all.lines().filter(|l| l.ends_with(".old") && std::fs::remove_file(l).is_err() && Path::new(l).exists()).collect();
    let _ = if left.is_empty() { std::fs::remove_file(list) } else { std::fs::write(list, left.join("\n") + "\n") };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(version: &str, published: u64) -> Release {
        Release { version: version.into(), published, ..Default::default() }
    }

    #[test]
    fn which_one_is_newer() {
        let all = [of("0.0.3", 300), of("0.0.2", 200)];
        assert_eq!(newer(&all, "0.0.2", 210).unwrap().version, "0.0.3");
        assert_eq!(newer(&all, "0.0.3", 310), None);
        assert_eq!(newer(&all, "0.0.4", 0), None);
        // the same version, put out anew after this was built; one built from source can't tell
        assert_eq!(newer(&all, "0.0.3", 250).unwrap().published, 300);
        assert_eq!(newer(&all, "0.0.3", 0), None);
        assert_eq!(newer(&[], "0.0.3", 1), None);
    }

    struct Dir(PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn dir(name: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("zeux-update-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }

    fn put(p: PathBuf, text: &str) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    fn text(p: PathBuf) -> String {
        std::fs::read_to_string(p).unwrap_or_default()
    }

    #[test]
    fn new_files_go_in_place_and_yours_stay() {
        let d = dir("swap");
        let (app, conf) = (d.0.join("app"), d.0.join("conf"));
        put(app.join(MAIN), "old");
        put(app.join("themes/mine.toml"), "mine");
        put(app.join("themes/dark.toml"), "same");
        put(conf.join("plugins/web/plugin.toml"), "old web");
        let parts = parts(&app.join(MAIN), Some(&conf));
        assert_eq!(parts.len(), 2);
        put(parts[0].from.join(MAIN), "new");
        put(parts[0].from.join("themes/dark.toml"), "same");
        put(parts[0].from.join("fonts/a.ttf"), "font");
        put(parts[1].from.join("web/plugin.toml"), "new web");
        // not whole until every part is marked
        put(parts[0].stage.join(READY), "0.0.3 300");
        assert_eq!(staged(&parts), None);
        put(parts[1].stage.join(READY), "0.0.3 300");
        assert_eq!(staged(&parts), Some(("0.0.3".into(), 300)));

        let list = conf.join(OLD);
        swap(&parts, Some(&list)).unwrap();
        clear(&parts);
        assert_eq!((text(app.join(MAIN)), text(app.join("fonts/a.ttf"))), ("new".into(), "font".into()));
        assert_eq!((text(app.join("themes/mine.toml")), text(app.join("themes/dark.toml"))), ("mine".into(), "same".into()));
        assert_eq!(text(conf.join("plugins/web/plugin.toml")), "new web");
        // the two that were replaced wait to be deleted, the same one wasn't touched
        assert_eq!(text(list.clone()).lines().count(), 2);
        sweep_list(&list);
        assert!(!list.exists());
        assert_eq!(files_in(&app).len(), 4);
        assert_eq!(files_in(&conf), [PathBuf::from("plugins").join("web").join("plugin.toml")]);
    }

    #[test]
    fn an_update_that_fails_leaves_everything_as_it_was() {
        let d = dir("undo");
        let app = d.0.join("app");
        put(app.join("a"), "old a");
        // a file where the new one needs a folder
        put(app.join("b"), "in the way");
        let parts = parts(&app.join(MAIN), None);
        put(parts[0].from.join("a"), "new a");
        put(parts[0].from.join("b/c"), "new c");
        assert!(swap(&parts, None).is_err());
        assert_eq!((text(app.join("a")), text(app.join("b"))), ("old a".into(), "in the way".into()));
        assert_eq!(text(parts[0].from.join("a")), "new a");
        assert_eq!(std::fs::read_dir(&app).unwrap().count(), 3);
    }

    #[test]
    fn a_pack_is_unpacked_and_marked() {
        let d = dir("unpack");
        let parts = parts(&d.0.join(MAIN), None);
        let p = &parts[0];
        put(d.0.join("src").join(SYSTEM.3).join(MAIN), "program");
        std::fs::create_dir_all(&p.stage).unwrap();
        let tar = if cfg!(windows) { "C:\\Windows\\System32\\tar.exe" } else { "tar" };
        let made = std::process::Command::new(tar).current_dir(d.0.join("src")).arg("-a").arg("-cf").arg(p.stage.join(p.pack)).arg(SYSTEM.3).status().unwrap();
        assert!(made.success());
        unpack(p, &of("0.0.3", 300)).unwrap();
        assert_eq!(text(p.from.join(MAIN)), "program");
        assert_eq!(staged(&parts), Some(("0.0.3".into(), 300)));
        // one that isn't a pack at all
        put(p.stage.join(p.pack), "not a pack");
        let _ = std::fs::remove_dir_all(p.stage.join("new"));
        assert!(unpack(p, &of("0.0.4", 400)).is_err());
    }
}
