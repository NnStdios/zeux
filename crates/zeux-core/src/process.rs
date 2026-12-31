//! A protocol plugin as a [`Connector`] (PLAN §9.1): a program Zeux starts, which gets its
//! accounts' commands on stdin and sends their events on stdout, one [`wire`] line each.
//!
//! One process serves every account of its protocol. It starts with the first account and
//! stops when the last one ends. If it exits while accounts still run, it is started again
//! (after 1 s, doubling to a minute while it keeps failing soon after a start) and told to
//! restore each of them (one that was still signing in fails instead), and `Event::Restarted`
//! says so. `Event::Platform` says how the program is doing, and [`Connector::restart`] ends
//! and starts it by hand (or doesn't wait any longer to). What was sent while it's down waits
//! for it, but for what only the screen asked ([`waits`]).
//!
//! One that hangs is started again too: it's asked every [`PING`] whether it's there, and killed
//! when it hasn't answered [`MISSES`] times in a row, or has said as often that it's stuck. The
//! waits are counted in questions, not by the clock, so a computer that slept isn't taken for a
//! plugin that did. What it was sent after a question it never answered it hasn't read (it
//! answers before it reads on), so that waits for the next start as well.
//!
//! Its stderr goes to a log file, kept from the last start and the one before.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};

use crate::parts::{Links, Parts};
use crate::voice::{self, Opening, Say};
use crate::wire::{self, FromPlugin, ToPlugin};
use crate::{AccountCommand, BoxFuture, Capabilities, Connector, Ctx, Event, Events, ProgramState, Start, Status};

/// How to start a plugin.
#[derive(Clone, Debug)]
pub struct Plugin {
    /// Its protocol id: account ids and folders are named after it (`irc/a…`).
    pub protocol: String,
    pub program: PathBuf,
    pub args: Vec<String>,
    /// The folder it runs in; none: Zeux's.
    pub dir: Option<PathBuf>,
    /// The parts it needs, by name ([`crate::parts`]).
    pub needs: Vec<String>,
    /// For a part: the folder it keeps its things in ([`crate::parts::folder`]).
    pub keeps: Option<PathBuf>,
    /// What it can do.
    pub capabilities: Capabilities,
    /// Where its stderr goes; none: Zeux's own stderr.
    pub log: Option<PathBuf>,
    /// The longest wait before it's started again, while it keeps stopping.
    pub patience: Duration,
    /// How often it's asked whether it's there.
    pub ping: Duration,
}

/// `Plugin::patience`, unless there's a reason for another.
pub const PATIENCE: Duration = Duration::from_secs(60);

/// `Plugin::ping`, but for tests.
pub const PING: Duration = Duration::from_secs(10);

/// So many questions without an answer, and it hangs.
const MISSES: u64 = 3;

pub struct ProcessConnector {
    protocol: &'static str,
    caps: Capabilities,
    plugin: Arc<Plugin>,
    /// Where those it needs are.
    parts: Arc<Parts>,
    /// The running supervisor and its mailbox, once the first account has started it.
    sup: Arc<Mutex<Option<Supervisor>>>,
}

type Supervisor = (mpsc::UnboundedSender<Msg>, tokio::task::JoinHandle<()>);

impl ProcessConnector {
    pub fn new(plugin: Plugin) -> Self {
        let protocol: &'static str = wire::intern(&plugin.protocol);
        let mut caps = plugin.capabilities.clone();
        if caps.name.is_empty() {
            caps.name = plugin.protocol.clone();
        }
        ProcessConnector { protocol, caps, plugin: Arc::new(plugin), parts: Arc::default(), sup: Arc::new(Mutex::new(None)) }
    }

    /// With the parts there are, for one that needs any.
    pub fn with(mut self, parts: &Arc<Parts>) -> Self {
        self.parts = parts.clone();
        self
    }

    /// The supervisor's mailbox, starting it if it isn't running.
    fn supervisor(&self, events: &Events) -> mpsc::UnboundedSender<Msg> {
        let mut s = self.sup.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((tx, _)) = s.as_ref().filter(|s| !s.0.is_closed()) {
            return tx.clone();
        }
        let (tx, rx) = mpsc::unbounded_channel();
        let task = tokio::spawn(supervise(self.protocol, self.plugin.clone(), self.parts.clone(), events.clone(), rx));
        *s = Some((tx.clone(), task));
        tx
    }
}

