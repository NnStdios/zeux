//! Calls: the user joins a voice channel in Zeux, or calls somebody in a DM, and the hidden page does
//! it, with its own list of channels and shortcuts. The page has the microphone and plays the others (`own_sound`); Zeux
//! shows who is in the call, and has its switches.
//!
//! - The page has the microphone, and is heard, only from the user's click until they leave
//!   ([`zeux_plugin::web::Page::call`]). Zeux never joins by itself, nor again after a call that broke.
//! - Whether we're in it is what Discord says of us (our own voice state), not what the page shows.
//! - Someone who turned the microphone off is never heard: where the page doesn't turn it off, the
//!   system keeps it from the browser, and the call goes on ([`zeux_plugin::web::Hand::silence`]).

use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

use serde_json::Value;
use tokio::time::Instant;
use zeux_discord::write as may;
use zeux_plugin::web::{Page, Sound};
use zeux_plugin::{Event, ShareQuality, VoiceStatus};

use super::write::{Failed, Job, What};
use super::{Account, address, far};

/// How long Discord may take to let us in, once the page did its part.
const LET_IN: Duration = Duration::from_secs(15);
/// The same after the page's connection to Discord began anew.
const BACK_IN: Duration = Duration::from_secs(30);
/// When it's looked at whether others hear us: some time after we're in, and once more.
const LOOKS: [Duration; 2] = [Duration::from_secs(2), Duration::from_secs(6)];

pub(super) struct Call {
    room: String,
    path: String,
    /// The page is on its way into it, or there.
    begun: bool,
    /// We're in it, and as Discord has us there: without a microphone, without sound.
    there: Option<(bool, bool)>,
    /// We share our screen in it, as Discord has it.
    shares: bool,
    /// And our camera is on.
    camera: bool,
    /// The one that is, or is about to be, as the user picked it ("": the usual one).
    pub(super) films: Option<String>,
    /// Then it's given up.
    until: Option<Instant>,
    /// Then it's looked at, after so many looks.
    look: Option<Instant>,
    looks: usize,
    /// The user knows that the page doesn't turn the microphone off itself.
    told: bool,
}

impl Call {
    pub(super) fn room(&self) -> &str {
        &self.room
    }

    pub(super) fn path(&self) -> &str {
        &self.path
    }

    pub(super) fn is_there(&self) -> bool {
        self.there.is_some()
    }
}

fn error(error: impl Into<String>) -> VoiceStatus {
    VoiceStatus { error: error.into(), ..Default::default() }
}

/// "screen:0:0", "window:1312:0"
fn is_source(what: &str) -> bool {
    let numbers = what.strip_prefix("screen:").or_else(|| what.strip_prefix("window:")).and_then(|n| n.split_once(':'));
    numbers.is_some_and(|(id, n)| [id, n].iter().all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())))
}

/// The voice states an event brings.
pub(super) fn voices(t: &str, d: &Value) -> Vec<Value> {
    match t {
        "VOICE_STATE_UPDATE" => vec![d.clone()],
        "VOICE_STATE_UPDATE_BATCH" => d.get("voice_states").and_then(Value::as_array).cloned().unwrap_or_default(),
        _ => vec![],
    }
}

impl Account {
    fn voice(&self, status: VoiceStatus) {
        self.ctx.send(Event::Voice { account: self.ctx.id.clone(), status });
    }

    /// The user picked a voice channel, or a DM to call or be called in. From another call, it's
    /// joined at once; a new one is with the `Voice { on: true }` that comes next.
    pub(super) fn join(&mut self, page: Option<&Page>, room: String) {
        let on = self.call.as_ref().is_some_and(|c| c.begun);
        if on && self.call.as_ref().is_some_and(|c| c.room == room) {
            return self.say_call();
        }
        match self.check(|st| may::join(st, &room).and_then(|_| address(st, &room).ok_or_else(|| "That voice channel isn't there any more".into()))) {
            Ok(path) => {
                self.call = Some(Call { room, path, begun: false, there: None, shares: false, camera: false, films: None, until: None, look: None, looks: 0, told: false });
                if on {
                    self.enter(page);
                }
            }
            Err(why) => self.over(page, why),
        }
    }

