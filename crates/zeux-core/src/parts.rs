//! Parts: programs that are no platform themselves, but that platforms' plugins need, one for all
//! of them (docs/PLAN.md §9.1). The hidden browser is one (§9.2, [`crate::web`]).
//!
//! A part has a manifest and a folder as any plugin does, with `part = true` in it, and a
//! platform says what it needs with `needs = ["web"]`. The two talk through Zeux
//! ([`Between`]), which passes on what they say without looking into it: neither has to find the
//! other, and nothing is open to other programs.
//!
//! A part is started when a platform first says something to it, and ended once no platform is in
//! touch with it. If it stops by itself, those that were are told so ([`Between::Gone`]), and it's
//! started again when one of them has something to say to the next one: only they know what they
//! had from it. One that hangs is noticed as a platform's program is ([`crate::process`]).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::value::RawValue;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::process::{Plugin, Pulse, pings, start};
use crate::wire::{self, Between, FromPlugin, ToPlugin};
use crate::{AccountCommand, BoxFuture, Capabilities, Connector, Ctx, Event, Events, ProgramState, Start};

/// Where a part's program finds the name of its folder.
pub const FOLDER: &str = "ZEUX_PART_DIR";

/// The folder where a part keeps its things, in Zeux's. (Put together anew: with a `/` left in it
/// on Windows, it's no folder the browser would take.)
pub fn folder(data_dir: &Path, name: &str) -> PathBuf {
    data_dir.join("parts").join(name).components().collect()
}

/// The parts there are.
#[derive(Default)]
pub struct Parts(Mutex<HashMap<String, Arc<Part>>>);

struct Part {
    name: &'static str,
    plugin: Arc<Plugin>,
    run: Mutex<Run>,
}

/// Its supervisor's mailbox, once a platform wanted something of it.
enum Run {
    Not,
    Yes(mpsc::UnboundedSender<Msg>, JoinHandle<()>),
    /// Zeux is closing.
    Over,
}

enum Msg {
    /// A platform says something; `back`: its program's stdin.
    Say { from: &'static str, back: mpsc::WeakUnboundedSender<String>, say: Between },
    /// End it: whoever needs it starts it again.
    Restart,
}

impl Parts {
    /// One more part, for the hub: it has no accounts, but is closed and restarted as a platform
    /// is. Of two with one name the first is taken.
    pub fn add(&self, plugin: Plugin) -> Box<dyn Connector> {
        let mut all = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let part = all.entry(plugin.protocol.clone()).or_insert_with(|| Arc::new(Part { name: wire::intern(&plugin.protocol), plugin: Arc::new(plugin), run: Mutex::new(Run::Not) }));
        Box::new(AsConnector(part.clone()))
    }

    fn get(&self, name: &str) -> Option<Arc<Part>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).get(name).cloned()
    }
}

impl Part {
    fn tell(&self, m: Msg, events: &Events) {
        let mut run = self.run.lock().unwrap_or_else(|e| e.into_inner());
        if let Run::Not = *run {
            let (tx, rx) = mpsc::unbounded_channel();
            let task = tokio::spawn(supervise(self.name, self.plugin.clone(), events.clone(), rx));
            *run = Run::Yes(tx, task);
        }
        if let Run::Yes(tx, _) = &*run {
            let _ = tx.send(m);
        }
    }

    fn called(&self) -> &str {
        called(self.name, &self.plugin)
    }
}

fn called<'a>(name: &'a str, plugin: &'a Plugin) -> &'a str {
    if plugin.capabilities.name.is_empty() { name } else { &plugin.capabilities.name }
}

struct AsConnector(Arc<Part>);

impl Connector for AsConnector {
    fn protocol(&self) -> &'static str {
        self.0.name
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities { name: self.0.called().into(), ..Default::default() }
    }

    fn run(&self, ctx: Ctx, _: Start, _: mpsc::UnboundedReceiver<AccountCommand>) -> BoxFuture {
        let (protocol, error) = (self.0.name, format!("{} has no accounts", self.0.called()));
        Box::pin(async move {
            ctx.send(Event::LoginFailed { protocol, error });
            ctx.forget();
        })
    }

    fn apart(&self) -> bool {
        true
    }

    fn restart(&self) {
        if let Run::Yes(tx, _) = &*self.0.run.lock().unwrap_or_else(|e| e.into_inner()) {
            let _ = tx.send(Msg::Restart);
        }
    }

    /// It has ended: that's once the platforms have, which Zeux tells to at the same time.
    fn close(&self) -> BoxFuture {
        let run = std::mem::replace(&mut *self.0.run.lock().unwrap_or_else(|e| e.into_inner()), Run::Over);
        Box::pin(async move {
            if let Run::Yes(tx, task) = run {
                drop(tx);
                let _ = task.await;
            }
        })
    }
}