impl Connector for ProcessConnector {
    fn protocol(&self) -> &'static str {
        self.protocol
    }

    fn capabilities(&self) -> Capabilities {
        self.caps.clone()
    }

    fn run(&self, ctx: Ctx, start: Start, mut rx: mpsc::UnboundedReceiver<AccountCommand>) -> BoxFuture {
        let sup = self.supervisor(&ctx.events);
        Box::pin(async move {
            let (done_tx, mut done) = oneshot::channel();
            if sup.send(Msg::Open { account: ctx.id.clone(), dir: ctx.dir.clone(), start, done: done_tx }).is_err() {
                return;
            }
            loop {
                tokio::select! {
                    _ = &mut done => return,
                    cmd = rx.recv() => match cmd {
                        Some(cmd) => {
                            let _ = sup.send(Msg::Command { account: ctx.id.clone(), cmd });
                        }
                        None => {
                            let _ = sup.send(Msg::Close { account: ctx.id.clone() });
                            return;
                        }
                    },
                }
            }
        })
    }

    fn apart(&self) -> bool {
        true
    }

    fn restart(&self) {
        if let Some((tx, _)) = self.sup.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            let _ = tx.send(Msg::Restart);
        }
    }

    /// The plugin has ended: its accounts said goodbye.
    fn close(&self) -> BoxFuture {
        let sup = self.sup.lock().unwrap_or_else(|e| e.into_inner()).take();
        Box::pin(async move {
            if let Some((tx, task)) = sup {
                // the last mailbox beside the accounts' own, which end now
                drop(tx);
                let _ = task.await;
            }
        })
    }
}

enum Msg {
    Open { account: String, dir: PathBuf, start: Start, done: oneshot::Sender<()> },
    Command { account: String, cmd: AccountCommand },
    /// Zeux dropped the account (it is shutting down): the plugin isn't told, it ends with
    /// its stdin.
    Close { account: String },
    /// End it and start it again now, or don't wait any longer to.
    Restart,
}

/// The calls a run of the plugin has open, hung up when it's over: by account, its latest.
#[derive(Default)]
struct Calls(HashMap<String, u32>);

impl Calls {
    /// What the plugin says of a call goes to the sound, and what that answers back to it.
    fn say(&mut self, account: String, call: u32, say: Say, p: &Running, events: &Events) {
        let Some(audio) = voice::audio() else { return };
        let Say::Start { bitrate } = say else {
            if let Say::Stop = say {
                self.0.retain(|a, c| *a != account || *c != call);
            }
            return audio.say(&account, call, say);
        };
        // (it doesn't keep the pipe open: closing that is what ends the plugin)
        let (to, id) = (p.stdin.downgrade(), account.clone());
        let back = Box::new(move |hear| {
            if let (Some(to), Ok(line)) = (to.upgrade(), wire::encode(&ToPlugin::Voice { account: id.clone(), call, hear })) {
                let _ = to.send(line);
            }
        });
        self.0.insert(account.clone(), call);
        audio.open(Opening { account, call, bitrate, events: events.clone(), back });
    }

    fn end(&mut self, account: &str) {
        if let (Some(call), Some(audio)) = (self.0.remove(account), voice::audio()) {
            audio.say(account, call, Say::Stop);
        }
    }
}

impl Drop for Calls {
    fn drop(&mut self) {
        for account in self.0.keys().cloned().collect::<Vec<_>>() {
            self.end(&account);
        }
    }
}

/// Why it no longer runs.
enum End {
    /// By itself.
    Stopped,
    NoAccounts,
    Asked,
    /// It hangs; how.
    Hung(String),
}

/// Whether a run of the plugin still answers.
#[derive(Default)]
pub(crate) struct Pulse {
    /// The last question's number.
    asked: u64,
    /// The last one answered; none: it never said it answers, so it isn't asked.
    answered: Option<u64>,
    /// Answers in a row that said it's stuck.
    stuck: u64,
    /// What it was sent after a question it hasn't answered yet, by that question's number.
    unread: Vec<(u64, String, AccountCommand)>,
}

impl Pulse {
    pub fn missed(&self) -> u64 {
        self.answered.map_or(0, |a| self.asked.saturating_sub(a))
    }

    pub fn alive(&mut self, ping: u64, stuck: bool) {
        self.answered = Some(ping);
        self.stuck = if stuck { self.stuck + 1 } else { 0 };
        self.unread.retain(|(n, ..)| *n > ping);
    }

    /// The next question, or how it hangs.
    pub fn ask(&mut self, every: Duration) -> Result<Option<u64>, String> {
        let secs = (every * MISSES as u32).as_secs();
        if self.missed() >= MISSES {
            return Err(format!("no answer for {secs} s"));
        }
        if self.stuck >= MISSES {
            return Err(format!("stuck for {secs} s"));
        }
        if self.answered.is_none() {
            return Ok(None);
        }
        self.asked += 1;
        Ok(Some(self.asked))
    }

