//! The calls of every platform (`zeux_core::voice`): their packets come here, from Zeux itself
//! or from a plugin, and the engine plays them and gives back the microphone's.
//!
//! What the user decides is applied here, whatever the platform does: the microphone opens
//! only for an account they joined a call on, one call at a time; mute, push-to-talk, each
//! person's volume and the devices.
//!
//! It all happens on a thread of its own, as opening the devices takes a moment.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use zeux_core::voice::{Audio, Back, Hear, Opening, Say, set_audio};
use zeux_core::{AccountCommand, Event, Events, VoiceConfig, person_volume};

use crate::{Engine, Settings};

/// How often who talks is looked at.
const TICK: Duration = Duration::from_millis(100);

enum Do {
    Open(Opening),
    Say(String, u32, Say),
    Asked(String, AccountCommand),
    Leave(String),
}

struct Calls(Mutex<Sender<Do>>);

impl Calls {
    fn tell(&self, d: Do) {
        let _ = self.0.lock().unwrap_or_else(|e| e.into_inner()).send(d);
    }
}

impl Audio for Calls {
    fn open(&self, o: Opening) {
        self.tell(Do::Open(o));
    }
    fn say(&self, account: &str, call: u32, say: Say) {
        self.tell(Do::Say(account.into(), call, say));
    }
    fn asked(&self, account: &str, cmd: &AccountCommand) {
        self.tell(Do::Asked(account.into(), cmd.clone()));
    }
    fn leave(&self, account: &str) {
        self.tell(Do::Leave(account.into()));
    }
}

/// Calls have sound from now on. Once, before the accounts start.
pub fn serve_calls() {
    let (tx, rx) = channel();
    if std::thread::Builder::new().name("zeux-calls".into()).spawn(move || run(rx)).is_ok() {
        set_audio(Arc::new(Calls(Mutex::new(tx))));
    }
}

/// The call under way.
struct Live {
    account: String,
    call: u32,
    bitrate: i32,
    events: Events,
    back: Arc<Back>,
    engine: Engine,
    /// The engine knows people by number.
    numbers: HashMap<String, u32>,
    /// Their names (what their volume is kept by), by number.
    names: HashMap<u32, String>,
    next: u32,
    talking: (Vec<String>, bool),
}

/// What the user set; kept from one call to the next.
#[derive(Default)]
struct User {
    /// The accounts they joined a call on.
    joined: HashSet<String>,
    mute: bool,
    deaf: bool,
    ptt_down: bool,
    config: VoiceConfig,
}

impl User {
    fn settings(&self, bitrate: i32) -> Settings {
        let c = &self.config;
        Settings {
            ptt: c.ptt,
            sensitivity: c.sensitivity,
            noise_suppression: c.noise_suppression,
            noise: c.noise.into(),
            auto_gain: c.auto_gain,
            bitrate,
            input: (!c.input.is_empty()).then(|| c.input.clone()),
            output: (!c.output.is_empty()).then(|| c.output.clone()),
        }
    }

    fn start(&self, bitrate: i32, back: &Arc<Back>) -> Result<Engine, String> {
        let back = back.clone();
        let e = Engine::start_as(self.settings(bitrate), (self.mute, self.deaf), Box::new(move |opus, last| back(Hear::Frame { opus, last })))?;
        e.set_ptt(self.ptt_down);
        Ok(e)
    }
}

impl Live {
    fn number(&mut self, user: String) -> u32 {
        let next = &mut self.next;
        *self.numbers.entry(user).or_insert_with(|| {
            *next += 1;
            *next
        })
    }

    fn volume(&self, n: u32) {
        if let Some(name) = self.names.get(&n) {
            self.engine.set_gain(n, person_volume(name));
        }
    }

    fn say(&mut self, say: Say, user: &User) {
        match say {
            Say::Frame { user, seq, opus, last } => {
                let n = self.number(user);
                self.engine.receive(n, seq, &opus, last);
            }
            Say::Person { user, name } => {
                let n = self.number(user);
                self.names.insert(n, name);
                self.volume(n);
            }
            Say::Gone { user } => {
                if let Some(n) = self.numbers.remove(&user) {
                    self.names.remove(&n);
                    self.engine.forget(n);
                }
            }
            Say::Bitrate(b) => {
                self.bitrate = b;
                self.engine.set_settings(user.settings(b));
            }
            Say::Start { .. } | Say::Stop => {}
        }
    }

