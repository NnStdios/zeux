//! The sounds of a new message and of a call that comes in, to choose from. All of them are
//! Zeux's own, made of notes here: no recordings, and none of another program's.

use std::f32::consts::TAU;
use std::time::Duration;

/// What a note is played on.
#[derive(Clone, Copy, PartialEq)]
enum On {
    /// a soft, round tone
    Soft,
    /// a small bell, with overtones that aren't in tune
    Bell,
    /// a celesta: clear and short, like ice
    Celesta,
    /// a marimba: wood, a dry knock at the start
    Marimba,
    /// a steel drum
    Steel,
    /// a knuckle on a door
    Knock,
    /// a drop of water: its pitch goes up
    Drop,
    /// an old telephone's two bells and their hammer
    Phone,
    /// sleigh bells, whatever the pitch
    Sleigh,
}

/// A note: when it starts and how long it is (seconds), how high (a MIDI number: 69 is 440 Hz)
/// and how loud.
type Note = (f32, f32, f32, f32, On);

/// A choice: what it's kept as in the settings, and what it's called.
pub type Named = (&'static str, &'static str);

pub const NONE: &str = "none";

/// A new message's. The first is Zeux's.
pub const MESSAGES: [Named; 7] =
    [("zeux", "Zeux"), ("discord", "Discord style"), ("matrix", "Matrix style"), ("knock", "Knock"), ("drop", "Water drop"), ("bell", "Little bell"), (NONE, "None")];

/// A call's.
pub const RINGS: [Named; 7] =
    [("zeux", "Zeux"), ("discord", "Discord style"), ("phone", "Old telephone"), ("christmas", "Christmas"), ("winter", "Winter"), ("summer", "Summer"), (NONE, "None")];

/// `notes` in steps of `beat` seconds, each `(at, how long, pitch)`.
fn tune(beat: f32, loud: f32, on: On, notes: &[(f32, f32, f32)]) -> Vec<Note> {
    notes.iter().map(|&(at, len, pitch)| (at * beat, len * beat, pitch, loud, on)).collect()
}

