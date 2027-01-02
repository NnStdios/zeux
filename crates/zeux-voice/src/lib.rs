//! The voice engine: microphone in, speakers out, Opus both ways. Protocol-neutral: a
//! platform hands it the packets it receives and gets back the packets to send, in Zeux or
//! from its own process (`calls.rs`).
//!
//! - Capture runs at the device's rate, is mixed down to mono, resampled to 48 kHz, cleaned
//!   by RNNoise when noise suppression is on, gated by push-to-talk or by voice detection,
//!   and encoded as 20 ms Opus frames.
//! - Each speaker gets an Opus decoder and a short buffer, as long as their packets need
//!   (`jitter.rs`); lost frames are concealed by Opus. The output callback mixes whatever the
//!   buffers hold.
//!
//! Devices: WASAPI on Windows; elsewhere PulseAudio's simple API, loaded at run time, which
//! PipeWire also serves (pipewire-pulse).

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

mod agc;
mod calls;
mod clip;
mod deep;
mod denoise;
mod jitter;
mod meter;
mod ogg;
mod opus;
pub mod sounds;
use agc::Agc;
pub use calls::serve_calls;
use denoise::Denoiser;
pub use denoise::Noise;
use jitter::Jitter;
pub use meter::Meter;
pub use opus::{HIGHEST, LOWEST};
pub use clip::{CLIP_BITRATE, Clip, Playing, Recorder, bars};
pub use opus::{Decoder, Encoder};

/// The microphone level of the running engine (dBFS × −100), `u32::MAX` when none runs.
static LEVEL: AtomicU32 = AtomicU32::new(u32::MAX);

/// The microphone level in dBFS while an engine runs (for a meter in the settings).
pub fn mic_level_db() -> Option<f32> {
    let v = LEVEL.load(Ordering::Relaxed);
    (v != u32::MAX).then(|| -(v as f32) / 100.0)
}

/// How loud a piece of sound is, as `LEVEL` has it.
fn as_level(samples: &[f32]) -> u32 {
    let rms = (samples.iter().map(|x| x * x).sum::<f32>() / samples.len().max(1) as f32).sqrt();
    (-db(rms) * 100.0).clamp(0.0, 10000.0) as u32
}

/// The output rate of the running engine, 0 when none runs (a cue then opens the speakers
/// on its own).
static ENGINE_RATE: AtomicU32 = AtomicU32::new(0);
/// Cue samples waiting to be mixed into the running engine's output.
static CUES: Mutex<VecDeque<f32>> = Mutex::new(VecDeque::new());

/// Stops the sound that plays now, outside a call.
static STOP: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);

/// The short sounds that confirm a change to your own mic or sound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cue {
    Mute,
    Unmute,
    Deafen,
    Undeafen,
}

/// A cue at `rate`: two short soft notes, going down when something turns off and up when it
/// comes back; deafening sits lower than muting.
pub fn cue_samples(cue: Cue, rate: u32) -> Vec<f32> {
    let (a, b) = match cue {
        Cue::Mute => (784.0, 523.25),
        Cue::Unmute => (523.25, 784.0),
        Cue::Deafen => (587.33, 392.0),
        Cue::Undeafen => (392.0, 587.33),
    };
    let r = rate as f32;
    let note = (r * 0.085) as usize;
    let gap = (r * 0.012) as usize;
    let mut out = Vec::with_capacity(note * 2 + gap);
    for (i, f) in [a, b].into_iter().enumerate() {
        if i == 1 {
            out.extend(std::iter::repeat_n(0.0, gap));
        }
        for n in 0..note {
            let t = n as f32 / r;
            // 4 ms in, then a quick fall, and no click at the end
            let env = (t / 0.004).min(1.0) * (-t * 38.0).exp() * (1.0 - n as f32 / note as f32).min(1.0);
            let w = std::f32::consts::TAU * f * t;
            out.push(0.16 * env * (w.sin() + 0.18 * (2.0 * w).sin()));
        }
    }
    out
}

/// Plays a cue: over the call when voice runs, otherwise on its own on `output` (`None`: the
/// system's default), on a thread of its own.
pub fn play_cue(cue: Cue, output: Option<String>) {
    play(output, move |rate| cue_samples(cue, rate));
}

/// Plays a new message's sound, or (`ring`) a call's: one of `sounds`, the same way.
pub fn play_sound(id: &str, ring: bool, output: Option<String>) {
    let id = id.to_string();
    play(output, move |rate| sounds::samples(&id, ring, rate));
}

/// The sound that plays stops: the call was answered.
pub fn stop_sound() {
    CUES.lock().unwrap().clear();
    if let Some(s) = STOP.lock().unwrap().take() {
        s.store(true, Ordering::Relaxed);
    }
}

