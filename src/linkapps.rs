//! Which app a web link opens in: the system's own choice, one picked for its site (YouTube in
//! Grayjay, say), or asked about: the first time for each site, or every time. The picker is
//! Zeux's own (ui/overlays.slint `LinkAppsDialog`): Android's offers only apps the phone's
//! settings let open a site's links, and on a computer there is none.

use crate::linkcheck::domain;
use crate::{AppState, AppWindow, LinkApp, LinkRule};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::cell::RefCell;

/// An app that can open web links.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct App {
    /// Android: its activity; Linux: its desktop file's name; else the program's path.
    pub id: String,
    pub name: String,
    /// It opens any page, not only some sites'.
    pub browser: bool,
    /// Its icon's file ("": none).
    pub icon: String,
}

/// What opens a site's links: an app, or one of these two.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rule {
    pub site: String,
    pub app: String,
    pub name: String,
}

/// The system's own choice.
const SYSTEM: &str = "system";
/// Asked every time.
const ASK: &str = "ask";
/// A program picked from the files.
const FILE: &str = "file";

/// What happens to a link of a site without a rule, to begin with. A phone has apps for sites, a
/// computer mostly one browser.
pub const MODE: &str = if cfg!(target_os = "android") { "first" } else { SYSTEM };

#[derive(Default)]
struct Picking {
    /// "": only the rule is picked (in Settings), nothing opens.
    url: String,
    site: String,
    apps: Vec<App>,
}

thread_local! {
    static RULES: RefCell<Vec<Rule>> = const { RefCell::new(Vec::new()) };
    static PICKING: RefCell<Picking> = RefCell::default();
}

/// The host of a web address, without a leading `www.`; another name for a site is that site.
fn host(url: &str) -> String {
    let a = url.trim();
    let a = a.split_once("://").map_or(a, |x| x.1).split(['/', '?', '#']).next().unwrap_or("");
    let a = a.rsplit_once('@').map_or(a, |x| x.1);
    let a = a.rsplit_once(':').filter(|x| x.1.bytes().all(|b| b.is_ascii_digit())).map_or(a, |x| x.0).to_ascii_lowercase();
    let a = a.strip_prefix("www.").unwrap_or(&a);
    if a == "youtu.be" { "youtube.com" } else { a }.to_string()
}

/// The site a link belongs to, as rules are made for it: "youtube.com" for "m.youtube.com".
fn site(url: &str) -> String {
    let h = host(url);
    domain(&h).unwrap_or(h)
}

/// The rule for a link: the one for the nearest name above its host.
fn rule_of(rules: &[Rule], url: &str) -> Option<Rule> {
    let h = host(url);
    let fits = |r: &&Rule| !r.site.is_empty() && (h == r.site || h.ends_with(&format!(".{}", r.site)));
    rules.iter().filter(fits).max_by_key(|r| r.site.len()).cloned()
}

fn st(ui: &AppWindow) -> AppState<'_> {
    ui.global::<AppState>()
}

// ------------------------------------------------------------------ settings

pub fn rules() -> Vec<Rule> {
    RULES.with_borrow(Clone::clone)
}

/// The rules as saved; Settings lists them.
pub fn set_rules(ui: &AppWindow, mut all: Vec<Rule>) {
    all.retain(|r| !r.site.is_empty() && !r.app.is_empty());
    all.sort_by(|a, b| a.site.cmp(&b.site));
    all.dedup_by(|a, b| a.site == b.site);
    let rows: Vec<LinkRule> = all
        .iter()
        .map(|r| LinkRule {
            site: r.site.as_str().into(),
            app: match r.app.as_str() {
                SYSTEM => system_name().into(),
                ASK => "Asks each time".into(),
                _ => r.name.as_str().into(),
            },
        })
        .collect();
    st(ui).set_link_rules(ModelRc::new(VecModel::from(rows)));
    RULES.set(all);
}

