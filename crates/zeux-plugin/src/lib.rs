//! Write a messaging platform for Zeux as a plugin: a program of its own, which Zeux starts
//! when you have an account on it (docs/PLAN.md §9.1).
//!
//! Implement [`Connector`] as the platforms inside Zeux do, and hand it to [`serve`]:
//!
//! ```no_run
//! use zeux_plugin::*;
//!
//! struct Irc;
//!
//! impl Connector for Irc {
//!     fn protocol(&self) -> &'static str {
//!         "irc"
//!     }
//!     // Zeux reads them from plugin.toml, before it starts the plugin
//!     fn capabilities(&self) -> Capabilities {
//!         Capabilities::default()
//!     }
//!     fn run(&self, ctx: Ctx, start: Start, mut rx: Commands) -> BoxFuture {
//!         Box::pin(async move {
//!             // sign in, say what there is with ctx.send(Event::…), and do what rx asks
//!             while let Some(cmd) = rx.recv().await {}
//!         })
//!     }
//! }
//!
//! fn main() {
//!     serve(Irc)
//! }
//! ```
//!
//! Beside the program goes its manifest, `plugin.toml` ([`manifest`] says what is in it); the
//! two in a folder of their own in `plugins/` in Zeux's folder (`~/.config/zeux`, on Windows
//! `%LOCALAPPDATA%\Zeux`). `examples/echo` is a whole one.
//!
//! - `run` is called for each account and lives as long as it does. It returns when the
//!   account is gone (signed out, or its login failed: `Event::LoginFailed`, then
//!   [`Ctx::forget`]).
//! - `ctx.dir` is the account's own folder. Keep its session there: after a restart, of Zeux
//!   or of the plugin, the account comes back with [`Start::Restore`] and nothing else.
//! - **stdout is the wire**: print with `eprintln!`, which goes to `logs/plugin-<protocol>.log`
//!   in Zeux's folder. Never print a password or a token.
//! - A panic ends the plugin; Zeux starts it again, restores its accounts, and opens the room
//!   on screen again.
//! - One that hangs is started again too: Zeux asks every 10 s whether it's there (`serve`
//!   answers), and after 30 s without an answer, or with a task that kept its thread all that
//!   time, it ends it. Long work goes to `tokio::task::spawn_blocking`.
//! - Calls: say `voice` in the manifest, give channels the kind [`ChannelKind::Voice`], and on
//!   `AccountCommand::Join` and then `Voice` open one with [`Ctx::call`] ([`voice`] shows it). It
//!   carries Opus; Zeux has the microphone, and all the user sets about it.
//! - A platform without an API of its own: its web client in the hidden browser that Zeux's
//!   plugins share ([`web`]). [`part`] is for making something else plugins share.
//! - When Zeux closes, `rx` does: a second is left to say goodbye and return.

use std::collections::HashMap;
use std::io::IsTerminal;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{Notify, mpsc};

pub mod part;
pub mod upload;
pub mod web;

pub use zeux_core::*;

use voice::{Audio, Back, Hear, Opening, Say, set_audio};
use wire::{FromPlugin, ToPlugin};

/// What Zeux asks of an account, as it comes.
pub type Commands = mpsc::UnboundedReceiver<AccountCommand>;

/// How long the accounts have to end once Zeux is gone (it kills the plugin after 3 s).
const GOODBYE: Duration = Duration::from_secs(1);

/// The sound, as a plugin has it: in Zeux, over the wire.
struct Wire {
    out: mpsc::UnboundedSender<FromPlugin>,
    /// The open calls, and who is told what comes back.
    calls: Mutex<HashMap<(String, u32), Back>>,
}

impl Wire {
    fn calls(&self) -> std::sync::MutexGuard<'_, HashMap<(String, u32), Back>> {
        self.calls.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn heard(&self, account: String, call: u32, hear: Hear) {
        let over = matches!(hear, Hear::Ended { .. });
        let key = (account, call);
        let mut calls = self.calls();
        if let Some(back) = calls.get(&key) {
            back(hear);
        }
        if over {
            calls.remove(&key);
        }
    }
}

impl Audio for Wire {
    fn open(&self, o: Opening) {
        self.calls().insert((o.account.clone(), o.call), o.back);
        let _ = self.out.send(FromPlugin::Voice { account: o.account, call: o.call, say: Say::Start { bitrate: o.bitrate } });
    }