fn play(output: Option<String>, samples: impl Fn(u32) -> Vec<f32> + Send + 'static) {
    let rate = ENGINE_RATE.load(Ordering::Relaxed);
    if rate != 0 {
        let mut q = CUES.lock().unwrap();
        // a new one replaces one still playing, so quick presses don't pile up
        q.clear();
        q.extend(samples(rate));
        return;
    }
    let stop = Arc::new(AtomicBool::new(false));
    if let Some(before) = STOP.lock().unwrap().replace(stop.clone()) {
        before.store(true, Ordering::Relaxed);
    }
    let _ = std::thread::Builder::new().name("zeux-cue".into()).spawn(move || devices::play(samples, output, &stop));
}

/// Opus works at 48 kHz; Mumble counts in 10 ms frames.
pub const RATE: u32 = 48_000;
/// Samples in one 20 ms packet.
pub const FRAME: usize = 960;

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub ptt: bool,
    /// 0 (only loud speech opens the mic) – 1 (almost anything does).
    pub sensitivity: f32,
    pub noise_suppression: bool,
    /// Which kind of it (`Denoiser`); the two stronger ones make the voice 30 ms later.
    pub noise: Noise,
    /// Brings your voice to about the same loudness, however far the microphone is (`Agc`).
    pub auto_gain: bool,
    /// Opus bitrate in bit/s (the server's limit is applied by the caller).
    pub bitrate: i32,
    /// Device names; `None` for the system default.
    pub input: Option<String>,
    pub output: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { ptt: false, sensitivity: 0.42, noise_suppression: true, noise: Noise::Normal, auto_gain: true, bitrate: 48_000, input: None, output: None }
    }
}

/// What the engine hands to the protocol: one encoded frame, `last` when the speaker stops.
pub type OnPacket = Box<dyn FnMut(Vec<u8>, bool) + Send>;

/// Voice detection: the level (dBFS) speech has to reach for a given sensitivity.
pub fn threshold_db(sensitivity: f32) -> f32 {
    -60.0 + (1.0 - sensitivity.clamp(0.0, 1.0)) * 45.0
}

fn db(rms: f32) -> f32 {
    if rms <= 1e-9 { -100.0 } else { 20.0 * rms.log10() }
}

/// A plain linear resampler, kept across calls. Good enough for speech.
pub struct Resampler {
    step: f64,
    pos: f64,
    prev: f32,
}

impl Resampler {
    pub fn new(from: u32, to: u32) -> Self {
        Resampler { step: from as f64 / to as f64, pos: 0.0, prev: 0.0 }
    }
    pub fn run(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if (self.step - 1.0).abs() < 1e-9 {
            out.extend_from_slice(input);
            return;
        }
        let n = input.len();
        if n == 0 {
            return;
        }
        // the input as one sequence with the last sample of the previous call in front
        while self.pos < n as f64 {
            let i = self.pos as usize;
            let f = (self.pos - i as f64) as f32;
            let a = if i == 0 { self.prev } else { input[i - 1] };
            let b = input[i];
            out.push(a + (b - a) * f);
            self.pos += self.step;
        }
        self.pos -= n as f64;
        self.prev = input[n - 1];
    }
}

/// Someone's packets on their way to samples at the output device's rate.
struct Incoming {
    dec: Decoder,
    rs: Resampler,
    next_seq: Option<u64>,
}

/// What of theirs is to be played.
struct Speaker {
    sound: Jitter,
    /// When sound last came out.
    heard: Option<Instant>,
}

struct Shared {
    muted: AtomicBool,
    deafened: AtomicBool,
    ptt_down: AtomicBool,
    talking: AtomicBool,
    /// The microphone level, dBFS × 100 (for a meter).
    level: AtomicU32,
    out_rate: AtomicU32,
    settings: Mutex<Settings>,
    /// (apart from `speakers`: the speakers' callback never waits for something to be decoded)
    incoming: Mutex<HashMap<u32, Incoming>>,
    speakers: Mutex<HashMap<u32, Speaker>>,
    /// How loud each speaker is for you (missing: 1), as it's played.
    gains: Mutex<HashMap<u32, f32>>,
    stop: AtomicBool,
}

pub struct Engine {
    shared: Arc<Shared>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Engine {
    /// Closes the devices.
    pub fn stop(&mut self) {
        if self.threads.is_empty() {
            return;
        }
        self.shared.stop.store(true, Ordering::SeqCst);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
        LEVEL.store(u32::MAX, Ordering::Relaxed);
        ENGINE_RATE.store(0, Ordering::Relaxed);
        CUES.lock().unwrap().clear();
    }
}

impl Engine {
    /// Opens the devices and starts listening. Packets to send arrive through `on_packet`
    /// on the engine's own thread.
    pub fn start(settings: Settings, on_packet: OnPacket) -> Result<Engine, String> {
        Engine::start_as(settings, (false, false), on_packet)
    }

