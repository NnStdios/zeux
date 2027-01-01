//! Watching what somebody in your call shows, their screen or their camera (ui/watch.slint), and
//! your own camera's small picture. The pictures come from the call's account one by one, as JPEGs
//! ([`zeux_core::Event::Video`]), and are drawn as they come: one that's late is left out.

use std::cell::RefCell;
use std::sync::{Condvar, Mutex, OnceLock};

use slint::{ComponentHandle, Image, Rgba8Pixel, SharedPixelBuffer, Weak};
use zeux_core::{AccountCommand, media};

use crate::{App, AppWindow, CallPerson, CallView, VoiceUser, backend, calls, st};

/// No picture is larger than this on its longer side.
const LARGEST: u32 = 2560;

/// Whose it is: a user of an account, and whether it's their camera.
#[derive(Clone, Debug, PartialEq)]
struct Of {
    account: String,
    user: String,
    camera: bool,
}

thread_local! {
    static WATCHED: RefCell<Option<Of>> = const { RefCell::new(None) };
    static CAMERAS: RefCell<Option<Vec<String>>> = const { RefCell::new(None) };
}

/// The next picture to be made ready, of what is watched and of your own camera.
#[derive(Default)]
struct Next {
    theirs: Option<(Of, Vec<u8>)>,
    own: Option<Vec<u8>>,
}

type Waiting = (Mutex<Next>, Condvar);

/// They're made ready on a thread of their own, one after the other.
fn waiting(ui: &AppWindow) -> &'static Waiting {
    static WAITING: OnceLock<&'static Waiting> = OnceLock::new();
    WAITING.get_or_init(|| {
        let w: &'static Waiting = Box::leak(Box::default());
        let ui = ui.as_weak();
        std::thread::Builder::new().name("call-pictures".into()).spawn(move || work(w, &ui)).expect("a thread");
        w
    })
}

fn work((next, comes): &Waiting, ui: &Weak<AppWindow>) {
    let ready = |jpeg: &[u8]| {
        let p = media::decode(jpeg, LARGEST).ok()?;
        Some(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&p.rgba, p.width, p.height))
    };
    loop {
        let n = {
            let Ok(n) = next.lock() else { return };
            let Ok(mut n) = comes.wait_while(n, |n| n.theirs.is_none() && n.own.is_none()) else { return };
            std::mem::take(&mut *n)
        };
        let own = n.own.and_then(|j| ready(&j));
        let theirs = n.theirs.and_then(|(of, j)| Some((of, ready(&j)?)));
        let shown = ui.upgrade_in_event_loop(move |ui| {
            let s = st(&ui);
            if let Some(p) = own.filter(|_| s.get_camera_on()) {
                s.set_camera_picture(Image::from_rgba8(p));
            }
            // (something else may be watched by now)
            if let Some((_, p)) = theirs.filter(|(of, _)| WATCHED.with_borrow(|w| w.as_ref() == Some(of))) {
                s.set_stream_picture(Image::from_rgba8(p));
            }
        });
        if shown.is_err() {
            return;
        }
    }
}

/// The next picture of a call (`user` is empty: your own camera). An empty one: it's over.
pub fn comes(ui: &AppWindow, account: String, user: String, camera: bool, picture: Vec<u8>) {
    if backend::call_account().as_deref() != Some(account.as_str()) {
        return;
    }
    if user.is_empty() {
        if picture.is_empty() {
            return st(ui).set_camera_picture(Image::default());
        }
        return put(ui, |n| n.own = Some(picture));
    }
    let of = Of { account, user, camera };
    if WATCHED.with_borrow(|w| w.as_ref() != Some(&of)) {
        return;
    }
    if picture.is_empty() {
        WATCHED.take();
        return closed(ui);
    }
    put(ui, |n| n.theirs = Some((of, picture)));
}

fn put(ui: &AppWindow, what: impl FnOnce(&mut Next)) {
    if ui.window().is_minimized() {
        return;
    }
    let (next, comes) = waiting(ui);
    if let Ok(mut n) = next.lock() {
        what(&mut n);
        comes.notify_one();
    }
}

/// Somebody's screen, or their camera, comes on screen.
pub fn watch(app: &App, ui: &AppWindow, user: &str, camera: bool) {
    let s = st(ui);
    let who = calls::others().into_iter().find(|w| w.id == user);
    let (Some(account), Some(who)) = (backend::call_account().filter(|_| s.get_in_voice()), who) else {
        return backend::toast(ui, if camera { "Join the call to see their camera" } else { "Join the call to watch their screen" });
    };
    if !backend::caps(account.split('/').next().unwrap_or("")).watches {
        return backend::toast(ui, "Watching that isn't built yet");
    }
    let of = Of { account, user: user.to_string(), camera };
    if WATCHED.with_borrow(|w| w.as_ref() == Some(&of)) {
        return;
    }
    backend::account_cmd(&of.account, AccountCommand::See { user: of.user.clone(), camera, on: true });
    begins(app, ui, of, who);
}

