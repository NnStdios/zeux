//! Automatic gain: brings your voice to about the same loudness whether you sit close to the
//! microphone or far from it. Digital only, after noise suppression: the system's microphone
//! volume is never touched.

/// The level (dBFS) speech is brought to.
const TARGET: f32 = -20.0;
/// How far it may raise or lower it.
const MOST: f32 = 24.0;
const LEAST: f32 = -18.0;
/// How much it changes in one 20 ms frame: slowly up (a pause in speech shouldn't pump), faster
/// down (too loud is worse).
const UP: f32 = 0.1;
const DOWN: f32 = 0.5;
/// Samples above this are rounded off instead of cut, so a sudden shout doesn't crackle.
const KNEE: f32 = 0.7;

#[derive(Default)]
pub struct Agc {
    gain_db: f32,
}

impl Agc {
    /// Applies the gain to one 20 ms frame, and learns from it. `speech`: its level (dBFS) when
    /// it's speech; `None` leaves the gain where it was.
    pub fn run(&mut self, frame: &mut [f32], speech: Option<f32>) {
        let from = amp(self.gain_db);
        if let Some(level) = speech {
            let off = TARGET - (level + self.gain_db);
            self.gain_db = (self.gain_db + off.clamp(-DOWN, UP)).clamp(LEAST, MOST);
        }
        let to = amp(self.gain_db);
        let n = frame.len().max(1) as f32;
        for (i, x) in frame.iter_mut().enumerate() {
            // over the whole frame: a step would click
            *x = soften(*x * (from + (to - from) * (i as f32 / n)));
        }
    }
}

fn amp(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// As it is up to the knee, then bending towards (never past) full scale.
fn soften(x: f32) -> f32 {
    let a = x.abs();
    if a <= KNEE { x } else { x.signum() * (KNEE + (1.0 - KNEE) * ((a - KNEE) / (1.0 - KNEE)).tanh()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn level(f: &[f32]) -> f32 {
        crate::db((f.iter().map(|x| x * x).sum::<f32>() / f.len() as f32).sqrt())
    }

    fn tone(peak: f32) -> Vec<f32> {
        (0..crate::FRAME).map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * peak).collect()
    }

    /// Runs `secs` of a tone through it; the last frame's level.
    fn hear(agc: &mut Agc, peak: f32, secs: f32, speech: bool) -> f32 {
        let mut last = 0.0;
        for _ in 0..(secs * 50.0) as usize {
            let mut f = tone(peak);
            let l = level(&f);
            agc.run(&mut f, speech.then_some(l));
            assert!(f.iter().all(|x| x.abs() <= 1.0));
            last = level(&f);
        }
        last
    }

    #[test]
    fn quiet_and_loud_come_out_alike() {
        let quiet = hear(&mut Agc::default(), 0.02, 6.0, true);
        let loud = hear(&mut Agc::default(), 0.4, 6.0, true);
        assert!((quiet - TARGET).abs() < 1.0, "{quiet}");
        assert!((loud - TARGET).abs() < 1.0, "{loud}");
    }

    #[test]
    fn pauses_change_nothing_and_it_has_a_limit() {
        let mut agc = Agc::default();
        hear(&mut agc, 0.02, 6.0, true);
        let g = agc.gain_db;
        hear(&mut agc, 0.0005, 20.0, false);
        assert_eq!(agc.gain_db, g);
        hear(&mut agc, 0.002, 60.0, true);
        assert_eq!(agc.gain_db, MOST);
        // a shout right after: it never goes past full scale (checked in `hear`), and it's
        // brought down within a second or two
        assert!(hear(&mut agc, 0.9, 2.0, true) < TARGET + 1.0);
    }
}