    /// The same, muted or deafened from the first moment.
    pub fn start_as(settings: Settings, (muted, deafened): (bool, bool), on_packet: OnPacket) -> Result<Engine, String> {
        let shared = Arc::new(Shared {
            muted: AtomicBool::new(muted),
            deafened: AtomicBool::new(deafened),
            ptt_down: AtomicBool::new(false),
            talking: AtomicBool::new(false),
            level: AtomicU32::new(0),
            out_rate: AtomicU32::new(RATE),
            settings: Mutex::new(settings),
            incoming: Mutex::new(HashMap::new()),
            speakers: Mutex::new(HashMap::new()),
            gains: Mutex::new(HashMap::new()),
            stop: AtomicBool::new(false),
        });
        let (tx, rx) = std::sync::mpsc::channel::<Vec<f32>>();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<u32, String>>();
        let dev = {
            let shared = shared.clone();
            std::thread::Builder::new()
                .name("zeux-voice-devices".into())
                .spawn(move || {
                    if clip::fake() {
                        shared.out_rate.store(RATE, Ordering::Relaxed);
                        // (what's heard is played too, to nobody: who talks is told from it)
                        std::thread::scope(|s| {
                            s.spawn(|| {
                                let (began, mut ms) = (Instant::now(), 0);
                                while !shared.stop.load(Ordering::Relaxed) {
                                    mix(&shared, &mut [0.0; 480]);
                                    ms += 10;
                                    std::thread::sleep((began + Duration::from_millis(ms)).saturating_duration_since(Instant::now()));
                                }
                            });
                            clip::babble(tx, ready_tx, &shared.stop)
                        })
                    } else {
                        devices::run(shared, tx, ready_tx)
                    }
                })
                .map_err(|e| e.to_string())?
        };
        let in_rate = match ready_rx.recv_timeout(Duration::from_secs(10)) {
            Ok(Ok(r)) => r,
            Ok(Err(e)) => {
                let _ = dev.join();
                return Err(e);
            }
            Err(_) => return Err("the audio devices didn't open".into()),
        };
        ENGINE_RATE.store(shared.out_rate.load(Ordering::Relaxed), Ordering::Relaxed);
        let proc = {
            let shared = shared.clone();
            std::thread::Builder::new()
                .name("zeux-voice-capture".into())
                .spawn(move || capture(shared, rx, in_rate, on_packet))
                .map_err(|e| e.to_string())?
        };
        Ok(Engine { shared, threads: vec![dev, proc] })
    }

    pub fn set_settings(&self, s: Settings) {
        *self.shared.settings.lock().unwrap() = s;
    }
    pub fn set_muted(&self, on: bool) {
        self.shared.muted.store(on, Ordering::Relaxed);
    }
    pub fn set_deafened(&self, on: bool) {
        self.shared.deafened.store(on, Ordering::Relaxed);
        if on {
            self.shared.speakers.lock().unwrap().values_mut().for_each(|s| s.sound.clear());
        }
    }
    pub fn set_ptt(&self, down: bool) {
        self.shared.ptt_down.store(down, Ordering::Relaxed);
    }
    /// Whether we're sending right now.
    pub fn talking(&self) -> bool {
        self.shared.talking.load(Ordering::Relaxed)
    }
    /// The microphone level in dBFS.
    pub fn level_db(&self) -> f32 {
        -(self.shared.level.load(Ordering::Relaxed) as f32) / 100.0
    }

    /// One received frame from `speaker`. `seq` counts 10 ms frames (Mumble's frame number),
    /// so a gap means lost audio that Opus fills in.
    pub fn receive(&self, speaker: u32, seq: u64, opus: &[u8], last: bool) {
        if self.shared.deafened.load(Ordering::Relaxed) {
            return;
        }
        let out_rate = self.shared.out_rate.load(Ordering::Relaxed);
        let mut inc = self.shared.incoming.lock().unwrap();
        let s = match inc.entry(speaker) {
            std::collections::hash_map::Entry::Occupied(o) => o.into_mut(),
            std::collections::hash_map::Entry::Vacant(v) => match Decoder::new() {
                Ok(dec) => v.insert(Incoming { dec, rs: Resampler::new(RATE, out_rate), next_seq: None }),
                Err(_) => return,
            },
        };
        let mut pcm = Vec::with_capacity(FRAME * 2);
        let mut anew = s.next_seq.is_none();
        if let Some(next) = s.next_seq {
            if seq > next && seq - next <= 10 {
                // lost frames: let Opus conceal them
                let _ = s.dec.conceal(((seq - next) as usize) * 480, &mut pcm);
            } else if seq > next || seq + 50 < next {
                // too many to conceal, or the sender restarted its count
                anew = true;
            } else if seq < next {
                return; // too late, already played past it
            }
        }
        if !opus.is_empty() {
            let _ = s.dec.decode(opus, &mut pcm);
        }
        let n = (pcm.len() / 480).max(1) as u64;
        s.next_seq = (!last).then_some(seq + n);
        let mut out = Vec::with_capacity(pcm.len() * out_rate as usize / RATE as usize + 2);
        s.rs.run(&pcm, &mut out);
        let mut sp = self.shared.speakers.lock().unwrap();
        let sound = &mut sp.entry(speaker).or_insert_with(|| Speaker { sound: Jitter::new(out_rate), heard: None }).sound;
        if anew {
            sound.anew();
        }
        sound.push(&out, last);
    }