    fn sent(&mut self, account: &str, cmd: &AccountCommand) {
        if self.missed() > 0 && waits(cmd) {
            self.unread.push((self.asked, account.into(), cmd.clone()));
        }
    }
}

pub(crate) struct Running {
    /// Lines to its stdin, by a task of their own, so a plugin that is slow to read never
    /// holds up reading what it sends.
    stdin: mpsc::UnboundedSender<String>,
    /// What it sent, read off its stdout; closed when it exits.
    pub out: mpsc::UnboundedReceiver<Result<FromPlugin, String>>,
    child: tokio::process::Child,
    pub since: Instant,
}

impl Running {
    pub fn send(&self, m: &ToPlugin) {
        match wire::encode(m) {
            Ok(line) => {
                let _ = self.stdin.send(line);
            }
            Err(e) => eprintln!("zeux plugin: can't encode a message: {e}"),
        }
    }

    /// Ends it: closing its stdin tells it to; a moment, then it's killed. How it exited.
    pub async fn end(mut self) -> String {
        drop(self.stdin);
        match tokio::time::timeout(Duration::from_secs(3), self.child.wait()).await {
            Ok(s) => s.map(|s| s.to_string()).unwrap_or_else(|e| e.to_string()),
            Err(_) => {
                let _ = self.child.kill().await;
                "it closed its output".into()
            }
        }
    }

    /// Ends it at once.
    pub async fn kill(&mut self) {
        let _ = self.child.kill().await;
    }
}

/// When a plugin is asked whether it's there.
pub(crate) fn pings(every: Duration) -> tokio::time::Interval {
    let mut t = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
    // (after a sleep, or a busy moment: one question, not all that were missed)
    t.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    t
}

pub(crate) fn start(plugin: &Plugin) -> std::io::Result<Running> {
    wire::sweep();
    let mut cmd = tokio::process::Command::new(&plugin.program);
    cmd.args(&plugin.args).env("ZEUX_WIRE_DIR", wire::dir()).stdin(Stdio::piped()).stdout(Stdio::piped()).kill_on_drop(true);
    if let Some(d) = &plugin.dir {
        cmd.current_dir(d);
    }
    if let Some(d) = &plugin.keeps {
        cmd.env(crate::parts::FOLDER, d);
    }
    // no console window of its own (CREATE_NO_WINDOW)
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    if let Some(log) = &plugin.log {
        if let Some(d) = log.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        // after a crash, what it said last is in the one before
        let _ = std::fs::rename(log, log.with_extension("old.log"));
        match std::fs::File::create(log) {
            Ok(f) => {
                cmd.stderr(f);
            }
            Err(e) => eprintln!("zeux plugin {}: can't write {}: {e}", plugin.protocol, log.display()),
        }
    }
    let mut child = cmd.spawn()?;
    let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        return Err(std::io::Error::other("no pipes"));
    };
    let (in_tx, mut in_rx) = mpsc::unbounded_channel::<String>();
    tokio::spawn(async move {
        while let Some(mut line) = in_rx.recv().await {
            line.push('\n');
            if stdin.write_all(line.as_bytes()).await.is_err() || stdin.flush().await.is_err() {
                break;
            }
        }
    });
    let (out_tx, out) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut lines = BufReader::new(stdout).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if line.trim().is_empty() {
                continue;
            }
            if out_tx.send(wire::decode::<FromPlugin>(&line)).is_err() {
                break;
            }
        }
    });
    Ok(Running { stdin: in_tx, out, child, since: Instant::now() })
}

/// A command that is still wanted when the plugin is back. Not what the screen asked for: it
/// asks again after `Event::Restarted`.
fn waits(cmd: &AccountCommand) -> bool {
    use AccountCommand::*;
    !matches!(
        cmd,
        Open { .. } | OpenAt { .. } | Close | Typing { .. } | LoadOlder { .. } | LoadNewer { .. } | MoreMembers { .. } | Media { .. } | Avatar { .. } | Preview { .. } | Search { .. } | StopSearch | OwnPage { .. } | Decline { .. } | Share { .. } | Cameras | Gifs { .. } | PersonVolume { .. }
    )
}

