//! The caret's motion, modelled on Neovide's cursor (src/renderer/cursor_renderer in
//! github.com/neovide/neovide), with a few ideas from cursor-smith (taper, a stretch cap,
//! bounce) on top.
//!
//! Only the focused text field shows a caret, so there is one motion state. The field's
//! SmoothCaret reports where the caret should be (`CaretFx.target`, in its own coordinates),
//! and a frame timer here moves it there and writes back what to draw (`CaretFx`, same
//! coordinates):
//!
//! - Each of the caret's four corners is its own critically damped spring (or a slightly bouncy
//!   one) toward where that corner should be. Corners facing the way it travels lead and take
//!   `anim × (1 − trail)`, the ones behind take the full `anim`, the two in between the middle.
//!   So the caret stretches into a quad as it moves and squashes back as the tail lands.
//!   Short moves take `short` instead: up to two characters along the same line, measured from
//!   where the caret is drawn now as well as from where it was headed (a new line can arrive as
//!   two reports, down and then two characters left, and must still look like one long move).
//! - Effects (Neovide's VFX): particles thrown off along the way (railgun, torpedo, pixie dust),
//!   a ring where it lands (ripple, sonic boom), or the stretch drawn as an outline (wireframe).
//!
//! The timer runs only while something moves; a resting caret costs nothing here.

use slint::{ComponentHandle, Model, ModelRc, Timer, TimerMode, VecModel};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use crate::{AppWindow, Caret, CaretFx, CaretGlow, CaretParticle};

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
    fn norm(self) -> V {
        let l = self.len();
        if l > 1e-6 { self.mul(1.0 / l) } else { V::default() }
    }
    fn dot(self, o: V) -> f32 {
        self.x * o.x + self.y * o.y
    }
    fn rot(self, a: f32) -> V {
        let (s, c) = a.sin_cos();
        V::new(self.x * c - self.y * s, self.x * s + self.y * c)
    }
}

/// One axis of a spring: how far from the goal, and how fast it moves.
#[derive(Clone, Copy, Default, Debug)]
struct Spring {
    x: f32,
    v: f32,
}

impl Spring {
    /// Neovide's critically damped spring (exact, any step size): `len` is about how long it
    /// takes to land. `zeta` below 1 bounces.
    fn update(&mut self, dt: f32, len: f32, zeta: f32) {
        if len <= dt || len <= 0.0 {
            *self = Spring::default();
            return;
        }
        let w = 4.0 / len;
        let (x0, v0) = (self.x, self.v);
        if zeta >= 0.999 {
            let b = x0 * w + v0;
            let e = (-w * dt).exp();
            self.x = (x0 + b * dt) * e;
            self.v = e * (v0 - w * b * dt);
        } else {
            // underdamped: a little overshoot
            let wd = w * (1.0 - zeta * zeta).sqrt();
            let a = x0;
            let b = (v0 + zeta * w * x0) / wd;
            let e = (-zeta * w * dt).exp();
            let (s, c) = (wd * dt).sin_cos();
            self.x = e * (a * c + b * s);
            self.v = e * ((b * wd - zeta * w * a) * c - (a * wd + zeta * w * b) * s);
        }
    }
}

#[derive(Clone, Copy, Default, Debug)]
struct Corner {
    /// where this corner is now
    pos: V,
    /// which corner (0/1 per axis)
    rel: V,
    sx: Spring,
    sy: Spring,
    /// how long this corner's current move takes
    len: f32,
    /// 0 = trails the most … 3 = leads; corners that face the travel equally share a rank
    rank: usize,
    /// how much this corner faces the way it travels (−1 … 1)
    align: f32,
    /// with an easing curve: the offset from the goal when the move began, and the time since
    from: V,
    el: f32,
}

#[derive(Clone, Copy, Debug)]
struct Particle {
    pos: V,
    vel: V,
    life: f32,
    total: f32,
    size: f32,
}

#[derive(Clone, Copy, Debug)]
struct Ring {
    center: V,
    size: V,
    t: f32,
    total: f32,
}