    /// Those whose sound is playing (a gap between two packets isn't the end of it).
    pub fn speaking(&self) -> Vec<u32> {
        let sp = self.shared.speakers.lock().unwrap();
        sp.iter().filter(|(_, s)| s.heard.is_some_and(|t| t.elapsed() < Duration::from_millis(150))).map(|(k, _)| *k).collect()
    }

    pub fn forget(&self, speaker: u32) {
        self.shared.incoming.lock().unwrap().remove(&speaker);
        self.shared.speakers.lock().unwrap().remove(&speaker);
        self.shared.gains.lock().unwrap().remove(&speaker);
    }

    /// How loud `speaker` is for you from now on: 0 silences them, 1 is as sent, up to 4.
    pub fn set_gain(&self, speaker: u32, gain: f32) {
        let g = gain.clamp(0.0, 4.0);
        let mut gains = self.shared.gains.lock().unwrap();
        if (g - 1.0).abs() < f32::EPSILON {
            gains.remove(&speaker);
        } else {
            gains.insert(speaker, g);
        }
    }
}

/// Fills `out` (mono, at the device rate) from every speaker's buffer.
fn mix(shared: &Shared, out: &mut [f32]) {
    out.iter_mut().for_each(|x| *x = 0.0);
    // cues play while deafened too: that's when you need to hear one
    {
        let mut q = CUES.lock().unwrap();
        for x in out.iter_mut() {
            match q.pop_front() {
                Some(v) => *x = v,
                None => break,
            }
        }
    }
    if shared.deafened.load(Ordering::Relaxed) {
        return;
    }
    let gains = shared.gains.lock().unwrap().clone();
    let mut sp = shared.speakers.lock().unwrap();
    for (n, s) in sp.iter_mut() {
        s.sound.mix(out, gains.get(n).copied().unwrap_or(1.0));
        if s.sound.playing() {
            s.heard = Some(Instant::now());
        }
    }
    out.iter_mut().for_each(|x| *x = limit(*x));
}

/// So two loud people don't clip hard: as it is up to 0.8, bent in under 1 from there.
fn limit(x: f32) -> f32 {
    let a = x.abs();
    if a <= 0.8 { x } else { (0.8 + 0.2 * ((a - 0.8) / 0.2).tanh()).copysign(x) }
}

/// The capture thread: device rate → 48 kHz → denoise → gate → Opus.
fn capture(shared: Arc<Shared>, rx: std::sync::mpsc::Receiver<Vec<f32>>, in_rate: u32, mut on_packet: OnPacket) {
    let mut rs = Resampler::new(in_rate, RATE);
    let mut pending: Vec<f32> = Vec::with_capacity(FRAME * 4);
    let mut frame: Vec<f32> = Vec::with_capacity(FRAME);
    let mut denoise = Denoiser::default();
    let mut enc: Option<(Encoder, i32)> = None;
    let mut sending = false;
    let mut hold_until = Instant::now();
    let mut voice_prob = 0f32;
    let mut agc = Agc::default();
    loop {
        let chunk = match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(c) => c,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                if shared.stop.load(Ordering::Relaxed) {
                    return;
                }
                continue;
            }
            Err(_) => return,
        };
        rs.run(&chunk, &mut pending);
        let settings = shared.settings.lock().unwrap().clone();
        while pending.len() >= 480 {
            // 10 ms at a time: RNNoise's frame
            let mut ten: Vec<f32> = pending.drain(..480).collect();
            if settings.noise_suppression {
                voice_prob = denoise.run(&mut ten, settings.noise);
            }
            frame.extend_from_slice(&ten);
            if frame.len() < FRAME {
                continue;
            }
            let l = as_level(&frame);
            let level = -(l as f32) / 100.0;
            shared.level.store(l, Ordering::Relaxed);
            LEVEL.store(l, Ordering::Relaxed);
            let blocked = shared.muted.load(Ordering::Relaxed) || shared.deafened.load(Ordering::Relaxed);
            let open = !blocked
                && if settings.ptt {
                    shared.ptt_down.load(Ordering::Relaxed)
                } else {
                    let loud = level >= threshold_db(settings.sensitivity);
                    // with RNNoise on, its own voice guess has to agree (keyboards, fans)
                    loud && (!settings.noise_suppression || voice_prob > 0.35)
                };
            let now = Instant::now();
            if open {
                hold_until = now + Duration::from_millis(if settings.ptt { 120 } else { 300 });
            }
            let send = !blocked && (open || now < hold_until);
            if settings.auto_gain {
                // it learns only from speech: raising the pauses would raise the room's noise
                let speech = open && level > -55.0 && (!settings.noise_suppression || voice_prob > 0.35);
                agc.run(&mut frame, speech.then_some(level));
            }
            if send || sending {
                if enc.as_ref().is_none_or(|(_, b)| *b != settings.bitrate) {
                    enc = Encoder::new(settings.bitrate.clamp(8_000, 128_000)).ok().map(|e| (e, settings.bitrate));
                }
                if let Some((e, _)) = enc.as_mut() {
                    let pcm: Vec<i16> = frame.iter().map(|x| (x.clamp(-1.0, 1.0) * 32767.0) as i16).collect();
                    if let Ok(pkt) = e.encode(&pcm) {
                        on_packet(pkt, !send);
                    }
                }
            }
            sending = send;
            shared.talking.store(send, Ordering::Relaxed);
            frame.clear();
        }
        if shared.stop.load(Ordering::Relaxed) {
            return;
        }
    }
}