/// What a run of a platform's program has with the parts it needs. Dropped, they're told that
/// it's gone.
pub(crate) struct Links<'a> {
    from: &'static str,
    needs: &'a [String],
    parts: &'a Parts,
    stdin: mpsc::WeakUnboundedSender<String>,
    events: &'a Events,
    with: Vec<Arc<Part>>,
}

impl<'a> Links<'a> {
    /// `from`: the platform, which `needs` these; `stdin`: its program's.
    pub fn new(from: &'static str, needs: &'a [String], parts: &'a Parts, stdin: &mpsc::UnboundedSender<String>, events: &'a Events) -> Self {
        // (they don't keep the pipe open: closing that is what ends the program)
        Links { from, needs, parts, stdin: stdin.downgrade(), events, with: Vec::new() }
    }

    /// The platform says something to a part.
    pub fn say(&mut self, peer: &str, say: Between) {
        let part = if self.needs.iter().any(|n| n == peer) { self.parts.get(peer) } else { None };
        let Some(part) = part else {
            // (not to a word of goodbye)
            if let Between::Said(_) = say {
                eprintln!("zeux plugin {}: it needs the plugin {peer:?}, which isn't there", self.from);
                send(&self.stdin, peer, Between::Gone(format!("the plugin “{peer}” isn't installed")));
            }
            return;
        };
        part.tell(Msg::Say { from: self.from, back: self.stdin.clone(), say }, self.events);
        if !self.with.iter().any(|p| p.name == part.name) {
            self.with.push(part);
        }
    }
}

impl Drop for Links<'_> {
    fn drop(&mut self) {
        for p in &self.with {
            p.tell(Msg::Say { from: self.from, back: self.stdin.clone(), say: Between::Gone(String::new()) }, self.events);
        }
    }
}

/// To a program's stdin, if it still runs.
fn send(stdin: &mpsc::WeakUnboundedSender<String>, peer: &str, say: Between) {
    if let (Some(to), Ok(line)) = (stdin.upgrade(), wire::encode(&ToPlugin::Peer { peer: peer.into(), say })) {
        let _ = to.send(line);
    }
}

/// The platforms a part has to do with.
#[derive(Default)]
struct Users {
    /// In touch with it, by their programs' stdin.
    here: HashMap<&'static str, mpsc::WeakUnboundedSender<String>>,
    /// Told that it's gone, and they haven't said yet that they know: until then what they say was
    /// for the one that is gone.
    unaware: HashSet<&'static str>,
}

impl Users {
    /// What is there to pass on.
    fn heard(&mut self, from: &'static str, back: mpsc::WeakUnboundedSender<String>, say: Between) -> Option<Between> {
        match say {
            Between::Said(_) if self.unaware.contains(from) => None,
            Between::Said(_) => {
                self.here.insert(from, back);
                Some(say)
            }
            Between::Gone(_) if self.unaware.remove(from) => None,
            Between::Gone(_) => self.here.remove(from).map(|_| say),
        }
    }

    /// The part is gone.
    fn lost(&mut self, part: &str, why: &str) {
        for (user, stdin) in self.here.drain() {
            // (one that is gone too says nothing any more)
            if stdin.upgrade().is_some() {
                self.unaware.insert(user);
                send(&stdin, part, Between::Gone(why.into()));
            }
        }
    }
}

/// Why it no longer runs.
enum End {
    /// By itself.
    Stopped,
    Unused,
    Asked,
    Hung(String),
}

