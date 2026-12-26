//! `--probe <url> <seconds> [--show] [--share] [--keep name] [--get url] [--switch name[=value]]…`: opens one
//! page with a throwaway profile and says what it got, to see whether a site works in the hidden
//! browser and what it takes. Addresses are said without what's after `?`, which can hold secrets.
//!
//! - `--own`: in the kind of window that is the user's own, as in a call.
//! - `--share`: as in a call in which the user shares the screen: what the page asks the browser for
//!   in the first 30 seconds, it gets once.
//! - `--press`: after half the time, what this finds in the page is pressed (with the keyboard).
//! - `--get`: fetches a file too, as a chat's pictures are.
//! - `--keep`: the profile stays (in the system's temporary folder, under that name) for the next
//!   probe with it, which says whether what the page saved is still there.

use std::path::PathBuf;
use std::time::Duration;

use zeux_core::web::{Seen, host_of};

use crate::engine::{self, Options, Page, Started};

pub struct Probe {
    url: String,
    seconds: u64,
    show: bool,
    own: bool,
    share: bool,
    press: Option<String>,
    keep: Option<String>,
    get: Option<String>,
    switches: Vec<(String, String)>,
}

pub fn asked(args: &[String]) -> Option<Probe> {
    let at = args.iter().position(|a| a == "--probe")?;
    let mut p = Probe { url: args.get(at + 1)?.clone(), seconds: args.get(at + 2).and_then(|s| s.parse().ok()).unwrap_or(20), show: false, own: false, share: false, press: None, keep: None, get: None, switches: Vec::new() };
    let mut rest = args[at + 1..].iter();
    while let Some(a) = rest.next() {
        match a.as_str() {
            "--show" => p.show = true,
            "--own" => (p.show, p.own) = (true, true),
            "--share" => p.share = true,
            "--press" => p.press = rest.next().cloned(),
            // (a name, not a path: never a real account's profile)
            "--keep" => p.keep = rest.next().filter(|n| n.bytes().all(|b| b.is_ascii_alphanumeric())).cloned(),
            "--get" => p.get = rest.next().cloned(),
            "--switch" => {
                if let Some(s) = rest.next() {
                    let (n, v) = s.split_once('=').unwrap_or((s, ""));
                    p.switches.push((n.into(), v.into()));
                }
            }
            _ => {}
        }
    }
    Some(p)
}

fn plain(url: &str) -> &str {
    url.split(['?', '#']).next().unwrap_or(url)
}

pub fn run(p: Probe, s: &Started) -> i32 {
    let root: PathBuf = std::env::temp_dir().join(format!("zeux-web-probe-{}", p.keep.clone().unwrap_or_else(|| std::process::id().to_string())));
    let keep = p.keep.is_some();
    let mut switches: Vec<_> = engine::SWITCHES.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
    switches.extend(p.switches.clone());
    let profile = root.join("page");
    let r = engine::run(s, &root, switches, move || {
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("a runtime");
            rt.block_on(watch(p, profile));
            engine::quit();
        });
    });
    // (its processes let go of the files a moment later)
    for _ in 0..if keep { 0 } else { 20 } {
        if std::fs::remove_dir_all(&root).is_ok() || !root.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    if let Err(e) = r {
        eprintln!("{e}");
        return 1;
    }
    0
}

async fn watch(p: Probe, profile: PathBuf) {
    let hosts = host_of(&p.url).map(str::to_string).into_iter().collect();
    let (page, mut seen) = Page::open(Options { profile, url: p.url.clone(), shown: p.show, own: p.own, hosts, title: "Zeux".into() });
    let t0 = tokio::time::Instant::now();
    let until = t0 + Duration::from_secs(p.seconds);
    if let Some(what) = p.press.clone() {
        let (reach, half) = (page.reach(), Duration::from_secs(p.seconds) / 2);
        tokio::spawn(async move {
            tokio::time::sleep(half).await;
            let there = reach.run(&format!("(() => {{ const e = document.querySelector({}); e?.focus(); return !!e }})()", serde_json::json!(what))).await;
            println!("pressed {what}: {there:?} {:?}", reach.press("Enter").await);
        });
    }
    let mut answers = std::collections::BTreeMap::<u16, usize>::new();
    while let Ok(Some(s)) = tokio::time::timeout_at(until, seen.recv()).await {
        let at = t0.elapsed().as_secs_f32();
        match s {
            Seen::Answer { url, status, .. } => {
                *answers.entry(status).or_default() += 1;
                if status >= 400 || url.contains("/api/") {
                    println!("{at:5.1} s  {status} {}", plain(&url));
                }
            }
            Seen::Address(u) => {
                if p.own || p.share {
                    page.call(true);
                }
                if p.share {
                    page.share();
                }
                println!("{at:5.1} s  at {}", plain(&u));
            }
            Seen::Title(t) => println!("{at:5.1} s  title {t:?}"),
            Seen::Socket { url, .. } => println!("{at:5.1} s  socket {}", plain(&url)),
            Seen::Frame { data, .. } => println!("{at:5.1} s  frame of {} bytes", data.len()),
            Seen::SocketClosed { .. } => println!("{at:5.1} s  socket closed"),
            Seen::Failed { url, error } => println!("{at:5.1} s  failed {} {error}", plain(&url)),
            Seen::Crashed(e) => println!("{at:5.1} s  crashed {e}"),
            Seen::Microphone(on) => println!("{at:5.1} s  microphone {on}"),
            // (what only a plugin is told)
            Seen::NoBrowser(_) => {}
            Seen::Closed => {
                println!("{at:5.1} s  closed");
                return;
            }
        }
    }
    println!("answers by status: {answers:?}");
    match page.reach().run("JSON.stringify({ua: navigator.userAgent, hidden: document.hidden, text: document.body.innerText.slice(0, 300)})").await {
        Ok(v) => println!("page: {}", v.as_str().unwrap_or_default()),
        Err(e) => println!("page: {e}"),
    }
    if let Some(u) = &p.get {
        match page.reach().get(u.clone()).await {
            Ok(b) => println!("got {}: {} bytes, starting {:?}", plain(u), b.len(), String::from_utf8_lossy(&b[..b.len().min(8)])),
            Err(e) => println!("got {}: {e}", plain(u)),
        }
    }
    if p.keep.is_some() {
        // what an earlier probe left, then a mark for the next one
        let marks = "(() => { const k = 'zeux-probe'; let l = 'no storage'; try { l = localStorage.getItem(k) } catch {} const c = document.cookie.includes(k); try { localStorage.setItem(k, 'here') } catch {} document.cookie = k + '=1; max-age=3600; secure'; return `kept in storage: ${l}, in a cookie: ${c}` })()";
        match page.reach().run(marks).await {
            Ok(v) => println!("{}", v.as_str().unwrap_or_default()),
            Err(e) => println!("kept: {e}"),
        }
        // as after a sign-in: a moment to write it down, then the page closes
        tokio::time::sleep(Duration::from_secs(2)).await;
        drop(page);
        while !matches!(seen.recv().await, None | Some(Seen::Closed)) {}
    }
}