/// The names of the input and output devices, for the settings.
pub fn device_names() -> (Vec<String>, Vec<String>) {
    devices::names()
}

/// Asked before the microphone is opened (Android: whether the user allows it).
static MAY: std::sync::OnceLock<fn() -> bool> = std::sync::OnceLock::new();

pub fn ask_before_microphone(may: fn() -> bool) {
    let _ = MAY.set(may);
}

#[cfg(any(windows, target_os = "android"))]
mod devices {
    use super::*;
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::{FromSample, Sample, SizedSample};

    pub fn names() -> (Vec<String>, Vec<String>) {
        let host = cpal::default_host();
        let ins = host.input_devices().map(|d| d.filter_map(|d| d.name().ok()).collect()).unwrap_or_default();
        let outs = host.output_devices().map(|d| d.filter_map(|d| d.name().ok()).collect()).unwrap_or_default();
        (ins, outs)
    }

    fn find(host: &cpal::Host, name: &Option<String>, input: bool) -> Option<cpal::Device> {
        if let Some(n) = name {
            let mut it = if input { host.input_devices().ok()? } else { host.output_devices().ok()? };
            if let Some(d) = it.find(|d| d.name().ok().as_deref() == Some(n.as_str())) {
                return Some(d);
            }
        }
        if input { host.default_input_device() } else { host.default_output_device() }
    }

    fn input_stream<T: SizedSample>(dev: &cpal::Device, cfg: &cpal::StreamConfig, tx: std::sync::mpsc::Sender<Vec<f32>>) -> Result<cpal::Stream, String>
    where
        f32: FromSample<T>,
    {
        let ch = cfg.channels as usize;
        dev.build_input_stream(
            cfg,
            move |data: &[T], _: &cpal::InputCallbackInfo| {
                let mono: Vec<f32> = data.chunks(ch).map(|f| f.iter().map(|s| f32::from_sample(*s)).sum::<f32>() / ch as f32).collect();
                let _ = tx.send(mono);
            },
            |e| eprintln!("voice input: {e}"),
            None,
        )
        .map_err(|e| format!("microphone: {e}"))
    }