struct State {
    owner: i32,
    next_id: i32,
    /// where the caret should be (top-left, size), one character's width
    t: V,
    ts: V,
    char_w: f32,
    corners: [Corner; 4],
    moving: bool,
    last: Option<Instant>,
    timer: Option<Timer>,
    // effects
    particles: Vec<Particle>,
    ring: Option<Ring>,
    spawn_debt: f32,
    travelled: f32,
    prev_center: V,
    rng: u32,
    model: Rc<VecModel<CaretParticle>>,
    glows: Rc<VecModel<CaretGlow>>,
}

impl Default for State {
    fn default() -> Self {
        let rel = [V::new(0.0, 0.0), V::new(1.0, 0.0), V::new(1.0, 1.0), V::new(0.0, 1.0)];
        State {
            owner: -1,
            next_id: 0,
            t: V::default(),
            ts: V::default(),
            char_w: 8.0,
            corners: rel.map(|rel| Corner { rel, ..Default::default() }),
            moving: false,
            last: None,
            timer: None,
            particles: Vec::new(),
            ring: None,
            spawn_debt: 0.0,
            travelled: 0.0,
            prev_center: V::default(),
            rng: 0x9e37_79b9,
            model: Rc::new(VecModel::default()),
            glows: Rc::new(VecModel::default()),
        }
    }
}

impl State {
    fn rand(&mut self) -> f32 {
        // xorshift32
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = x;
        (x >> 8) as f32 / (1u32 << 24) as f32
    }
    fn dest(&self, c: &Corner) -> V {
        V::new(self.t.x + c.rel.x * self.ts.x, self.t.y + c.rel.y * self.ts.y)
    }
    fn center(&self) -> V {
        self.corners.iter().fold(V::default(), |a, c| a.add(c.pos)).mul(0.25)
    }
    fn snap(&mut self) {
        for i in 0..4 {
            let d = self.dest(&self.corners[i]);
            let c = &mut self.corners[i];
            c.pos = d;
            c.sx = Spring::default();
            c.sy = Spring::default();
        }
        self.moving = false;
        self.prev_center = self.center();
    }
}

thread_local! {
    static S: RefCell<State> = RefCell::new(State::default());
}

#[derive(Clone, Debug)]
struct Settings {
    smooth: bool,
    anim: f32,
    short: f32,
    trail: f32,
    zeta: f32,
    taper: f32,
    max_len: f32,
    rounded: bool,
    /// the corner radius when rounded, px (up to half the caret's width or height)
    radius: f32,
    /// short moves (typing, h / l) take their own time; off: the same as any move
    short_override: bool,
    /// "spring" (Neovide), or an ease-out curve: "expo", "quart", "cubic", "sine", "linear"
    easing: String,
    vfx: String,
    lifetime: f32,
    density: f32,
    speed: f32,
    phase: f32,
    curl: f32,
}

fn settings(ui: &AppWindow) -> Settings {
    let c = ui.global::<Caret>();
    let fx = ui.global::<CaretFx>();
    let anims = fx.get_animations();
    Settings {
        smooth: c.get_smooth() && anims,
        anim: c.get_anim_time() as f32 / 1000.0,
        short: c.get_short_time() as f32 / 1000.0,
        trail: c.get_trail_size().clamp(0.0, 1.0),
        zeta: 1.0 - 0.8 * c.get_bounce().clamp(0.0, 1.0),
        taper: c.get_taper().clamp(0.0, 1.0),
        max_len: c.get_smear_max().max(0.0),
        rounded: c.get_rounded(),
        radius: c.get_radius().max(0.0),
        short_override: c.get_short_override(),
        easing: c.get_easing().to_string(),
        vfx: if anims { c.get_vfx().to_string() } else { "none".into() },
        lifetime: (c.get_vfx_lifetime() as f32 / 1000.0).max(0.05),
        density: c.get_vfx_density().clamp(0.0, 1.0),
        speed: c.get_vfx_speed().clamp(0.0, 1.0),
        phase: c.get_vfx_phase(),
        curl: c.get_vfx_curl(),
    }
}

