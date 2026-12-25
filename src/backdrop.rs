//! Snapshots of the app behind popovers. Slint has no backdrop filter and can't cut holes,
//! so we take a snapshot of the window without popovers and let them draw it:
//!
//! - `popup_style = "blur"`: blurred on the CPU, shown behind a popover's tint. Not with our
//!   OpenGL renderer (`Theme.punch`): there a popover blurs the live app under it on the GPU.
//! - xray on a see-through window, while a popover is open: the live app is hidden and drawn
//!   from the snapshot instead (without the window background and title bar), all of it but a
//!   hole under each open popover, cut along its corners. So every popover shows the real
//!   window background and nothing else, and popovers over popovers stack as they should:
//!   only the app is cut, never another popover.
//!
//! Either is a still image: what changes in the app while the dialog is open shows up at the
//! next snapshot (a theme setting, a resize, opening another popover). The capture always shows
//! the whole app, whatever the popovers were doing to it a moment ago.
//!
//! The blur snapshot is kept, so changing the blur size or passes only blurs it again.

use slint::{ComponentHandle, Image, Rgba8Pixel, SharedPixelBuffer, Timer};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::time::Duration;

use crate::{AppWindow, ShotRect, Theme};

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Blur,
    Xray,
}

struct Shot {
    px: SharedPixelBuffer<Rgba8Pixel>,
    scale: f32,
    kind: Kind,
}

thread_local! {
    static PENDING: Cell<bool> = const { Cell::new(false) };
    static SHOT: RefCell<Option<Shot>> = const { RefCell::new(None) };
    static REBLUR: RefCell<Option<Timer>> = const { RefCell::new(None) };
    static SOON: RefCell<Option<Timer>> = const { RefCell::new(None) };
    /// Where each covering popover last said it is: x, y, w, h, corner radius.
    static HOLES: RefCell<HashMap<String, [f32; 5]>> = RefCell::new(HashMap::new());
    /// The popovers open now (their keys).
    static OPEN: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// A covering popover moved, resized or opened.
pub fn set_hole(ui: &AppWindow, key: &str, rect: [f32; 5]) {
    if key.is_empty() {
        return;
    }
    let changed = HOLES.with(|h| h.borrow_mut().insert(key.to_string(), rect) != Some(rect));
    if changed {
        cut(ui);
    }
}

/// The covering popovers from the bottom up, as app.slint draws them.
const Z: [&str; 17] = ["profile-menu", "stream-picker", "settings", "add-account", "account", "upload", "new-chat", "room", "new-room", "new-poll", "text-edit", "prompt", "keys", "switcher", "user-menu", "user", "ctx-menu"];

fn z(key: &str) -> usize {
    Z.iter().position(|k| *k == key).unwrap_or(Z.len())
}

/// The open popovers changed: new holes, and a new snapshot (what opened or closed may have
/// changed the app under them).
pub fn holes_open(ui: &AppWindow, keys: &str) {
    let mut v: Vec<String> = keys.split(',').map(str::trim).filter(|k| !k.is_empty()).map(String::from).collect();
    v.sort_by_key(|k| z(k));
    ui.global::<Theme>().set_xray_top(v.last().cloned().unwrap_or_default().into());
    OPEN.with(|o| *o.borrow_mut() = v);
    cut(ui);
    if ui.global::<Theme>().get_xray_dialog() {
        request(ui);
    }
}

/// The open popovers' holes, from the bottom up.
fn open_holes() -> Vec<[f32; 5]> {
    OPEN.with(|o| HOLES.with(|h| o.borrow().iter().filter_map(|k| h.borrow().get(k).copied()).collect()))
}

/// The pieces, each with its own part of the snapshot `src` (taken at `scale`). Slint uploads
/// a texture for every Image element showing a picture made here (it can't tell they're the
/// same), so pieces all showing the whole snapshot clipped took a window-sized texture each:
/// a hundred or so for one round-cornered popover. Cut apart, together they're one window.
fn model(w: f32, h: f32, holes: &[[f32; 5]], power: f32, src: Option<(&SharedPixelBuffer<Rgba8Pixel>, f32)>) -> slint::ModelRc<ShotRect> {
    let v: Vec<ShotRect> = pieces(w, h, holes, power)
        .into_iter()
        .map(|[x, y, w, h]| {
            let img = src.and_then(|(px, scale)| crop(px, [x, y, w, h], scale)).map(Image::from_rgba8_premultiplied).unwrap_or_default();
            ShotRect { x, y, w, h, img }
        })
        .collect();
    slint::ModelRc::new(slint::VecModel::from(v))
}

/// The part of `src` under `r` (logical x, y, w, h), in physical pixels: edges rounded the
/// same way for every piece, so neighbours meet without a gap or an overlap.
fn crop(src: &SharedPixelBuffer<Rgba8Pixel>, r: [f32; 4], scale: f32) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    let (sw, sh) = (src.width() as usize, src.height() as usize);
    let at = |v: f32, max: usize| ((v * scale).round().max(0.0) as usize).min(max);
    let (x0, x1) = (at(r[0], sw), at(r[0] + r[2], sw));
    let (y0, y1) = (at(r[1], sh), at(r[1] + r[3], sh));
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let mut out = SharedPixelBuffer::<Rgba8Pixel>::new((x1 - x0) as u32, (y1 - y0) as u32);
    let (from, w) = (src.as_slice(), x1 - x0);
    for (row, y) in out.make_mut_slice().chunks_exact_mut(w).zip(y0..y1) {
        row.copy_from_slice(&from[y * sw + x0..y * sw + x1]);
    }
    Some(out)
}

