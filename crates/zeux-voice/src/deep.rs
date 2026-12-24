//! DeepFilterNet3: a small neural network that takes the noise off a voice, also what is under
//! the words (keys pressed while you speak), 10 ms at a time, 30 ms late.
//!
//! The network and the way it is run are Hendrik Schröter's DeepFilterNet
//! (github.com/Rikorose/DeepFilterNet, MIT or Apache-2.0; `models/deepfilternet3` has where it is from): this is
//! the part of its `libDF` that cleans one channel at 48 kHz, on `tract`.
//!
//! Each frame becomes a spectrum of 481 bins. The encoder reads 32 bands of its loudness and
//! the lowest 96 bins; one decoder answers with a gain per band, the other with a filter over
//! five frames for each of those bins, which brings back a voice's tone from under the noise.

use realfft::num_complex::Complex32 as C;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};
use std::collections::VecDeque;
use std::sync::{Arc, OnceLock};
use tract_onnx::prelude::*;
use tract_pulse::model::{PulsedModel, PulsedModelExt};
use tract_pulse::internal::ToDim;

const HOP: usize = 480;
const FFT: usize = 960;
const BINS: usize = FFT / 2 + 1;
/// Loudness bands, and the bins that get a filter of their own.
const BANDS: usize = 32;
const LOW: usize = 96;
/// Frames a filter reaches over, and how many of them are ahead of the one it cleans.
const ORDER: usize = 5;
const AHEAD: usize = 2;
/// The network's width, and what the encoder hands to the decoders.
const WIDE: usize = 64;
const HIDDEN: usize = WIDE * BANDS / 4;
/// How fast the running loudness follows (one second).
const FOLLOW: f32 = 0.99;
/// The network's guess of voice over noise, in dB: under this a frame is only noise.
const ONLY_NOISE: f32 = -10.0;
/// Over these the voice is clean enough to skip the filter, or everything.
const NEARLY_CLEAN: f32 = 20.0;
const CLEAN: f32 = 30.0;

type Plan = TypedSimplePlan<TypedModel>;
type State = TypedSimpleState<TypedModel, Arc<Plan>>;

struct Net {
    encoder: Arc<Plan>,
    gains: Arc<Plan>,
    filter: Arc<Plan>,
}

/// Loaded once for the whole program, when it's first wanted (about a third of a second).
static NET: OnceLock<Option<Net>> = OnceLock::new();
static ASKED: std::sync::Once = std::sync::Once::new();