/// Runs the plugin for as long as it has accounts.
async fn supervise(protocol: &'static str, plugin: Arc<Plugin>, parts: Arc<Parts>, events: Events, mut rx: mpsc::UnboundedReceiver<Msg>) {
    let mut accounts: HashMap<String, (PathBuf, oneshot::Sender<()>)> = HashMap::new();
    let mut presence = crate::watch_presence();
    let mut indexing = crate::watch_indexing();
    let mut writing = crate::watch_discord_writing();
    let mut habits = crate::watch_habits();
    let mut wait = Duration::from_secs(1);
    let mut first: Vec<(String, Start)> = Vec::new();
    // sent while it was down
    let mut held: Vec<(String, AccountCommand)> = Vec::new();
    // sent a sign-in it hasn't answered yet
    let mut signing_in: HashSet<String> = HashSet::new();
    let say = |state: ProgramState| events.send(Event::Platform { protocol, state });
    let notice = |account: &str, text: String| events.send(Event::Notice { account: account.into(), text });
    // the accounts it was asked for, while it isn't running; told to restore when it is
    let take = |m: Msg, accounts: &mut HashMap<String, (PathBuf, oneshot::Sender<()>)>, first: &mut Vec<(String, Start)>, held: &mut Vec<(String, AccountCommand)>| match m {
        Msg::Open { account, dir, start, done } => {
            accounts.insert(account.clone(), (dir, done));
            first.push((account, start));
        }
        Msg::Close { account } => {
            accounts.remove(&account);
            first.retain(|(a, _)| *a != account);
            held.retain(|(a, _)| *a != account);
        }
        Msg::Command { account, cmd } => {
            if accounts.contains_key(&account) && waits(&cmd) {
                held.push((account, cmd));
            }
        }
        // (it's being started)
        Msg::Restart => {}
    };
    loop {
        if accounts.is_empty() {
            match rx.recv().await {
                Some(m) => take(m, &mut accounts, &mut first, &mut held),
                None => return,
            }
            continue;
        }
        let mut p = match start(&plugin) {
            Ok(p) => p,
            Err(e) => {
                let text = format!("can't start {}: {e}", plugin.program.display());
                for (account, start) in first.drain(..) {
                    if let Start::Login(_) = start {
                        events.send(Event::LoginFailed { protocol, error: text.clone() });
                    }
                    if let Some((dir, done)) = accounts.remove(&account) {
                        let _ = done.send(());
                        // a login's new folder holds nothing yet
                        if let Start::Login(_) = start {
                            let _ = std::fs::remove_dir_all(&dir);
                            events.send(Event::AccountGone(account));
                        } else {
                            events.send(Event::Account(offline(&account, protocol, &text)));
                        }
                    }
                }
                for (account, (_, done)) in accounts.drain() {
                    let _ = done.send(());
                    events.send(Event::Account(offline(&account, protocol, &text)));
                }
                held.clear();
                eprintln!("zeux plugin {protocol}: {text}");
                say(ProgramState::Failed { why: text });
                continue;
            }
        };
        say(ProgramState::Running);
        p.send(&ToPlugin::Presence(presence.borrow_and_update().clone()));
        p.send(&ToPlugin::Indexing(*indexing.borrow_and_update()));
        p.send(&ToPlugin::DiscordWriting(*writing.borrow_and_update()));
        p.send(&ToPlugin::Habits(*habits.borrow_and_update()));
        // those asked for since the last start as they were asked, the others restored
        let mut told: Vec<String> = Vec::new();
        for (account, start) in first.drain(..) {
            if let Some((dir, _)) = accounts.get(&account) {
                if let Start::Login(_) = start {
                    signing_in.insert(account.clone());
                }
                p.send(&ToPlugin::Start { account: account.clone(), dir: dir.clone(), start });
                told.push(account);
            }
        }
        for (account, (dir, _)) in &accounts {
            if !told.contains(account) {
                p.send(&ToPlugin::Start { account: account.clone(), dir: dir.clone(), start: Start::Restore });
                events.send(Event::Restarted { account: account.clone() });
            }
        }
        for (account, cmd) in held.drain(..) {
            p.send(&ToPlugin::Command { account, cmd });
        }
        let mut calls = Calls::default();
        let mut links = Links::new(protocol, &plugin.needs, &parts, &p.stdin, &events);
        let mut pulse = Pulse::default();
        let mut ping = pings(plugin.ping);
        // until it exits, hangs, or has no accounts left
        let ended = loop {
            tokio::select! {
                m = rx.recv() => match m {
                    Some(Msg::Open { account, dir, start, done }) => {
                        if let Start::Login(_) = start {
                            signing_in.insert(account.clone());
                        }
                        p.send(&ToPlugin::Start { account: account.clone(), dir: dir.clone(), start });
                        accounts.insert(account, (dir, done));
                    }
                    Some(Msg::Command { account, cmd }) => {
                        if accounts.contains_key(&account) {
                            pulse.sent(&account, &cmd);
                            p.send(&ToPlugin::Command { account, cmd });
                        }
                    }
                    Some(Msg::Close { account }) => {
                        calls.end(&account);
                        accounts.remove(&account);
                        signing_in.remove(&account);
                        if accounts.is_empty() {
                            break End::NoAccounts;
                        }
                    }
                    Some(Msg::Restart) => break End::Asked,
                    None => break End::NoAccounts,
                },
                _ = ping.tick() => match pulse.ask(plugin.ping) {
                    Ok(Some(n)) => p.send(&ToPlugin::Ping(n)),
                    Ok(None) => {}
                    Err(how) => break End::Hung(how),
                },
                changed = presence.changed() => {
                    if changed.is_ok() {
                        p.send(&ToPlugin::Presence(presence.borrow_and_update().clone()));
                    }
                }
                changed = indexing.changed() => {
                    if changed.is_ok() {
                        p.send(&ToPlugin::Indexing(*indexing.borrow_and_update()));
                    }
                }
                changed = writing.changed() => {
                    if changed.is_ok() {
                        p.send(&ToPlugin::DiscordWriting(*writing.borrow_and_update()));
                    }
                }
                changed = habits.changed() => {
                    if changed.is_ok() {
                        p.send(&ToPlugin::Habits(*habits.borrow_and_update()));
                    }
                }
                m = p.out.recv() => match m {
                    // Zeux's own to say
                    Some(Ok(FromPlugin::Event(Event::Platform { .. } | Event::Restarted { .. } | Event::LoginStarted { .. }))) => {}
                    Some(Ok(FromPlugin::Event(e))) => {
                        if let Event::LoggedIn { account } = &e {
                            signing_in.remove(account);
                        }
                        events.send(e);
                    }
                    Some(Ok(FromPlugin::Voice { account, call, say })) => {
                        if accounts.contains_key(&account) {
                            calls.say(account, call, say, &p, &events);
                        }
                    }
                    Some(Ok(FromPlugin::Peer { peer, say })) => links.say(&peer, say),
                    Some(Ok(FromPlugin::Alive { ping, stuck })) => pulse.alive(ping, stuck),
                    Some(Ok(FromPlugin::Ended { account })) => {
                        calls.end(&account);
                        signing_in.remove(&account);
                        if let Some((_, done)) = accounts.remove(&account) {
                            let _ = done.send(());
                        }
                        if accounts.is_empty() {
                            break End::NoAccounts;
                        }
                    }
                    Some(Err(e)) => eprintln!("zeux plugin {protocol}: a line it sent: {e}"),
                    None => break End::Stopped,
                },
            }
        };
        drop(calls);
        drop(links);
        // one that doesn't answer isn't given time to end: it could still wake up and do what
        // it hasn't read, which the next one is told again
        let silent = pulse.missed() >= if let End::Asked = ended { 2 } else { MISSES };
        if silent && !matches!(ended, End::NoAccounts) {
            p.kill().await;
            held.extend(pulse.unread.into_iter().map(|(_, account, cmd)| (account, cmd)).filter(|(a, _)| accounts.contains_key(a) && !signing_in.contains(a)));
        }
        let since = p.since;
        let exit = p.end().await;
        let status = match &ended {
            End::Stopped => exit,
            End::Hung(how) => how.clone(),
            End::Asked => "restarted".into(),
            End::NoAccounts => {
                say(ProgramState::Idle);
                if rx.is_closed() && accounts.is_empty() {
                    return;
                }
                continue;
            }
        };
        if since.elapsed() > Duration::from_secs(60) {
            wait = Duration::from_secs(1);
        }
        // nothing is saved for these to restore, and the password isn't sent a second time
        for account in signing_in.drain() {
            if let Some((dir, done)) = accounts.remove(&account) {
                let _ = std::fs::remove_dir_all(&dir);
                events.send(Event::LoginFailed { protocol, error: format!("the plugin stopped ({status})") });
                events.send(Event::AccountGone(account));
                let _ = done.send(());
            }
        }
        if let End::Asked = ended {
            wait = Duration::from_secs(1);
            if accounts.is_empty() {
                say(ProgramState::Idle);
            }
            continue;
        }
        let log = plugin.log.as_deref().map(|l| format!(" (its log: {})", l.display())).unwrap_or_default();
        eprintln!("zeux plugin {protocol}: stopped, {status}; starting it again in {}s{log}", wait.as_secs());
        say(ProgramState::Stopped { why: status.clone(), secs: wait.as_secs() });
        let name = if plugin.capabilities.name.is_empty() { protocol } else { plugin.capabilities.name.as_str() };
        for account in accounts.keys() {
            notice(account, format!("{name} stopped ({status}); starting it again"));
        }
        // what comes in meanwhile is kept for when it's back
        let until = tokio::time::sleep(wait);
        tokio::pin!(until);
        // (nobody left to be back for: the next account starts it)
        while !accounts.is_empty() {
            tokio::select! {
                _ = &mut until => break,
                m = rx.recv() => match m {
                    Some(Msg::Restart) => {
                        // (doubled below)
                        wait = Duration::from_millis(500);
                        break;
                    }
                    Some(m) => take(m, &mut accounts, &mut first, &mut held),
                    None => return,
                },
            }
        }
        if accounts.is_empty() {
            say(ProgramState::Idle);
        }
        wait = (wait * 2).min(plugin.patience);
    }
}