fn keep(ui: &AppWindow, rule: Rule) {
    let mut all = rules();
    all.retain(|r| r.site != rule.site);
    all.push(rule);
    set_rules(ui, all);
    crate::features::save_soon(ui);
}

pub fn forget(ui: &AppWindow, site: &str) {
    let mut all = rules();
    all.retain(|r| r.site != site);
    set_rules(ui, all);
    crate::features::save_soon(ui);
}

fn system_name() -> &'static str {
    if cfg!(target_os = "android") { "Android's choice" } else { "Your browser" }
}

/// What was typed as a site, as one ("": it isn't).
fn typed(text: &str) -> String {
    let h = host(text);
    if h.contains('.') && !h.contains(char::is_whitespace) && !h.starts_with('.') && !h.ends_with('.') { h } else { String::new() }
}

/// Settings: an app for the site typed there. `false`: it isn't a site.
pub fn for_site(ui: &AppWindow, text: &str) -> bool {
    let site = typed(text);
    if site.is_empty() {
        crate::features::toast(ui, "Type a site first, like youtube.com");
        return false;
    }
    let apps = apps(&site, "");
    show(ui, Picking { url: String::new(), site, apps });
    true
}

// ------------------------------------------------------------------ a link

/// Opens a web link where it belongs, or asks.
pub fn open(ui: &AppWindow, url: &str) {
    let rule = rule_of(&rules(), url);
    let app = rule.as_ref().map_or("", |r| r.app.as_str());
    match app {
        SYSTEM => crate::opener::open(url),
        ASK => pick(ui, url, apps(&site(url), url)),
        "" => match st(ui).get_link_mode().as_str() {
            "always" => pick(ui, url, apps(&site(url), url)),
            "first" => {
                let apps = apps(&site(url), url);
                // (on a phone only where there is something to choose)
                if cfg!(target_os = "android") && apps.iter().all(|a| a.browser) {
                    crate::opener::open(url);
                } else {
                    pick(ui, url, apps);
                }
            }
            _ => crate::opener::open(url),
        },
        id => start(ui, id, url),
    }
}

fn start(ui: &AppWindow, id: &str, url: &str) {
    if !open_in(id, url) {
        crate::features::toast(ui, "That app isn't here any more: the link opened as usual");
        crate::opener::open(url);
    }
}

fn pick(ui: &AppWindow, url: &str, apps: Vec<App>) {
    show(ui, Picking { url: url.into(), site: site(url), apps });
}

fn show(ui: &AppWindow, p: Picking) {
    let s = st(ui);
    s.set_link_site(p.site.as_str().into());
    s.set_link_url(p.url.as_str().into());
    // (asked only the first time: it's that time)
    let asks = rule_of(&rules(), &p.url).is_some_and(|r| r.app == ASK);
    s.set_link_always(!asks && s.get_link_mode() != "always");
    PICKING.set(p);
    search(ui, "");
    s.set_link_count(s.get_link_apps().row_count() as i32);
    s.set_show_link_apps(true);
}

/// The picker's lines: the apps, then what isn't one. `setting`: a rule is picked, not where a
/// link goes now.
fn lines(apps: &[App], setting: bool) -> Vec<LinkApp> {
    let row = |id: &str, name: &str, about: &str, icon: &str| LinkApp { id: id.into(), name: name.into(), about: about.into(), icon: icon.into() };
    let mut v: Vec<LinkApp> = apps.iter().map(|a| row(&a.id, &a.name, if a.browser { "Browser" } else { "" }, &a.icon)).collect();
    if !cfg!(target_os = "android") {
        v.push(row(FILE, "Another program…", "Picked from your files", ""));
    }
    v.push(row(SYSTEM, system_name(), if cfg!(target_os = "android") { "As its settings have it" } else { "As the system has it" }, ""));
    if setting {
        v.push(row(ASK, "Ask each time", "", ""));
    }
    v
}