    pub(super) fn call_on(&mut self, page: Option<&Page>, on: bool) {
        match on {
            true if self.call.as_ref().is_some_and(|c| !c.begun) => self.enter(page),
            true => {}
            false => {
                self.hang_up(page);
                self.voice(VoiceStatus::default());
            }
        }
    }

    /// Zeux is told how it stands with the call.
    pub(super) fn say_call(&self) {
        let there = self.call.as_ref().is_some_and(|c| c.there.is_some());
        let (sharing, camera) = self.call.as_ref().map_or((false, false), |c| (c.shares, c.camera));
        let share_most = self.share_most();
        let share_note = if share_most.height < 2160 { "More needs Nitro or a boosted server".into() } else { String::new() };
        self.voice(VoiceStatus { on: there, udp: there, waiting: !there, sharing, camera, share_most, share_note, ..Default::default() });
    }

    /// The most Discord lets the user share in this call.
    fn share_most(&self) -> ShareQuality {
        let room = self.call.as_ref().map_or("", |c| c.room.as_str());
        let (height, fps) = self.st.as_ref().map_or((720, 30), |st| st.share_most(room));
        ShareQuality { height, fps }
    }

    fn enter(&mut self, page: Option<&Page>) {
        let Some(page) = page else { return self.over(None, "Discord's page isn't open just now".into()) };
        page.call(true);
        self.drop_call_jobs();
        let Some(call) = self.call.as_mut() else { return };
        call.begun = true;
        let job = Job::new(call.room.clone(), call.path.clone(), What::Join { mute: true, deaf: true });
        self.first(job);
        self.say_call();
    }

    /// Whatever was still to be done for a call isn't.
    fn drop_call_jobs(&mut self) {
        self.jobs.retain(|j| !j.what.of_a_call());
        for (job, way) in self.doing.iter().map(|(j, _)| (j, &self.way)).chain(self.aside.iter().map(|(j, w)| (j, w))) {
            if matches!(job.what, What::Join { .. } | What::Camera { .. } | What::Watch { .. } | What::Unwatch { .. } | What::Loud { .. }) {
                way.hurry.notify_one();
            }
        }
    }

    /// Something in the call the user is in.
    pub(super) fn call_job(&mut self, what: What) {
        let Some(call) = &self.call else { return };
        let job = Job::new(call.room.clone(), call.path.clone(), what);
        // (after what was to be done for it already)
        let at = self.jobs.iter().take_while(|j| j.what.of_a_call()).count();
        self.jobs.insert(at, job);
        self.make_way();
    }

    /// Before everything else that waits.
    fn first(&mut self, job: Job) {
        self.jobs.push_front(job);
        self.make_way();
    }

    fn hang_up(&mut self, page: Option<&Page>) {
        let Some(call) = self.call.take() else { return };
        self.watch_rings(None);
        self.nothing_shown();
        self.drop_call_jobs();
        if let Some(page) = page.filter(|_| call.begun) {
            page.call(false);
            self.first(Job::new("", String::new(), What::Leave));
        }
    }

    /// The call ends here, and the user is told why.
    pub(super) fn over(&mut self, page: Option<&Page>, why: String) {
        eprintln!("{}: the call is over: {why}", self.ctx.id);
        self.hang_up(page);
        self.voice(error(why));
    }

    /// The microphone and the sound, off or on.
    pub(super) fn hush(&mut self, mute: bool, deaf: bool) {
        self.hushed = (mute, deaf);
        if self.call.as_ref().is_some_and(|c| c.begun) {
            self.even();
        }
    }

    /// The page's microphone and sound are to be as they are in Zeux.
    fn even(&mut self) {
        // (joining takes them along)
        if self.jobs.iter().any(|j| matches!(j.what, What::Join { .. })) {
            return;
        }
        self.jobs.retain(|j| !matches!(j.what, What::Hush { .. }));
        let (mute, deaf) = self.hushed;
        self.first(Job::new("", String::new(), What::Hush { mute, deaf }));
    }

