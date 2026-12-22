//! What one person said, waiting to be played. The network brings it in lumps (20 to 60 ms a
//! packet, some late), the speakers take it evenly, so a little is kept in hand.
//!
//! How much depends on them: enough for their packets' length and for how late those come.
//! It's brought there by playing a touch slower or faster (1.5 %, not heard in speech), never
//! by leaving samples out or stopping, which clicks; a few times a second that is crackling.
//! Where the sound does stop and start (they went quiet, a packet didn't come), it fades.

use std::collections::VecDeque;

/// Kept in hand when a packet comes, at first and at least, at most (ms).
const SPARE: usize = 20;
const MOST_SPARE: usize = 160;
/// How much slower or faster it plays to get there.
const BEND: f64 = 0.015;
/// Behind by more than this over what's wanted (ms), it skips ahead.
const BEHIND: usize = 250;

pub struct Jitter {
    /// Samples in a millisecond.
    ms: usize,
    buf: VecDeque<f32>,
    /// Where it is between the first two samples of `buf`.
    at: f64,
    playing: bool,
    /// Samples' time it has waited to have enough.
    waited: usize,
    /// They stopped talking: running out is no trouble.
    ended: bool,
    speed: f64,
    /// Samples to have in hand when a packet comes.
    spare: usize,
    /// The longest of the latest packets.
    packet: usize,
    /// The least there was in hand when one came, in this window, and how long it has run.
    least: usize,
    window: usize,
    /// Samples played since it last ran out.
    smooth: usize,
    /// Fading in (0 to 1), and what is left of the sound that stopped.
    level: f32,
    tail: f32,
    last: f32,
    gain: f32,
}

impl Jitter {
    pub fn new(rate: u32) -> Jitter {
        let ms = (rate as usize / 1000).max(1);
        Jitter {
            ms,
            buf: VecDeque::new(),
            at: 0.0,
            playing: false,
            waited: 0,
            ended: true,
            speed: 1.0,
            spare: SPARE * ms,
            packet: 0,
            least: usize::MAX,
            window: 0,
            smooth: 0,
            level: 0.0,
            tail: 0.0,
            last: 0.0,
            gain: 1.0,
        }
    }

    /// Sound comes out of it.
    pub fn playing(&self) -> bool {
        self.playing
    }

    pub fn clear(&mut self) {
        self.buf.clear();
    }

    /// What to have before it starts.
    fn enough(&self) -> usize {
        self.packet + self.spare
    }

    /// A packet's samples; `last`: they stopped talking after it.
    pub fn push(&mut self, samples: &[f32], last: bool) {
        if self.playing {
            self.least = self.least.min(self.buf.len());
        }
        // (down again slowly: some send now 20 ms, now 40)
        self.packet = samples.len().max(self.packet - self.packet / 64);
        self.buf.extend(samples);
        self.ended = last;
        if !self.playing && (last || self.buf.len() >= self.enough()) && !self.buf.is_empty() {
            self.start();
        }
        // a stall, then all of it at once: too much to make up by playing faster
        let most = self.enough() + BEHIND * self.ms;
        if self.buf.len() > most {
            self.buf.drain(..self.buf.len() - self.enough());
            (self.tail, self.level) = (self.last, 0.0);
        }
    }

    fn start(&mut self) {
        self.playing = true;
        self.waited = 0;
        self.level = 0.0;
        self.speed = 1.0;
        (self.least, self.window) = (usize::MAX, 0);
    }

    /// Adds the next samples to `out`, at `gain`.
    pub fn mix(&mut self, out: &mut [f32], gain: f32) {
        // nothing more came to make it enough (a word so short, its end lost): what's here
        // plays, it isn't kept for the next time they talk
        if !self.playing && self.buf.len() > 1 {
            self.waited += out.len();
            if self.waited > self.enough() {
                self.start();
            }
        }
        // 5 ms
        let step = 1.0 / (5 * self.ms) as f32;
        let fade = (-5.0 * step).exp();
        for x in out.iter_mut() {
            self.tail *= fade;
            let mut v = 0.0;
            if self.playing && self.buf.len() < 2 {
                self.playing = false;
                self.buf.clear();
                self.at = 0.0;
                self.tail = self.last;
                self.smooth = 0;
                if !self.ended {
                    self.spare = (self.spare + 20 * self.ms).min(MOST_SPARE * self.ms);
                }
            }
            if self.playing {
                self.level = (self.level + step).min(1.0);
                self.gain += (gain - self.gain) * step;
                let (a, b) = (self.buf[0], self.buf[1]);
                v = (a + (b - a) * self.at as f32) * self.level * self.gain;
                self.at += self.speed;
                while self.at >= 1.0 {
                    self.buf.pop_front();
                    self.at -= 1.0;
                }
            }
            self.last = v + self.tail;
            *x += self.last;
        }
        if self.playing {
            self.steer(out.len());
        } else {
            self.gain = gain;
        }
    }