fn offline(account: &str, protocol: &'static str, why: &str) -> crate::AccountInfo {
    crate::AccountInfo {
        id: account.into(),
        protocol,
        handle: String::new(),
        display_name: account.rsplit('/').next().unwrap_or(account).into(),
        avatar: String::new(),
        server: String::new(),
        status: Status::Offline(why.into()),
        note: String::new(),
        off: false,
    }
}

/// Where a plugin's stderr goes: `logs/plugin-<protocol>.log` in Zeux's folder.
pub fn log_path(data_dir: &Path, protocol: &str) -> PathBuf {
    data_dir.join("logs").join(format!("plugin-{protocol}.log"))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A plugin in sh: tells what it was asked as notices, exits on "crash", ends the
    /// account on "bye".
    const SCRIPT: &str = r#"
n=0
while IFS= read -r l; do
  n=$((n+1))
  case "$l" in
    *'"Start"'*early*) exit 4 ;;
    *'"Start"'*'"Restore"'*) echo '{"v":1,"m":{"Event":{"Notice":{"account":"t/a","text":"restore"}}}}' ;;
    *'"Start"'*) echo '{"v":1,"m":{"Event":{"Notice":{"account":"t/a","text":"login"}}}}' ; echo '{"v":1,"m":{"Event":{"LoggedIn":{"account":"t/a"}}}}' ;;
    *'"Presence"'*) echo '{"v":1,"m":{"Event":{"Notice":{"account":"t/a","text":"presence"}}}}' ;;
    *crash*) exit 3 ;;
    *bye*) echo '{"v":1,"m":{"Ended":{"account":"t/a"}}}' ;;
    *'"Command"'*) echo "{\"v\":1,\"m\":{\"Event\":{\"Notice\":{\"account\":\"t/a\",\"text\":\"cmd $n\"}}}}" ; echo 'not json' ;;
  esac
