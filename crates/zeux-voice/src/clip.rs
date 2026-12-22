//! Voice messages: records the microphone into Opus, plays the recording back, and makes the
//! file to send with its waveform. Apart from a call's engine: the two can run together.

use crate::*;

/// A recording stops by itself after this long.
const LONGEST: usize = 15 * 60 * 50;
/// What a message is encoded at unless chosen otherwise (bit/s): a voice is clear from
/// 32 on, and this is still only about 480 KB a minute.
pub const CLIP_BITRATE: i32 = 64_000;

/// A recorded message.
#[derive(Clone, Default)]
pub struct Clip {
    /// 20 ms each.
    packets: Vec<Vec<u8>>,
    /// How loud each packet is, 0 to 1.
    levels: Vec<f32>,
    pre_skip: u16,
}

impl Clip {
    pub fn duration(&self) -> Duration {
        Duration::from_millis(self.packets.len() as u64 * 20)
    }

    /// The file: OGG with Opus in it.
    pub fn ogg(&self) -> Vec<u8> {
        ogg::write(&self.packets, self.pre_skip)
    }

    /// `n` bars over the whole of it, each 0 to 1 (fewer when it's shorter than that).
    pub fn waveform(&self, n: usize) -> Vec<f32> {
        bars(&self.levels, n)
    }

    /// The samples at `rate`, from `from` on.
    fn samples(&self, from: Duration, rate: u32) -> Vec<f32> {
        let Ok(mut dec) = Decoder::new() else { return Vec::new() };
        let first = (from.as_millis() / 20) as usize;
        let (mut pcm, mut out) = (Vec::new(), Vec::new());
        // a few packets before it, so the decoder has settled
        let warm = first.saturating_sub(4);
        for p in self.packets.iter().skip(warm) {
            let _ = dec.decode(p, &mut pcm);
        }
        let skip = ((first - warm) * FRAME + self.pre_skip as usize).min(pcm.len());
        Resampler::new(RATE, rate).run(&pcm[skip..], &mut out);
        out
    }

    /// Plays it from `from` on, on `output` (`None`: the system's default).
    pub fn play(&self, from: Duration, output: Option<String>) -> Playing {
        let stop = Arc::new(AtomicBool::new(false));
        let (clip, flag) = (self.clone(), stop.clone());
        let _ = std::thread::Builder::new().name("zeux-clip".into()).spawn(move || {
            if !fake() {
                devices::play(|rate| clip.samples(from, rate), output, &flag)
            }
        });
        Playing { stop, since: Instant::now(), from, to: self.duration() }
    }
}

/// A clip being played; it stops when this is dropped.
pub struct Playing {
    stop: Arc<AtomicBool>,
    since: Instant,
    from: Duration,
    to: Duration,
}

impl Playing {
    /// Where it is, `None` once it's at the end.
    pub fn position(&self) -> Option<Duration> {
        let at = self.from + self.since.elapsed();
        (at < self.to).then_some(at)
    }
}