    /// What Discord says of us: where we are, and whether we can be heard.
    pub(super) fn my_voice(&mut self, page: &Page, v: &Value) {
        let get = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("");
        let is = |k: &str| v.get(k).and_then(Value::as_bool).unwrap_or(false);
        if get("user_id") != self.me.id {
            return;
        }
        let (room, ours) = (get("channel_id").to_string(), get("session_id") == self.session);
        let there = self.call.as_ref().is_some_and(|c| c.there.is_some());
        match (ours, room.is_empty()) {
            // (another device of the user's, or their own window; one person is in one call)
            (false, false) if there => {
                let why = if self.window.is_some() { "you're in a call in Discord's own window now" } else { "you joined a call on another device" };
                self.over(Some(page), why.into())
            }
            (false, _) => {}
            (true, true) if there => self.over(Some(page), "Discord ended it for you".into()),
            (true, true) => {}
            // the page is in a call nobody wants, unless it's on its way out of it
            (true, false) if self.call.is_none() => {
                let leaves = |j: &Job| matches!(j.what, What::Leave);
                if !self.jobs.iter().any(leaves) && !self.doing.iter().any(|(j, _)| leaves(j)) && !self.aside.iter().any(|(j, _)| leaves(j)) {
                    page.call(false);
                    self.first(Job::new("", String::new(), What::Leave));
                }
            }
            (true, false) => self.in_call(page, room, (is("self_mute"), is("self_deaf")), (is("self_stream"), is("self_video"))),
        }
    }

    fn in_call(&mut self, page: &Page, room: String, as_is: (bool, bool), shows: (bool, bool)) {
        let path = self.st.as_ref().and_then(|st| address(st, &room)).unwrap_or_default();
        let Some(call) = self.call.as_mut() else { return };
        match call.there {
            // (still the one we come from)
            None if call.room != room => return,
            None => {
                (call.until, call.look, call.looks) = (None, Some(Instant::now() + LOOKS[0]), 0);
            }
            // somebody moved us
            Some(_) if call.room != room => (call.room, call.path) = (room, path),
            Some(_) => {}
        }
        let new = call.there.replace(as_is).is_none();
        let (shared, filmed) = (std::mem::replace(&mut call.shares, shows.0), std::mem::replace(&mut call.camera, shows.1));
        if (shared, filmed) != shows || new {
            self.say_call();
        }
        if filmed && !shows.1 && !self.camera_begins() {
            // (Discord may turn it off itself)
            if let Some(call) = &mut self.call {
                call.films = None;
            }
            page.hand().camera(false);
            self.no_camera();
        }
        if shared && !shows.0 {
            // (the page stops what it had of it; this ends it for sure)
            let hand = page.hand();
            tokio::spawn(async move { hand.sound(Sound::None).await });
        }
        if new {
            self.watch_rings(Some(page));
        }
        // nobody hears who doesn't want to be heard
        let (mute, deaf) = self.wanted();
        if (mute && !as_is.0) || (deaf && !as_is.1) {
            self.even();
        }
    }

    /// As Discord should have us: without the sound there's no microphone either.
    fn wanted(&self) -> (bool, bool) {
        (self.hushed.0 || self.hushed.1, self.hushed.1)
    }

    /// The user picked what to share in the call, or shares nothing any longer.
    pub(super) fn share(&mut self, what: Option<String>, sound: Sound, quality: ShareQuality) {
        if !self.call.as_ref().is_some_and(|c| c.there.is_some()) {
            if what.is_some() {
                self.ctx.notice("The screen can be shared once you're in the call.");
            }
            return;
        }
        if what.as_deref().is_some_and(|w| !w.is_empty() && !is_source(w)) {
            return;
        }
        let quality = quality.within(self.share_most());
        self.jobs.retain(|j| !matches!(j.what, What::Share { .. } | What::Unshare));
        self.first(Job::new("", String::new(), what.map_or(What::Unshare, |source| What::Share { source, sound, quality })));
    }