/// Hooks `CaretFx` up. Call once at startup.
pub fn init(ui: &AppWindow) {
    let fx = ui.global::<CaretFx>();
    S.with(|s| {
        fx.set_particles(ModelRc::from(s.borrow().model.clone()));
        fx.set_glows(ModelRc::from(s.borrow().glows.clone()));
    });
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

fn target(ui: &AppWindow, id: i32, t: V, ts: V, char_w: f32) {
    let st = settings(ui);
    S.with(|s| {
        let mut s = s.borrow_mut();
        let first = s.owner != id;
        s.owner = id;
        s.char_w = char_w.max(1.0);
        let from = s.t;
        s.t = t;
        s.ts = ts;
        if first || !st.smooth {
            // another field took the caret (or no motion at all): it starts where it is
            s.snap();
            s.particles.clear();
            s.ring = None;
            return;
        }
        let jump = t.sub(from);
        // a short move with its own time; otherwise it moves like any other
        let short = st.short_override && is_short(&s, from);
        if short && st.short <= 0.0 {
            s.snap();
            return;
        }
        aim(&mut s, &st, short);
        if !short && jump.len() > 0.5 {
            match st.vfx.as_str() {
                "ripple" | "sonicboom" => {
                    let total = (st.lifetime * 0.6).max(0.1);
                    s.ring = Some(Ring { center: t.add(ts.mul(0.5)), size: ts, t: 0.0, total });
                }
                _ => {}
            }
        }
        if s.timer.is_none() {
            s.last = Some(Instant::now());
            let weak = ui.as_weak();
            let timer = Timer::default();
            timer.start(TimerMode::Repeated, Duration::from_millis(6), move || {
                if let Some(ui) = weak.upgrade() {
                    tick(&ui);
                }
            });
            s.timer = Some(timer);
        }
        s.moving = true;
    });
    tick(ui);
}

/// The move to `s.t` (from the last goal, `from`) is a short one: at most two characters along
/// the same line, both from that goal and from where the caret is drawn right now (it may still
/// be on its way somewhere else, a line up say).
fn is_short(s: &State, from: V) -> bool {
    let jump = s.t.sub(from);
    let gap = s.t.add(s.ts.mul(0.5)).sub(s.center());
    let cw = s.char_w;
    jump.y.abs() < 0.5 && jump.x.abs() <= 2.001 * cw && gap.y.abs() < (s.ts.y * 0.5).max(1.0) && gap.x.abs() <= 3.001 * cw
}

/// Points every corner's spring at its new goal. Corners facing the way it goes lead (short),
/// the ones behind trail (the full length). A corner's rank is how many corners face the travel
/// less than it does, as in Neovide: on a straight move both back corners tie at 0 and trail
/// together, on a diagonal the two side corners tie in the middle.
fn aim(s: &mut State, st: &Settings, short: bool) {
    let mut align = [0f32; 4];
    for (i, a) in align.iter_mut().enumerate() {
        let c = s.corners[i];
        let travel = s.dest(&c).sub(c.pos).norm();
        let facing = c.rel.sub(V::new(0.5, 0.5)).norm();
        *a = travel.dot(facing);
    }
    let lead = st.anim * (1.0 - st.trail);
    for i in 0..4 {
        let rank = align.iter().filter(|&&o| o < align[i] - 0.02).count();
        let d = s.dest(&s.corners[i]);
        let c = &mut s.corners[i];
        c.rank = rank;
        c.align = align[i];
        c.len = if short {
            st.short
        } else {
            match rank {
                2 | 3 => lead,
                1 => (lead + st.anim) / 2.0,
                _ => st.anim,
            }
        };
        // the spring measures from the new goal; its speed carries over
        c.sx.x = c.pos.x - d.x;
        c.sy.x = c.pos.y - d.y;
        c.from = V::new(c.sx.x, c.sy.x);
        c.el = 0.0;
    }
}

fn tick(ui: &AppWindow) {
    let st = settings(ui);
    let done = S.with(|s| {
        let mut s = s.borrow_mut();
        let now = Instant::now();
        let dt = s.last.map(|l| now.duration_since(l).as_secs_f32()).unwrap_or(0.0).clamp(0.0, 0.05);
        s.last = Some(now);
        step(&mut s, &st, dt);
        !s.moving && s.particles.is_empty() && s.ring.is_none()
    });
    publish(ui, &st);
    if done {
        S.with(|s| {
            let mut s = s.borrow_mut();
            s.timer = None;
            s.last = None;
        });
    }
}

fn step(s: &mut State, st: &Settings, dt: f32) {
    let mut moving = false;
    for i in 0..4 {
        let d = s.dest(&s.corners[i]);
        let max_len = st.max_len;
        let c = &mut s.corners[i];
        if st.easing == "spring" {
            c.sx.update(dt, c.len, st.zeta);
            c.sy.update(dt, c.len, st.zeta);
        } else {
            // a curve: from where it began to the goal in exactly `len`
            c.el += dt;
            let k = if c.len <= 0.0 { 0.0 } else { 1.0 - ease(&st.easing, (c.el / c.len).min(1.0)) };
            // (a speed only to mark it as still on its way until the time is up)
            c.sx = Spring { x: c.from.x * k, v: if k > 0.0 { 1e3 } else { 0.0 } };
            c.sy = Spring { x: c.from.y * k, v: 0.0 };
        }
        if max_len > 0.0 {
            let off = V::new(c.sx.x, c.sy.x);
            if off.len() > max_len {
                let k = max_len / off.len();
                c.sx.x *= k;
                c.sy.x *= k;
            }
        }
        // within a third of a pixel and nearly still: it's there (the spring's tail is invisible)
        if V::new(c.sx.x, c.sy.x).len() < 0.35 && V::new(c.sx.v, c.sy.v).len() < 20.0 {
            c.sx = Spring::default();
            c.sy = Spring::default();
        } else {
            moving = true;
        }
        c.pos = d.add(V::new(c.sx.x, c.sy.x));
    }
    s.moving = moving;

    // ---- effects
    let center = s.center();
    let travel = center.sub(s.prev_center);
    let dist = travel.len();
    let particles = matches!(st.vfx.as_str(), "railgun" | "torpedo" | "pixiedust");
    if particles && moving && dist > 0.01 {
        // particles per px of travel
        let per_px = 0.03 + st.density * 0.5;
        s.spawn_debt += dist * per_px;
        let dir = travel.mul(1.0 / dist);
        let across = V::new(-dir.y, dir.x);
        let speed = 15.0 + st.speed * 185.0;
        let h = s.ts.y.max(8.0);
        while s.spawn_debt >= 1.0 && s.particles.len() < 220 {
            s.spawn_debt -= 1.0;
            let u = s.rand();
            let pos = s.prev_center.add(travel.mul(u));
            let along = s.travelled + dist * u;
            let r1 = s.rand();
            let r2 = s.rand();
            let (vel, size, pos) = match st.vfx.as_str() {
                // a spiral around the path
                "railgun" => {
                    let a = st.phase * along / h * std::f32::consts::PI;
                    (across.rot(a).mul(speed), h * 0.16, pos)
                }
                // pushed back the way it came, fanned out
                "torpedo" => {
                    let spread = (r1 - 0.5) * 1.6;
                    (dir.mul(-1.0).rot(spread).mul(speed * (0.4 + 0.6 * r2)), h * 0.18, pos)
                }
                // dust from the whole caret, drifting down
                _ => {
                    let p = V::new(pos.x + (r1 - 0.5) * s.ts.x.max(4.0), pos.y + (r2 - 0.5) * h);
                    let a = s.rand() * std::f32::consts::TAU;
                    (V::new(a.cos(), a.sin()).mul(speed * 0.25).add(V::new(0.0, speed * 0.35)), h * 0.11, p)
                }
            };
            let total = st.lifetime * (0.6 + 0.4 * s.rand());
            s.particles.push(Particle { pos, vel, life: total, total, size: size.max(1.5) });
        }
        s.spawn_debt = s.spawn_debt.min(4.0);
    }
    s.travelled += dist;
    s.prev_center = center;
    if !moving {
        s.spawn_debt = 0.0;
        s.travelled = 0.0;
    }
    let curl = st.curl;
    for p in s.particles.iter_mut() {
        p.life -= dt;
        p.vel = p.vel.rot(curl * dt * 2.0).mul((-1.2 * dt).exp());
        p.pos = p.pos.add(p.vel.mul(dt));
    }
    s.particles.retain(|p| p.life > 0.0);
    if let Some(r) = &mut s.ring {
        r.t += dt;
        if r.t >= r.total {
            s.ring = None;
        }
    }
}

/// An ease-out curve at `t` (0 … 1): how much of the way is done.
fn ease(name: &str, t: f32) -> f32 {
    let u = 1.0 - t;
    match name {
        "expo" => if t >= 1.0 { 1.0 } else { 1.0 - 2f32.powf(-10.0 * t) },
        "quart" => 1.0 - u * u * u * u,
        "cubic" => 1.0 - u * u * u,
        "sine" => (t * std::f32::consts::FRAC_PI_2).sin(),
        _ => t,
    }
}

/// The four corners, with the taper applied: the trailing pair narrows toward its middle the
/// longer the stretch.
fn shape(s: &State, st: &Settings) -> [V; 4] {
    let mut c = s.corners.map(|c| c.pos);
    if st.taper > 0.0 {
        // the two corners facing the travel least
        let mut order = [0usize, 1, 2, 3];
        order.sort_by(|&a, &b| s.corners[a].align.partial_cmp(&s.corners[b].align).unwrap_or(std::cmp::Ordering::Equal));
        {
            let (a, b) = (order[0], order[1]);
            let stretch = (0..4).map(|i| s.corners[i].pos.sub(s.dest(&s.corners[i])).len()).fold(0.0, f32::max);
            let reach = (stretch / (s.ts.x.max(s.ts.y) * 3.0).max(1.0)).clamp(0.0, 1.0);
            let k = st.taper * reach * 0.9;
            let m = c[a].add(c[b]).mul(0.5);
            c[a] = c[a].add(m.sub(c[a]).mul(k));
            c[b] = c[b].add(m.sub(c[b]).mul(k));
        }
    }
    c
}

/// An SVG path of the quad with its corners rounded by `r` (as the resting caret's are): each
/// corner becomes a curve from `r` before it to `r` after it, never more than half an edge.
fn quad_path(c: &[V; 4], r: f32) -> String {
    use std::fmt::Write;
    if r <= 0.05 {
        return format!(
            "M {} {} L {} {} L {} {} L {} {} Z",
            c[0].x, c[0].y, c[1].x, c[1].y, c[2].x, c[2].y, c[3].x, c[3].y
        );
    }
    let mut out = String::new();
    for i in 0..4 {
        let p = c[i];
        let prev = c[(i + 3) % 4];
        let next = c[(i + 1) % 4];
        let ra = r.min(prev.sub(p).len() / 2.0);
        let rb = r.min(next.sub(p).len() / 2.0);
        let a = p.add(prev.sub(p).norm().mul(ra));
        let b = p.add(next.sub(p).norm().mul(rb));
        let _ = write!(out, "{} {} {} Q {} {} {} {} ", if i == 0 { "M" } else { "L" }, a.x, a.y, p.x, p.y, b.x, b.y);
    }
    out.push('Z');
    out
}

/// Glow along the stretched caret: spots the caret's size from the far end of the trail to
/// where it goes, fading toward the tail (Slint can't blur the quad itself). Spots closer
/// together than the glow reaches are dimmer, so the overlap doesn't add up to a brighter streak.
fn trail_glow(s: &State, c: &[V; 4], spread: f32) -> Vec<CaretGlow> {
    let size = s.ts;
    let head = s.t.add(size.mul(0.5));
    let mut far: Vec<V> = c.to_vec();
    far.sort_by(|a, b| b.sub(head).len().total_cmp(&a.sub(head).len()));
    let tail_edge = far[0].add(far[1]).mul(0.5);
    let d = head.sub(tail_edge);
    let len = d.len();
    let dir = d.norm();
    // from the tail edge to the center of a caret-sized spot there
    let half = 0.5 * (dir.x.abs() * size.x + dir.y.abs() * size.y);
    let tail = if len > half { tail_edge.add(dir.mul(half)) } else { head };
    let span = head.sub(tail).len();
    let step = size.x.min(size.y).max(3.0);
    let n = ((span / step).ceil() as usize + 1).clamp(1, 14);
    let gap = if n > 1 { span / (n - 1) as f32 } else { span };
    let dim = if n > 1 { (gap / spread.max(1.0)).clamp(0.25, 1.0) } else { 1.0 };
    (0..n)
        .map(|i| {
            let k = if n > 1 { i as f32 / (n - 1) as f32 } else { 1.0 };
            let p = tail.add(head.sub(tail).mul(k)).sub(size.mul(0.5));
            let alpha = if i + 1 == n { 1.0 } else { dim * (0.3 + 0.7 * k) };
            CaretGlow { x: p.x, y: p.y, w: size.x, h: size.y, alpha }
        })
        .collect()
}

/// Updates a model's rows in place, growing or shrinking it at the end.
fn sync_model<T: Clone + 'static>(m: &VecModel<T>, rows: Vec<T>) {
    for (i, r) in rows.iter().enumerate() {
        if i < m.row_count() {
            m.set_row_data(i, r.clone());
        } else {
            m.push(r.clone());
        }
    }
    while m.row_count() > rows.len() {
        m.remove(m.row_count() - 1);
    }
}