fn begins(app: &App, ui: &AppWindow, of: Of, who: VoiceUser) {
    let s = st(ui);
    s.set_stream_user(who.name);
    s.set_stream_initials(who.initials);
    s.set_stream_avatar(who.avatar);
    s.set_stream_color(who.color);
    s.set_stream_title(backend::call_name(app, ui).into());
    s.set_stream_camera(of.camera);
    s.set_stream_picture(Image::default());
    s.set_viewing_stream(true);
    WATCHED.set(Some(of));
    calls::show(app, ui);
}

/// For the scripted runs: somebody's made-up picture, and no account is asked for it.
pub fn pretend(app: &App, ui: &AppWindow, account: &str, user: &str, camera: bool, picture: Option<Image>) {
    if let Some(who) = calls::others().into_iter().find(|w| w.id == user) {
        begins(app, ui, Of { account: account.into(), user: user.into(), camera }, who);
        st(ui).set_stream_picture(picture.unwrap_or_default());
    }
}

/// The user has seen enough.
pub fn close(ui: &AppWindow) {
    if let Some(of) = WATCHED.take() {
        backend::account_cmd(&of.account, AccountCommand::See { user: of.user, camera: of.camera, on: false });
    }
    closed(ui);
}

fn closed(ui: &AppWindow) {
    full(ui, false);
    let s = st(ui);
    s.set_viewing_stream(false);
    s.set_stream_picture(Image::default());
}

/// Over the whole screen, or in its box again.
pub fn full(ui: &AppWindow, on: bool) {
    let s = st(ui);
    if s.get_stream_full() != on {
        s.set_stream_full(on);
        crate::player::fill_screen(ui, on);
    }
}

/// Your camera, on or off in your call.
pub fn camera(ui: &AppWindow) {
    let Some(account) = backend::call_account() else { return };
    if !backend::caps(account.split('/').next().unwrap_or("")).camera {
        return backend::toast(ui, "Video calls aren't built yet");
    }
    let on = !st(ui).get_camera_on();
    if on {
        backend::toast(ui, "Turning your camera on…");
    }
    backend::account_cmd(&account, AccountCommand::Camera { on, name: st(ui).get_camera_name().into() });
}

/// Which cameras there are is asked for, for the camera button's menu; until they come it has those
/// that were there the last time.
pub fn ask_cameras() {
    if let Some(account) = backend::call_account() {
        backend::account_cmd(&account, AccountCommand::Cameras);
    }
}

/// They came.
pub fn cameras_are(ui: &AppWindow, account: &str, names: Vec<String>) {
    if backend::call_account().as_deref() == Some(account) && CAMERAS.replace(Some(names.clone())).as_ref() != Some(&names) {
        crate::menus::cameras_came(ui);
    }
}

/// Those there are, once it's known.
pub fn cameras() -> Option<Vec<String>> {
    CAMERAS.with_borrow(Clone::clone)
}

/// This one from now on ("": the usual one), also in place of another that is on.
pub fn take_camera(ui: &AppWindow, name: &str) {
    let s = st(ui);
    if s.get_camera_name() == name {
        return;
    }
    s.set_camera_name(name.into());
    s.invoke_caret_changed();
    if let Some(account) = backend::call_account().filter(|_| s.get_camera_on()) {
        backend::account_cmd(&account, AccountCommand::Camera { on: true, name: name.into() });
    }
}

/// It's on, or it isn't, as the platform says.
pub fn filmed(ui: &AppWindow, on: bool) {
    let s = st(ui);
    if s.get_camera_on() != on {
        s.set_camera_on(on);
        s.set_camera_picture(Image::default());
    }
}

/// The call is over, and all that was seen of it.
pub fn over(ui: &AppWindow) {
    filmed(ui, false);
    if WATCHED.take().is_some() {
        closed(ui);
    }
}

/// All there is to watch in a call of these people.
pub fn views(people: &[CallPerson]) -> Vec<CallView> {
    let on = WATCHED.with_borrow(|w| w.as_ref().map(|w| (w.user.clone(), w.camera)));
    let of = |p: &CallPerson, camera: bool| CallView {
        user: p.who.id.clone(),
        name: p.who.name.clone(),
        avatar: p.who.avatar.clone(),
        initials: p.who.initials.clone(),
        color: p.who.color,
        camera,
        here: on.as_ref().is_some_and(|(u, c)| p.who.id == u.as_str() && *c == camera),
    };
    let there = people.iter().filter(|p| p.here && !p.who.is_me && !p.who.id.is_empty());
    there.flat_map(|p| [p.who.streaming.then(|| of(p, false)), p.who.camera.then(|| of(p, true))]).flatten().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_there_is_to_watch() {
        let one = |id: &str, streaming, camera, is_me, here| CallPerson { who: VoiceUser { id: id.into(), streaming, camera, is_me, ..Default::default() }, here, rings: false };
        let people = [one("1", true, true, false, true), one("2", false, false, false, true), one("3", false, true, false, true), one("", true, true, true, true), one("4", true, false, false, false)];
        WATCHED.set(Some(Of { account: "a/b".into(), user: "1".into(), camera: true }));
        let v: Vec<_> = views(&people).into_iter().map(|v| (v.user.to_string(), v.camera, v.here)).collect();
        assert_eq!(v, [("1".into(), false, false), ("1".into(), true, true), ("3".into(), true, false)]);
    }
}