    /// The user makes somebody in the call louder or quieter for themself, or mutes them.
    pub(super) fn loud(&mut self, user: String, volume: f32, muted: bool) {
        let room = self.call.as_ref().filter(|c| c.there.is_some()).map(|c| c.room.clone());
        let here = room.as_ref().is_some_and(|r| self.st.as_ref().is_some_and(|st| st.voice_in(r, &user).is_some()));
        // (the id goes into a script)
        if !here || user == self.me.id || !user.bytes().all(|b| b.is_ascii_digit()) {
            return self.ctx.notice("How loud somebody is on Discord can be set while you're in a call with them.");
        }
        // (a slider that's still moving: only where it is now)
        self.jobs.retain(|j| !matches!(&j.what, What::Loud { user: u, .. } if *u == user));
        self.call_job(What::Loud { user, percent: (volume.clamp(0.0, 2.0) * 100.0).round() as u32, muted });
    }

    /// The page's connection to Discord began anew: it goes back into the call by itself.
    pub(super) fn call_again(&mut self) {
        if let Some(call) = self.call.as_mut().filter(|c| c.there.is_some()) {
            call.there = None;
            call.until = Some(Instant::now() + BACK_IN);
            self.say_call();
        }
    }

    /// When the call has to be looked at.
    pub(super) fn call_at(&self) -> Instant {
        self.call.iter().flat_map(|c| [c.until, c.look]).flatten().min().unwrap_or_else(far)
    }

    pub(super) fn look(&mut self, page: &Page) {
        let (want, now, microphone) = (self.wanted(), Instant::now(), self.microphone);
        let Some(call) = self.call.as_mut() else { return };
        if call.until.is_some_and(|t| t <= now) {
            return self.over(Some(page), "Discord didn't let you in".into());
        }
        if call.look.is_none_or(|t| t > now) {
            return;
        }
        call.look = None;
        call.looks += 1;
        let (Some(as_is), first) = (call.there, call.looks < LOOKS.len()) else { return };
        let unheard = !want.0 && (as_is.0 || !microphone);
        if (as_is != want || unheard) && first {
            call.look = Some(now + LOOKS[1]);
            self.even();
        } else if unheard {
            self.ctx.notice("The others in the call don't hear you: Discord's page has no microphone. Is one connected, and may apps use it (on Windows: Settings → Privacy & security → Microphone)?");
        }
    }