/// The snapshot's pieces: the window less the top popover's hole when the ones under it are
/// in the snapshot, else less every hole.
fn cut(ui: &AppWindow) {
    let t = ui.global::<Theme>();
    let (w, h) = (t.get_win_w(), t.get_win_h());
    let holes = open_holes();
    let shown: &[[f32; 5]] = if t.get_xray_layered() { &holes[holes.len().saturating_sub(1)..] } else { &holes };
    let pieces = SHOT.with(|s| {
        let s = s.borrow();
        let src = s.as_ref().filter(|s| s.kind == Kind::Xray).map(|s| (&s.px, s.scale));
        model(w, h, shown, t.get_rounding_power(), src)
    });
    t.set_shot_pieces(pieces);
}

/// How far in from the edge a corner of radius `r` shaped by `power` is, `d` px from its end
/// (as Theme.corner-inset).
fn corner_inset(r: f32, d: f32, power: f32) -> f32 {
    if r <= 0.0 || d >= r {
        return 0.0;
    }
    let n = power.max(1.0);
    let u = (r - d) / r;
    r - r * (1.0 - u.powf(n)).max(0.0).powf(1.0 / n)
}

/// The window (w × h) less the holes (x, y, w, h, r), as rectangles (x, y, w, h): bands of
/// rows, a pixel tall along the holes' corners, the same bands one above another merged.
pub fn pieces(w: f32, h: f32, holes: &[[f32; 5]], power: f32) -> Vec<[f32; 4]> {
    // where the coverage can change
    let mut ys = vec![0.0, h];
    for &[_, hy, _, hh, r] in holes {
        let r = r.min(hh / 2.0).max(0.0);
        ys.push(hy);
        ys.push(hy + hh);
        let rows = r.ceil() as i32;
        for i in 1..rows {
            ys.push(hy + i as f32);
            ys.push(hy + hh - i as f32);
        }
        ys.push(hy + r.ceil().min(hh / 2.0));
        ys.push(hy + hh - r.ceil().min(hh / 2.0));
    }
    let mut ys: Vec<f32> = ys.into_iter().map(|y| y.clamp(0.0, h)).collect();
    ys.sort_by(|a, b| a.total_cmp(b));
    ys.dedup_by(|a, b| (*a - *b).abs() < 0.001);
    let mut out: Vec<[f32; 4]> = Vec::new();
    // the last band's free spans, to grow it downward while they stay the same
    let mut open: Vec<(usize, [f32; 2])> = Vec::new();
    for band in ys.windows(2) {
        let (y0, y1) = (band[0], band[1]);
        if y1 - y0 < 0.001 {
            continue;
        }
        let mid = (y0 + y1) / 2.0;
        let mut taken: Vec<[f32; 2]> = Vec::new();
        for &[hx, hy, hw, hh, r] in holes {
            if mid <= hy || mid >= hy + hh {
                continue;
            }
            let r = r.min(hw / 2.0).min(hh / 2.0).max(0.0);
            let d = (mid - hy).min(hy + hh - mid);
            let inset = corner_inset(r, d, power);
            taken.push([hx + inset, hx + hw - inset]);
        }
        taken.sort_by(|a, b| a[0].total_cmp(&b[0]));
        let mut free: Vec<[f32; 2]> = Vec::new();
        let mut x = 0.0f32;
        for [a, b] in taken {
            if a > x {
                free.push([x, a.min(w)]);
            }
            x = x.max(b);
        }
        if x < w {
            free.push([x, w]);
        }
        free.retain(|[a, b]| b - a > 0.001);
        let same = free.len() == open.len() && free.iter().zip(&open).all(|(f, (_, o))| (f[0] - o[0]).abs() < 0.001 && (f[1] - o[1]).abs() < 0.001);
        if same {
            for (i, _) in &open {
                out[*i][3] = y1 - out[*i][1];
            }
        } else {
            open.clear();
            for [a, b] in free {
                open.push((out.len(), [a, b]));
                out.push([a, y0, b - a, y1 - y0]);
            }
        }
    }
    out
}