pub fn search(ui: &AppWindow, q: &str) {
    let q = q.trim().to_lowercase();
    let mut v = PICKING.with_borrow(|p| lines(&p.apps, p.url.is_empty()));
    v.retain(|l| q.is_empty() || l.name.to_lowercase().contains(&q));
    let s = st(ui);
    s.set_link_apps(ModelRc::new(VecModel::from(v)));
    s.set_link_index(0);
}

/// A line of the picker was picked.
pub fn picked(ui: &AppWindow, i: i32) {
    let s = st(ui);
    let Some(l) = usize::try_from(i).ok().and_then(|i| s.get_link_apps().row_data(i)) else { return };
    let (mut id, mut name) = (l.id.to_string(), l.name.to_string());
    if id == FILE {
        let Some(path) = program() else { return };
        name = std::path::Path::new(&path).file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        id = path;
    }
    s.set_show_link_apps(false);
    let p = PICKING.take();
    if p.url.is_empty() || s.get_link_always() {
        keep(ui, Rule { site: p.site, app: id.clone(), name });
    }
    match (p.url.as_str(), id.as_str()) {
        ("", _) => {}
        (url, SYSTEM) => crate::opener::open(url),
        (url, id) => start(ui, id, url),
    }
}

#[cfg(target_os = "android")]
fn program() -> Option<String> {
    None
}

#[cfg(not(target_os = "android"))]
fn program() -> Option<String> {
    let d = rfd::FileDialog::new().set_title("A program that opens links");
    #[cfg(windows)]
    let d = d.add_filter("Programs", &["exe", "bat", "cmd"]);
    d.pick_file().map(|p| p.display().to_string())
}

/// An icon by its file, kept once read.
pub fn icon(path: &str) -> slint::Image {
    thread_local! {
        static ICONS: RefCell<std::collections::HashMap<String, slint::Image>> = RefCell::default();
    }
    if path.is_empty() {
        return Default::default();
    }
    ICONS.with_borrow_mut(|m| m.entry(path.into()).or_insert_with(|| slint::Image::load_from_path(std::path::Path::new(path)).unwrap_or_default()).clone())
}

// ------------------------------------------------------------------ the apps there are

/// The apps for a site's links, those for only some sites first. (A phone knows by the address
/// which; without one, a few a site's pages may have.)
#[cfg(target_os = "android")]
fn apps(site: &str, url: &str) -> Vec<App> {
    let some = ["", "watch?v=a", "a", "a/b", "@a", "user/a"].map(|p| format!("https://{site}/{p}\nhttps://www.{site}/{p}")).join("\n");
    let all = crate::android::link_apps(if url.is_empty() { &some } else { url });
    let mut v: Vec<App> = all
        .lines()
        .filter_map(|l| {
            let mut w = l.split('\t');
            Some(App { id: w.next()?.into(), name: w.next()?.into(), browser: w.next()? == "browser", icon: w.next()?.into() })
        })
        .collect();
    v.sort_by_key(|a| (a.browser, a.name.to_lowercase()));
    v
}

#[cfg(target_os = "android")]
fn open_in(id: &str, url: &str) -> bool {
    crate::android::open_in(id, url)
}

/// Every program that takes an address, the browsers first: which sites one is for, it doesn't say.
#[cfg(all(unix, not(any(target_os = "macos", target_os = "android"))))]
fn apps(_site: &str, _url: &str) -> Vec<App> {
    let mut v: Vec<App> = crate::opener::desktop_files().into_iter().filter_map(|(id, text)| desktop_app(&id, &text)).collect();
    v.sort_by_key(|a| (!a.browser, a.name.to_lowercase()));
    for a in &mut v {
        a.icon = crate::opener::icon_file(&a.icon).unwrap_or_default();
    }
    v
}

/// An app, if this desktop file is of one that takes web addresses. (Its icon still by name.)
#[cfg(all(unix, not(any(target_os = "macos", target_os = "android"))))]
fn desktop_app(id: &str, text: &str) -> Option<App> {
    let get = |k: &str| crate::browser::entry(text, k).unwrap_or_default();
    let takes = crate::browser::words(get("Exec"), true).iter().any(|w| w == "%u" || w == "%U");
    if !takes || get("NoDisplay") == "true" || get("Hidden") == "true" || get("Name").is_empty() {
        return None;
    }
    let browser = get("MimeType").split(';').any(|m| m == "x-scheme-handler/https");
    Some(App { id: id.into(), name: get("Name").into(), browser, icon: get("Icon").into() })
}

