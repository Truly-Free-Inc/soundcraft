//! Musical information from recorded audio, offline: tempo and beats ([`rhythm`]), key and chords
//! ([`harmony`]), sections ([`structure`]), notes ([`transcribe`]) and a lightweight
//! harmonic/percussive split ([`separate`]). Everything here is an estimate from signal
//! processing (no trained models), tuned for clear, mixed music at A440 tuning.
//!
//! Analysis runs on a mono mix resampled to [`ANALYSIS_RATE`]; drum classification and
//! separation read the full-rate audio.

pub mod harmony;
pub mod lanes;
pub mod pitchgram;
pub mod rhythm;
pub mod separate;
pub mod structure;
pub mod transcribe;

use rustfft::{Fft, FftPlanner, num_complex::Complex};
use std::sync::Arc;

/// Sample rate the mono analysis signal is resampled to (Hz): enough for chroma and pitch up to
/// about 5 kHz, small enough that a few minutes of audio stays cheap.
pub const ANALYSIS_RATE: u32 = 11_025;

/// The average of `ch`'s channels; non-finite samples count as silence.
pub fn mono(ch: &[Vec<f32>]) -> Vec<f32> {
    let n = ch.iter().map(Vec::len).max().unwrap_or(0);
    let k = ch.len().max(1) as f32;
    let mut out = vec![0.0f32; n];
    for c in ch {
        for (o, x) in out.iter_mut().zip(c) {
            if x.is_finite() {
                *o += *x / k;
            }
        }
    }
    out
}

/// `ch` mixed to mono and resampled to [`ANALYSIS_RATE`].
pub fn analysis_signal(ch: &[Vec<f32>], sample_rate: u32) -> Vec<f32> {
    let mut d = Downsampler::new(sample_rate);
    d.feed(&mono(ch));
    d.finish()
}

/// Brings a mono signal to [`ANALYSIS_RATE`] a piece at a time: an 8th-order low-pass at 4.5 kHz
/// then linear interpolation. Cheaper than [`crate::offline::resample`] and good enough to
/// analyse (aliases land above the chroma band), and it can be fed in any number of pieces.
pub struct Downsampler {
    step: f64,
    filters: Option<[crate::biquad::Biquad; 4]>,
    /// Input index of the next output sample.
    next: f64,
    seen: usize,
    prev: f32,
    out: Vec<f32>,
}

impl Downsampler {
    pub fn new(from: u32) -> Self {
        let from = if from == 0 { ANALYSIS_RATE } else { from };
        let filters = (from > ANALYSIS_RATE).then(|| {
            let q = [0.51, 0.60, 0.90, 2.56];
            q.map(|q| crate::biquad::Biquad::design(crate::biquad::FilterType::LowPass, 4500.0, q, 0.0, from as f32))
        });
        Self { step: f64::from(from) / f64::from(ANALYSIS_RATE), filters, next: 0.0, seen: 0, prev: 0.0, out: Vec::new() }
    }

    /// Feeds the next piece of the signal.
    pub fn feed(&mut self, x: &[f32]) {
        self.out.reserve((x.len() as f64 / self.step) as usize + 1);
        for v in x {
            let mut y = if v.is_finite() { *v } else { 0.0 };
            if let Some(f) = &mut self.filters {
                for b in f.iter_mut() {
                    y = b.process_sample(y);
                }
            }
            let g = self.seen as f64;
            while self.next <= g {
                let frac = (self.next - (g - 1.0)) as f32;
                self.out.push(self.prev + (y - self.prev) * frac);
                self.next += self.step;
            }
            self.prev = y;
            self.seen += 1;
        }
    }

    pub fn finish(self) -> Vec<f32> {
        self.out
    }
}

/// A Hann-windowed short-time Fourier transform of size `n` (a power of two) with one FFT plan,
/// for streaming frames of one signal.
pub struct Stft {
    pub n: usize,
    pub hop: usize,
    window: Vec<f32>,
    fft: Arc<dyn Fft<f32>>,
    buf: Vec<Complex<f32>>,
}

