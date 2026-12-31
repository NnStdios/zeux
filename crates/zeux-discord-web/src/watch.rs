//! What others in the call show, their screens and cameras, and our own camera. The hidden page shows
//! it, as it does in any browser; its pictures are taken there one by one and go to Zeux
//! ([`Event::Video`]), only while they're on screen. The page itself is never seen.
//!
//! A screen goes on in the page while that shows a chat. A camera comes only where the page shows the
//! call, so it goes back there ([`Account::goes_back`]) whenever nothing else is done in it.

use std::time::Duration;

use tokio::task::JoinHandle;
use tokio::time::Instant;
use zeux_plugin::web::{Hand, Page};
use zeux_plugin::{Ctx, Event};

use super::write::{self, Failed, Job, What};
use super::{Account, far};

/// The numbers they're looked at by ([`Hand::view`]): somebody else's, and our own camera.
const THEIRS: u32 = 1;
const OURS: u32 = 2;
/// How wide their pictures are at most, and ours, which is only a small one.
const WIDE: u32 = 1920;
const SMALL: u32 = 480;
/// How long the page stays at a chat before it goes back to the call.
const STAYS: Duration = Duration::from_secs(3);
/// So many times in a row it may give no picture for a reason, a second apart.
const MISSES: u32 = 5;

/// What somebody shows, on screen in Zeux.
pub(super) struct Shown {
    user: String,
    camera: bool,
    frames: Option<Frames>,
}

/// The pictures on their way; none come once this is dropped.
pub(super) struct Frames {
    hand: Hand,
    view: u32,
    task: JoinHandle<()>,
}

impl Drop for Frames {
    fn drop(&mut self) {
        self.task.abort();
        let (hand, view) = (self.hand, self.view);
        tokio::spawn(async move { hand.view(view, None).await });
    }
}

impl Frames {
    fn of(ctx: &Ctx, hand: Hand, view: u32, user: String, camera: bool) -> Frames {
        let (ctx, width) = (ctx.clone(), if view == OURS { SMALL } else { WIDE });
        let task = tokio::spawn(async move {
            let video = |picture| Event::Video { account: ctx.id.clone(), user: user.clone(), camera, picture };
            // (two are asked for at once: the one is on its way while the other is made)
            let (mut now, mut then) = (Box::pin(hand.picture(view, width)), Box::pin(hand.picture(view, width)));
            let mut misses = 0;
            while misses < MISSES {
                match now.await {
                    Ok(p) => {
                        misses = 0;
                        if !p.is_empty() {
                            ctx.send(video(p));
                        }
                    }
                    Err(e) => {
                        eprintln!("{}: no picture of the call: {e}", ctx.id);
                        misses += 1;
                        tokio::time::sleep(Duration::from_secs(1)).await;
                    }
                }
                (now, then) = (then, Box::pin(hand.picture(view, width)));
            }
            ctx.send(video(vec![]));
        });
        Frames { hand, view, task }
    }
}

impl Account {
    /// The user looks at what somebody in the call shows, or no longer.
    pub(super) fn watch(&mut self, user: String, camera: bool, on: bool) {
        let same = self.shown.as_ref().is_some_and(|s| s.user == user && s.camera == camera);
        if !on {
            if same {
                self.look_away();
            }
            return;
        }
        if same {
            return;
        }
        let room = self.call.as_ref().filter(|c| c.is_there()).map(|c| c.room().to_string());
        let shows = room.as_ref().and_then(|r| self.st.as_ref()?.voice_in(r, &user)).is_some_and(|v| if camera { v.camera } else { v.live });
        // (the id goes into a script)
        if !shows || user == self.me.id || !user.bytes().all(|b| b.is_ascii_digit()) {
            self.ctx.notice(if room.is_some() { "That isn't shown any longer." } else { "You can watch it once you're in the call." });
            return self.ctx.send(Event::Video { account: self.ctx.id.clone(), user, camera, picture: vec![] });
        }
        // (another screen takes the place of the one before by itself)
        if self.shown.as_ref().is_some_and(|s| s.camera || camera) {
            self.look_away();
        }
        self.jobs.retain(|j| !matches!(j.what, What::Watch { .. }));
        self.shown = Some(Shown { user: user.clone(), camera, frames: None });
        self.call_job(What::Watch { user, camera, view: THEIRS });
    }

    fn look_away(&mut self) {
        let Some(old) = self.shown.take() else { return };
        self.ctx.send(Event::Video { account: self.ctx.id.clone(), user: old.user.clone(), camera: old.camera, picture: vec![] });
        let waits = |j: &Job| matches!(&j.what, What::Watch { user, .. } if *user == old.user);
        let begun = !self.jobs.iter().any(waits);
        self.jobs.retain(|j| !waits(j));
        let still = self.call.as_ref().and_then(|c| self.st.as_ref()?.voice_in(c.room(), &old.user)).is_some_and(|v| v.live);
        if begun && !old.camera && still {
            self.call_job(What::Unwatch { user: old.user });
        }
    }

    /// Whoever is watched stopped showing it, or left the call.
    pub(super) fn still_shown(&mut self) {
        let Some(s) = &self.shown else { return };
        let there = self.call.as_ref().and_then(|c| self.st.as_ref()?.voice_in(c.room(), &s.user));
        if !there.is_some_and(|v| if s.camera { v.camera } else { v.live }) {
            self.look_away();
        }
    }