/// `None`: there's no such sound (or it's "none").
fn score(id: &str, ring: bool) -> Option<Vec<Note>> {
    use On::*;
    Some(match (id, ring) {
        // up a fourth
        ("zeux", false) => vec![(0.0, 0.16, 81.0, 1.0, Soft), (0.097, 0.2, 86.0, 1.0, Soft)],
        ("discord", false) => vec![(0.0, 0.16, 74.0, 0.9, Marimba), (0.0, 0.12, 62.0, 0.5, Soft), (0.085, 0.3, 81.0, 1.0, Marimba), (0.085, 0.22, 69.0, 0.4, Soft)],
        ("matrix", false) => vec![(0.0, 0.7, 83.0, 1.0, Celesta), (0.0, 0.7, 76.0, 0.5, Celesta), (0.06, 0.6, 90.0, 0.35, Celesta)],
        ("knock", false) => vec![(0.0, 0.14, 50.0, 1.0, Knock), (0.17, 0.16, 48.0, 0.9, Knock)],
        ("drop", false) => vec![(0.0, 0.11, 76.0, 0.9, Drop), (0.13, 0.14, 81.0, 1.0, Drop)],
        ("bell", false) => vec![(0.0, 1.1, 88.0, 1.0, Bell)],
        // the same two notes, twice
        ("zeux", true) => tune(0.2, 1.0, Soft, &[(0.0, 1.0, 76.0), (1.0, 1.0, 81.0), (2.0, 1.0, 76.0), (3.0, 1.6, 81.0)]),
        ("discord", true) => {
            let mut v = tune(0.135, 1.0, Marimba, &[
                (0.0, 3.0, 69.0), (2.0, 2.0, 76.0), (3.0, 3.0, 74.0), (5.0, 2.0, 71.0), (6.0, 3.0, 76.0),
                (8.0, 3.0, 69.0), (10.0, 2.0, 78.0), (11.0, 3.0, 76.0), (13.0, 2.0, 73.0), (14.0, 4.0, 71.0),
            ]);
            v.extend(tune(0.135, 0.6, Soft, &[(0.0, 3.0, 45.0), (6.0, 3.0, 52.0), (8.0, 3.0, 50.0), (14.0, 4.0, 52.0)]));
            v
        }
        ("phone", true) => vec![(0.0, 0.42, 93.0, 1.0, Phone), (0.62, 0.42, 93.0, 1.0, Phone)],
        // "Jingle Bells" (J. L. Pierpont, 1857): the start of its chorus
        ("christmas", true) => {
            let mut v = tune(0.225, 1.0, Celesta, &[
                (0.0, 2.0, 83.0), (1.0, 2.0, 83.0), (2.0, 3.0, 83.0),
                (4.0, 2.0, 83.0), (5.0, 2.0, 83.0), (6.0, 3.0, 83.0),
                (8.0, 2.0, 83.0), (9.0, 2.0, 86.0), (10.0, 2.0, 79.0), (11.5, 1.5, 81.0), (12.0, 5.0, 83.0),
            ]);
            v.extend(tune(0.225, 0.45, Marimba, &[
                (0.0, 2.0, 55.0), (2.0, 2.0, 62.0), (4.0, 2.0, 55.0), (6.0, 2.0, 62.0),
                (8.0, 2.0, 55.0), (10.0, 2.0, 62.0), (12.0, 2.0, 55.0), (14.0, 3.0, 59.0),
            ]));
            v.extend((0..16).map(|i| (i as f32 * 0.225, 0.16, 0.0, if i % 2 == 0 { 0.3 } else { 0.18 }, Sleigh)));
            v
        }
        // snow: slow, high and clear, over two long low notes
        ("winter", true) => {
            let mut v = tune(0.24, 1.0, Celesta, &[
                (0.0, 5.0, 76.0), (1.0, 5.0, 83.0), (2.0, 5.0, 88.0), (3.0, 4.0, 87.0), (4.0, 5.0, 83.0), (6.0, 4.0, 80.0),
                (8.0, 5.0, 73.0), (9.0, 5.0, 80.0), (10.0, 5.0, 85.0), (11.0, 4.0, 83.0), (12.0, 6.0, 78.0), (13.0, 5.0, 80.0),
            ]);
            v.extend(tune(0.24, 0.35, Soft, &[(0.0, 8.0, 52.0), (0.0, 8.0, 59.0), (8.0, 9.0, 49.0), (8.0, 9.0, 56.0)]));
            v
        }
        // a beach: a steel drum off the beat, and a marimba under it
        ("summer", true) => {
            let mut v = tune(0.165, 1.0, Steel, &[
                (0.0, 2.0, 72.0), (1.5, 2.0, 76.0), (3.0, 2.0, 79.0), (4.0, 2.0, 81.0), (5.5, 2.0, 79.0), (7.0, 1.5, 76.0),
                (8.0, 2.0, 77.0), (9.5, 2.0, 81.0), (11.0, 2.0, 79.0), (12.0, 2.0, 76.0), (13.5, 2.0, 74.0), (15.0, 4.0, 72.0),
            ]);
            v.extend(tune(0.165, 0.7, Marimba, &[
                (0.0, 2.0, 48.0), (3.0, 2.0, 55.0), (4.0, 2.0, 60.0), (8.0, 2.0, 53.0), (11.0, 2.0, 60.0), (12.0, 2.0, 55.0), (15.0, 3.0, 48.0),
            ]));
            v
        }
        _ => return None,
    })
}

/// A note's own sample, `t` seconds in; about 1 at its loudest.
fn at(on: On, hz: f32, t: f32, len: f32) -> f32 {
    // (how loud each overtone is, and how fast it goes)
    let ring = |parts: &[(f32, f32, f32)]| parts.iter().map(|&(k, a, fall)| a * (-t * fall).exp() * (TAU * hz * k * t).sin()).sum::<f32>();
    match on {
        On::Soft => (-t * 2.2 / len).exp() * ((TAU * hz * t).sin() + 0.18 * (2.0 * TAU * hz * t).sin()),
        On::Bell => ring(&[(1.0, 1.0, 4.0), (2.0, 0.4, 5.5), (2.76, 0.35, 7.0), (5.4, 0.18, 14.0)]),
        On::Celesta => ring(&[(1.0, 1.0, 4.5), (2.0, 0.12, 6.0), (4.0, 0.2, 12.0)]),
        On::Marimba => ring(&[(1.0, 1.0, 9.0), (3.93, 0.28, 24.0), (9.2, 0.1, 45.0)]),
        On::Steel => ring(&[(1.0, 1.0, 6.0), (2.0, 0.5, 8.0), (3.01, 0.22, 12.0), (4.17, 0.1, 18.0)]),
        On::Knock => {
            // (a pitch that falls: its phase is the sum of what it was)
            let phase = hz * (t + 1.6 * (1.0 - (-t * 45.0).exp()) / 45.0);
            (-t * 30.0).exp() * ((TAU * phase).sin() + 0.35 * (TAU * phase * 2.7).sin() * (-t * 60.0).exp())
        }
        On::Drop => {
            let phase = hz * (t + 1.1 * t * t * t / (3.0 * len * len));
            (-t * 14.0).exp() * (TAU * phase).sin()
        }
        On::Phone => {
            let hammer = 0.35 + 0.65 * (TAU * 21.0 * t).sin().max(0.0).sqrt();
            hammer * (0.6 * (TAU * hz * t).sin() + 0.6 * (TAU * hz * 1.189 * t).sin() + 0.15 * (TAU * hz * 2.4 * t).sin())
        }
        On::Sleigh => (-t * 26.0).exp() * [4186.0f32, 5274.0, 6645.0, 7040.0, 8372.0].iter().map(|f| 0.3 * (TAU * f * t).sin()).sum::<f32>(),
    }
}