fn wanted(ui: &AppWindow) -> Option<Kind> {
    let t = ui.global::<Theme>();
    if t.get_xray_dialog() {
        Some(Kind::Xray)
    } else if t.get_popup_style() == "blur" && t.get_popup_blur() > 0.0 && !t.get_punch() {
        // (where the renderer blurs on the GPU, a popover blurs the live app itself: Glass)
        Some(Kind::Blur)
    } else {
        None
    }
}

fn clear(ui: &AppWindow) {
    let t = ui.global::<Theme>();
    t.set_shot_failed(false);
    t.set_xray_layered(false);
    t.set_backdrop_on(false);
    t.set_shot_on(false);
    t.set_shot(Image::default());
    t.set_shot_pieces(slint::ModelRc::default());
    t.set_backdrop(Image::default());
    SHOT.with(|s| s.borrow_mut().take());
}

/// Takes a new snapshot soon (once per event loop turn, however often it is asked).
pub fn request(ui: &AppWindow) {
    if wanted(ui).is_none() {
        return clear(ui);
    }
    if PENDING.with(|p| p.replace(true)) {
        return;
    }
    let weak = ui.as_weak();
    Timer::single_shot(Duration::from_millis(0), move || {
        PENDING.with(|p| p.set(false));
        if let Some(ui) = weak.upgrade() {
            refresh(&ui);
        }
    });
}

/// Something in the app's look changed (a theme setting): a new snapshot once it rests a moment.
pub fn request_soon(ui: &AppWindow) {
    if wanted(ui).is_none() {
        return clear(ui);
    }
    let weak = ui.as_weak();
    SOON.with(|r| {
        let mut r = r.borrow_mut();
        let t = r.get_or_insert_with(Timer::default);
        t.start(slint::TimerMode::SingleShot, Duration::from_millis(120), move || {
            if let Some(ui) = weak.upgrade() {
                request(&ui);
            }
        });
    });
}

/// The blur size or passes changed: blur the kept snapshot again, once the slider rests a moment.
pub fn reblur_soon(ui: &AppWindow) {
    if wanted(ui) != Some(Kind::Blur) {
        return request(ui);
    }
    let weak = ui.as_weak();
    REBLUR.with(|r| {
        let mut r = r.borrow_mut();
        let t = r.get_or_insert_with(Timer::default);
        t.start(slint::TimerMode::SingleShot, Duration::from_millis(90), move || {
            let Some(ui) = weak.upgrade() else { return };
            if SHOT.with(|s| s.borrow().as_ref().is_some_and(|s| s.kind == Kind::Blur)) {
                show(&ui);
            } else {
                refresh(&ui);
            }
        });
    });
}

