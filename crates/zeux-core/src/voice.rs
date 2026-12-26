//! Calls, as a platform sees them. Zeux has the microphone, the speakers and all that is
//! done to the sound (noise suppression, voice detection, push-to-talk, mute, each person's
//! volume); a platform only carries Opus packets between it and its network:
//!
//! ```ignore
//! // on AccountCommand::Voice { on: true }, once you're in the channel
//! let mut call = ctx.call(48_000).await?;
//! loop {
//!     tokio::select! {
//!         mic = call.next() => match mic {
//!             Some((opus, last)) => {}  // to the network
//!             None => break,            // over; call.why() says why
//!         },
//!         // from the network: call.hear(user, seq, opus, last)
//!     }
//! }
//! // dropping it closes the microphone
//! ```
//!
//! It's the same in Zeux's own process and in a plugin's, where the packets go over the wire
//! ([`crate::wire`], base64 in the lines). Zeux tells who talks (`Event::Talking`) by itself.
//!
//! The microphone opens only for an account you joined a call on: for any other, and after
//! you left, [`Ctx::call`] fails. One call at a time.
//!
//! (A platform whose site makes the call itself, in the browser, says so with
//! `Capabilities::own_sound` and needs none of this. There the browser has the microphone, for as
//! long as the platform says you're in a call: `crate::web::Ask::Call`.)

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, RwLock};

use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::{AccountCommand, Ctx, Events};

/// Opus works at 48 kHz.
pub const RATE: u32 = 48_000;
/// Samples in one packet from the microphone: 20 ms, mono.
pub const FRAME: usize = 960;

/// What a platform says about its call.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Say {
    /// Open the microphone and the speakers; packets of about this many bit/s.
    Start { bitrate: i32 },
    Bitrate(i32),
    /// A packet from someone (`user`: as in `VoiceUserInfo::id`). `seq` counts 10 ms steps, so
    /// a gap is lost sound; `last`: they stopped talking.
    Frame {
        user: String,
        seq: u64,
        #[serde(with = "crate::wire::base64")]
        opus: Vec<u8>,
        #[serde(default)]
        last: bool,
    },
    /// The name someone is shown under, which their volume is kept by.
    Person { user: String, name: String },
    /// Someone left.
    Gone { user: String },
    Stop,
}

/// What it's told.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Hear {
    Started,
    /// 20 ms from the microphone; `last`: you stopped talking.
    Frame {
        #[serde(with = "crate::wire::base64")]
        opus: Vec<u8>,
        #[serde(default)]
        last: bool,
    },
    /// It's over, or couldn't start; `why` is empty when you left it.
    Ended { why: String },
}

pub type Back = Box<dyn Fn(Hear) + Send + Sync>;

/// A call to open.
pub struct Opening {
    pub account: String,
    /// Tells it from the account's calls before it.
    pub call: u32,
    pub bitrate: i32,
    pub events: Events,
    pub back: Back,
}

/// Where the sound is: zeux-voice in Zeux, the wire in a plugin.
pub trait Audio: Send + Sync {
    /// Answers `Hear::Started` or `Hear::Ended`, without holding up the caller.
    fn open(&self, o: Opening);
    fn say(&self, account: &str, call: u32, say: Say);
    /// What the user did about calls ([`about_sound`], `Voice` and `SelfState`), before the
    /// account hears of it.
    fn asked(&self, _account: &str, _cmd: &AccountCommand) {}
    /// The account isn't in a call any more, whatever its platform says.
    fn leave(&self, _account: &str) {}
}

static AUDIO: RwLock<Option<Arc<dyn Audio>>> = RwLock::new(None);

/// Set once, before the accounts start.
pub fn set_audio(a: Arc<dyn Audio>) {
    *AUDIO.write().unwrap_or_else(|e| e.into_inner()) = Some(a);
}

pub(crate) fn audio() -> Option<Arc<dyn Audio>> {
    AUDIO.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// The account isn't in a call any more: nothing it says opens the microphone again until you
/// join one.
pub fn leave(account: &str) {
    if let Some(a) = audio() {
        a.leave(account);
    }
}

/// Only Zeux's end needs these: the platforms never see them.
pub(crate) fn about_sound(cmd: &AccountCommand) -> bool {
    matches!(cmd, AccountCommand::Ptt(_) | AccountCommand::VoiceConfig(_))
}

/// Tells the sound what the user asked; whether the account is to hear it too.
pub(crate) fn asked(account: &str, cmd: &AccountCommand) -> bool {
    if about_sound(cmd) || matches!(cmd, AccountCommand::Voice { .. } | AccountCommand::SelfState { .. }) {
        if let Some(a) = audio() {
            a.asked(account, cmd);
        }
    }
    !about_sound(cmd)
}

/// A call under way. Dropping it ends it.
pub struct Call {
    account: String,
    call: u32,
    audio: Arc<dyn Audio>,
    rx: mpsc::UnboundedReceiver<Hear>,
    names: HashMap<String, String>,
    bitrate: i32,
    why: String,
}

impl Ctx {
    /// Opens the microphone and the speakers for this account's call; an error says why not.
    pub async fn call(&self, bitrate: i32) -> Result<Call, String> {
        static CALLS: AtomicU32 = AtomicU32::new(1);
        let audio = audio().ok_or("there is no sound here")?;
        let call = CALLS.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::unbounded_channel();
        let back: Back = Box::new(move |h| {
            let _ = tx.send(h);
        });
        // (made first: given up on while it opens, it's closed)
        let mut c = Call { account: self.id.clone(), call, audio: audio.clone(), rx, names: HashMap::new(), bitrate, why: String::new() };
        audio.open(Opening { account: self.id.clone(), call, bitrate, events: self.events.clone(), back });
        loop {
            match c.rx.recv().await {
                Some(Hear::Started) => return Ok(c),
                Some(Hear::Frame { .. }) => {}
                Some(Hear::Ended { why }) if !why.is_empty() => return Err(why),
                _ => return Err("the call ended".into()),
            }
        }
    }
}

impl Call {
    /// The next 20 ms from the microphone, and whether they're the last for now. `None`: the
    /// call is over. (Safe in a `select!`.)
    pub async fn next(&mut self) -> Option<(Vec<u8>, bool)> {
        loop {
            match self.rx.recv().await? {
                Hear::Frame { opus, last } => return Some((opus, last)),
                Hear::Ended { why } => {
                    self.why = why;
                    self.rx.close();
                }
                Hear::Started => {}
            }
        }
    }

    /// Why it's over: empty while it isn't, and when you left it.
    pub fn why(&self) -> &str {
        &self.why
    }

    /// A packet from `user` ([`Say::Frame`]).
    pub fn hear(&self, user: &str, seq: u64, opus: &[u8], last: bool) {
        self.say(Say::Frame { user: user.into(), seq, opus: opus.into(), last });
    }

    /// The name `user` is shown under ([`Say::Person`]); told once, however often it's called.
    pub fn person(&mut self, user: &str, name: &str) {
        if self.names.get(user).is_none_or(|n| n != name) {
            self.names.insert(user.into(), name.into());
            self.say(Say::Person { user: user.into(), name: name.into() });
        }
    }

    pub fn gone(&mut self, user: &str) {
        self.names.remove(user);
        self.say(Say::Gone { user: user.into() });
    }

    pub fn bitrate(&mut self, bitrate: i32) {
        if self.bitrate != bitrate {
            self.bitrate = bitrate;
            self.say(Say::Bitrate(bitrate));
        }
    }

    fn say(&self, say: Say) {
        self.audio.say(&self.account, self.call, say);
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        self.say(Say::Stop);
    }
}