fn publish(ui: &AppWindow, st: &Settings) {
    let fx = ui.global::<CaretFx>();
    S.with(|s| {
        let s = s.borrow();
        fx.set_owner(s.owner);
        let c = shape(&s, st);
        // the box it is in: where to draw a plain rectangle when it rests
        let (minx, miny) = (c.iter().map(|p| p.x).fold(f32::MAX, f32::min), c.iter().map(|p| p.y).fold(f32::MAX, f32::min));
        let (maxx, maxy) = (c.iter().map(|p| p.x).fold(f32::MIN, f32::max), c.iter().map(|p| p.y).fold(f32::MIN, f32::max));
        fx.set_gx(minx);
        fx.set_gy(miny);
        fx.set_gw((maxx - minx).max(0.0));
        fx.set_gh((maxy - miny).max(0.0));
        let quad = s.moving;
        fx.set_quad(quad);
        if quad {
            fx.set_x0(c[0].x);
            fx.set_y0(c[0].y);
            fx.set_x1(c[1].x);
            fx.set_y1(c[1].y);
            fx.set_x2(c[2].x);
            fx.set_y2(c[2].y);
            fx.set_x3(c[3].x);
            fx.set_y3(c[3].y);
            let r = if st.rounded { st.radius.min(s.ts.x.min(s.ts.y) / 2.0) } else { 0.0 };
            fx.set_quad_path(quad_path(&c, r).into());
        }
        fx.set_moving(s.moving);
        let spread = ui.global::<Caret>().get_glow_size();
        sync_model(&s.glows, if quad { trail_glow(&s, &c, spread) } else { Vec::new() });
        // particles: update rows in place, grow or shrink at the end
        let rows: Vec<CaretParticle> = s
            .particles
            .iter()
            .map(|p| {
                let f = (p.life / p.total).clamp(0.0, 1.0);
                let size = p.size * (0.4 + 0.6 * f);
                CaretParticle { x: p.pos.x - size / 2.0, y: p.pos.y - size / 2.0, size, alpha: f }
            })
            .collect();
        let m = &s.model;
        for (i, r) in rows.iter().enumerate() {
            if i < m.row_count() {
                m.set_row_data(i, r.clone());
            } else {
                m.push(r.clone());
            }
        }
        while m.row_count() > rows.len() {
            m.remove(m.row_count() - 1);
        }
        match &s.ring {
            Some(r) => {
                let f = (r.t / r.total).clamp(0.0, 1.0);
                let ease = 1.0 - (1.0 - f).powi(3);
                let round = st.vfx == "ripple";
                let grow = if round { r.size.y * (0.4 + 2.6 * ease) } else { 0.0 };
                let (w, h) = if round { (grow, grow) } else { (r.size.x.max(r.size.y * 0.5) * (1.0 + 2.2 * ease), r.size.y * (1.0 + 1.4 * ease)) };
                fx.set_ring_on(true);
                fx.set_ring_round(round);
                fx.set_ring_x(r.center.x - w / 2.0);
                fx.set_ring_y(r.center.y - h / 2.0);
                fx.set_ring_w(w);
                fx.set_ring_h(h);
                fx.set_ring_alpha(1.0 - f);
            }
            None => fx.set_ring_on(false),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st() -> Settings {
        Settings {
            smooth: true,
            anim: 0.15,
            short: 0.04,
            trail: 1.0,
            zeta: 1.0,
            taper: 0.0,
            max_len: 0.0,
            rounded: true,
            radius: 3.0,
            short_override: true,
            easing: "spring".into(),
            vfx: "none".into(),
            lifetime: 0.5,
            density: 0.7,
            speed: 0.5,
            phase: 1.5,
            curl: 1.0,
        }
    }

    /// A state resting at `from`, then told to go to `to` (like `target`).
    fn moved(st: &Settings, from: V, to: V) -> State {
        let mut s = State { owner: 1, t: from, ts: V::new(9.0, 18.0), char_w: 9.0, ..Default::default() };
        s.snap();
        s.t = to;
        let short = st.short_override && is_short(&s, from);
        aim(&mut s, st, short);
        s.moving = true;
        s
    }

    fn run(s: &mut State, st: &Settings, secs: f32) {
        let mut t = 0.0;
        while t < secs {
            step(s, st, 1.0 / 120.0);
            t += 1.0 / 120.0;
        }
    }

    #[test]
    fn a_straight_move_stretches_both_back_corners_alike() {
        let mut st = st();
        st.trail = 0.6;
        // right, then down: the two back corners trail together (top and bottom, left and right)
        for to in [V::new(400.0, 0.0), V::new(0.0, 300.0), V::new(-300.0, 0.0)] {
            let mut s = moved(&st, V::new(0.0, 0.0), to);
            run(&mut s, &st, 0.04);
            let (tl, tr, br, bl) = (s.corners[0].pos, s.corners[1].pos, s.corners[2].pos, s.corners[3].pos);
            if to.y == 0.0 {
                assert!((tl.x - bl.x).abs() < 0.01 && (tr.x - br.x).abs() < 0.01, "{to:?}: {:?}", s.corners);
            } else {
                assert!((tl.y - tr.y).abs() < 0.01 && (bl.y - br.y).abs() < 0.01, "{to:?}: {:?}", s.corners);
            }
        }
    }

    #[test]
    fn the_stretch_is_rounded_like_the_caret() {
        let c = [V::new(0.0, 0.0), V::new(40.0, 0.0), V::new(40.0, 18.0), V::new(0.0, 18.0)];
        let p = quad_path(&c, 3.0);
        assert_eq!(p.matches('Q').count(), 4, "{p}");
        assert!(p.starts_with("M 0 3 Q 0 0 3 0"), "{p}");
        assert!(!quad_path(&c, 0.0).contains('Q'));
    }

    #[test]
    fn an_easing_curve_lands_on_time_and_never_overshoots() {
        let mut st = st();
        st.easing = "expo".into();
        st.trail = 0.0;
        let mut s = moved(&st, V::new(0.0, 0.0), V::new(300.0, 0.0));
        let mut last = 0.0;
        let mut t = 0.0;
        while t < 0.14 {
            step(&mut s, &st, 1.0 / 120.0);
            t += 1.0 / 120.0;
            let x = s.corners[0].pos.x;
            assert!(x >= last - 0.001 && x <= 300.0, "{x} after {last}");
            last = x;
        }
        assert!(s.moving && last > 290.0, "most of the way, still moving: {last}");
        run(&mut s, &st, 0.03);
        assert!(!s.moving);
        assert_eq!(s.corners[0].pos, V::new(300.0, 0.0));
    }

    #[test]
    fn short_moves_take_the_normal_time_unless_overridden() {
        let mut st = st();
        st.short_override = false;
        let s = moved(&st, V::new(0.0, 0.0), V::new(9.0, 0.0));
        // the back corners take the whole move time, as on a long jump
        assert!(s.corners.iter().any(|c| (c.len - st.anim).abs() < 1e-6), "{:?}", s.corners);
    }

    #[test]
    fn lands_in_about_the_animation_length() {
        let st = st();
        let mut s = moved(&st, V::new(0.0, 0.0), V::new(300.0, 40.0));
        run(&mut s, &st, 0.05);
        assert!(s.moving, "still on its way after 50 ms");
        run(&mut s, &st, 0.35);
        assert!(!s.moving, "landed within 400 ms");
        assert_eq!(s.corners[0].pos, V::new(300.0, 40.0));
    }

    #[test]
    fn stretches_toward_where_it_goes() {
        let st = st();
        let mut s = moved(&st, V::new(0.0, 0.0), V::new(400.0, 0.0));
        run(&mut s, &st, 0.03);
        // trail 1.0: the right edge is already there, the left edge lags far behind
        assert!(s.corners[1].pos.x > 395.0, "{:?}", s.corners);
        assert!(s.corners[0].pos.x < 300.0, "{:?}", s.corners);
    }

    #[test]
    fn a_new_line_in_two_reports_is_still_a_long_move() {
        let st = st();
        // down a line first (the caret starts on its way), then two characters back to the start
        let mut s = moved(&st, V::new(18.0, 0.0), V::new(18.0, 20.0));
        run(&mut s, &st, 1.0 / 120.0);
        let from = s.t;
        s.t = V::new(0.0, 20.0);
        assert!(!is_short(&s, from), "the caret is still a line away: {:?}", s.center());
        // once it is there, the same two characters are a short move
        run(&mut s, &st, 0.5);
        s.t = from;
        s.snap();
        s.t = V::new(0.0, 20.0);
        assert!(is_short(&s, from));
    }

    #[test]
    fn typing_is_quick() {
        let st = st();
        let mut s = moved(&st, V::new(0.0, 0.0), V::new(9.0, 0.0));
        run(&mut s, &st, 0.06);
        assert!(!s.moving);
    }

    #[test]
    fn bounce_overshoots_and_settles() {
        let mut st = st();
        st.zeta = 0.3;
        st.trail = 0.0;
        let mut s = moved(&st, V::new(0.0, 0.0), V::new(200.0, 0.0));
        let mut over = false;
        for _ in 0..240 {
            step(&mut s, &st, 1.0 / 120.0);
            over |= s.corners[0].pos.x > 201.0;
        }
        assert!(over && !s.moving);
    }

    #[test]
    fn particles_come_and_go() {
        let mut st = st();
        st.vfx = "railgun".into();
        let mut s = moved(&st, V::new(0.0, 0.0), V::new(400.0, 100.0));
        s.prev_center = s.center();
        run(&mut s, &st, 0.1);
        assert!(!s.particles.is_empty());
        run(&mut s, &st, 1.5);
        assert!(s.particles.is_empty() && !s.moving);
    }
}
