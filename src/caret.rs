//! The caret's motion, modelled on cursor-smith (github.com/sadsnake1/cursor-smith,
//! src/engine/carets.ts and src/paint/paint-smear.ts).
//!
//! Only the focused text field shows a caret, so there is one motion state. The field's
//! SmoothCaret reports where the caret should be (`CaretFx.target`, in its own coordinates),
//! and a frame timer here moves it there and writes back what to draw, relative to that target:
//!
//! - **Glide**: the caret's box (position and size) chases the target. "ease" closes a share of
//!   the gap each frame, "smooth" and "springy" are springs (critically damped and bouncy),
//!   "linear" runs at a fixed pace. Catch-up speed sets the rate; while typing, a backlog of
//!   several characters speeds it up so it never lags far behind.
//! - **Smear** (the caret deforms): two points follow the glide box. The leading point is a damped
//!   spring (it can overshoot and snap back), the trailing point a lag. Each corner of the box is
//!   a blend of the two: corners on the side it moves toward ride the leading point, the others
//!   the trailing one. So the caret itself stretches into a quad while it moves and squashes back
//!   when it lands. Optional: taper (the tail narrows to a point), conserve volume (long streaks
//!   get thinner) and a maximum length.
//!
//! The timer runs only while something moves.

use slint::{ComponentHandle, Timer, TimerMode};
use std::cell::RefCell;
use std::time::{Duration, Instant};

use crate::{AppWindow, Caret, CaretFx};

#[derive(Clone, Copy, Default, Debug, PartialEq)]
struct V {
    x: f32,
    y: f32,
}

impl V {
    fn new(x: f32, y: f32) -> V {
        V { x, y }
    }
    fn add(self, o: V) -> V {
        V::new(self.x + o.x, self.y + o.y)
    }
    fn sub(self, o: V) -> V {
        V::new(self.x - o.x, self.y - o.y)
    }
    fn mul(self, k: f32) -> V {
        V::new(self.x * k, self.y * k)
    }
    fn len(self) -> f32 {
        self.x.hypot(self.y)
    }
}

#[derive(Default)]
struct State {
    owner: i32,
    next_id: i32,
    /// target box (top-left, size), one character's width
    t: V,
    ts: V,
    char_w: f32,
    /// glide box and its velocity (springs)
    g: V,
    gv: V,
    gs: V,
    /// linear style: where the current run started and how far it is
    run_from: V,
    run_u: f32,
    /// smear points: leading (spring) and trailing (lag)
    lead: V,
    lead_v: V,
    trail: V,
    /// direction of travel, kept after it stops (decides which corners lead)
    dir: V,
    /// typing: low-passed backlog boost
    boost: f32,
    /// a small keyboard step: only the tail trails for a moment
    key_step_until: Option<Instant>,
    last: Option<Instant>,
    timer: Option<Timer>,
    moving: bool,
}

thread_local! {
    static S: RefCell<State> = RefCell::new(State { owner: -1, boost: 1.0, ..Default::default() });
}

/// Hooks `CaretFx` up. Call once at startup.
pub fn init(ui: &AppWindow) {
    let fx = ui.global::<CaretFx>();
    fx.on_claim(|| {
        S.with(|s| {
            let mut s = s.borrow_mut();
            s.next_id += 1;
            s.next_id
        })
    });
    let weak = ui.as_weak();
    fx.on_target(move |id, x, y, w, h, cw| {
        let Some(ui) = weak.upgrade() else { return };
        target(&ui, id, V::new(x, y), V::new(w, h), cw);
    });
}

fn settings(ui: &AppWindow) -> Settings {
    let c = ui.global::<Caret>();
    let fx = ui.global::<CaretFx>();
    Settings {
        smooth: c.get_smooth() && fx.get_animations(),
        catch_up: c.get_catch_up(),
        style: c.get_easing().to_string(),
        smear: c.get_trail() == "smear" && fx.get_animations(),
        lead: c.get_smear_lead(),
        tail: c.get_smear_tail(),
        damping: c.get_smear_damping(),
        taper: c.get_smear_taper(),
        volume: c.get_smear_volume(),
        max_len: c.get_smear_max(),
    }
}