    fn say(&self, account: &str, call: u32, say: Say) {
        if let Say::Stop = say {
            self.calls().remove(&(account.to_string(), call));
        }
        let _ = self.out.send(FromPlugin::Voice { account: account.into(), call, say });
    }
}

/// Whether a task holds on to its thread (a lock never let go, a loop without end): the
/// accounts on it, and those that wait for them, are dead though the program runs.
struct Workers(Instant, Vec<(u64, Duration)>);

impl Workers {
    fn now() -> Self {
        let m = tokio::runtime::Handle::current().metrics();
        Workers(Instant::now(), (0..m.num_workers()).map(|i| (m.worker_park_unpark_count(i), m.worker_total_busy_duration(i))).collect())
    }

    /// Whether one has been at a single task since this was last asked. An even count is a
    /// thread at work, and between tasks the time it has worked goes up. (Questions that waited
    /// and come all at once say nothing about it.)
    fn stuck(&mut self) -> bool {
        let before = std::mem::replace(self, Self::now());
        self.0 - before.0 > Duration::from_millis(100) && self.1.iter().zip(&before.1).any(|(now, then)| now == then && now.0 % 2 == 0)
    }
}

/// Opens a file with the app the system has for it.
pub fn open_file(path: &str) -> Result<(), String> {
    let program = if cfg!(windows) { "explorer" } else if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    // (nothing of its on the wire, which is our stdout)
    let run = std::process::Command::new(program).arg(path).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).spawn();
    run.map(|_| ()).map_err(|e| e.to_string())
}

/// Runs the plugin: call it from `main`. It ends the program when Zeux closes its stdin.
pub fn serve(connector: impl Connector) -> ! {
    let r = serve_to(connector, tokio::io::stdout());
    std::process::exit(i32::from(r.is_err()));
}

/// The same, but it returns when Zeux closes stdin, for a program with something of its own to
/// end; and it answers on `out`, for one whose stdout others may write to.
pub fn serve_to(connector: impl Connector, out: impl AsyncWrite + Unpin) -> std::io::Result<()> {
    run(connector.protocol(), serve_on(&connector, BufReader::new(tokio::io::stdin()), out))
}

/// Runs what serves a plugin, in a runtime of its own.
fn run(name: &str, serving: impl Future<Output = std::io::Result<()>>) -> std::io::Result<()> {
    if std::io::stdin().is_terminal() {
        eprintln!("This is a plugin for Zeux ({name}): Zeux starts it. Put its folder, with plugin.toml, in plugins/ in Zeux's folder.");
        std::process::exit(2);
    }
    zeux_core::memory::give_back();
    // a panic in one task would leave its account dead with nobody told: the whole plugin stops
    // instead, and Zeux starts it again
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |p| {
        hook(p);
        std::process::exit(101);
    }));
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().inspect_err(|e| eprintln!("can't start: {e}"))?;
    let r = rt.block_on(serving);
    if let Err(e) = &r {
        eprintln!("the pipe to Zeux: {e}");
    }
    // (stdin's thread may still wait for a line)
    rt.shutdown_background();
    r
}

