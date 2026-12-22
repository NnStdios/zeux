//! Noise suppression, 10 ms at a time. RNNoise alone cleans what is under speech well, but
//! lets most of a keyboard through between words. The stronger setting runs it twice and
//! closes the sound between words: a word opens it only when three frames in a row are surely
//! a voice (a key press rarely looks like one that long), and since the sound waits those
//! 30 ms, the word's start isn't cut.
//!
//! The third kind is a bigger network (`deep`), which also takes out what is under the words.

use crate::deep::Deep;
use nnnoiseless::DenoiseState;
use std::collections::VecDeque;

/// Samples in 10 ms at 48 kHz: RNNoise's frame.
pub const TEN: usize = DenoiseState::FRAME_SIZE;
/// Frames the stronger one holds the sound back for.
const AHEAD: usize = 3;
/// How sure of a voice a frame has to be to count.
const SURE: f32 = 0.7;
/// Frames it stays open after the last sure one (the quiet ends of words).
const HOLD: u32 = 12;
/// How loud the sound is between words.
const CLOSED: f32 = 0.03;

/// How much of it (the settings' three choices).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Noise {
    #[default]
    Normal,
    Strong,
    Deep,
}

/// As the setting has it (`VoiceConfig::noise`).
impl From<u8> for Noise {
    fn from(n: u8) -> Noise {
        match n {
            1 => Noise::Strong,
            2 => Noise::Deep,
            _ => Noise::Normal,
        }
    }
}

pub struct Denoiser {
    /// the third kind, once it has loaded
    deep: Option<Deep>,
    first: Box<DenoiseState<'static>>,
    /// the stronger setting's second pass
    second: Option<Box<DenoiseState<'static>>>,
    waiting: VecDeque<([f32; TEN], f32)>,
    open: u32,
    gain: f32,
}

impl Default for Denoiser {
    fn default() -> Self {
        Denoiser { deep: None, first: DenoiseState::new(), second: None, waiting: VecDeque::new(), open: 0, gain: CLOSED }
    }
}

impl Denoiser {
    /// Cleans one frame of [`TEN`] samples in place; how likely it's a voice (0 – 1).
    pub fn run(&mut self, ten: &mut [f32], how: Noise) -> f32 {
        if how != Noise::Deep {
            self.deep = None;
        } else if self.deep.is_none() {
            self.deep = Deep::new();
        }
        // (while it loads, or if it can't: the stronger one, which is as late)
        let deep = self.deep.as_mut().is_some_and(|d| d.run(ten).is_some());
        let strong = how != Noise::Normal && !deep;
        ten.iter_mut().for_each(|x| *x *= 32767.0);
        let mut out = [0f32; TEN];
        let mut voice = self.first.process_frame(&mut out, ten);
        if strong {
            voice = self.close(&mut out, voice);
        } else if self.second.is_some() {
            (self.second, self.open, self.gain) = (None, 0, CLOSED);
            self.waiting.clear();
        }
        // what the network cleaned stays as it is: here RNNoise only says whether it's a voice
        let clean = if deep { ten.to_vec() } else { out.to_vec() };
        ten.iter_mut().zip(clean).for_each(|(x, o)| *x = o / 32767.0);
        voice
    }

    /// The second pass; the frame that comes out is the one from [`AHEAD`] frames ago.
    fn close(&mut self, frame: &mut [f32; TEN], voice: f32) -> f32 {
        let once = *frame;
        let twice = self.second.get_or_insert_with(DenoiseState::new).process_frame(frame, &once);
        self.waiting.push_back((*frame, voice.min(twice)));
        if self.waiting.len() <= AHEAD {
            frame.fill(0.0);
            return 0.0;
        }
        let sure = self.waiting.iter().filter(|f| f.1 > SURE).count();
        self.open = if sure >= if self.open > 0 { 1 } else { AHEAD } { HOLD } else { self.open.saturating_sub(1) };
        // quick to open, slower to close
        let (from, to, step) = if self.open > 0 { (self.gain, 1.0, 0.5) } else { (self.gain, CLOSED, 0.12) };
        self.gain = from + (to - from) * step;
        let (late, _) = self.waiting.pop_front().unwrap_or(([0.0; TEN], 0.0));
        for (i, (o, s)) in frame.iter_mut().zip(late).enumerate() {
            *o = s * (from + (self.gain - from) * i as f32 / TEN as f32);
        }
        if self.open > 0 { 1.0 } else { 0.0 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loud(x: &[f32]) -> f32 {
        10.0 * (x.iter().map(|x| x * x).sum::<f32>() / x.len() as f32).max(1e-12).log10()
    }

    /// Key presses, four a second or so: a click and the desk's thump.
    fn keyboard(seconds: usize) -> Vec<f32> {
        let mut r = 1u32;
        let mut out = vec![0f32; seconds * 48_000];
        for at in (2400..out.len() - 4800).step_by(11_300) {
            let mut low = 0.0;
            for i in 0..2400 {
                r ^= r << 13;
                r ^= r >> 17;
                r ^= r << 5;
                low += (r as f32 / u32::MAX as f32 * 2.0 - 1.0 - low) * 0.35;
                let t = i as f32;
                out[at + i] += 0.15 * low * (-t / 160.0).exp() + 0.04 * (-t / 700.0).exp() * (t * std::f32::consts::TAU * 170.0 / 48_000.0).sin();
            }
        }
        out
    }

    #[test]
    fn keys_go_away() {
        let keys = keyboard(6);
        crate::deep::wait();
        let run = |how: Noise| {
            let mut d = Denoiser::default();
            let mut out = keys.clone();
            out.chunks_exact_mut(TEN).for_each(|c| {
                d.run(c, how);
            });
            // (the first second: it's still getting used to the room)
            loud(&out[48_000..])
        };
        let (before, normal, strong, deep) = (loud(&keys[48_000..]), run(Noise::Normal), run(Noise::Strong), run(Noise::Deep));
        assert!(strong < before - 20.0, "{before} → {strong}");
        assert!(strong < normal - 8.0, "{normal} → {strong}");
        assert!(deep < before - 30.0, "{before} → {deep}");
    }

    #[test]
    fn as_long_as_it_was_and_back_to_normal() {
        let mut d = Denoiser::default();
        let mut ten = vec![0.1f32; TEN];
        for strong in [true, true, true, true, true, false, false, true] {
            d.run(&mut ten, if strong { Noise::Strong } else { Noise::Normal });
            assert_eq!(ten.len(), TEN);
            assert!(ten.iter().all(|x| x.is_finite()));
            assert_eq!(d.second.is_some(), strong);
        }
        assert_eq!(d.waiting.len(), 1);
    }
}
