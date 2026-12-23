//! Lightweight source separation by median filtering (Fitzgerald, "Harmonic/Percussive Separation
//! Using Median Filtering", 2010): sustained tones are smooth along time in a spectrogram and hits
//! are smooth along frequency, so a median filter in each direction gives two soft masks. Bass is
//! the harmonic part low-passed at 200 Hz. This is not stem separation: vocals, guitars and keys
//! all stay in the harmonic part, and hits bleed between parts.

use crate::biquad::{Biquad, FilterType};
use rustfft::{FftPlanner, num_complex::Complex};

/// Frames of the median filters, along time and along frequency.
const SPAN: usize = 17;
/// Bass cutoff, Hz.
pub const BASS_HZ: f32 = 200.0;

/// One channel split into parts that sum back to it: `harmonic + percussive = input`, and
/// `bass + rest = harmonic`.
pub struct Parts {
    pub harmonic: Vec<f32>,
    pub percussive: Vec<f32>,
}

/// FFT size used at `sample_rate` (about 46 ms).
fn fft_size(sample_rate: f32) -> usize {
    ((sample_rate * 0.046) as usize).clamp(256, 8192).next_power_of_two()
}

/// Bytes `hpss` holds at once for `frames` samples of one channel at `sample_rate`: a caller can
/// refuse audio that would not fit.
pub fn working_bytes(frames: usize, sample_rate: f32) -> u64 {
    let n = fft_size(sample_rate) as u64;
    let hop = n / 4;
    let cells = (frames as u64 / hop + 2) * (n / 2 + 1);
    // complex spectrum (8) + magnitude, two medians (4 each) + output buffers
    cells * 20 + frames as u64 * 12
}

fn median(buf: &mut [f32]) -> f32 {
    let mid = buf.len() / 2;
    if buf.is_empty() {
        return 0.0;
    }
    *buf.select_nth_unstable_by(mid, f32::total_cmp).1
}

/// Splits one channel into harmonic and percussive parts.
pub fn hpss(x: &[f32], sample_rate: f32) -> Parts {
    let mut h = Hpss::new(x.len(), sample_rate);
    h.analyse(x, 0..h.frames());
    h.harmonic(0..h.bins());
    h.percussive(0..h.frames());
    h.synthesise(0..h.frames());
    h.finish()
}

/// [`hpss`] in four passes that can each be run a range at a time, in order: `analyse` and
/// `percussive` over frames, `harmonic` over bins, then `synthesise` over frames.
pub struct Hpss {
    n: usize,
    hop: usize,
    bins: usize,
    frames: usize,
    len: usize,
    window: Vec<f32>,
    fwd: std::sync::Arc<dyn rustfft::Fft<f32>>,
    inv: std::sync::Arc<dyn rustfft::Fft<f32>>,
    spec: Vec<Complex<f32>>,
    mag: Vec<f32>,
    harm: Vec<f32>,
    perc: Vec<f32>,
    h_out: Vec<f32>,
    p_out: Vec<f32>,
    norm: Vec<f32>,
}