fn refresh(ui: &AppWindow) {
    let Some(kind) = wanted(ui) else { return clear(ui) };
    let t = ui.global::<Theme>();
    t.set_capturing(true);
    t.set_capture_shell(kind == Kind::Xray);
    let mut shot = ui.window().take_snapshot();
    t.set_capturing(false);
    // popovers under the top one: a second snapshot with them over the window background
    // (the app from the first one, around them), so the top one shows only the background
    let holes = open_holes();
    let mut layered = false;
    if kind == Kind::Xray && holes.len() > 1 {
        if let Ok(base) = &shot {
            let (w, h) = (t.get_win_w(), t.get_win_h());
            t.set_shot_base(Image::from_rgba8_premultiplied(base.clone()));
            t.set_shot_width(base.width() as f32 / ui.window().scale_factor());
            t.set_shot_height(base.height() as f32 / ui.window().scale_factor());
            t.set_base_pieces(model(w, h, &holes[..holes.len() - 1], t.get_rounding_power(), Some((base, ui.window().scale_factor()))));
            t.set_capturing_lower(true);
            let second = ui.window().take_snapshot();
            t.set_capturing_lower(false);
            t.set_shot_base(Image::default());
            t.set_base_pieces(slint::ModelRc::default());
            if second.is_ok() {
                shot = second;
                layered = true;
            }
        }
    }
    t.set_capture_shell(false);
    t.set_xray_layered(layered);
    // testing: the raw snapshot as a PNG, to look at its pixels
    if let (Ok(px), Some(path)) = (&shot, std::env::var_os("ZEUX_SHOTDUMP")) {
        if let Ok(f) = std::fs::File::create(path) {
            let mut enc = png::Encoder::new(std::io::BufWriter::new(f), px.width(), px.height());
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            if let Ok(mut w) = enc.write_header() {
                let _ = w.write_image_data(px.as_bytes());
            }
        }
    }
    match shot {
        Ok(px) => {
            SHOT.with(|s| *s.borrow_mut() = Some(Shot { px, scale: ui.window().scale_factor(), kind }));
            t.set_shot_failed(false);
            cut(ui);
            show(ui);
        }
        Err(_) => {
            clear(ui);
            // popovers waiting for their hole draw their own background instead
            t.set_shot_failed(true);
        }
    }
    // the snapshot frame showed no popovers: draw again with them
    ui.window().request_redraw();
}

fn show(ui: &AppWindow) {
    let t = ui.global::<Theme>();
    SHOT.with(|s| {
        let s = s.borrow();
        let Some(shot) = s.as_ref() else { return };
        let (w, h) = (shot.px.width() as f32 / shot.scale, shot.px.height() as f32 / shot.scale);
        match shot.kind {
            Kind::Xray => {
                t.set_backdrop_on(false);
                // the snapshot is premultiplied: read as plain RGBA its faint white edges turn dark
                t.set_shot(Image::from_rgba8_premultiplied(shot.px.clone()));
                t.set_shot_width(w);
                t.set_shot_height(h);
                t.set_shot_on(true);
            }
            Kind::Blur => {
                let radius = t.get_popup_blur();
                let passes = t.get_popup_blur_passes().clamp(1, 12) as usize;
                t.set_shot_on(false);
                t.set_backdrop(Image::from_rgba8_premultiplied(blur(&shot.px, radius * shot.scale, passes)));
                t.set_backdrop_width(w);
                t.set_backdrop_height(h);
                t.set_backdrop_on(true);
            }
        }
    });
}

