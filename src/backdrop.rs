//! Snapshots of the app behind popovers. Slint has no backdrop filter and can't cut holes,
//! so we take a snapshot of the window without popovers and let them draw it:
//!
//! - `popup_style = "blur"`: blurred on the CPU, shown behind a popover's tint.
//! - xray on a see-through window, while Settings or Add account is open: the app around the
//!   dialog is drawn from the snapshot (without the window background and title bar) and the
//!   live app is hidden, so the dialog shows the real window background and nothing else.
//!
//! Either is a still image: what changes in the app while the dialog is open shows up at the
//! next snapshot (a theme setting, a resize, opening another popover). The capture always shows
//! the whole app, whatever the popovers were doing to it a moment ago.
//!
//! The blur snapshot is kept, so changing the blur size or passes only blurs it again.

use slint::{ComponentHandle, Image, Rgba8Pixel, SharedPixelBuffer, Timer};
use std::cell::{Cell, RefCell};
use std::time::Duration;

use crate::{AppWindow, Theme};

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
}

fn wanted(ui: &AppWindow) -> Option<Kind> {
    let t = ui.global::<Theme>();
    if t.get_xray_dialog() {
        Some(Kind::Xray)
    } else if t.get_popup_style() == "blur" && t.get_popup_blur() > 0.0 {
        Some(Kind::Blur)
    } else {
        None
    }
}

fn clear(ui: &AppWindow) {
    let t = ui.global::<Theme>();
    t.set_backdrop_on(false);
    t.set_shot_on(false);
    t.set_shot(Image::default());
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
    let shot = ui.window().take_snapshot();
    t.set_capturing(false);
    t.set_capture_shell(false);
    match shot {
        Ok(px) => {
            SHOT.with(|s| *s.borrow_mut() = Some(Shot { px, scale: ui.window().scale_factor(), kind }));
            show(ui);
        }
        Err(_) => clear(ui),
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
                t.set_shot(Image::from_rgba8(shot.px.clone()));
                t.set_shot_width(w);
                t.set_shot_height(h);
                t.set_shot_on(true);
            }
            Kind::Blur => {
                let radius = t.get_popup_blur();
                let passes = t.get_popup_blur_passes().clamp(1, 12) as usize;
                t.set_shot_on(false);
                t.set_backdrop(Image::from_rgba8(blur(&shot.px, radius * shot.scale, passes)));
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