/// The loudest a sound gets: the same for all of them.
const LOUD: f32 = 0.2;

/// The sound's samples at `rate`; none for "none".
pub fn samples(id: &str, ring: bool, rate: u32) -> Vec<f32> {
    let notes = score(id, ring).unwrap_or_default();
    let r = rate as f32;
    let end = notes.iter().map(|n| n.0 + n.1).fold(0.0, f32::max);
    let mut out = vec![0.0f32; (end * r) as usize];
    for (from, len, pitch, loud, on) in notes {
        let hz = 440.0 * ((pitch - 69.0) / 12.0).exp2();
        let first = (from * r) as usize;
        let n = (len * r) as usize;
        for (i, o) in out.iter_mut().skip(first).take(n).enumerate() {
            let t = i as f32 / r;
            // no click where it starts, nor where it's cut off
            let edge = (t / 0.004).min(1.0) * ((len - t) / (len * 0.25)).clamp(0.0, 1.0);
            *o += loud * edge * at(on, hz, t, len);
        }
    }
    let top = out.iter().fold(0.0f32, |m, x| m.max(x.abs()));
    if top > 0.0 {
        out.iter_mut().for_each(|x| *x *= LOUD / top);
    }
    out
}

/// How long it is (nothing: there's no such sound).
pub fn length(id: &str, ring: bool) -> Duration {
    Duration::from_secs_f32(score(id, ring).unwrap_or_default().iter().map(|n| n.0 + n.1).fold(0.0, f32::max))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_sound_is_there_and_soft() {
        for (list, ring, most) in [(MESSAGES, false, 1.5), (RINGS, true, 5.0)] {
            for (id, _) in list {
                let s = samples(id, ring, 48_000);
                if id == NONE {
                    assert!(s.is_empty() && length(id, ring).is_zero());
                    continue;
                }
                let secs = s.len() as f32 / 48_000.0;
                assert!(secs > 0.2 && secs < most, "{id}: {secs} s");
                assert!((length(id, ring).as_secs_f32() - secs).abs() < 0.01);
                assert!(s.iter().all(|x| x.is_finite() && x.abs() <= LOUD + 1e-4), "{id}");
                assert!(s[0].abs() < 0.01 && s[s.len() - 1].abs() < 0.01, "{id} clicks");
                // it's heard: not a click in silence
                let rms = (s.iter().map(|x| x * x).sum::<f32>() / s.len() as f32).sqrt();
                assert!(rms > 0.01, "{id}: {rms}");
            }
            // each is another
            let mut ids: Vec<_> = list.iter().map(|x| x.0).collect();
            ids.sort();
            ids.dedup();
            assert_eq!(ids.len(), list.len());
        }
        assert!(samples("no such", false, 48_000).is_empty());
    }

    /// Writes them as .wav files, to listen to: `ZEUX_SOUNDS=folder cargo test … -- --ignored`.
    #[test]
    #[ignore]
    fn write_them() {
        let dir = std::path::PathBuf::from(std::env::var_os("ZEUX_SOUNDS").expect("ZEUX_SOUNDS: a folder"));
        for (list, ring) in [(MESSAGES, false), (RINGS, true)] {
            for (id, _) in list.into_iter().filter(|s| s.0 != NONE) {
                let s = samples(id, ring, 48_000);
                let mut b = Vec::new();
                let n = s.len() as u32 * 2;
                b.extend(b"RIFF");
                b.extend((36 + n).to_le_bytes());
                b.extend(b"WAVEfmt ");
                b.extend(16u32.to_le_bytes());
                b.extend([1u8, 0, 1, 0]);
                b.extend(48_000u32.to_le_bytes());
                b.extend(96_000u32.to_le_bytes());
                b.extend([2u8, 0, 16, 0]);
                b.extend(b"data");
                b.extend(n.to_le_bytes());
                s.iter().for_each(|x| b.extend(((x * 32767.0) as i16).to_le_bytes()));
                std::fs::write(dir.join(format!("{}-{id}.wav", if ring { "ring" } else { "message" })), b).unwrap();
            }
        }
    }
}