    fn output_stream<T: SizedSample + FromSample<f32>>(dev: &cpal::Device, cfg: &cpal::StreamConfig, shared: Arc<Shared>) -> Result<cpal::Stream, String> {
        let ch = cfg.channels as usize;
        let mut mono: Vec<f32> = Vec::new();
        dev.build_output_stream(
            cfg,
            move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
                let frames = data.len() / ch;
                mono.resize(frames, 0.0);
                mix(&shared, &mut mono);
                for (f, v) in data.chunks_mut(ch).zip(mono.iter()) {
                    let s = T::from_sample(*v);
                    f.iter_mut().for_each(|x| *x = s);
                }
            },
            |e| eprintln!("voice output: {e}"),
            None,
        )
        .map_err(|e| format!("speakers: {e}"))
    }

    /// Samples (made for the device's rate) on their own: opens the speakers for as long as they
    /// last, or until `stop`.
    pub fn play(make: impl FnOnce(u32) -> Vec<f32>, output: Option<String>, stop: &AtomicBool) {
        let host = cpal::default_host();
        let Some(dev) = find(&host, &output, false) else { return };
        let Ok(cfg) = dev.default_output_config() else { return };
        let rate = cfg.sample_rate().0;
        let samples = make(rate);
        let secs = samples.len() as f32 / rate as f32;
        let q = Arc::new(Mutex::new(VecDeque::from(samples)));
        let sc: cpal::StreamConfig = cfg.config();
        let stream = match cfg.sample_format() {
            cpal::SampleFormat::F32 => cue_stream::<f32>(&dev, &sc, q),
            cpal::SampleFormat::I16 => cue_stream::<i16>(&dev, &sc, q),
            cpal::SampleFormat::U16 => cue_stream::<u16>(&dev, &sc, q),
            cpal::SampleFormat::I32 => cue_stream::<i32>(&dev, &sc, q),
            _ => return,
        };
        let Ok(stream) = stream else { return };
        if stream.play().is_ok() {
            let end = Instant::now() + Duration::from_secs_f32(secs + 0.15);
            while Instant::now() < end && !stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(20).min(end.saturating_duration_since(Instant::now())));
            }
        }
    }

    fn cue_stream<T: SizedSample + FromSample<f32>>(dev: &cpal::Device, cfg: &cpal::StreamConfig, q: Arc<Mutex<VecDeque<f32>>>) -> Result<cpal::Stream, cpal::BuildStreamError> {
        let ch = cfg.channels as usize;
        dev.build_output_stream(
            cfg,
            move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
                let mut q = q.lock().unwrap();
                for f in data.chunks_mut(ch) {
                    let s = T::from_sample(q.pop_front().unwrap_or(0.0));
                    f.iter_mut().for_each(|x| *x = s);
                }
            },
            |e| eprintln!("cue output: {e}"),
            None,
        )
    }

    /// The microphone, not started yet, and its rate.
    fn open_input(host: &cpal::Host, name: &Option<String>, tx: &std::sync::mpsc::Sender<Vec<f32>>) -> Result<(cpal::Stream, u32), String> {
        if MAY.get().is_some_and(|may| !may()) {
            return Err("Allow Zeux the microphone, then try again".into());
        }
        let dev = find(host, name, true).ok_or("no microphone")?;
        let cfg = dev.default_input_config().map_err(|e| format!("microphone: {e}"))?;
        let c: cpal::StreamConfig = cfg.config();
        let stream = match cfg.sample_format() {
            cpal::SampleFormat::F32 => input_stream::<f32>(&dev, &c, tx.clone()),
            cpal::SampleFormat::I16 => input_stream::<i16>(&dev, &c, tx.clone()),
            cpal::SampleFormat::U16 => input_stream::<u16>(&dev, &c, tx.clone()),
            cpal::SampleFormat::I32 => input_stream::<i32>(&dev, &c, tx.clone()),
            f => Err(format!("microphone: {f} samples aren't supported")),
        }?;
        Ok((stream, cfg.sample_rate().0))
    }

    /// Only the microphone, into `tx` until `stop`.
    pub fn record(input: Option<String>, tx: std::sync::mpsc::Sender<Vec<f32>>, ready: std::sync::mpsc::Sender<Result<u32, String>>, stop: &AtomicBool) {
        let host = cpal::default_host();
        let opened = open_input(&host, &input, &tx).and_then(|(s, rate)| s.play().map(|_| (s, rate)).map_err(|e| format!("microphone: {e}")));
        match opened {
            Ok((stream, rate)) => {
                let _ = ready.send(Ok(rate));
                while !stop.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(20));
                }
                drop(stream);
            }
            Err(e) => {
                let _ = ready.send(Err(e));
            }
        }
    }

    pub fn run(shared: Arc<Shared>, tx: std::sync::mpsc::Sender<Vec<f32>>, ready: std::sync::mpsc::Sender<Result<u32, String>>) {
        let host = cpal::default_host();
        let settings = shared.settings.lock().unwrap().clone();
        let open = || -> Result<(cpal::Stream, cpal::Stream, u32), String> {
            let (istream, in_rate) = open_input(&host, &settings.input, &tx)?;
            let odev = find(&host, &settings.output, false).ok_or("no speakers or headphones")?;
            let ocfg = odev.default_output_config().map_err(|e| format!("speakers: {e}"))?;
            shared.out_rate.store(ocfg.sample_rate().0, Ordering::Relaxed);
            let oc: cpal::StreamConfig = ocfg.config();
            let ostream = match ocfg.sample_format() {
                cpal::SampleFormat::F32 => output_stream::<f32>(&odev, &oc, shared.clone()),
                cpal::SampleFormat::I16 => output_stream::<i16>(&odev, &oc, shared.clone()),
                cpal::SampleFormat::U16 => output_stream::<u16>(&odev, &oc, shared.clone()),
                cpal::SampleFormat::I32 => output_stream::<i32>(&odev, &oc, shared.clone()),
                f => Err(format!("speakers: {f} samples aren't supported")),
            }?;
            istream.play().map_err(|e| format!("microphone: {e}"))?;
            ostream.play().map_err(|e| format!("speakers: {e}"))?;
            Ok((istream, ostream, in_rate))
        };
        let streams = match open() {
            Ok((i, o, rate)) => {
                let _ = ready.send(Ok(rate));
                (i, o)
            }
            Err(e) => {
                let _ = ready.send(Err(e));
                return;
            }
        };
        // the streams live as long as this thread
        while !shared.stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(100));
        }
        drop(streams);
        drop(tx);
    }
}

#[cfg(not(any(windows, target_os = "android")))]
mod devices {
    use super::*;
    use std::ffi::{CStr, CString, c_char, c_int, c_void};

    #[repr(C)]
    struct SampleSpec {
        format: c_int,
        rate: u32,
        channels: u8,
    }
    #[repr(C)]
    struct BufferAttr {
        maxlength: u32,
        tlength: u32,
        prebuf: u32,
        minreq: u32,
        fragsize: u32,
    }
    const PLAYBACK: c_int = 1;
    const RECORD: c_int = 2;
    const FLOAT32LE: c_int = 5;
    /// 10 ms of mono 48 kHz float samples.
    const CHUNK: usize = 480;

    type New = unsafe extern "C" fn(*const c_char, *const c_char, c_int, *const c_char, *const c_char, *const SampleSpec, *const c_void, *const BufferAttr, *mut c_int) -> *mut c_void;
    type Io = unsafe extern "C" fn(*mut c_void, *mut c_void, usize, *mut c_int) -> c_int;
    type Free = unsafe extern "C" fn(*mut c_void);
    type StrError = unsafe extern "C" fn(c_int) -> *const c_char;

