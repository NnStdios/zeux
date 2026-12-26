//! The call you're in, and the open DM's, as they are drawn: who is there, who talks, who is still
//! being called, and for how long it has gone on.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use slint::{Model, ModelRc, VecModel};

use crate::{App, AppWindow, CallPerson, VoiceUser, backend, me_user, st, voice_spot};

/// So long nobody is said not to answer: the other side may not have said yet that it rings there.
const RINGS_SOON: Duration = Duration::from_secs(5);

struct Shown {
    /// Of the call you're in.
    mine: Rc<VecModel<CallPerson>>,
    /// Of the open DM's.
    here: Rc<VecModel<CallPerson>>,
    going: Option<Going>,
}

/// How far the call you're in is.
struct Going {
    of: (String, String),
    /// You're in it since, and since then you aren't alone.
    there: Option<Instant>,
    met: Option<Instant>,
}

thread_local! {
    static SHOWN: RefCell<Option<Shown>> = const { RefCell::new(None) };
}

/// Both calls once more. (It's looked at all the time: only what changed is drawn again.)
pub fn show(app: &App, ui: &AppWindow) {
    let s = st(ui);
    let open = backend::room_key(app).filter(|_| app.dm.is_some());
    let direct = backend::direct_call().filter(|_| s.get_in_voice());
    let here = open.as_ref().map(|k| backend::people_of_dm(ui, k, direct.as_ref() == Some(k))).unwrap_or_default();
    let at = match open {
        Some(k) if direct.as_ref() == Some(&k) => "in",
        Some(_) if here.iter().any(|p| p.here) => "on",
        _ => "",
    };
    let mine = match &direct {
        Some(_) if at == "in" => here.clone(),
        Some(k) => backend::people_of_dm(ui, k, true),
        None => voice_spot(app, ui).map(|(p, ws, sv, ch)| app.profiles[p].workspaces[ws].servers[sv].channels[ch].users.iter().map(|u| there(u.clone())).collect()).unwrap_or_default(),
    };
    let mine = if mine.is_empty() && s.get_in_voice() { vec![there(me_user(ui))] } else { mine };
    s.set_chat_call(at.into());

    let of = s.get_in_voice().then(|| direct.clone().or_else(backend::call_place).unwrap_or_default());
    let others = mine.iter().filter(|p| p.here && !p.who.is_me).count();
    let rings = mine.iter().any(|p| p.rings);
    let (note, time) = SHOWN.with_borrow_mut(|shown| {
        let shown = shown.get_or_insert_with(|| {
            let new = Shown { mine: Rc::default(), here: Rc::default(), going: None };
            s.set_call_people(ModelRc::from(new.mine.clone()));
            s.set_chat_people(ModelRc::from(new.here.clone()));
            new
        });
        set(&shown.mine, mine);
        set(&shown.here, if at.is_empty() { vec![] } else { here });
        let Some(of) = of else {
            shown.going = None;
            return Default::default();
        };
        if shown.going.as_ref().is_none_or(|g| g.of != of) {
            shown.going = Some(Going { of, there: None, met: None });
        }
        let Some(g) = shown.going.as_mut() else { return Default::default() };
        let now = Instant::now();
        if !s.get_voice_waiting() {
            g.there.get_or_insert(now);
            if others > 0 {
                g.met.get_or_insert(now);
            }
        }
        let alone = g.there.map(|t| t.elapsed());
        let note = note(!s.get_voice_waiting(), others, rings, direct.is_some() && g.met.is_none(), alone.unwrap_or_default());
        (note, g.met.map(|t| length(t.elapsed().as_secs())).unwrap_or_default())
    });
    if s.get_call_note() != note {
        s.set_call_note(note.into());
    }
    if s.get_call_time() != time.as_str() {
        s.set_call_time(time.into());
    }
}

fn there(who: VoiceUser) -> CallPerson {
    CallPerson { who, here: true, rings: false }
}

/// Who's in the DM's call you're in; none while it isn't one. (For the call's own window.)
pub fn direct_people() -> Vec<VoiceUser> {
    if backend::direct_call().is_none() {
        return vec![];
    }
    SHOWN.with_borrow(|s| s.as_ref().map(|s| s.mine.iter().filter(|p| p.here).map(|p| p.who).collect())).unwrap_or_default()
}

/// The rows as they are now, and only those that changed.
fn set(rows: &VecModel<CallPerson>, now: Vec<CallPerson>) {
    if rows.row_count() != now.len() {
        return rows.set_vec(now);
    }
    for (i, p) in now.into_iter().enumerate() {
        if rows.row_data(i).as_ref() != Some(&p) {
            rows.set_row_data(i, p);
        }
    }
}

/// What's said of the call besides who is in it; "" once it simply goes on. `first`: it's a DM's,
/// and nobody has come yet; you wait `alone` that long.
fn note(there: bool, others: usize, rings: bool, first: bool, alone: Duration) -> &'static str {
    match () {
        _ if !there => "Connecting…",
        _ if others > 0 => "",
        _ if rings || (first && alone < RINGS_SOON) => "Calling…",
        _ if first => "No answer",
        _ => "Nobody else is here",
    }
}

/// "0:07", "12:40", "1:02:03".
fn length(secs: u64) -> String {
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_call_says() {
        let long = Duration::from_secs(60);
        assert_eq!(note(false, 0, true, true, Duration::ZERO), "Connecting…");
        assert_eq!(note(true, 0, false, true, Duration::ZERO), "Calling…");
        assert_eq!(note(true, 0, true, true, long), "Calling…");
        assert_eq!(note(true, 0, false, true, long), "No answer");
        assert_eq!(note(true, 1, true, false, long), "");
        assert_eq!(note(true, 0, false, false, long), "Nobody else is here");
    }

    #[test]
    fn how_long() {
        assert_eq!([7, 760, 3723].map(length), ["0:07", "12:40", "1:02:03"]);
    }
}