    /// The page did its part of a call, or didn't.
    pub(super) fn called(&mut self, page: &Page, job: Job, r: Result<Value, Failed>) {
        if let (What::Share { .. }, Ok(Value::String(why))) = (&job.what, &r) {
            eprintln!("{}: the screen is shared without the sound: {why}", self.ctx.id);
            self.ctx.notice(format!("Your screen is shared without its sound: {why}."));
        }
        if let (What::Hush { .. }, Ok(Value::String(why)), Some(call)) = (&job.what, &r, &mut self.call) {
            eprintln!("{}: the system keeps the microphone from the page, which doesn't turn it off: {why}", self.ctx.id);
            if !std::mem::replace(&mut call.told, true) {
                self.ctx.notice("Discord's page didn't turn your microphone off, so Zeux keeps it from Discord. Nobody hears you, but the others may see you as not muted.");
            }
        }
        let why = Self::why(&r).err();
        if let Some(why) = why.as_ref().filter(|w| !w.is_empty()) {
            eprintln!("{}: {} didn't work: {why}", self.ctx.id, job.what.name());
        }
        match (job.what, why) {
            // (called off: the user went elsewhere meanwhile)
            (What::Join { .. }, Some(why)) if why.is_empty() => {}
            (What::Join { .. }, why) => {
                let Some(call) = self.call.as_mut().filter(|c| c.begun && c.room == job.room) else { return };
                match why {
                    Some(why) => self.over(Some(page), why),
                    None if call.there.is_none() => call.until = Some(Instant::now() + LET_IN),
                    None => {}
                }
            }
            // (called off with the call)
            (What::Camera { .. } | What::Watch { .. } | What::Unwatch { .. }, Some(why)) if why.is_empty() => {}
            (What::Loud { user, .. }, Some(why)) if !why.is_empty() && self.call.is_some() => {
                let name = self.st.as_ref().map(|st| st.user_name(&user)).unwrap_or_default();
                self.ctx.notice(format!("How loud {name} is couldn't be changed: {why}."));
            }
            (What::Watch { user, camera, .. }, why) => self.looked(page, user, camera, why.map_or(Ok(()), Err)),
            (What::Camera { on, .. }, why) if self.call.is_some() => self.turned(page, on, why.map_or(Ok(()), Err)),
            (What::Unwatch { user }, Some(_)) if self.call.is_some() => {
                let name = self.st.as_ref().map(|st| st.user_name(&user)).unwrap_or_default();
                self.ctx.notice(format!("Discord's page still has {name}'s screen, which Zeux doesn't show any longer. It ends with the call."));
            }
            // a page that doesn't leave the call is closed, and with it the call
            (What::Leave, Some(_)) if self.call.is_none() => self.anew = true,
            // (neither the page nor the system: only then)
            (What::Hush { mute, deaf }, Some(_)) if (mute || deaf) && self.call.is_some() => {
                self.over(Some(page), "your microphone couldn't be turned off, neither in Discord's page nor in the system, so Zeux left the call".into());
            }
            (What::Share { .. }, Some(why)) if self.call.is_some() => {
                self.ctx.notice(format!("Your screen isn't shared: {why}."));
                self.say_call();
            }
            (What::Unshare, Some(_)) if self.call.as_ref().is_some_and(|c| c.shares) => {
                self.over(Some(page), "Discord's page didn't stop sharing your screen, so Zeux left the call".into());
            }
            // (else it's looked at once more)
            (What::Hush { .. }, Some(why)) if self.call.as_ref().is_some_and(|c| c.look.is_none()) => self.ctx.notice(format!("Your microphone couldn't be turned on: {why}.")),
            _ => {}
        }
    }

    /// The page is gone, and with it the call.
    pub(super) fn drop_call(&mut self) {
        if self.call.is_some() {
            self.over(None, "Discord's page closed".into());
        }
    }

    /// Whether somebody calls the user, as Discord says it.
    pub(super) fn rung(&mut self, t: &str, d: &Value) {
        let id = d.get("channel_id").and_then(Value::as_str).unwrap_or("");
        let rings = d.get("ringing").and_then(Value::as_array).is_some_and(|r| r.iter().any(|u| u.as_str() == Some(&self.me.id)));
        match t {
            "CALL_CREATE" | "CALL_UPDATE" if rings => self.ring(Some(id)),
            "CALL_CREATE" | "CALL_UPDATE" | "CALL_DELETE" if self.ringing.as_deref() == Some(id) => self.ring(None),
            _ => {}
        }
    }

    /// The chat whose call rings here now. Zeux is told; whether it's taken is for the user.
    pub(super) fn ring(&mut self, room: Option<&str>) {
        if self.ringing.as_deref() == room {
            return;
        }
        let tell = |room: String, on| self.ctx.send(Event::Ring { account: self.ctx.id.clone(), room, on });
        if let Some(old) = self.ringing.take() {
            tell(old, false);
        }
        self.ringing = room.map(str::to_string);
        if let Some(new) = self.ringing.clone() {
            tell(new, true);
        }
        self.rings.store(room.is_some(), Relaxed);
    }

    /// The user doesn't take it.
    pub(super) fn decline(&mut self, room: String) {
        if self.ringing.as_ref() == Some(&room) && self.may(|_| Ok(())).is_some() {
            self.first(Job::new(room, "/channels/@me".into(), What::Decline));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::is_source;

    #[test]
    fn what_can_be_shared() {
        assert!(["screen:0:0", "window:1312:0"].iter().all(|w| is_source(w)));
        assert!(!["", "screen:", "screen:0", "web:1:0", "window:'+x:0", "screen:0:"].iter().any(|w| is_source(w)));
    }
}