/// A blurred, smaller copy: average `ds`×`ds` blocks, then `passes` box blurs each way (three
/// are close to a Gaussian). Slint scales it back up smoothly. Works on premultiplied colors so see-through
/// parts of a translucent window don't bleed dark edges.
pub fn blur(src: &SharedPixelBuffer<Rgba8Pixel>, radius: f32, passes: usize) -> SharedPixelBuffer<Rgba8Pixel> {
    let (w, h) = (src.width() as usize, src.height() as usize);
    let ds = ((radius / 4.0).round() as usize).clamp(1, 8);
    if radius < 0.5 {
        return src.clone();
    }
    let (sw, sh) = (w.div_ceil(ds).max(1), h.div_ceil(ds).max(1));
    let px = src.as_slice();
    let mut buf = vec![[0f32; 4]; sw * sh];
    for y in 0..sh {
        for x in 0..sw {
            let mut acc = [0f32; 4];
            let mut n = 0f32;
            for yy in y * ds..((y + 1) * ds).min(h) {
                for xx in x * ds..((x + 1) * ds).min(w) {
                    let p = px[yy * w + xx];
                    let a = p.a as f32 / 255.0;
                    acc[0] += p.r as f32 * a;
                    acc[1] += p.g as f32 * a;
                    acc[2] += p.b as f32 * a;
                    acc[3] += a;
                    n += 1.0;
                }
            }
            buf[y * sw + x] = acc.map(|v| v / n.max(1.0));
        }
    }
    let r = ((radius / ds as f32) / 2.0).round().max(1.0) as usize;
    let mut tmp = vec![[0f32; 4]; sw * sh];
    for _ in 0..passes.max(1) {
        box_pass(&buf, &mut tmp, sw, sh, r, true);
        box_pass(&tmp, &mut buf, sw, sh, r, false);
    }
    let mut out = SharedPixelBuffer::<Rgba8Pixel>::new(sw as u32, sh as u32);
    for (o, v) in out.make_mut_slice().iter_mut().zip(&buf) {
        let a = v[3].clamp(0.0, 1.0);
        let un = |c: f32| if a > 0.0 { (c / a).clamp(0.0, 255.0) as u8 } else { 0 };
        *o = Rgba8Pixel { r: un(v[0]), g: un(v[1]), b: un(v[2]), a: (a * 255.0) as u8 };
    }
    out
}

/// One running-sum box blur along rows (`horizontal`) or columns, edges clamped.
fn box_pass(src: &[[f32; 4]], dst: &mut [[f32; 4]], w: usize, h: usize, r: usize, horizontal: bool) {
    let (len, lines) = if horizontal { (w, h) } else { (h, w) };
    let at = |line: usize, i: usize| if horizontal { line * w + i } else { i * w + line };
    let n = (2 * r + 1) as f32;
    for line in 0..lines {
        let mut acc = [0f32; 4];
        for k in 0..=2 * r {
            let i = (k as isize - r as isize).clamp(0, len as isize - 1) as usize;
            let p = src[at(line, i)];
            for c in 0..4 {
                acc[c] += p[c];
            }
        }
        for i in 0..len {
            dst[at(line, i)] = acc.map(|v| v / n);
            let out = (i as isize - r as isize).clamp(0, len as isize - 1) as usize;
            let inn = (i + r + 1).min(len - 1);
            let (po, pi) = (src[at(line, out)], src[at(line, inn)]);
            for c in 0..4 {
                acc[c] += pi[c] - po[c];
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(p: &[[f32; 4]]) -> f32 {
        p.iter().map(|r| r[2] * r[3]).sum()
    }

    #[test]
    fn no_holes_is_the_whole_window() {
        assert_eq!(pieces(100.0, 50.0, &[], 2.0), vec![[0.0, 0.0, 100.0, 50.0]]);
    }

    #[test]
    fn square_hole_leaves_a_frame() {
        let p = pieces(100.0, 100.0, &[[20.0, 30.0, 40.0, 20.0, 0.0]], 2.0);
        assert!((area(&p) - (10_000.0 - 800.0)).abs() < 0.01, "{p:?}");
        assert_eq!(p.len(), 4);
    }

    #[test]
    fn two_holes_overlapping_and_apart() {
        let p = pieces(200.0, 100.0, &[[10.0, 10.0, 50.0, 50.0, 0.0], [40.0, 40.0, 50.0, 50.0, 0.0], [150.0, 10.0, 20.0, 20.0, 0.0]], 2.0);
        let holes = 2500.0 + 2500.0 - 400.0 + 400.0;
        assert!((area(&p) - (20_000.0 - holes)).abs() < 0.01, "{}", area(&p));
        // nothing of the snapshot inside a hole
        for r in &p {
            let (cx, cy) = (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
            assert!(!(cx > 10.0 && cx < 60.0 && cy > 10.0 && cy < 60.0), "{r:?}");
        }
    }

    #[test]
    fn round_corners_keep_the_corner_tips() {
        let p = pieces(100.0, 100.0, &[[10.0, 10.0, 80.0, 80.0, 12.0]], 2.0);
        // a circle's corner leaves about (1 - π/4) r² per corner outside it
        let corners = 4.0 * (1.0 - std::f32::consts::FRAC_PI_4) * 144.0;
        assert!((area(&p) - (10_000.0 - 6400.0 + corners)).abs() < 8.0, "{}", area(&p));
    }
}