    /// Once a second: is there as much in hand as there should be?
    fn steer(&mut self, played: usize) {
        self.window += played;
        self.smooth += played;
        if self.smooth > 15_000 * self.ms {
            // long without trouble: with a little less, then
            self.smooth = 0;
            self.spare = (self.spare - 5 * self.ms).max(SPARE * self.ms);
        }
        if self.window < 1000 * self.ms {
            return;
        }
        let least = std::mem::replace(&mut self.least, usize::MAX);
        self.window = 0;
        self.speed = if least == usize::MAX {
            1.0
        } else if least < self.spare / 4 * 3 {
            1.0 - BEND
        } else if least > self.spare + 15 * self.ms {
            1.0 + BEND
        } else {
            1.0
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Plays `secs` of a 200 Hz tone sent in packets of `ms`, each `late(n)` ms late, by a
    /// sender whose clock runs `drift` times ours. What came out.
    fn play(secs: usize, ms: usize, drift: f64, late: impl Fn(usize) -> usize) -> (Vec<f32>, Jitter) {
        let mut j = Jitter::new(48_000);
        let len = ms * 48;
        // (a period is 240 samples: far on, `i` itself is too large to be exact)
        let tone = |i: usize| ((i % 240) as f32 * 200.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.5;
        let mut sent = 0;
        let mut out = Vec::new();
        for t in (0..secs * 1000).step_by(10) {
            while (sent as f64 * ms as f64 / drift) as usize + late(sent) <= t {
                let p: Vec<f32> = (sent * len..(sent + 1) * len).map(tone).collect();
                j.push(&p, false);
                sent += 1;
            }
            let mut ten = [0.0; 480];
            j.mix(&mut ten, 1.0);
            out.extend(ten);
        }
        (out, j)
    }

    /// The tone moves by 0.0131 a sample at most: more is a click.
    fn clicks(s: &[f32]) -> usize {
        s.windows(2).filter(|w| (w[1] - w[0]).abs() > 0.02).count()
    }
    /// Milliseconds without any sound, after the first second.
    fn quiet(s: &[f32]) -> usize {
        s[48_000..].chunks(48).filter(|c| c.iter().all(|x| x.abs() < 1e-3)).count()
    }

    #[test]
    fn long_packets_play_on() {
        // (with 40 ms in hand, however long the packets, every one of these ran out)
        for ms in [10, 20, 40, 60] {
            let (s, _) = play(10, ms, 1.0, |_| 0);
            assert_eq!((clicks(&s), quiet(&s)), (0, 0), "{ms} ms");
        }
    }

    #[test]
    fn late_packets_are_learnt_from() {
        // every seventh 50 ms late
        let (s, j) = play(30, 20, 1.0, |n| if n % 7 == 3 { 50 } else { 0 });
        assert_eq!(clicks(&s), 0);
        assert_eq!(quiet(&s[48_000 * 5..]), 0);
        assert!(j.spare > SPARE * 48);
    }

    #[test]
    fn another_clock_never_clicks() {
        for drift in [1.002, 0.998] {
            let (s, j) = play(120, 20, drift, |_| 0);
            assert_eq!((clicks(&s), quiet(&s)), (0, 0), "{drift}");
            assert!(j.buf.len() < 150 * 48, "{}", j.buf.len());
        }
    }

    #[test]
    fn a_stall_is_caught_up() {
        // two seconds of nothing, then all of it at once
        let (s, j) = play(20, 20, 1.0, |n| if (250..350).contains(&n) { (350 - n) * 20 } else { 0 });
        assert_eq!(clicks(&s), 0);
        assert!(j.buf.len() < 200 * 48, "{}", j.buf.len());
    }

    #[test]
    fn one_packet_alone_is_played() {
        let mut j = Jitter::new(48_000);
        j.push(&[0.5; 960], false);
        let mut out = [0.0; 480 * 12];
        out.chunks_mut(480).for_each(|c| j.mix(c, 1.0));
        assert!(out.iter().filter(|x| **x > 0.45).count() > 600 && !j.playing());
    }

    #[test]
    fn it_ends_softly_and_turns_down_evenly() {
        let mut j = Jitter::new(48_000);
        j.push(&[0.5; 960], true);
        let mut out = [0.0; 1920];
        j.mix(&mut out[..480], 1.0);
        j.mix(&mut out[480..], 0.0);
        assert!(!j.playing());
        assert!(out.windows(2).all(|w| (w[1] - w[0]).abs() < 0.02));
        assert!(out[470] > 0.4 && out[1900].abs() < 0.001);
        // (nothing wrong with running out then)
        assert_eq!(j.spare, SPARE * 48);
    }
}