done
"#;

    fn sign_in() -> crate::LoginRequest {
        crate::LoginRequest::Plugin { protocol: "t", method: String::new(), fields: Default::default() }
    }

    fn notices(ev: &Events) -> Vec<String> {
        ev.drain()
            .into_iter()
            .filter_map(|e| match e {
                Event::Notice { text, .. } => Some(text),
                Event::Restarted { account } => Some(format!("{account} again: restarted")),
                Event::Platform { state, .. } => Some(format!("program: {state:?}")),
                _ => None,
            })
            .collect()
    }

    async fn until(ev: &Events, seen: &mut Vec<String>, want: &str) {
        for _ in 0..200 {
            seen.extend(notices(ev));
            if seen.iter().any(|s| s.contains(want)) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("no {want:?} in {seen:?}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn relays_restarts_and_ends() {
        let base = std::env::temp_dir().join(format!("zeux-plugin-test-{}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        let script = base.join("plugin.sh");
        std::fs::write(&script, SCRIPT).unwrap();
        let log = base.join("plugin.log");
        let c = ProcessConnector::new(Plugin {
            protocol: "t".into(),
            program: "sh".into(),
            args: vec!["plugin.sh".into()],
            dir: Some(base.clone()),
            needs: vec![],
            keeps: None,
            capabilities: Capabilities { reactions: true, voice: true, ..Default::default() },
            log: Some(log.clone()),
            patience: PATIENCE,
            ping: PING,
        });
        let caps = c.capabilities();
        assert!(caps.reactions && caps.voice);
        assert_eq!(caps.name, "t");

        let woke = Arc::new(AtomicUsize::new(0));
        let w = woke.clone();
        let ev = Events::new(move || {
            w.fetch_add(1, Ordering::SeqCst);
        });
        let (tx, rx) = mpsc::unbounded_channel();
        let run = tokio::spawn(c.run(Ctx { id: "t/a".into(), dir: base.join("a"), events: ev.clone() }, Start::Login(sign_in()), rx));
        let mut seen = Vec::new();
        until(&ev, &mut seen, "login").await;
        assert_eq!(seen[..2], ["program: Running", "presence"], "presence goes first: {seen:?}");

        tx.send(AccountCommand::Logout).unwrap();
        until(&ev, &mut seen, "cmd").await;

        // it exits: started again, and the account restored, not logged in again
        seen.clear();
        tx.send(AccountCommand::Open { room: "crash".into(), read: true }).unwrap();
        until(&ev, &mut seen, "stopped").await;
        // while it's down: what was to be done waits, what was only looked at doesn't (after a
        // start, the script counts presence, indexing, writing, habits, start)
        tx.send(AccountCommand::Open { room: "r".into(), read: true }).unwrap();
        tx.send(AccountCommand::Send { room: "r".into(), text: "kept".into(), reply_to: None }).unwrap();
        until(&ev, &mut seen, "again: restarted").await;
        until(&ev, &mut seen, "restore").await;
        until(&ev, &mut seen, "cmd 6").await;
        assert!(!seen.iter().any(|s| s == "login"), "{seen:?}");
        tx.send(AccountCommand::Close).unwrap();
        until(&ev, &mut seen, "cmd 7").await;
        assert!(log.with_extension("old.log").exists());
        assert!(seen.iter().any(|s| s.starts_with("program: Stopped") && s.contains("exit status: 3")), "{seen:?}");

        // asked to restart: it's back at once, with no word of a crash
        seen.clear();
        c.restart();
        until(&ev, &mut seen, "again: restarted").await;
        until(&ev, &mut seen, "restore").await;
        assert!(!seen.iter().any(|s| s.contains("topped")), "{seen:?}");

        // after a crash it waits a second; not when asked
        tx.send(AccountCommand::Open { room: "crash".into(), read: true }).unwrap();
        until(&ev, &mut seen, "stopped").await;
        seen.clear();
        let t = Instant::now();
        c.restart();
        until(&ev, &mut seen, "restore").await;
        assert!(t.elapsed() < Duration::from_millis(900), "{:?}", t.elapsed());

        tx.send(AccountCommand::Open { room: "bye".into(), read: true }).unwrap();
        tokio::time::timeout(Duration::from_secs(5), run).await.expect("the account ends").unwrap();
        until(&ev, &mut seen, "program: Idle").await;
        assert!(woke.load(Ordering::SeqCst) > 0);
        assert!(log.exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Answers until "freeze" or "wedge": then it reads nothing more, or says it's stuck.
    const HANGS: &str = r#"
echo '{"v":1,"m":{"Alive":{"ping":0,"stuck":false}}}'
stuck=false
while IFS= read -r l; do
  case "$l" in
    *'"Ping"'*) n=${l##*:}; n=${n%%\}*}; echo "{\"v\":1,\"m\":{\"Alive\":{\"ping\":$n,\"stuck\":$stuck}}}" ;;
    *freeze*) exec sleep 60 ;;
    *wedge*) stuck=true ;;
    *'"Command"'*) t=${l##*'"text":"'}; echo "{\"v\":1,\"m\":{\"Event\":{\"Notice\":{\"account\":\"t/a\",\"text\":\"did ${t%%\"*}\"}}}}" ;;
  esac
done
"#;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn one_that_hangs_is_started_again() {
        let base = std::env::temp_dir().join(format!("zeux-plugin-hangs-{}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(base.join("plugin.sh"), HANGS).unwrap();
        let ping = Duration::from_millis(200);
        let c = ProcessConnector::new(Plugin {
            protocol: "t".into(),
            program: "sh".into(),
            args: vec!["plugin.sh".into()],
            dir: Some(base.clone()),
            needs: vec![],
            keeps: None,
            capabilities: Capabilities::default(),
            log: None,
            patience: PATIENCE,
            ping,
        });
        let ev = Events::new(|| {});
        let (tx, rx) = mpsc::unbounded_channel();
        let _run = tokio::spawn(c.run(Ctx { id: "t/a".into(), dir: base.join("a"), events: ev.clone() }, Start::Restore, rx));
        let send = |text: &str| tx.send(AccountCommand::Send { room: "r".into(), text: text.into(), reply_to: None }).unwrap();
        let mut seen = Vec::new();

        // one that answers is left alone
        send("first");
        until(&ev, &mut seen, "did first").await;
        tokio::time::sleep(ping * 8).await;
        seen.extend(notices(&ev));
        assert!(!seen.iter().any(|s| s.contains("topped")), "{seen:?}");

        // what it was sent once it was silent is done by the next one, and only once
        send("freeze");
        tokio::time::sleep(ping * 5 / 2).await;
        send("later");
        until(&ev, &mut seen, "did later").await;
        assert!(seen.iter().any(|s| s.starts_with("program: Stopped") && s.contains("no answer")), "{seen:?}");
        assert!(!seen.iter().any(|s| s.contains("did freeze")), "{seen:?}");
        send("on");
        until(&ev, &mut seen, "did on").await;
        assert_eq!(seen.iter().filter(|s| s.contains("did later")).count(), 1, "{seen:?}");

        // half of it hangs: it has read what it was sent, so that isn't sent again
        seen.clear();
        send("wedge");
        send("read");
        until(&ev, &mut seen, "again: restarted").await;
        send("back");
        until(&ev, &mut seen, "did back").await;
        assert!(seen.iter().any(|s| s.starts_with("program: Stopped") && s.contains("stuck")), "{seen:?}");
        assert_eq!(seen.iter().filter(|s| s.contains("did read")).count(), 1, "{seen:?}");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn only_one_that_answered_is_asked() {
        let mut p = Pulse::default();
        for _ in 0..10 {
            assert_eq!(p.ask(PING), Ok(None));
        }
        p.alive(0, false);
        assert_eq!((p.ask(PING), p.ask(PING)), (Ok(Some(1)), Ok(Some(2))));
        // a late answer to the first: what came after the second may still be unread
        let cmd = AccountCommand::Logout;
        p.sent("t/a", &cmd);
        p.alive(1, false);
        assert_eq!((p.missed(), p.unread.len()), (1, 1));
        p.alive(2, false);
        assert_eq!((p.missed(), p.unread.len()), (0, 0));
        assert_eq!((p.ask(PING), p.ask(PING), p.ask(PING)), (Ok(Some(3)), Ok(Some(4)), Ok(Some(5))));
        assert_eq!(p.ask(PING), Err("no answer for 30 s".into()));
    }

    #[tokio::test]
    async fn a_crash_while_signing_in_fails_the_login() {
        let base = std::env::temp_dir().join(format!("zeux-plugin-early-{}", std::process::id()));
        let dir = base.join("a");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(base.join("plugin.sh"), SCRIPT).unwrap();
        let c = ProcessConnector::new(Plugin {
            protocol: "t".into(),
            program: "sh".into(),
            args: vec!["plugin.sh".into()],
            dir: Some(base.clone()),
            needs: vec![],
            keeps: None,
            capabilities: Capabilities::default(),
            log: None,
            patience: PATIENCE,
            ping: PING,
        });
        let ev = Events::new(|| {});
        let (_tx, rx) = mpsc::unbounded_channel();
        let login = crate::LoginRequest::Plugin { protocol: "t", method: "early".into(), fields: Default::default() };
        tokio::time::timeout(Duration::from_secs(5), c.run(Ctx { id: "t/a".into(), dir: dir.clone(), events: ev.clone() }, Start::Login(login), rx))
            .await
            .expect("run returns");
        let got = ev.drain();
        assert!(got.iter().any(|e| matches!(e, Event::LoginFailed { error, .. } if error.contains("stopped"))), "{got:?}");
        assert!(got.iter().any(|e| matches!(e, Event::AccountGone(a) if a == "t/a")), "{got:?}");
        assert!(!dir.exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn a_missing_program_fails_the_login() {
        let c = ProcessConnector::new(Plugin {
            protocol: "nope".into(),
            program: "/nonexistent/zeux-plugin".into(),
            args: vec![],
            dir: None,
            needs: vec![],
            keeps: None,
            capabilities: Capabilities::default(),
            log: None,
            patience: PATIENCE,
            ping: PING,
        });
        let ev = Events::new(|| {});
        let dir = std::env::temp_dir().join(format!("zeux-plugin-missing-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (_tx, rx) = mpsc::unbounded_channel();
        tokio::time::timeout(Duration::from_secs(5), c.run(Ctx { id: "nope/a".into(), dir: dir.clone(), events: ev.clone() }, Start::Login(sign_in()), rx))
            .await
            .expect("run returns");
        let got = ev.drain();
        assert!(got.iter().any(|e| matches!(e, Event::LoginFailed { error, .. } if error.contains("can't start"))), "{got:?}");
        assert!(got.iter().any(|e| matches!(e, Event::AccountGone(a) if a == "nope/a")), "{got:?}");
        assert!(!dir.exists(), "a failed login's folder is taken away");
    }
}