    fn tick(&mut self) {
        for n in self.names.keys() {
            self.volume(*n);
        }
        let on = self.engine.speaking();
        let mut users: Vec<String> = self.numbers.iter().filter(|(_, n)| on.contains(n)).map(|(u, _)| u.clone()).collect();
        users.sort();
        self.talk((users, self.engine.talking()));
    }

    fn talk(&mut self, now: (Vec<String>, bool)) {
        if now != self.talking {
            self.talking = now.clone();
            self.events.send(Event::Talking { account: self.account.clone(), users: now.0, me: now.1 });
        }
    }

    fn end(mut self, why: &str) {
        self.talk((Vec::new(), false));
        let back = self.back.clone();
        // (the devices are closed by the time the platform hears)
        drop(self);
        back(Hear::Ended { why: why.into() });
    }
}

fn run(rx: Receiver<Do>) {
    let mut user = User::default();
    let mut live: Option<Live> = None;
    let mut ticked = Instant::now();
    loop {
        // (nothing to do but wait while there is no call)
        let d = match &live {
            None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            Some(_) => rx.recv_timeout(TICK.saturating_sub(ticked.elapsed())),
        };
        match d {
            Ok(Do::Open(o)) => {
                if !user.joined.contains(&o.account) {
                    (o.back)(Hear::Ended { why: "you aren't in a call there".into() });
                    continue;
                }
                if let Some(l) = live.take() {
                    // (the same account starting over: no news)
                    let why = if l.account == o.account { "" } else { "another call began" };
                    l.end(why);
                }
                let back = Arc::new(o.back);
                match user.start(o.bitrate, &back) {
                    Ok(engine) => {
                        back(Hear::Started);
                        live = Some(Live {
                            account: o.account,
                            call: o.call,
                            bitrate: o.bitrate,
                            events: o.events,
                            back,
                            engine,
                            numbers: HashMap::new(),
                            names: HashMap::new(),
                            next: 0,
                            talking: (Vec::new(), false),
                        });
                    }
                    Err(why) => back(Hear::Ended { why }),
                }
            }
            Ok(Do::Say(account, call, say)) => {
                if live.as_ref().is_some_and(|l| l.account == account && l.call == call) {
                    if let Say::Stop = say {
                        live.take().unwrap().end("");
                    } else {
                        live.as_mut().unwrap().say(say, &user);
                    }
                }
            }
            Ok(Do::Asked(account, cmd)) => match cmd {
                AccountCommand::Voice { on: true } => {
                    user.joined.insert(account);
                }
                AccountCommand::Voice { on: false } => leave(&mut user, &mut live, &account),
                AccountCommand::SelfState { mute, deaf } => {
                    (user.mute, user.deaf) = (mute, deaf);
                    if let Some(l) = &live {
                        l.engine.set_muted(mute);
                        l.engine.set_deafened(deaf);
                    }
                }
                AccountCommand::Ptt(down) => {
                    user.ptt_down = down;
                    if let Some(l) = &live {
                        l.engine.set_ptt(down);
                    }
                }
                // (sent for each account)
                AccountCommand::VoiceConfig(c) if c != user.config => {
                    let devices = c.input != user.config.input || c.output != user.config.output;
                    user.config = c;
                    let Some(mut l) = live.take() else { continue };
                    if !devices {
                        l.engine.set_settings(user.settings(l.bitrate));
                        live = Some(l);
                        continue;
                    }
                    // the old ones close first: some can't be open twice
                    l.engine.stop();
                    match user.start(l.bitrate, &l.back) {
                        Ok(e) => {
                            l.engine = e;
                            live = Some(l);
                        }
                        Err(why) => l.end(&why),
                    }
                }
                _ => {}
            },
            Ok(Do::Leave(account)) => leave(&mut user, &mut live, &account),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        if ticked.elapsed() >= TICK {
            ticked = Instant::now();
            if let Some(l) = &mut live {
                l.tick();
            }
        }
    }
}

fn leave(user: &mut User, live: &mut Option<Live>, account: &str) {
    user.joined.remove(account);
    if live.as_ref().is_some_and(|l| l.account == account) {
        live.take().unwrap().end("");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use zeux_core::Ctx;

    /// Waits for `f` to be true of who talks on the account.
    async fn talking(ev: &Events, account: &str, f: impl Fn(&[String], bool) -> bool) {
        for _ in 0..200 {
            for e in ev.drain() {
                if let Event::Talking { account: a, users, me } = e {
                    if a == account && f(&users, me) {
                        return;
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("nobody talked as expected on {account}");
    }

    /// One test: there is one microphone.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_microphone_is_yours() {
        crate::clip::pretend();
        let (tx, rx) = channel();
        std::thread::spawn(move || run(rx));
        let calls = Arc::new(Calls(Mutex::new(tx)));
        set_audio(calls.clone());
        let ev = Events::new(|| {});
        let ctx = |id: &str| Ctx { id: id.into(), dir: PathBuf::new(), events: ev.clone() };
        let (a, b) = (ctx("p/a"), ctx("q/b"));
        let asked = |id: &str, cmd| calls.asked(id, &cmd);

        // nobody joined anything
        assert!(a.call(32_000).await.is_err());

        asked("p/a", AccountCommand::VoiceConfig(VoiceConfig { noise_suppression: false, sensitivity: 1.0, ..Default::default() }));
        asked("p/a", AccountCommand::Voice { on: true });
        let mut call = a.call(32_000).await.unwrap();
        // it's for this account only
        assert!(b.call(32_000).await.is_err());

        // the microphone, and someone heard back
        let (opus, _) = tokio::time::timeout(Duration::from_secs(10), call.next()).await.unwrap().unwrap();
        call.person("u1", "ana");
        call.hear("u1", 0, &opus, false);
        talking(&ev, "p/a", |u, _| u == ["u1"]).await;
        talking(&ev, "p/a", |u, _| u.is_empty()).await;
        talking(&ev, "p/a", |_, me| me).await;

        // muted: nothing gets to the platform
        asked("p/a", AccountCommand::SelfState { mute: true, deaf: false });
        talking(&ev, "p/a", |_, me| !me).await;
        while tokio::time::timeout(Duration::from_millis(100), call.next()).await.is_ok() {}
        assert!(tokio::time::timeout(Duration::from_secs(2), call.next()).await.is_err());
        asked("p/a", AccountCommand::SelfState { mute: false, deaf: false });
        assert!(tokio::time::timeout(Duration::from_secs(10), call.next()).await.unwrap().is_some());

        // push-to-talk with its key up is as good as muted; other devices don't end the call
        asked("p/a", AccountCommand::VoiceConfig(VoiceConfig { ptt: true, input: "other".into(), ..Default::default() }));
        while tokio::time::timeout(Duration::from_millis(500), call.next()).await.is_ok() {}
        asked("p/a", AccountCommand::Ptt(true));
        assert!(tokio::time::timeout(Duration::from_secs(10), call.next()).await.unwrap().is_some());

        // left: it's over at once, and stays so
        asked("p/a", AccountCommand::Voice { on: false });
        while call.next().await.is_some() {}
        assert_eq!(call.why(), "");
        assert!(a.call(32_000).await.is_err());

        // two joined: the later call is the one
        asked("p/a", AccountCommand::Voice { on: true });
        asked("q/b", AccountCommand::Voice { on: true });
        let mut first = a.call(32_000).await.unwrap();
        let mut second = b.call(32_000).await.unwrap();
        while first.next().await.is_some() {}
        assert_eq!(first.why(), "another call began");
        // (what the first still says is nothing to the second)
        drop(first);
        assert!(tokio::time::timeout(Duration::from_secs(10), second.next()).await.unwrap().is_some());
        assert!(crate::mic_level_db().is_some());
        drop(second);
        for _ in 0..100 {
            if crate::mic_level_db().is_none() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the microphone is still open");
    }
}