#[cfg(all(unix, not(any(target_os = "macos", target_os = "android"))))]
fn open_in(id: &str, url: &str) -> bool {
    let cmd = match id.strip_suffix(".desktop") {
        Some(_) => crate::opener::desktop_file(id).and_then(|t| crate::opener::app_command(&t, url)),
        None => std::path::Path::new(id).is_file().then(|| vec![id.to_string(), url.to_string()]),
    };
    cmd.is_some_and(|c| crate::opener::start(&c))
}

/// (Windows and macOS don't list what takes an address: a program is picked from the files, and
/// those picked before are here.)
#[cfg(any(windows, target_os = "macos"))]
fn apps(_site: &str, _url: &str) -> Vec<App> {
    let mut v: Vec<App> = rules().into_iter().filter(|r| r.app != SYSTEM && r.app != ASK).map(|r| App { id: r.app, name: r.name, ..Default::default() }).collect();
    v.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
    v.dedup_by(|a, b| a.id == b.id);
    v
}

#[cfg(windows)]
fn open_in(id: &str, url: &str) -> bool {
    std::process::Command::new(id).arg(url).spawn().is_ok()
}

#[cfg(target_os = "macos")]
fn open_in(id: &str, url: &str) -> bool {
    std::path::Path::new(id).exists() && std::process::Command::new("open").args(["-a", id, url]).spawn().is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_links_site() {
        assert_eq!(site("https://www.youtube.com/watch?v=1"), "youtube.com");
        assert_eq!(site("https://m.youtube.com:443/x"), "youtube.com");
        assert_eq!(site("https://youtu.be/abc"), "youtube.com");
        assert_eq!(site("http://192.168.1.2:8080/x"), "192.168.1.2");
        // (what is before the @ is no host)
        assert_eq!(site("https://youtube.com@evil.org/x"), "evil.org");
    }

    #[test]
    fn the_nearest_rule() {
        let r = |site: &str, app: &str| Rule { site: site.into(), app: app.into(), name: String::new() };
        let all = [r("youtube.com", "a"), r("music.youtube.com", "b"), r("tv", "c")];
        let of = |u: &str| rule_of(&all, u).map(|r| r.app);
        assert_eq!(of("https://youtu.be/1").as_deref(), Some("a"));
        assert_eq!(of("https://music.youtube.com/1").as_deref(), Some("b"));
        assert_eq!(of("https://notyoutube.com/1"), None);
        assert_eq!(of("https://youtube.com.evil.org/"), None);
    }

    #[test]
    fn a_typed_site() {
        assert_eq!(typed(" https://www.Twitch.tv/x "), "twitch.tv");
        assert!(typed("youtube").is_empty() && typed("").is_empty() && typed("a b.c").is_empty());
    }

    #[cfg(all(unix, not(any(target_os = "macos", target_os = "android"))))]
    #[test]
    fn programs_that_take_an_address() {
        let of = |t: &str| desktop_app("x.desktop", &format!("[Desktop Entry]\nName=X\n{t}"));
        assert!(of("Exec=firefox %u\nMimeType=text/html;x-scheme-handler/https;\n").unwrap().browser);
        assert!(!of("Exec=mpv --player-operation-mode=pseudo-gui -- %U\n").unwrap().browser);
        assert!(of("Exec=gimp %F\n").is_none() && of("Exec=mpv %U\nNoDisplay=true\n").is_none());
        let cmd = crate::opener::app_command("[Desktop Entry]\nExec=env A=1 mpv -- %U\n", "https://a.org/x y").unwrap();
        assert_eq!(cmd, ["env", "A=1", "mpv", "--", "https://a.org/x y"]);
    }
}