    struct Lib {
        new: New,
        read: Io,
        write: Io,
        free: Free,
        strerror: Option<StrError>,
        _simple: libloading::Library,
        _pulse: Option<libloading::Library>,
    }

    fn load() -> Result<Lib, String> {
        unsafe {
            let simple = libloading::Library::new("libpulse-simple.so.0")
                .or_else(|_| libloading::Library::new("libpulse-simple.so"))
                .map_err(|_| "voice needs PulseAudio or PipeWire (libpulse-simple.so.0 wasn't found)".to_string())?;
            let pulse = libloading::Library::new("libpulse.so.0").ok();
            let new = *simple.get::<New>(b"pa_simple_new\0").map_err(|e| e.to_string())?;
            let read = *simple.get::<Io>(b"pa_simple_read\0").map_err(|e| e.to_string())?;
            let write = *simple.get::<Io>(b"pa_simple_write\0").map_err(|e| e.to_string())?;
            let free = *simple.get::<Free>(b"pa_simple_free\0").map_err(|e| e.to_string())?;
            let strerror = pulse.as_ref().and_then(|p| p.get::<StrError>(b"pa_strerror\0").ok().map(|f| *f));
            Ok(Lib { new, read, write, free, strerror, _simple: simple, _pulse: pulse })
        }
    }