struct Settings {
    smooth: bool,
    catch_up: f32,
    style: String,
    smear: bool,
    lead: f32,
    tail: f32,
    damping: f32,
    taper: f32,
    volume: f32,
    max_len: f32,
}

/// Glide rate per second for a catch-up speed: 0.3 → 10/s, 0.8 → 90/s, 1.0 → about 215/s
/// (cursor-smith's exponential scale).
fn glide_rate(c: f32) -> f32 {
    10.0 * 9f32.powf((c.clamp(0.0, 1.0) - 0.3) / 0.5)
}

fn target(ui: &AppWindow, id: i32, t: V, ts: V, char_w: f32) {
    let st = settings(ui);
    S.with(|s| {
        let mut s = s.borrow_mut();
        let jump = t.sub(s.t);
        if s.owner != id || !st.smooth && !st.smear {
            // another field took the caret (or no motion at all): start where it is
            s.owner = id;
            s.g = t;
            s.gv = V::default();
            s.gs = ts;
            s.lead = t;
            s.lead_v = V::default();
            s.trail = t;
            s.t = t;
            s.ts = ts;
            s.char_w = char_w.max(1.0);
            s.moving = false;
            drop(s);
            publish(ui);
            return;
        }
        s.t = t;
        s.ts = ts;
        s.char_w = char_w.max(1.0);
        s.run_from = s.g;
        s.run_u = 0.0;
        // a keystroke's worth of movement on the same line: the head stays on the caret
        let small = jump.y.abs() < 1.0 && jump.x.abs() <= 2.5 * s.char_w;
        s.key_step_until = small.then(|| Instant::now() + Duration::from_millis(200));
        if jump.len() > 0.5 {
            s.dir = jump.mul(1.0 / jump.len());
        }
        if s.timer.is_none() {
            s.last = Some(Instant::now());
            let weak = ui.as_weak();
            let timer = Timer::default();
            timer.start(TimerMode::Repeated, Duration::from_millis(4), move || {
                if let Some(ui) = weak.upgrade() {
                    tick(&ui);
                }
            });
            s.timer = Some(timer);
        }
    });
    tick(ui);
}

fn tick(ui: &AppWindow) {
    let st = settings(ui);
    let done = S.with(|s| {
        let mut s = s.borrow_mut();
        let now = Instant::now();
        let dt = s.last.map(|l| now.duration_since(l).as_secs_f32()).unwrap_or(0.0).clamp(0.0, 0.05);
        s.last = Some(now);
        step(&mut s, &st, dt, now);
        !s.moving
    });
    publish(ui);
    if done {
        S.with(|s| s.borrow_mut().timer = None);
    }
}