    /// The call is over, or what the page showed of it.
    pub(super) fn nothing_shown(&mut self) {
        if let Some(s) = self.shown.take() {
            self.ctx.send(Event::Video { account: self.ctx.id.clone(), user: s.user, camera: s.camera, picture: vec![] });
        }
        self.no_camera();
        self.back_at = None;
    }

    /// Our camera isn't on any longer.
    pub(super) fn no_camera(&mut self) {
        if self.mirror.take().is_some() {
            self.ctx.send(Event::Video { account: self.ctx.id.clone(), user: String::new(), camera: true, picture: vec![] });
        }
    }

    /// The user turns their camera on in the call, or off, or takes another one.
    pub(super) fn camera(&mut self, on: bool, name: String) {
        let Some(call) = self.call.as_mut().filter(|c| c.is_there()) else {
            if on {
                self.ctx.notice("The camera can be turned on once you're in the call.");
            }
            return;
        };
        let anew = on && call.films.as_ref().is_some_and(|f| *f != name);
        call.films = on.then(|| name.clone());
        if anew {
            // (what is looked at is the old one's picture)
            self.no_camera();
        }
        self.jobs.retain(|j| !matches!(j.what, What::Camera { .. }));
        self.call_job(What::Camera { on, name, anew, me: self.me.id.clone(), view: OURS });
    }

    /// Which cameras the page can have, by name.
    pub(super) fn cameras(&self, page: Option<&Page>) {
        let Some(page) = page.filter(|_| self.call.as_ref().is_some_and(|c| c.is_there())) else { return };
        let (ctx, hand) = (self.ctx.clone(), page.hand());
        tokio::spawn(async move {
            let there = hand.run("navigator.mediaDevices.enumerateDevices().then(all => all.filter(d => d.kind === 'videoinput' && d.label).map(d => d.label))").await;
            let mut names: Vec<String> = there.ok().and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
            let mut seen = std::collections::HashSet::new();
            names.retain(|n| seen.insert(n.clone()));
            ctx.send(Event::Cameras { account: ctx.id.clone(), names });
        });
    }

    /// It's being turned on right now (another one in its place: it's off for a moment).
    pub(super) fn camera_begins(&self) -> bool {
        let on = |j: &Job| matches!(j.what, What::Camera { on: true, .. });
        self.jobs.iter().any(on) || self.doing.iter().any(|(j, _)| on(j)) || self.aside.iter().any(|(j, _)| on(j))
    }

    /// The page looks at it now, or it didn't work.
    pub(super) fn looked(&mut self, page: &Page, user: String, camera: bool, r: Result<(), String>) {
        let wanted = self.shown.as_ref().is_some_and(|s| s.user == user && s.camera == camera);
        match r {
            Ok(()) if wanted => {
                let frames = Frames::of(&self.ctx, page.hand(), THEIRS, user, camera);
                if let Some(s) = &mut self.shown {
                    s.frames = Some(frames);
                }
            }
            // (the user looked away meanwhile)
            Ok(()) if self.shown.is_none() => {
                let hand = page.hand();
                tokio::spawn(async move { hand.view(THEIRS, None).await });
            }
            Err(why) if wanted => {
                let name = self.st.as_ref().map(|st| st.user_name(&user)).unwrap_or_default();
                self.ctx.notice(format!("Couldn't show {name}'s {}: {why}.", if camera { "camera" } else { "screen" }));
                self.look_away();
            }
            _ => {}
        }
    }

    /// Our camera was turned on or off in the page, or it wasn't.
    pub(super) fn turned(&mut self, page: &Page, on: bool, r: Result<(), String>) {
        match (on, r) {
            (true, Ok(())) => self.mirror = Some(Frames::of(&self.ctx, page.hand(), OURS, String::new(), true)),
            (true, Err(why)) => {
                page.hand().camera(false);
                if let Some(call) = &mut self.call {
                    call.films = None;
                }
                self.ctx.notice(format!("Your camera isn't on: {why}."));
                self.say_call();
            }
            (false, Ok(())) => {
                page.hand().camera(false);
                self.no_camera();
            }
            (false, Err(_)) => self.over(Some(page), "Discord's page didn't turn your camera off, so Zeux left the call".into()),
        }
    }

    /// A camera needs the page at the call: it's taken there in a moment.
    pub(super) fn goes_back(&mut self) {
        let camera = self.mirror.is_some() || self.shown.as_ref().is_some_and(|s| s.camera);
        self.back_at = camera.then(|| Instant::now() + STAYS);
    }

    pub(super) fn back_at(&self) -> Instant {
        self.back_at.unwrap_or_else(far)
    }

    pub(super) fn go_back(&mut self, page: &Page) {
        // (messages the user waits for come first)
        if self.waits.is_some() {
            return self.goes_back();
        }
        self.back_at = None;
        let Some(call) = self.call.as_ref().filter(|c| c.is_there()) else { return };
        // (what's done there now ends with the page at the chat, and then this comes again)
        if self.doing.is_none() && self.aside.is_none() {
            let (hand, go) = (page.hand(), write::go(call.path()));
            tokio::spawn(async move { hand.run(&go).await });
        }
    }

    /// For [`Account::looked`] and [`Account::turned`]. "" for one that was called off.
    pub(super) fn why(r: &Result<serde_json::Value, Failed>) -> Result<(), String> {
        match r {
            Ok(_) => Ok(()),
            Err(Failed::No(why) | Failed::Stop(why)) => Err(why.clone()),
        }
    }
}