    impl Lib {
        fn error(&self, code: c_int) -> String {
            match self.strerror {
                Some(f) => unsafe {
                    let p = f(code);
                    if p.is_null() { format!("error {code}") } else { CStr::from_ptr(p).to_string_lossy().into_owned() }
                },
                None => format!("error {code}"),
            }
        }
        fn open(&self, dir: c_int, dev: &Option<String>, what: &str) -> Result<Stream<'_>, String> {
            let spec = SampleSpec { format: FLOAT32LE, rate: RATE, channels: 1 };
            let bytes = (CHUNK * 4) as u32;
            // short buffers: 20 ms to the server when recording, about 40 ms queued when playing
            let attr = if dir == RECORD {
                BufferAttr { maxlength: u32::MAX, tlength: u32::MAX, prebuf: u32::MAX, minreq: u32::MAX, fragsize: bytes * 2 }
            } else {
                BufferAttr { maxlength: u32::MAX, tlength: bytes * 4, prebuf: u32::MAX, minreq: bytes, fragsize: u32::MAX }
            };
            let app = CString::new("Zeux").unwrap();
            let name = CString::new(if dir == RECORD { "Voice (microphone)" } else { "Voice" }).unwrap();
            let dev = dev.as_ref().and_then(|d| CString::new(d.as_str()).ok());
            let mut err: c_int = 0;
            let p = unsafe {
                (self.new)(std::ptr::null(), app.as_ptr(), dir, dev.as_ref().map_or(std::ptr::null(), |d| d.as_ptr()), name.as_ptr(), &spec, std::ptr::null(), &attr, &mut err)
            };
            if p.is_null() { Err(format!("{what}: {}", self.error(err))) } else { Ok(Stream { lib: self, p }) }
        }
    }

    struct Stream<'a> {
        lib: &'a Lib,
        p: *mut c_void,
    }
    impl Stream<'_> {
        fn read(&self, buf: &mut [f32]) -> bool {
            let mut err = 0;
            unsafe { (self.lib.read)(self.p, buf.as_mut_ptr() as *mut c_void, buf.len() * 4, &mut err) >= 0 }
        }
        fn write(&self, buf: &[f32]) -> bool {
            let mut err = 0;
            unsafe { (self.lib.write)(self.p, buf.as_ptr() as *mut c_void, buf.len() * 4, &mut err) >= 0 }
        }
    }
    impl Drop for Stream<'_> {
        fn drop(&mut self) {
            unsafe { (self.lib.free)(self.p) }
        }
    }
    // each stream is used by one thread at a time
    unsafe impl Send for Stream<'_> {}

    /// Device names from `pactl`, when it's installed; otherwise only the default is offered.
    fn pactl(kind: &str) -> Vec<String> {
        let Ok(out) = std::process::Command::new("pactl").args(["list", "short", kind]).output() else { return Vec::new() };
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|l| l.split('\t').nth(1).map(str::to_string))
            .filter(|n| !n.ends_with(".monitor"))
            .collect()
    }

    pub fn names() -> (Vec<String>, Vec<String>) {
        (pactl("sources"), pactl("sinks"))
    }

    /// Samples on their own: a playback stream for as long as they last, or until `stop`.
    pub fn play(make: impl FnOnce(u32) -> Vec<f32>, output: Option<String>, stop: &AtomicBool) {
        let Ok(lib) = load() else { return };
        let Ok(out) = lib.open(PLAYBACK, &output, "speakers") else { return };
        let mut s = make(RATE);
        // silence after it, so the end is played before the stream closes
        s.extend(std::iter::repeat_n(0.0, RATE as usize / 5));
        for c in s.chunks(CHUNK) {
            if stop.load(Ordering::Relaxed) || !out.write(c) {
                return;
            }
        }
        std::thread::sleep(Duration::from_millis(80));
    }

    /// Only the microphone, into `tx` until `stop`.
    pub fn record(input: Option<String>, tx: std::sync::mpsc::Sender<Vec<f32>>, ready: std::sync::mpsc::Sender<Result<u32, String>>, stop: &AtomicBool) {
        let lib = match load() {
            Ok(l) => l,
            Err(e) => {
                let _ = ready.send(Err(e));
                return;
            }
        };
        let mic = match lib.open(RECORD, &input, "microphone") {
            Ok(m) => m,
            Err(e) => {
                let _ = ready.send(Err(e));
                return;
            }
        };
        let _ = ready.send(Ok(RATE));
        let mut buf = vec![0f32; CHUNK];
        while !stop.load(Ordering::Relaxed) && mic.read(&mut buf) && tx.send(buf.clone()).is_ok() {}
    }

    pub fn run(shared: Arc<Shared>, tx: std::sync::mpsc::Sender<Vec<f32>>, ready: std::sync::mpsc::Sender<Result<u32, String>>) {
        let lib = match load() {
            Ok(l) => l,
            Err(e) => {
                let _ = ready.send(Err(e));
                return;
            }
        };
        let settings = shared.settings.lock().unwrap().clone();
        let streams = lib.open(RECORD, &settings.input, "microphone").and_then(|i| lib.open(PLAYBACK, &settings.output, "speakers").map(|o| (i, o)));
        let (mic, out) = match streams {
            Ok(s) => s,
            Err(e) => {
                let _ = ready.send(Err(e));
                return;
            }
        };
        // the server converts to and from the devices' own rate
        shared.out_rate.store(RATE, Ordering::Relaxed);
        let _ = ready.send(Ok(RATE));
        std::thread::scope(|sc| {
            let sh = shared.clone();
            sc.spawn(move || {
                let mut buf = vec![0f32; CHUNK];
                while !sh.stop.load(Ordering::Relaxed) {
                    mix(&sh, &mut buf);
                    // blocks until the server has room, which paces this loop
                    if !out.write(&buf) {
                        break;
                    }
                }
            });
            let mut buf = vec![0f32; CHUNK];
            while !shared.stop.load(Ordering::Relaxed) {
                if !mic.read(&mut buf) || tx.send(buf.clone()).is_err() {
                    break;
                }
            }
        });
        drop(tx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resampler_keeps_length_and_shape() {
        let input: Vec<f32> = (0..4410).map(|i| (i as f32 / 44.1 * 0.2).sin()).collect();
        let mut rs = Resampler::new(44_100, 48_000);
        let mut out = Vec::new();
        for c in input.chunks(441) {
            rs.run(c, &mut out);
        }
        assert!((out.len() as i64 - 4800).abs() <= 2, "{}", out.len());
        // a slow sine stays a slow sine: no jumps at chunk borders
        assert!(out.windows(2).all(|w| (w[0] - w[1]).abs() < 0.05));
    }

    #[test]
    fn opus_round_trip() {
        let mut e = Encoder::new(48_000).unwrap();
        let mut d = Decoder::new().unwrap();
        let tone: Vec<i16> = (0..FRAME).map(|i| ((i as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 8000.0) as i16).collect();
        let mut pcm = Vec::new();
        for _ in 0..5 {
            let p = e.encode(&tone).unwrap();
            assert!(!p.is_empty() && p.len() < 400);
            d.decode(&p, &mut pcm).unwrap();
        }
        assert_eq!(pcm.len(), FRAME * 5);
        let tail = &pcm[FRAME * 4..];
        let rms = (tail.iter().map(|x| x * x).sum::<f32>() / tail.len() as f32).sqrt();
        assert!(rms > 0.1 && rms < 0.4, "rms {rms}");
        let before = pcm.len();
        d.conceal(960, &mut pcm).unwrap();
        assert_eq!(pcm.len(), before + 960);
    }

    #[test]
    fn cues_are_short_and_soft() {
        for c in [Cue::Mute, Cue::Unmute, Cue::Deafen, Cue::Undeafen] {
            let s = cue_samples(c, 48_000);
            assert!(s.len() > 7000 && s.len() < 10_000, "{}", s.len());
            assert!(s.iter().all(|x| x.abs() < 0.25));
            assert!(s[0].abs() < 0.01 && s[s.len() - 1].abs() < 0.01);
        }
        assert_ne!(cue_samples(Cue::Mute, 48_000), cue_samples(Cue::Unmute, 48_000));
    }

    #[test]
    fn only_the_loudest_is_bent() {
        assert_eq!((limit(0.8), limit(-0.3)), (0.8, -0.3));
        assert!(limit(4.0) <= 1.0 && limit(-4.0) >= -1.0 && limit(0.9) > 0.85);
        assert!((0..400).all(|i| limit(i as f32 / 100.0) <= limit((i + 1) as f32 / 100.0)));
    }

    #[test]
    fn thresholds() {
        assert!(threshold_db(1.0) < threshold_db(0.0));
        assert_eq!(threshold_db(1.0), -60.0);
        assert!(db(0.0) < -90.0);
    }
}