fn step(s: &mut State, st: &Settings, dt: f32, now: Instant) {
    // ---- glide
    let backlog = s.t.sub(s.g).len() / s.char_w;
    let want_boost = 1.0 + backlog.min(3.0);
    s.boost += (want_boost - s.boost) * (1.0 - (-8.0 * dt).exp());
    let rate = (glide_rate(st.catch_up) * s.boost).max(0.5);
    if !st.smooth {
        s.g = s.t;
        s.gv = V::default();
        s.gs = s.ts;
    } else {
        match st.style.as_str() {
            "smooth" | "springy" => {
                let w = 1.58 * rate;
                let zeta = if st.style == "smooth" { 1.0 } else { 0.55 };
                substeps(dt, |h| {
                    let a = s.t.sub(s.g).mul(w * w).sub(s.gv.mul(2.0 * zeta * w));
                    s.gv = s.gv.add(a.mul(h));
                    s.g = s.g.add(s.gv.mul(h));
                });
            }
            "linear" => {
                s.run_u = (s.run_u + dt * rate / 2.5).min(1.0);
                s.g = s.run_from.add(s.t.sub(s.run_from).mul(s.run_u));
            }
            _ => {
                let f = 1.0 - (-rate * dt).exp();
                s.g = s.g.add(s.t.sub(s.g).mul(f));
            }
        }
        let f = 1.0 - (-rate * 1.4 * dt).exp();
        s.gs = s.gs.add(s.ts.sub(s.gs).mul(f));
    }

    // ---- smear: leading spring + trailing lag
    if st.smear {
        let freq_lead = 2.0 + st.lead.clamp(0.0, 1.0) * 38.0;
        let freq_trail = 2.0 + st.tail.clamp(0.0, 1.0) * 38.0;
        let zeta = 0.15 + st.damping.clamp(0.0, 1.0) * 1.15;
        let key_step = s.key_step_until.is_some_and(|u| now < u);
        let goal = s.g;
        substeps(dt, |h| {
            if key_step {
                s.lead = goal;
                s.lead_v = V::default();
            } else {
                let k = freq_lead * freq_lead;
                let a = goal.sub(s.lead).mul(k).sub(s.lead_v.mul(2.0 * zeta * freq_lead));
                s.lead_v = s.lead_v.add(a.mul(h));
                s.lead = s.lead.add(s.lead_v.mul(h));
            }
            let f = 1.0 - (-freq_trail * h).exp();
            s.trail = s.trail.add(s.lead.sub(s.trail).mul(f));
        });
        if st.max_len > 0.0 {
            for p in [&mut s.lead, &mut s.trail] {
                let d = p.sub(goal);
                if d.len() > st.max_len {
                    *p = goal.add(d.mul(st.max_len / d.len()));
                }
            }
        }
    } else {
        s.lead = s.g;
        s.lead_v = V::default();
        s.trail = s.g;
    }

    // ---- settled?
    let far = |a: V, b: V| a.sub(b).len() > 0.25;
    let moving = far(s.g, s.t) || far(s.gs, s.ts) || far(s.lead, s.t) || far(s.trail, s.t) || s.gv.len() > 6.0 || s.lead_v.len() > 30.0;
    if !moving {
        s.g = s.t;
        s.gs = s.ts;
        s.gv = V::default();
        s.lead = s.t;
        s.lead_v = V::default();
        s.trail = s.t;
    }
    s.moving = moving;
}

/// Runs `f(h)` in steps of at most 1/240 s (the springs are only stable for small steps).
fn substeps(dt: f32, mut f: impl FnMut(f32)) {
    if dt <= 0.0 {
        return;
    }
    let n = ((dt * 240.0).ceil() as usize).clamp(1, 16);
    let h = dt / n as f32;
    for _ in 0..n {
        f(h);
    }
}

/// The four corners (tl, tr, br, bl) of the smeared caret, in the field's coordinates.
fn corners(s: &State, st: &Settings) -> [V; 4] {
    let (w, h) = (s.gs.x, s.gs.y);
    let off = [V::new(0.0, 0.0), V::new(w, 0.0), V::new(w, h), V::new(0.0, h)];
    let d = s.dir;
    // weight of the side faces (left/right) vs top/bottom for this direction
    let hx = (h * d.x.abs()).powi(4);
    let wy = (w * d.y.abs()).powi(4);
    let u = if hx + wy > 0.0 { hx / (hx + wy) } else { 1.0 };
    let mut c = [V::default(); 4];
    for i in 0..4 {
        let side = if off[i].x > 0.0 { 1.0 } else { -1.0 } * d.x.signum();
        let vert = if off[i].y > 0.0 { 1.0 } else { -1.0 } * d.y.signum();
        let front = u * side + (1.0 - u) * vert;
        let f = (1.0 - front) / 2.0;
        c[i] = s.lead.add(s.trail.sub(s.lead).mul(f)).add(off[i]);
    }
    let rest = [s.t, s.t.add(V::new(w, 0.0)), s.t.add(V::new(w, h)), s.t.add(V::new(0.0, h))];
    let center = s.t.add(V::new(w / 2.0, h / 2.0));
    let across = V::new(-d.y, d.x);
    // taper: corners that lag far narrow toward the travel line
    if st.taper > 0.0 {
        let lags: Vec<f32> = (0..4).map(|i| c[i].sub(rest[i]).len()).collect();
        let max = lags.iter().cloned().fold(0.0, f32::max);
        let reach = ((max - 26.0) / (90.0 - 26.0)).clamp(0.0, 1.0);
        if max > 0.0 {
            for i in 0..4 {
                let wgt = lags[i] / max * reach * st.taper;
                let rel = c[i].sub(center);
                let a = rel.x * across.x + rel.y * across.y;
                c[i] = c[i].sub(across.mul(a * wgt));
            }
        }
    }
    // conserve volume: a long streak gets thinner, not just bigger
    if st.volume > 0.0 && d.x.abs() > 0.02 && d.y.abs() > 0.02 {
        let area = 0.5
            * (0..4)
                .map(|i| {
                    let (a, b) = (c[i], c[(i + 1) % 4]);
                    a.x * b.y - b.x * a.y
                })
                .sum::<f32>()
                .abs();
        if area > w * h {
            let factor = ((w * h) / area).powf(st.volume / 2.0).max(0.35);
            let qc = c.iter().fold(V::default(), |a, &p| a.add(p)).mul(0.25);
            for p in c.iter_mut() {
                let rel = p.sub(qc);
                let a = rel.x * across.x + rel.y * across.y;
                *p = p.sub(across.mul(a * (1.0 - factor)));
            }
        }
    }
    c
}

