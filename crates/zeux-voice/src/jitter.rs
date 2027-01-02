//! What one person said, waiting to be played. The network brings it in lumps (20 to 60 ms a
//! packet, some late), the speakers take it evenly, so a little is kept in hand.
//!
//! How much depends on how late their packets have come lately, and only on that: one bad
//! moment doesn't make the rest of the call late. Each time they start to talk it begins with
//! just that much; while they talk it's brought there by playing a touch slower or faster
//! (1.5 %, not heard in speech), never by leaving samples out or stopping, which clicks; a few
//! times a second that is crackling. Where the sound does stop and start (they went quiet, a
//! packet didn't come), it fades.

use std::collections::VecDeque;

/// Kept in hand when a packet comes on time (ms): the speakers take 10 ms at once.
const SPARE: usize = 10;
/// Lateness made up for: at most, and while little is known of them (ms).
const MOST_LATE: usize = 160;
const FIRST_LATE: usize = 20;
/// Their lateness is told from the last seconds they talked, this many. The worst of those
/// isn't made up for: one bad moment isn't worth hearing everything later.
const SECONDS: usize = 10;
/// The packets the earliest is looked for in.
const PACKETS: usize = 500;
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
    /// Samples to wait before it starts.
    wait: usize,
    /// They stopped talking: running out is no trouble.
    ended: bool,
    speed: f64,
    /// The speakers' time, and what has come since they started to talk (samples).
    now: i64,
    came: i64,
    /// When each of the latest packets came, less where it is in what they say: one that came
    /// later than another by this was late by as much.
    times: VecDeque<i64>,
    /// The latest packet in each of the last seconds they talked, and how long the newest of
    /// those has run (kept when they stop and talk again).
    lates: VecDeque<usize>,
    second: usize,
    /// Samples to have in hand when a packet comes on time.
    want: usize,
    /// The most there was in hand when one came, in this window, and how long it has run.
    most: Option<usize>,
    window: usize,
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
            wait: 0,
            ended: true,
            speed: 1.0,
            now: 0,
            came: 0,
            times: VecDeque::new(),
            lates: VecDeque::new(),
            second: 0,
            want: (SPARE + FIRST_LATE) * ms,
            most: None,
            window: 0,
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
        self.anew();
    }

    /// What comes next doesn't go on from what came: when it comes says nothing about how late
    /// it is.
    pub fn anew(&mut self) {
        self.ended = true;
    }

    /// How late the packet that came now is, next to the earliest of the latest ones.
    fn late(&mut self) -> usize {
        let time = self.now - self.came;
        if self.times.len() == PACKETS {
            self.times.pop_front();
        }
        self.times.push_back(time);
        (time - self.times.iter().min().unwrap_or(&time)) as usize
    }

    /// Makes up for how late they have been lately.
    fn learn(&mut self, late: usize, samples: usize) {
        if self.lates.is_empty() || self.second >= 1000 * self.ms {
            self.second = 0;
            self.lates.push_back(0);
            if self.lates.len() > SECONDS {
                self.lates.pop_front();
            }
        }
        self.second += samples;
        // (later than the most can't be helped, and would only make the rest late)
        if late <= MOST_LATE * self.ms {
            let newest = self.lates.back_mut().unwrap();
            *newest = late.max(*newest);
        }
        let (mut worst, mut next) = (0, 0);
        for &l in &self.lates {
            (worst, next) = if l > worst { (l, worst) } else { (worst, next.max(l)) };
        }
        // (little is known in the first seconds)
        let late = if self.lates.len() < 3 { worst.max(FIRST_LATE * self.ms) } else { next };
        self.want = SPARE * self.ms + late;
    }

    /// A packet's samples; `last`: they stopped talking after it.
    pub fn push(&mut self, samples: &[f32], last: bool) {
        if self.ended {
            self.times.clear();
            self.came = 0;
        }
        let late = self.late();
        self.learn(late, samples.len());
        self.came += samples.len() as i64;
        self.ended = last;
        if self.playing {
            self.most = self.most.max(Some(self.buf.len()));
        } else if self.buf.len() < 2 {
            self.wait = self.want.saturating_sub(late);
        }
        self.buf.extend(samples);
        if last {
            self.wait = 0;
        }
        // a stall, then all of it at once: too much to make up by playing faster
        let enough = self.want + samples.len();
        if self.buf.len() > enough + BEHIND * self.ms {
            self.buf.drain(..self.buf.len() - enough);
            (self.tail, self.level) = (self.last, 0.0);
        }
    }

    fn start(&mut self) {
        self.playing = true;
        self.level = 0.0;
        self.speed = 1.0;
        (self.most, self.window) = (None, 0);
    }

    /// Adds the next samples to `out`, at `gain`.
    pub fn mix(&mut self, out: &mut [f32], gain: f32) {
        self.now += out.len() as i64;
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
            } else if !self.playing && self.buf.len() > 1 {
                if self.wait == 0 {
                    self.start();
                } else {
                    self.wait -= 1;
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

    /// Twice a second: is there as much in hand as there should be?
    fn steer(&mut self, played: usize) {
        self.window += played;
        if self.window < 500 * self.ms {
            return;
        }
        self.window = 0;
        // (the most there was: when one came on time)
        self.speed = match self.most.take() {
            Some(n) if n < self.want => 1.0 - BEND,
            Some(n) if n > self.want + 10 * self.ms => 1.0 + BEND,
            _ => 1.0,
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
        assert!(j.want >= 50 * 48);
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

    /// Somebody talks 3 s at a time, 2 s apart, `late(n)` ms late. How much is in hand when a
    /// packet comes (ms, the middle one of the last `of` packets), and how often it ran out.
    fn talk(j: &mut Jitter, times: usize, late: impl Fn(usize) -> usize) -> (usize, usize) {
        let (mut hand, mut out, mut n) = (Vec::new(), 0, 0);
        for _ in 0..times {
            let first = n;
            let mut was = false;
            for t in (0..5000).step_by(10) {
                while n < first + 150 && (n - first) * 20 + late(n) <= t {
                    if n > first + 50 {
                        hand.push(j.buf.len() / 48);
                    }
                    n += 1;
                    j.push(&[0.1; 960], n == first + 150);
                }
                j.mix(&mut [0.0; 480], 1.0);
                out += (was && !j.playing() && n < first + 150) as usize;
                was = j.playing();
            }
        }
        hand.sort();
        (hand[hand.len() / 2], out)
    }

    #[test]
    fn a_bad_moment_is_forgotten() {
        // (it stayed 120 ms later for the rest of the call)
        let mut j = Jitter::new(48_000);
        let (before, out) = talk(&mut j, 10, |_| 0);
        assert!(before <= 20 && out == 0, "{before} ms, ran out {out} times");
        // half a minute of trouble: heard once or twice, then made up for
        let (bad, out) = talk(&mut j, 6, |n| if n % 40 < 6 { 120 - n % 40 * 20 } else { 0 });
        assert!(bad > 100 && out <= 3, "{bad} ms, ran out {out} times");
        talk(&mut j, 4, |_| 0);
        let (after, out) = talk(&mut j, 5, |_| 0);
        assert!(after <= 20 && out == 0, "{after} ms, ran out {out} times");
        // one late packet in a long while isn't worth hearing everything later
        let (rare, _) = talk(&mut j, 20, |n| if n % 600 == 100 { 80 } else { 0 });
        assert!(rare <= 20, "{rare} ms");
    }

    #[test]
    fn a_little_unevenness_is_not_heard() {
        // each up to 15 ms late, the speakers' 10 ms anywhere between
        let mut j = Jitter::new(48_000);
        let late = |n: usize| (n * 7919 % 101) * 15 / 100;
        talk(&mut j, 3, late);
        let (hand, out) = talk(&mut j, 20, late);
        assert!(hand <= 35 && out == 0, "{hand} ms, ran out {out} times");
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
        assert_eq!(j.want, (SPARE + FIRST_LATE) * 48);
    }
}