impl Drop for Playing {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// `levels` in `n` bars (fewer when there are fewer): the loudest in each part.
pub fn bars(levels: &[f32], n: usize) -> Vec<f32> {
    let n = n.min(levels.len());
    (0..n).map(|i| levels[i * levels.len() / n..(i + 1) * levels.len() / n].iter().copied().fold(0.0, f32::max)).collect()
}

/// The microphone being recorded; dropping it throws the recording away.
pub struct Recorder {
    clip: Arc<Mutex<Clip>>,
    stop: Arc<AtomicBool>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

impl Recorder {
    /// Opens the microphone (`Settings`: the device, noise suppression, automatic gain).
    /// `settings.bitrate` is the message's ([`CLIP_BITRATE`], unless chosen otherwise).
    pub fn start(settings: &Settings) -> Result<Recorder, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel::<Vec<f32>>();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<u32, String>>();
        let (flag, input) = (stop.clone(), settings.input.clone());
        let mic = std::thread::Builder::new().name("zeux-record-mic".into()).spawn(move || if fake() { babble(tx, ready_tx, &flag) } else { devices::record(input, tx, ready_tx, &flag) }).map_err(|e| e.to_string())?;
        let rate = match ready_rx.recv_timeout(Duration::from_secs(10)) {
            Ok(Ok(r)) => r,
            Ok(Err(e)) => return Err(e),
            Err(_) => {
                // not waited for: it closes by itself if it ever opens
                stop.store(true, Ordering::Relaxed);
                return Err("the microphone didn't open".into());
            }
        };
        // from here on, whatever fails closes the microphone (its drop)
        let mut rec = Recorder { clip: Default::default(), stop, threads: vec![mic] };
        let mut take = Take::new(rate, settings.noise, settings.auto_gain, settings.bitrate)?;
        let denoise = settings.noise_suppression;
        rec.clip.lock().unwrap().pre_skip = take.enc.lookahead();
        let (into, flag) = (rec.clip.clone(), rec.stop.clone());
        let enc = std::thread::Builder::new()
            .name("zeux-record".into())
            .spawn(move || {
                // (made on the thread that uses it: the network's state can't change threads)
                let mut denoise = denoise.then(Denoiser::default);
                // ends when the microphone's side has let go of `tx`
                while let Ok(chunk) = rx.recv() {
                    if !take.run(&chunk, &mut denoise, &into) {
                        flag.store(true, Ordering::Relaxed);
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        rec.threads.push(enc);
        Ok(rec)
    }

    pub fn duration(&self) -> Duration {
        self.clip.lock().unwrap().duration()
    }

    /// It stopped by itself: at the longest a message may be, or the microphone went away.
    pub fn ended(&self) -> bool {
        self.threads.iter().any(|t| t.is_finished())
    }

    /// The last `n` levels (20 ms each, 0 to 1), the newest last.
    pub fn levels(&self, n: usize) -> Vec<f32> {
        let c = self.clip.lock().unwrap();
        c.levels[c.levels.len().saturating_sub(n)..].to_vec()
    }

    pub fn finish(mut self) -> Clip {
        self.close();
        std::mem::take(&mut *self.clip.lock().unwrap())
    }

    fn close(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.close();
    }
}

/// Voice and the recorder without the microphone or a sound: asked for (`ZEUX_FAKE_MIC`), and
/// always in a scripted run (`ZEUX_MEMSTEPS`), which must never listen to the room.
pub(crate) fn fake() -> bool {
    PRETEND.load(Ordering::Relaxed) || std::env::var_os("ZEUX_FAKE_MIC").is_some() || std::env::var_os("ZEUX_MEMSTEPS").is_some()
}

static PRETEND: AtomicBool = AtomicBool::new(false);

/// As if `ZEUX_FAKE_MIC` was set, for tests.
#[cfg(test)]
pub(crate) fn pretend() {
    PRETEND.store(true, Ordering::Relaxed);
}

/// In the microphone's place: a tone in syllables and words.
pub(crate) fn babble(tx: std::sync::mpsc::Sender<Vec<f32>>, ready: std::sync::mpsc::Sender<Result<u32, String>>, stop: &AtomicBool) {
    let _ = ready.send(Ok(RATE));
    let began = Instant::now();
    let mut at = 0u64;
    while !stop.load(Ordering::Relaxed) {
        while at < began.elapsed().as_millis() as u64 * 48 {
            let chunk = (at..at + 480)
                .map(|i| {
                    let t = i as f32 / RATE as f32;
                    let loud = (t * 9.0).sin().abs() * (t * 1.7).sin().max(0.0) * 0.35;
                    (t * 180.0 * std::f32::consts::TAU).sin() * loud
                })
                .collect();
            if tx.send(chunk).is_err() {
                return;
            }
            at += 480;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// What the microphone's samples go through on the way into a clip.
struct Take {
    rs: Resampler,
    pending: Vec<f32>,
    noise: crate::Noise,
    agc: Option<Agc>,
    enc: Encoder,
}

impl Take {
    fn new(rate: u32, noise: crate::Noise, auto_gain: bool, bitrate: i32) -> Result<Take, String> {
        Ok(Take {
            rs: Resampler::new(rate, RATE),
            pending: Vec::new(),
            noise,
            agc: auto_gain.then(Agc::default),
            enc: Encoder::new(bitrate)?,
        })
    }

    /// False once the clip is as long as one may be.
    fn run(&mut self, chunk: &[f32], denoise: &mut Option<Denoiser>, clip: &Mutex<Clip>) -> bool {
        self.rs.run(chunk, &mut self.pending);
        while self.pending.len() >= FRAME {
            let mut frame: Vec<f32> = self.pending.drain(..FRAME).collect();
            let mut voice = 1.0;
            if let Some(d) = denoise {
                for ten in frame.chunks_mut(crate::denoise::TEN) {
                    voice = d.run(ten, self.noise);
                }
            }
            let rms = |f: &[f32]| (f.iter().map(|x| x * x).sum::<f32>() / f.len() as f32).sqrt();
            if let Some(agc) = &mut self.agc {
                let level = db(rms(&frame));
                agc.run(&mut frame, (level > -55.0 && voice > 0.35).then_some(level));
            }
            let pcm: Vec<i16> = frame.iter().map(|x| (x.clamp(-1.0, 1.0) * 32767.0) as i16).collect();
            let Ok(p) = self.enc.encode(&pcm) else { continue };
            let mut c = clip.lock().unwrap();
            if c.packets.len() >= LONGEST {
                return false;
            }
            c.packets.push(p);
            // speech is about −45 to −10 dBFS
            c.levels.push(((db(rms(&frame)) + 50.0) / 40.0).clamp(0.0, 1.0));
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two seconds, the second one silent, as a 44.1 kHz microphone would give it.
    fn recorded() -> Clip {
        let mut take = Take::new(44_100, crate::Noise::Normal, false, CLIP_BITRATE).unwrap();
        let clip = Mutex::new(Clip { pre_skip: take.enc.lookahead(), ..Default::default() });
        let tone: Vec<f32> = (0..88_200).map(|i| if i < 44_100 { (i as f32 * 440.0 * std::f32::consts::TAU / 44_100.0).sin() * 0.3 } else { 0.0 }).collect();
        tone.chunks(441).for_each(|c| assert!(take.run(c, &mut None, &clip)));
        clip.into_inner().unwrap()
    }

    #[test]
    fn a_clip_keeps_its_length_shape_and_sound() {
        let c = recorded();
        assert!((1960..=2000).contains(&(c.duration().as_millis() as i32)), "{:?}", c.duration());
        assert!(c.pre_skip > 0);
        let w = c.waveform(10);
        assert_eq!(w.len(), 10);
        assert!(w[..5].iter().all(|x| *x > 0.8), "{w:?}");
        assert!(w[6..].iter().all(|x| *x < 0.1), "{w:?}");
        assert_eq!(c.waveform(1000).len(), c.packets.len());
        assert!(Clip::default().waveform(10).is_empty());
        // heard from the middle on: a second, silent
        let half = c.samples(Duration::from_millis(1000), 48_000);
        assert!((half.len() as i32 - 47_000).abs() < 2500, "{}", half.len());
        assert!(half[4000..].iter().all(|x| x.abs() < 0.02));
        assert!(c.samples(Duration::ZERO, 48_000)[4000..40_000].iter().any(|x| x.abs() > 0.2));
    }

    /// Each bitrate Opus has comes out as asked, plays, and fits in its file.
    #[test]
    fn from_the_lowest_to_the_highest_quality() {
        for kbps in [6, 16, 32, 96, 256, 300, 301, 384, 510] {
            let mut take = Take::new(48_000, crate::Noise::Normal, false, kbps * 1000).unwrap();
            let clip = Mutex::new(Clip { pre_skip: take.enc.lookahead(), ..Default::default() });
            let tone: Vec<f32> = (0..96_000).map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.3).collect();
            assert!(take.run(&tone, &mut None, &clip));
            let c = clip.into_inner().unwrap();
            let bytes: usize = c.packets.iter().map(Vec::len).sum();
            let got = bytes as f32 * 8.0 / c.duration().as_secs_f32() / 1000.0;
            assert!((got - kbps as f32).abs() < 1.0 + kbps as f32 * 0.02, "{kbps}: {got}");
            assert!(c.samples(Duration::ZERO, 48_000)[4000..80_000].iter().any(|x| x.abs() > 0.15), "{kbps}");
            // every page's table is as long as its pages say: they add up to the whole file
            let ogg = c.ogg();
            let mut at = 0;
            while at < ogg.len() {
                assert_eq!(&ogg[at..at + 4], b"OggS", "{kbps} at {at}");
                let n = ogg[at + 26] as usize;
                at += 27 + n + ogg[at + 27..at + 27 + n].iter().map(|x| *x as usize).sum::<usize>();
            }
            assert_eq!(at, ogg.len());
            if let Ok(p) = std::env::var("ZEUX_CLIPS") {
                std::fs::write(format!("{p}/{kbps}.ogg"), ogg).unwrap();
            }
        }
    }

    /// `ZEUX_CLIP=out.ogg`: writes one to look at with another program (ffprobe).
    #[test]
    fn a_file_for_other_programs() {
        if let Ok(p) = std::env::var("ZEUX_CLIP") {
            std::fs::write(p, recorded().ogg()).unwrap();
        }
    }
}