/// The same over any two pipes; returns once `input` ends.
async fn serve_on(connector: &dyn Connector, input: impl AsyncBufRead + Unpin, mut out: impl AsyncWrite + Unpin) -> std::io::Result<()> {
    let wake = Arc::new(Notify::new());
    let w = wake.clone();
    let events = Events::new(move || w.notify_one());
    let (ended_tx, mut ended) = mpsc::unbounded_channel::<String>();
    let mut accounts: HashMap<String, mpsc::UnboundedSender<AccountCommand>> = HashMap::new();
    let (say_tx, mut said) = mpsc::unbounded_channel();
    let sound = Arc::new(Wire { out: say_tx, calls: Mutex::default() });
    set_audio(sound.clone());
    web::serve(sound.out.clone());
    let mut lines = input.lines();
    let mut workers = Workers::now();
    let mut stuck_before = false;
    send(&FromPlugin::Alive { ping: 0, stuck: false }, &mut out).await?;
    out.flush().await?;
    let r: std::io::Result<()> = async {
        loop {
            tokio::select! {
                // a call's packets don't wait for anything else
                biased;
                Some(m) = said.recv() => {
                    send(&m, &mut out).await?;
                    send_calls(&mut said, &mut out).await?;
                    out.flush().await?;
                }
                line = lines.next_line() => {
                    let Some(line) = line? else { break };
                    if line.trim().is_empty() {
                        continue;
                    }
                    match wire::decode::<ToPlugin>(&line) {
                        Ok(ToPlugin::Presence(p)) => set_presence(p),
                        Ok(ToPlugin::Indexing(i)) => set_indexing(i),
                        Ok(ToPlugin::DiscordWriting(on)) => set_discord_writing(on),
                        Ok(ToPlugin::Habits(h)) => {
                            change_habits(|now| *now = h);
                        }
                        Ok(ToPlugin::Start { account, dir, start }) => {
                            let (tx, rx) = mpsc::unbounded_channel();
                            let run = connector.run(Ctx { id: account.clone(), dir, events: events.clone() }, start, rx);
                            let done = ended_tx.clone();
                            accounts.insert(account.clone(), tx);
                            tokio::spawn(async move {
                                run.await;
                                let _ = done.send(account);
                            });
                        }
                        Ok(ToPlugin::Command { account, cmd }) => {
                            if let Some(tx) = accounts.get(&account) {
                                let _ = tx.send(cmd);
                            }
                        }
                        Ok(ToPlugin::Ping(ping)) => {
                            let stuck = workers.stuck();
                            if stuck && !stuck_before {
                                eprintln!("a task has kept its thread since Zeux last asked: if it goes on, Zeux starts this again");
                            }
                            stuck_before = stuck;
                            send(&FromPlugin::Alive { ping, stuck }, &mut out).await?;
                            out.flush().await?;
                        }
                        Ok(ToPlugin::Voice { account, call, hear }) => sound.heard(account, call, hear),
                        Ok(ToPlugin::Peer { peer, say }) if peer == zeux_core::web::PART => web::heard(say),
                        Ok(ToPlugin::Peer { peer, .. }) => eprintln!("{peer:?} said something, but nothing here knows it"),
                        // (not the line itself: it can have a password in it)
                        Err(e) => eprintln!("a line from Zeux wasn't understood: {e}"),
                    }
                }
                _ = wake.notified() => send_events(&events, &mut said, &mut out).await?,
                Some(account) = ended.recv() => {
                    // what it said last goes before its end
                    send_events(&events, &mut said, &mut out).await?;
                    accounts.remove(&account);
                    send(&FromPlugin::Ended { account }, &mut out).await?;
                    out.flush().await?;
                }
            }
        }
        Ok(())
    }
    .await;
    // (what it was told last may not have come through: its end of the pipe goes first, sometimes)
    // Zeux is gone: the accounts' commands end, and they have a moment to
    let mut left = accounts.len();
    drop(accounts);
    let _ = tokio::time::timeout(GOODBYE, async {
        while left > 0 && ended.recv().await.is_some() {
            left -= 1;
        }
    })
    .await;
    r
}

async fn send_events(events: &Events, said: &mut mpsc::UnboundedReceiver<FromPlugin>, out: &mut (impl AsyncWrite + Unpin)) -> std::io::Result<()> {
    for e in events.drain() {
        send(&FromPlugin::Event(e), out).await?;
        // (a long list of chats, and someone talking meanwhile)
        send_calls(said, out).await?;
    }
    out.flush().await
}

async fn send_calls(said: &mut mpsc::UnboundedReceiver<FromPlugin>, out: &mut (impl AsyncWrite + Unpin)) -> std::io::Result<()> {
    while let Ok(m) = said.try_recv() {
        send(&m, out).await?;
    }
    Ok(())
}