fn publish(ui: &AppWindow) {
    let fx = ui.global::<CaretFx>();
    let st = settings(ui);
    S.with(|s| {
        let s = s.borrow();
        fx.set_owner(s.owner);
        // glide box, relative to the target
        fx.set_gx(s.g.x - s.t.x);
        fx.set_gy(s.g.y - s.t.y);
        fx.set_gw(s.gs.x);
        fx.set_gh(s.gs.y);
        let quad = st.smear && s.moving && (s.lead.sub(s.trail).len() > 0.75 || s.lead.sub(s.g).len() > 0.75);
        fx.set_quad(quad);
        if quad {
            let c = corners(&s, &st);
            let r = |p: V| (p.x - s.t.x, p.y - s.t.y);
            let (a, b, cc, d) = (r(c[0]), r(c[1]), r(c[2]), r(c[3]));
            fx.set_x0(a.0);
            fx.set_y0(a.1);
            fx.set_x1(b.0);
            fx.set_y1(b.1);
            fx.set_x2(cc.0);
            fx.set_y2(cc.1);
            fx.set_x3(d.0);
            fx.set_y3(d.1);
        }
        fx.set_moving(s.moving);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(st: &Settings, from: V, to: V, secs: f32) -> State {
        let mut s = State { owner: 1, boost: 1.0, char_w: 8.0, t: from, ts: V::new(2.0, 18.0), gs: V::new(2.0, 18.0), g: from, lead: from, trail: from, ..Default::default() };
        s.t = to;
        s.run_from = from;
        s.dir = to.sub(from).mul(1.0 / to.sub(from).len());
        let now = Instant::now();
        let mut t = 0.0;
        while t < secs {
            step(&mut s, st, 1.0 / 60.0, now);
            t += 1.0 / 60.0;
        }
        s
    }

    fn st(style: &str) -> Settings {
        Settings { smooth: true, catch_up: 0.8, style: style.into(), smear: true, lead: 1.0, tail: 0.6, damping: 0.6, taper: 0.0, volume: 0.0, max_len: 0.0 }
    }

    #[test]
    fn every_style_arrives_and_stops() {
        for style in ["ease", "smooth", "springy", "linear"] {
            let s = run(&st(style), V::new(0.0, 0.0), V::new(300.0, 40.0), 1.5);
            assert!(!s.moving, "{style} still moving");
            assert_eq!(s.g, V::new(300.0, 40.0), "{style}");
        }
    }

    #[test]
    fn smear_stretches_while_moving() {
        let s = run(&st("ease"), V::new(0.0, 0.0), V::new(400.0, 0.0), 0.05);
        assert!(s.moving);
        let c = corners(&s, &st("ease"));
        // the right edge (leading) is ahead of the left edge (trailing) by more than the width
        assert!(c[1].x - c[0].x > 10.0, "{c:?}");
    }

    #[test]
    fn rates_follow_cursor_smith() {
        assert!((glide_rate(0.3) - 10.0).abs() < 0.01);
        assert!((glide_rate(0.8) - 90.0).abs() < 0.5);
        assert!((glide_rate(1.0) - 216.0).abs() < 2.0);
    }
}