impl Hpss {
    pub fn new(len: usize, sample_rate: f32) -> Self {
        let n = fft_size(sample_rate);
        let hop = n / 4;
        let bins = n / 2 + 1;
        // Frames start half a window before the signal so its edges are covered.
        let frames = if len == 0 { 0 } else { (len + n).div_ceil(hop) };
        let window = (0..n).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos()).collect();
        let mut planner = FftPlanner::<f32>::new();
        let (fwd, inv) = (planner.plan_fft_forward(n), planner.plan_fft_inverse(n));
        let cells = frames * bins;
        Self {
            n,
            hop,
            bins,
            frames,
            len,
            window,
            fwd,
            inv,
            spec: vec![Complex::new(0.0, 0.0); cells],
            mag: vec![0.0; cells],
            harm: vec![0.0; cells],
            perc: vec![0.0; cells],
            h_out: vec![0.0; len],
            p_out: vec![0.0; len],
            norm: vec![0.0; len],
        }
    }

    pub fn frames(&self) -> usize {
        self.frames
    }

    pub fn bins(&self) -> usize {
        self.bins
    }

    fn at(&self, f: usize, i: usize) -> Option<usize> {
        (f * self.hop + i).checked_sub(self.n / 2).filter(|a| *a < self.len)
    }

    /// Pass 1: the spectrum of each frame in `range`.
    pub fn analyse(&mut self, x: &[f32], range: std::ops::Range<usize>) {
        let (n, bins) = (self.n, self.bins);
        let mut buf = vec![Complex::new(0.0f32, 0.0); n];
        for f in range.start..range.end.min(self.frames) {
            for (i, (b, w)) in buf.iter_mut().zip(&self.window).enumerate() {
                *b = Complex::new(self.at(f, i).and_then(|a| x.get(a)).copied().unwrap_or(0.0) * w, 0.0);
            }
            self.fwd.process(&mut buf);
            let cell = f * bins;
            self.spec[cell..cell + bins].copy_from_slice(&buf[..bins]);
            for (m, c) in self.mag[cell..cell + bins].iter_mut().zip(&buf[..bins]) {
                *m = c.norm();
            }
        }
    }

    /// Pass 2: the median along time of each bin in `range` (needs every frame analysed).
    pub fn harmonic(&mut self, range: std::ops::Range<usize>) {
        let (frames, bins) = (self.frames, self.bins);
        let mut tmp = Vec::with_capacity(SPAN);
        for k in range.start..range.end.min(bins) {
            for f in 0..frames {
                tmp.clear();
                tmp.extend((f.saturating_sub(SPAN / 2)..(f + SPAN / 2 + 1).min(frames)).map(|g| self.mag[g * bins + k]));
                self.harm[f * bins + k] = median(&mut tmp);
            }
        }
    }

    /// Pass 3: the median along frequency of each frame in `range`.
    pub fn percussive(&mut self, range: std::ops::Range<usize>) {
        let bins = self.bins;
        let mut tmp = Vec::with_capacity(SPAN);
        for f in range.start..range.end.min(self.frames) {
            let row = &self.mag[f * bins..(f + 1) * bins];
            for k in 0..bins {
                tmp.clear();
                tmp.extend_from_slice(&row[k.saturating_sub(SPAN / 2)..(k + SPAN / 2 + 1).min(bins)]);
                self.perc[f * bins + k] = median(&mut tmp);
            }
        }
    }

    /// Pass 4: masks each frame in `range` and adds it back into the two outputs.
    pub fn synthesise(&mut self, range: std::ops::Range<usize>) {
        let (n, bins) = (self.n, self.bins);
        let mut full = vec![Complex::new(0.0f32, 0.0); n];
        for f in range.start..range.end.min(self.frames) {
            for part in [true, false] {
                for (k, slot) in full.iter_mut().take(bins).enumerate() {
                    let (h, p) = (self.harm[f * bins + k].powi(2), self.perc[f * bins + k].powi(2));
                    let m = if h + p > 0.0 { if part { h / (h + p) } else { p / (h + p) } } else { 0.5 };
                    *slot = self.spec[f * bins + k] * m;
                }
                for k in 1..n - bins + 1 {
                    full[n - k] = full[k].conj();
                }
                self.inv.process(&mut full);
                for (i, w) in self.window.iter().enumerate() {
                    if let Some(a) = self.at(f, i) {
                        let out = if part { &mut self.h_out } else { &mut self.p_out };
                        out[a] += full[i].re / n as f32 * w;
                    }
                }
            }
            for (i, w) in self.window.iter().enumerate() {
                if let Some(a) = self.at(f, i) {
                    self.norm[a] += w * w;
                }
            }
        }
    }

    /// The two parts, once every pass has covered its whole range.
    pub fn finish(mut self) -> Parts {
        for ((h, p), w) in self.h_out.iter_mut().zip(self.p_out.iter_mut()).zip(&self.norm) {
            if *w > 1e-6 {
                *h /= w;
                *p /= w;
            }
        }
        Parts { harmonic: self.h_out, percussive: self.p_out }
    }
}

/// `x` low-passed at `hz` (24 dB/octave).
pub fn low_pass(x: &[f32], hz: f32, sample_rate: f32) -> Vec<f32> {
    let mut lp = LowPass::new(hz, sample_rate);
    let mut out = Vec::with_capacity(x.len());
    lp.run(x, &mut out);
    out
}

/// [`low_pass`] a piece at a time: the filter state carries over between pieces.
pub struct LowPass {
    a: Biquad,
    b: Biquad,
}

impl LowPass {
    pub fn new(hz: f32, sample_rate: f32) -> Self {
        let f = || Biquad::design(FilterType::LowPass, hz, 0.707, 0.0, sample_rate);
        Self { a: f(), b: f() }
    }

    /// Filters `x`, appending to `out`.
    pub fn run(&mut self, x: &[f32], out: &mut Vec<f32>) {
        out.extend(x.iter().map(|v| self.b.process_sample(self.a.process_sample(*v))));
    }
}

#[cfg(test)]
mod tests {
    use super::super::synth;
    use super::*;

    #[test]
    fn parts_sum_back_to_the_input_and_split_tone_from_clicks() {
        let sr = 22_050.0;
        let mut x = synth::tone(220.0, 4.0, sr, 4, 0.3);
        synth::mix_at(&mut x, &synth::clicks(120.0, 4.0, sr), 0);
        let p = hpss(&x, sr);
        let err: f32 = x.iter().zip(p.harmonic.iter().zip(&p.percussive)).map(|(a, (h, q))| (a - h - q).powi(2)).sum();
        let total: f32 = x.iter().map(|v| v * v).sum();
        let ratio_db = 10.0 * (err / total).log10();
        println!("hpss reconstruction error: {ratio_db:.1} dB");
        assert!(ratio_db < -40.0);
        // The harmonic part keeps the tone between clicks; the percussive part is quiet there.
        let between = (0.3 * sr) as usize..(0.45 * sr) as usize;
        let e = |v: &[f32]| v[between.clone()].iter().map(|s| s * s).sum::<f32>();
        assert!(e(&p.harmonic) > 10.0 * e(&p.percussive));
    }
}