async fn send(m: &FromPlugin, out: &mut (impl AsyncWrite + Unpin)) -> std::io::Result<()> {
    match wire::encode(m) {
        Ok(mut line) => {
            line.push('\n');
            out.write_all(line.as_bytes()).await
        }
        Err(e) => {
            eprintln!("an event couldn't be sent: {e}");
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    static SAID_GOODBYE: AtomicBool = AtomicBool::new(false);

    struct Parrot;

    impl Connector for Parrot {
        fn protocol(&self) -> &'static str {
            "parrot"
        }
        fn capabilities(&self) -> Capabilities {
            Capabilities::default()
        }
        fn run(&self, ctx: Ctx, _: Start, mut rx: Commands) -> BoxFuture {
            Box::pin(async move {
                while let Some(cmd) = rx.recv().await {
                    match cmd {
                        AccountCommand::Send { text, .. } => ctx.notice(text),
                        AccountCommand::Logout => {
                            ctx.notice("bye");
                            return;
                        }
                        _ => {}
                    }
                }
                SAID_GOODBYE.store(true, Ordering::SeqCst);
            })
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_task_that_keeps_its_thread_is_stuck() {
        // (the test itself isn't on one of the workers)
        let rest = || tokio::time::sleep(Duration::from_millis(150));
        rest().await;
        let mut w = Workers::now();
        rest().await;
        assert!(!w.stuck(), "nothing to do");
        // at work all the time, but on one thing after the other
        let busy = tokio::spawn(async {
            loop {
                std::thread::sleep(Duration::from_micros(100));
                tokio::task::yield_now().await;
            }
        });
        rest().await;
        w.stuck();
        rest().await;
        assert!(!w.stuck(), "busy");
        busy.abort();
        let held = tokio::spawn(async { std::thread::sleep(Duration::from_millis(700)) });
        rest().await;
        w.stuck();
        rest().await;
        assert!(w.stuck(), "held");
        held.await.unwrap();
        rest().await;
        w.stuck();
        rest().await;
        assert!(!w.stuck(), "let go");
    }

    #[tokio::test]
    async fn serves_accounts_and_ends_with_its_input() {
        let _turn = web::tests::TURNS.lock().await;
        SAID_GOODBYE.store(false, Ordering::SeqCst);
        let (mut zeux, stdin) = tokio::io::duplex(4096);
        let (stdout, from) = tokio::io::duplex(4096);
        let served = tokio::spawn(async move { serve_on(&Parrot, BufReader::new(stdin), stdout).await });
        let mut from = BufReader::new(from).lines();
        let start = |a: &str| ToPlugin::Start { account: a.into(), dir: "/nowhere".into(), start: Start::Restore };
        let cmd = |a: &str, cmd| ToPlugin::Command { account: a.into(), cmd };
        let say = |t: &str| AccountCommand::Send { room: "r".into(), text: t.into(), reply_to: None };
        let mut tell = String::from("not json\n\n");
        for m in [start("p/a"), start("p/b"), ToPlugin::Ping(7), cmd("p/a", say("one")), cmd("p/a", AccountCommand::Logout)] {
            tell += &(wire::encode(&m).unwrap() + "\n");
        }
        zeux.write_all(tell.as_bytes()).await.unwrap();
        let mut got = Vec::new();
        loop {
            match wire::decode::<FromPlugin>(&from.next_line().await.unwrap().unwrap()).unwrap() {
                FromPlugin::Alive { ping, stuck } => got.push(format!("alive {ping} {stuck}")),
                FromPlugin::Event(Event::Notice { account, text }) => got.push(format!("{account} {text}")),
                FromPlugin::Ended { account } => {
                    got.push(format!("{account} ended"));
                    break;
                }
                m => panic!("{m:?}"),
            }
        }
        assert_eq!(got, ["alive 0 false", "alive 7 false", "p/a one", "p/a bye", "p/a ended"]);
        // the other account is still there, and ends by itself when Zeux does
        assert!(!SAID_GOODBYE.load(Ordering::SeqCst));
        drop(zeux);
        served.await.unwrap().unwrap();
        assert!(SAID_GOODBYE.load(Ordering::SeqCst));
    }

    /// Zeux closes, and doesn't read what is said to it any longer before it says so.
    #[tokio::test]
    async fn accounts_end_well_when_nobody_listens() {
        let _turn = web::tests::TURNS.lock().await;
        SAID_GOODBYE.store(false, Ordering::SeqCst);
        let (mut zeux, stdin) = tokio::io::duplex(4096);
        let (stdout, from) = tokio::io::duplex(4096);
        let served = tokio::spawn(async move { serve_on(&Parrot, BufReader::new(stdin), stdout).await });
        let mut from = BufReader::new(from).lines();
        from.next_line().await.unwrap().unwrap();
        drop(from);
        for m in [ToPlugin::Start { account: "p/a".into(), dir: "/nowhere".into(), start: Start::Restore }, ToPlugin::Command { account: "p/a".into(), cmd: AccountCommand::Send { room: "r".into(), text: "one".into(), reply_to: None } }] {
            zeux.write_all((wire::encode(&m).unwrap() + "\n").as_bytes()).await.unwrap();
        }
        assert!(served.await.unwrap().is_err());
        assert!(SAID_GOODBYE.load(Ordering::SeqCst));
    }
}