/// Runs the part for as long as platforms need it.
async fn supervise(name: &'static str, plugin: Arc<Plugin>, events: Events, mut rx: mpsc::UnboundedReceiver<Msg>) {
    let mut users = Users::default();
    // said while it's down, for the next one to hear first
    let mut held: Vec<(&'static str, Box<RawValue>)> = Vec::new();
    let mut wait = Duration::from_secs(1);
    // it stopped by itself: not before this
    let mut not_before: Option<Instant> = None;
    let state = |state: ProgramState| events.send(Event::Platform { protocol: name, state });
    loop {
        // until a platform wants something of it, and it may
        loop {
            if not_before.is_none() && !held.is_empty() {
                break;
            }
            let m = tokio::select! {
                m = rx.recv() => m,
                _ = tokio::time::sleep_until(not_before.unwrap_or_else(Instant::now)), if not_before.is_some() => {
                    not_before = None;
                    if held.is_empty() {
                        state(ProgramState::Idle);
                    }
                    continue;
                }
            };
            match m {
                None => return,
                Some(Msg::Restart) => {
                    if not_before.take().is_some() && held.is_empty() {
                        state(ProgramState::Idle);
                    }
                }
                Some(Msg::Say { from, back, say }) => match users.heard(from, back, say) {
                    Some(Between::Said(m)) => held.push((from, m)),
                    Some(Between::Gone(_)) => held.retain(|(f, _)| *f != from),
                    None => {}
                },
            }
        }
        let mut p = match start(&plugin) {
            Ok(p) => p,
            Err(e) => {
                let why = format!("can't start {}: {e}", plugin.program.display());
                eprintln!("zeux plugin {name}: {why}");
                held.clear();
                users.lost(name, &why);
                state(ProgramState::Failed { why });
                continue;
            }
        };
        state(ProgramState::Running);
        for (from, m) in held.drain(..) {
            p.send(&ToPlugin::Peer { peer: from.into(), say: Between::Said(m) });
        }
        let mut pulse = Pulse::default();
        let mut ping = pings(plugin.ping);
        let ended = loop {
            tokio::select! {
                m = rx.recv() => match m {
                    Some(Msg::Say { from, back, say }) => {
                        if let Some(say) = users.heard(from, back, say) {
                            p.send(&ToPlugin::Peer { peer: from.into(), say });
                        }
                        if users.here.is_empty() {
                            break End::Unused;
                        }
                    }
                    Some(Msg::Restart) => break End::Asked,
                    None => break End::Unused,
                },
                _ = ping.tick() => match pulse.ask(plugin.ping) {
                    Ok(Some(n)) => p.send(&ToPlugin::Ping(n)),
                    Ok(None) => {}
                    Err(how) => break End::Hung(how),
                },
                m = p.out.recv() => match m {
                    Some(Ok(FromPlugin::Peer { peer, say })) => {
                        if let Some(stdin) = users.here.get(peer.as_str()) {
                            send(stdin, name, say);
                        }
                    }
                    Some(Ok(FromPlugin::Alive { ping, stuck })) => pulse.alive(ping, stuck),
                    // (it has no accounts to say anything of)
                    Some(Ok(_)) => {}
                    Some(Err(e)) => eprintln!("zeux plugin {name}: a line it sent: {e}"),
                    None => break End::Stopped,
                },
            }
        };
        let since = p.since;
        if matches!(ended, End::Hung(_)) || (matches!(ended, End::Asked) && pulse.missed() >= 2) {
            p.kill().await;
        }
        let exit = p.end().await;
        let why = match ended {
            End::Unused => {
                state(ProgramState::Idle);
                if rx.is_closed() && rx.is_empty() {
                    return;
                }
                continue;
            }
            End::Asked => {
                users.lost(name, "restarted");
                state(ProgramState::Idle);
                wait = Duration::from_secs(1);
                continue;
            }
            End::Stopped => exit,
            End::Hung(how) => how,
        };
        if since.elapsed() > Duration::from_secs(60) {
            wait = Duration::from_secs(1);
        }
        let log = plugin.log.as_deref().map(|l| format!(" (its log: {})", l.display())).unwrap_or_default();
        eprintln!("zeux plugin {name}: stopped, {why}{log}");
        users.lost(name, &format!("{} stopped: {why}", called(name, &plugin)));
        state(ProgramState::Stopped { why, secs: wait.as_secs() });
        not_before = Some(Instant::now() + wait);
        wait = (wait * 2).min(plugin.patience);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn a_parts_folder_is_written_one_way() {
        assert_eq!(folder(Path::new("C:/Users/n\\Zeux"), "web").to_str(), Some("C:\\Users\\n\\Zeux\\parts\\web"));
    }

    fn said(n: u32) -> Between {
        Between::Said(RawValue::from_string(n.to_string()).unwrap())
    }

    #[test]
    fn what_was_said_to_one_that_is_gone_isnt_told_the_next() {
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let back = || tx.downgrade();
        let mut u = Users::default();
        assert!(matches!(u.heard("a", back(), said(1)), Some(Between::Said(_))));
        u.lost("web", "it crashed");
        assert_eq!(rx.try_recv().unwrap(), r#"{"v":1,"m":{"Peer":{"peer":"web","say":{"Gone":"it crashed"}}}}"#);
        // it doesn't know yet
        assert!(u.heard("a", back(), said(2)).is_none() && u.here.is_empty());
        // now it does, and starts over
        assert!(u.heard("a", back(), Between::Gone(String::new())).is_none());
        assert!(matches!(u.heard("a", back(), said(3)), Some(Between::Said(_))));
        assert!(u.here.contains_key("a"));
        // another was never in touch
        assert!(u.heard("b", back(), Between::Gone(String::new())).is_none());
        // it leaves by itself
        assert!(matches!(u.heard("a", back(), Between::Gone(String::new())), Some(Between::Gone(_))));
        assert!(u.here.is_empty());
        u.lost("web", "again");
        assert!(rx.try_recv().is_err());
    }
}