type Facts = Vec<(&'static str, Vec<usize>)>;

/// One of the three files as a program that takes one frame at a time. `inputs`: the shape of
/// each, 0 where time is.
fn plan(file: &[u8], inputs: Facts, outputs: &[&str]) -> TractResult<Arc<Plan>> {
    let mut m = tract_onnx::onnx().with_ignore_output_shapes(true).model_for_read(&mut &file[..])?;
    let time = m.symbols.sym("S");
    for (i, (_, shape)) in inputs.iter().enumerate() {
        let dims: TVec<_> = shape.iter().map(|d| if *d == 0 { time.to_dim() } else { d.to_dim() }).collect();
        m = m.with_input_fact(i, InferenceFact::dt_shape(f32::datum_type(), dims))?;
    }
    let mut m = m.with_input_names(inputs.iter().map(|i| i.0))?.with_output_names(outputs)?;
    m.analyse(true)?;
    let mut m = m.into_typed()?;
    m.declutter()?;
    let m = PulsedModel::new(&m, time, &1.to_dim())?.into_typed()?.into_optimized()?;
    Ok(Arc::new(m.into_runnable()?))
}

fn load() -> TractResult<Net> {
    let band = |n: usize| vec![1, WIDE, 0, n];
    Ok(Net {
        encoder: plan(
            include_bytes!("../models/deepfilternet3/enc.onnx"),
            vec![("feat_erb", vec![1, 1, 0, BANDS]), ("feat_spec", vec![1, 2, 0, LOW])],
            &["e0", "e1", "e2", "e3", "emb", "c0", "lsnr"],
        )?,
        gains: plan(
            include_bytes!("../models/deepfilternet3/erb_dec.onnx"),
            vec![("emb", vec![1, 0, HIDDEN]), ("e3", band(BANDS / 4)), ("e2", band(BANDS / 4)), ("e1", band(BANDS / 2)), ("e0", band(BANDS))],
            &["m"],
        )?,
        filter: plan(include_bytes!("../models/deepfilternet3/df_dec.onnx"), vec![("emb", vec![1, 0, HIDDEN]), ("c0", band(LOW))], &["coefs"])?,
    })
}

type Spectrum = Vec<C>;

pub struct Deep {
    encoder: State,
    gains: State,
    filter: State,
    forward: Arc<dyn RealToComplex<f32>>,
    back: Arc<dyn ComplexToReal<f32>>,
    window: Vec<f32>,
    widths: Vec<usize>,
    /// The half of a window that belongs to the next frame, going in and coming out.
    before: Vec<f32>,
    after: Vec<f32>,
    /// What the features are measured against: each band's usual loudness, each bin's size.
    usual: Vec<f32>,
    size: Vec<f32>,
    /// The last frames as they came, and with their gains.
    noisy: VecDeque<Spectrum>,
    gained: VecDeque<Spectrum>,
    /// Frames of silence in a row.
    silent: u32,
}

impl Deep {
    /// One that starts from silence. `None` while the network loads (on a thread of its own: the
    /// microphone doesn't wait for it), and for good if it can't be run.
    pub fn new() -> Option<Deep> {
        ASKED.call_once(|| {
            let _ = std::thread::Builder::new().name("zeux-noise".into()).spawn(|| {
                NET.get_or_init(|| load().inspect_err(|e| eprintln!("zeux: the noise suppression network didn't load: {e:?}")).ok());
            });
        });
        let net = NET.get()?.as_ref()?;
        let state = |p: &Arc<Plan>| State::new(p.clone()).ok();
        let mut fft = RealFftPlanner::<f32>::new();
        let ramp = |from: f32, to: f32, n: usize| (0..n).map(|i| from + (to - from) * i as f32 / (n - 1) as f32).collect::<Vec<_>>();
        Some(Deep {
            encoder: state(&net.encoder)?,
            gains: state(&net.gains)?,
            filter: state(&net.filter)?,
            forward: fft.plan_fft_forward(FFT),
            back: fft.plan_fft_inverse(FFT),
            window: window(),
            widths: widths(),
            before: vec![0.0; HOP],
            after: vec![0.0; HOP],
            usual: ramp(-60.0, -90.0, BANDS),
            size: ramp(0.001, 0.0001, LOW),
            noisy: vec![vec![C::default(); BINS]; ORDER].into(),
            gained: vec![vec![C::default(); BINS]; AHEAD + 1].into(),
            silent: 0,
        })
    }

    /// Cleans one frame of 10 ms at 48 kHz in place (what comes out is from 30 ms ago); how far
    /// the voice in it is over the noise, in dB (-15 – 35).
    pub fn run(&mut self, ten: &mut [f32]) -> Option<f32> {
        // silence (a muted microphone) costs nothing
        let quiet = ten.iter().map(|x| x * x).sum::<f32>() / (ten.len() as f32) < 1e-7;
        self.silent = if quiet { self.silent + 1 } else { 0 };
        if self.silent > (ORDER + AHEAD) as u32 {
            ten.fill(0.0);
            return Some(-15.0);
        }
        let now = self.spectrum(ten)?;
        let (loud, bins) = self.features(&now);
        self.noisy.pop_front();
        self.noisy.push_back(now.clone());
        self.gained.pop_front();
        self.gained.push_back(now);

        let input = |shape: &[usize], x: &[f32]| Tensor::from_shape(shape, x).ok().map(TValue::from);
        let mut e = self.encoder.run(tvec!(input(&[1, 1, 1, BANDS], &loud)?, input(&[1, 2, 1, LOW], &bins)?)).ok()?;
        let voice = e.pop()?.as_slice::<f32>().ok()?.first().copied()?;
        let (c0, emb) = (e.pop()?, e.pop()?);
        let (e3, e2, e1, e0) = (e.pop()?, e.pop()?, e.pop()?, e.pop()?);
        if voice < ONLY_NOISE {
            self.gained[0].fill(C::default());
        } else if voice <= CLEAN {
            let m = self.gains.run(tvec!(emb.clone(), e3, e2, e1, e0)).ok()?;
            let m = m[0].as_slice::<f32>().ok()?;
            let bins = self.gained[0].iter_mut();
            let each = self.widths.iter().zip(m).flat_map(|(n, g)| std::iter::repeat_n(*g, *n));
            bins.zip(each).for_each(|(x, g)| *x *= g);
        }
        let mut out = self.gained[0].clone();
        if (ONLY_NOISE..=NEARLY_CLEAN).contains(&voice) {
            let f = self.filter.run(tvec!(emb, c0)).ok()?;
            let f = f[0].as_slice::<f32>().ok()?;
            for (bin, x) in out[..LOW].iter_mut().enumerate() {
                let taps = &f[bin * ORDER * 2..][..ORDER * 2];
                *x = self.noisy.iter().zip(taps.chunks_exact(2)).map(|(s, t)| s[bin] * C::new(t[0], t[1])).sum();
            }
        }
        self.sound(out, ten)?;
        Some(voice)
    }

    fn spectrum(&mut self, ten: &[f32]) -> Option<Spectrum> {
        let mut x: Vec<f32> = self.before.iter().chain(ten).zip(&self.window).map(|(x, w)| x * w).collect();
        self.before.copy_from_slice(ten);
        let mut out = self.forward.make_output_vec();
        self.forward.process(&mut x, &mut out).ok()?;
        out.iter_mut().for_each(|x| *x /= FFT as f32);
        Some(out)
    }

    fn sound(&mut self, mut spectrum: Spectrum, ten: &mut [f32]) -> Option<()> {
        // a real signal's first and last bins have no phase
        (spectrum[0].im, spectrum[BINS - 1].im) = (0.0, 0.0);
        let mut x = self.back.make_output_vec();
        self.back.process(&mut spectrum, &mut x).ok()?;
        x.iter_mut().zip(&self.window).for_each(|(x, w)| *x *= w);
        for (i, out) in ten.iter_mut().enumerate() {
            *out = x[i] + self.after[i];
        }
        self.after.copy_from_slice(&x[HOP..]);
        Some(())
    }

    /// The bands' loudness and the low bins (all real parts, then all imaginary ones), each
    /// against what is usual there.
    fn features(&mut self, now: &Spectrum) -> (Vec<f32>, Vec<f32>) {
        let mut at = 0;
        let mut loud = Vec::with_capacity(BANDS);
        for (n, usual) in self.widths.iter().zip(&mut self.usual) {
            let power = now[at..at + n].iter().map(|x| x.norm_sqr()).sum::<f32>() / *n as f32;
            at += n;
            let db = (power + 1e-10).log10() * 10.0;
            *usual = db * (1.0 - FOLLOW) + *usual * FOLLOW;
            loud.push((db - *usual) / 40.0);
        }
        let mut bins = vec![0.0; LOW * 2];
        for (i, (x, size)) in now.iter().zip(&mut self.size).enumerate() {
            *size = x.norm() * (1.0 - FOLLOW) + *size * FOLLOW;
            let x = x / size.sqrt();
            (bins[i], bins[LOW + i]) = (x.re, x.im);
        }
        (loud, bins)
    }
}

/// The Vorbis window: overlapping halves, squared, add up to one.
fn window() -> Vec<f32> {
    use std::f64::consts::FRAC_PI_2;
    (0..FFT)
        .map(|i| {
            let s = (FRAC_PI_2 * (i as f64 + 0.5) / HOP as f64).sin();
            (FRAC_PI_2 * s * s).sin() as f32
        })
        .collect()
}

/// How many bins each band has: even steps on the ear's scale (ERB), two at least.
fn widths() -> Vec<usize> {
    let to = |hz: f32| 9.265 * (hz / (24.7 * 9.265)).ln_1p();
    let from = |erb: f32| 24.7 * 9.265 * ((erb / 9.265).exp() - 1.0);
    let step = to(24_000.0) / BANDS as f32;
    let (mut before, mut over) = (0i32, 0i32);
    let mut out = Vec::with_capacity(BANDS);
    for i in 1..=BANDS {
        let edge = (from(i as f32 * step) / 50.0).round() as i32;
        let n = edge - before - over;
        over = (2 - n).max(0);
        out.push(n.max(2) as usize);
        before = edge;
    }
    let all: usize = out.iter().sum();
    out[BANDS - 1] = out[BANDS - 1] + BINS - all;
    out
}

#[cfg(test)]
pub(crate) fn wait() {
    while Deep::new().is_none() {
        assert!(!matches!(NET.get(), Some(None)), "it doesn't load");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bands_cover_every_bin() {
        let w = widths();
        assert_eq!((w.len(), w.iter().sum::<usize>()), (BANDS, BINS));
        assert!(w.iter().all(|n| *n >= 2) && w[0] == 2 && w[BANDS - 1] > 40, "{w:?}");
        let v = window();
        assert!((0..HOP).all(|i| (v[i] * v[i] + v[i + HOP] * v[i + HOP] - 1.0).abs() < 1e-5));
    }

    /// A spectrum made and turned back is the same sound, one frame late.
    #[test]
    fn nothing_is_lost_on_the_way() {
        wait();
        let mut d = Deep::new().unwrap();
        let sound: Vec<f32> = (0..HOP * 8).map(|i| (i as f32 * 0.05).sin() * 0.3).collect();
        let mut out = sound.clone();
        for ten in out.chunks_exact_mut(HOP) {
            let s = d.spectrum(ten).unwrap();
            d.sound(s, ten).unwrap();
        }
        assert!(out[HOP * 2..].iter().zip(&sound[HOP..]).all(|(a, b)| (a - b).abs() < 1e-4));
    }
}
