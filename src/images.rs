#![cfg_attr(not(feature = "demo"), allow(dead_code))]
//! Procedural "photos" for the prototype. They are generated off the UI thread at startup,
//! the way a real image decoder would work (download, then decode in the background, then a texture).

use slint::{Rgba8Pixel, SharedPixelBuffer};

pub type Buf = SharedPixelBuffer<Rgba8Pixel>;

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn mix(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    let t = t.clamp(0.0, 1.0);
    [lerp(a[0], b[0], t), lerp(a[1], b[1], t), lerp(a[2], b[2], t)]
}

fn rgb(hex: u32) -> [f32; 3] {
    [((hex >> 16) & 255) as f32, ((hex >> 8) & 255) as f32, (hex & 255) as f32]
}

fn render(w: u32, h: u32, f: impl Fn(f32, f32) -> [f32; 3]) -> Buf {
    let mut buf = Buf::new(w, h);
    let px = buf.make_mut_slice();
    for y in 0..h {
        for x in 0..w {
            let c = f(x as f32 / w as f32, y as f32 / h as f32);
            // light dithering against banding
            let n = (((x * 7 + y * 13) % 5) as f32 - 2.0) * 0.6;
            px[(y * w + x) as usize] = Rgba8Pixel {
                r: (c[0] + n).clamp(0.0, 255.0) as u8,
                g: (c[1] + n).clamp(0.0, 255.0) as u8,
                b: (c[2] + n).clamp(0.0, 255.0) as u8,
                a: 255,
            };
        }
    }
    buf
}

/// Aurora over mountains.
pub fn aurora(w: u32, h: u32) -> Buf {
    render(w, h, |x, y| {
        let mut c = mix(rgb(0x050816), rgb(0x0f1c3a), y);
        let band = (y - (0.32 + 0.08 * (x * 9.0).sin() + 0.04 * (x * 23.0).sin())).abs();
        let a = (1.0 - band * 7.0).max(0.0).powf(1.6);
        c = mix(c, rgb(0x3df5b0), a * 0.85);
        let band2 = (y - (0.22 + 0.06 * (x * 6.0 + 1.0).sin())).abs();
        c = mix(c, rgb(0x8b5cf6), (1.0 - band2 * 9.0).max(0.0).powf(2.0) * 0.6);
        // stars
        let s = ((x * 1731.0).sin() * (y * 913.0).cos() * 43758.5).fract();
        if s > 0.997 && y < 0.6 {
            c = mix(c, [255.0; 3], 0.8);
        }
        let ridge = 0.68 + 0.08 * (x * 7.0).sin() + 0.05 * (x * 17.0 + 2.0).sin() + 0.02 * (x * 41.0).sin();
        if y > ridge {
            c = mix(rgb(0x0b1020), rgb(0x05070d), (y - ridge) * 3.0);
        }
        let ridge2 = 0.8 + 0.05 * (x * 5.0 + 3.0).sin() + 0.03 * (x * 29.0).sin();
        if y > ridge2 {
            c = rgb(0x03040a);
        }
        c
    })
}

/// Synthwave sunset.
pub fn synthwave(w: u32, h: u32) -> Buf {
    render(w, h, |x, y| {
        let horizon = 0.62;
        if y < horizon {
            let mut c = mix(rgb(0x1a0b3d), rgb(0xff4f8b), (y / horizon).powf(1.8));
            let dx = (x - 0.5) * (w as f32 / h as f32);
            let dy = y - 0.42;
            let d = (dx * dx + dy * dy).sqrt();
            if d < 0.2 {
                let stripe = y > 0.42 && ((y * 60.0) as i32 % 3 == 0);
                if !stripe {
                    c = mix(rgb(0xffe66d), rgb(0xff5d8f), (y - 0.22) / 0.4);
                }
            } else {
                c = mix(c, rgb(0xff9a76), (0.3 - d).max(0.0) * 2.0);
            }
            c
        } else {
            let t = (y - horizon) / (1.0 - horizon);
            let mut c = mix(rgb(0x150626), rgb(0x05010d), t);
            let persp = (x - 0.5) / (t + 0.05);
            let gx = (persp * 4.0).fract().abs();
            let gy = ((1.0 / (t + 0.08)) * 2.0).fract();
            let line = (gx < 0.06 || gy < 0.08) as i32 as f32;
            c = mix(c, rgb(0xd946ef), line * (0.4 + t * 0.6));
            c
        }
    })
}

/// Layered ridges in fog.
pub fn ridges(w: u32, h: u32) -> Buf {
    render(w, h, |x, y| {
        let mut c = mix(rgb(0xffd6a5), rgb(0xa5b4fc), y * 1.4);
        let layers = [
            (0.45, 0x8b9bd8, 4.0, 1.0),
            (0.55, 0x6574b8, 6.0, 2.5),
            (0.66, 0x434e8f, 5.0, 4.0),
            (0.78, 0x2a2f63, 8.0, 0.5),
            (0.9, 0x161838, 3.0, 5.0),
        ];
        for (base, col, f, ph) in layers {
            let r = base + 0.05 * (x * f + ph).sin() + 0.02 * (x * f * 3.3 + ph).sin();
            if y > r {
                c = rgb(col);
            }
        }
        c
    })
}

/// Abstract mesh gradient (for GIF tiles).
pub fn mesh(w: u32, h: u32, a: u32, b: u32, c3: u32, seed: f32) -> Buf {
    render(w, h, |x, y| {
        let p1 = (x - 0.2 - 0.1 * seed.sin(), y - 0.3);
        let p2 = (x - 0.8, y - 0.7 + 0.1 * seed.cos());
        let d1 = (p1.0 * p1.0 + p1.1 * p1.1).sqrt();
        let d2 = (p2.0 * p2.0 + p2.1 * p2.1).sqrt();
        let mut c = mix(rgb(a), rgb(b), d1 * 1.3);
        c = mix(c, rgb(c3), (0.6 - d2).max(0.0) * 1.6);
        let ring = ((d1 * 18.0 + seed).sin() * 0.5 + 0.5) * 0.12;
        mix(c, [255.0; 3], ring)
    })
}

pub fn generate_all() -> Vec<(String, Buf)> {
    vec![
        ("aurora".into(), aurora(640, 400)),
        ("synth".into(), synthwave(640, 400)),
        ("ridges".into(), ridges(640, 400)),
        ("clip1".into(), mesh(480, 270, 0x0ea5e9, 0x312e81, 0xf472b6, 1.0)),
        ("clip2".into(), mesh(480, 270, 0xf59e0b, 0x7c2d12, 0xfde68a, 2.0)),
        ("gif:0".into(), mesh(320, 200, 0xff5d8f, 0x7c3aed, 0xfde047, 0.5)),
    ]
}