impl Stft {
    pub fn new(n: usize, hop: usize) -> Self {
        let n = n.max(4).next_power_of_two();
        let window = (0..n).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos()).collect();
        let fft = FftPlanner::<f32>::new().plan_fft_forward(n);
        Self { n, hop: hop.max(1), window, fft, buf: vec![Complex::new(0.0, 0.0); n] }
    }

    /// Number of frames for a signal of `len` samples (frame `i` starts at `i * hop`).
    pub fn frames(&self, len: usize) -> usize {
        if len == 0 { 0 } else { len.div_ceil(self.hop) }
    }

    /// The complex spectrum (`n / 2 + 1` bins) of the frame starting at `start`, zero-padded.
    pub fn spectrum(&mut self, x: &[f32], start: usize) -> &[Complex<f32>] {
        for (i, (b, w)) in self.buf.iter_mut().zip(&self.window).enumerate() {
            let v = x.get(start + i).copied().unwrap_or(0.0);
            *b = Complex::new(v * w, 0.0);
        }
        self.fft.process(&mut self.buf);
        let bins = self.n / 2 + 1;
        self.buf.get(..bins).unwrap_or_default()
    }

    /// Magnitudes of the frame starting at `start`, scaled so a full-scale sine peaks near 1.
    pub fn magnitudes(&mut self, x: &[f32], start: usize) -> Vec<f32> {
        let scale = 4.0 / self.n as f32;
        self.spectrum(x, start).iter().map(|c| c.norm() * scale).collect()
    }
}

/// MIDI note number (fractional) of frequency `hz` at A440.
pub fn hz_to_midi(hz: f32) -> f32 {
    69.0 + 12.0 * (hz / 440.0).log2()
}

/// Frequency of MIDI note `m` at A440.
pub fn midi_to_hz(m: f32) -> f32 {
    440.0 * 2f32.powf((m - 69.0) / 12.0)
}

/// Pitch-class names, C first.
pub const PITCH_CLASSES: [&str; 12] = ["C", "C#", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B"];

#[cfg(test)]
pub(crate) mod synth {
    //! Test signals built from scratch (no recorded audio).
    use std::f32::consts::TAU;

    /// A sawtooth-ish tone: `harmonics` partials at 1/h amplitude.
    pub fn tone(hz: f32, secs: f32, sr: f32, harmonics: usize, amp: f32) -> Vec<f32> {
        let n = (secs * sr) as usize;
        let fade = (0.01 * sr) as usize;
        (0..n)
            .map(|i| {
                let t = i as f32 / sr;
                let env = (i.min(n - i) as f32 / fade.max(1) as f32).min(1.0);
                (1..=harmonics).filter(|h| hz * *h as f32 * 2.0 < sr).map(|h| (TAU * hz * h as f32 * t).sin() / h as f32).sum::<f32>() * amp * env
            })
            .collect()
    }

    /// Adds `src` into `dst` at sample `at`, growing `dst` as needed.
    pub fn mix_at(dst: &mut Vec<f32>, src: &[f32], at: usize) {
        if dst.len() < at + src.len() {
            dst.resize(at + src.len(), 0.0);
        }
        for (d, s) in dst[at..].iter_mut().zip(src) {
            *d += s;
        }
    }

    /// A click track: short decaying 2 kHz bursts on every beat, downbeats louder.
    pub fn clicks(bpm: f32, secs: f32, sr: f32) -> Vec<f32> {
        let mut out = vec![0.0f32; (secs * sr) as usize];
        let period = 60.0 / bpm;
        let mut k = 0;
        while (k as f32) * period < secs - 0.05 {
            let at = ((k as f32) * period * sr) as usize;
            let amp = if k % 4 == 0 { 0.9 } else { 0.5 };
            let click: Vec<f32> =
                (0..(0.02 * sr) as usize).map(|i| (TAU * 2000.0 * i as f32 / sr).sin() * amp * (-(i as f32) / (0.003 * sr)).exp()).collect();
            mix_at(&mut out, &click, at);
            k += 1;
        }
        out
    }
}
