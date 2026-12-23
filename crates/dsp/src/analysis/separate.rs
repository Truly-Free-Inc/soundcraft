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
    let n = fft_size(sample_rate);
    let hop = n / 4;
    let bins = n / 2 + 1;
    if x.is_empty() {
        return Parts { harmonic: Vec::new(), percussive: Vec::new() };
    }
    let window: Vec<f32> = (0..n).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos()).collect();
    let mut planner = FftPlanner::<f32>::new();
    let (fwd, inv) = (planner.plan_fft_forward(n), planner.plan_fft_inverse(n));
    // Frames start half a window before the signal so its edges are covered.
    let frames = (x.len() + n).div_ceil(hop);
    let mut spec = vec![Complex::new(0.0f32, 0.0); frames * bins];
    let mut buf = vec![Complex::new(0.0f32, 0.0); n];
    for f in 0..frames {
        for (i, (b, w)) in buf.iter_mut().zip(&window).enumerate() {
            let at = (f * hop + i).checked_sub(n / 2);
            *b = Complex::new(at.and_then(|a| x.get(a)).copied().unwrap_or(0.0) * w, 0.0);
        }
        fwd.process(&mut buf);
        spec[f * bins..(f + 1) * bins].copy_from_slice(&buf[..bins]);
    }
    let mag: Vec<f32> = spec.iter().map(|c| c.norm()).collect();
    let mut tmp = Vec::with_capacity(SPAN);
    let mut harm = vec![0.0f32; frames * bins];
    for k in 0..bins {
        for f in 0..frames {
            tmp.clear();
            tmp.extend((f.saturating_sub(SPAN / 2)..(f + SPAN / 2 + 1).min(frames)).map(|g| mag[g * bins + k]));
            harm[f * bins + k] = median(&mut tmp);
        }
    }
    let mut perc = vec![0.0f32; frames * bins];
    for f in 0..frames {
        let row = &mag[f * bins..(f + 1) * bins];
        for k in 0..bins {
            tmp.clear();
            tmp.extend_from_slice(&row[k.saturating_sub(SPAN / 2)..(k + SPAN / 2 + 1).min(bins)]);
            perc[f * bins + k] = median(&mut tmp);
        }
    }
    drop(mag);
    let mut h_out = vec![0.0f32; x.len()];
    let mut p_out = vec![0.0f32; x.len()];
    let mut norm = vec![0.0f32; x.len()];
    let mut full = vec![Complex::new(0.0f32, 0.0); n];
    for f in 0..frames {
        for (part, out) in [(true, &mut h_out), (false, &mut p_out)] {
            for (k, slot) in full.iter_mut().take(bins).enumerate() {
                let (h, p) = (harm[f * bins + k].powi(2), perc[f * bins + k].powi(2));
                let m = if h + p > 0.0 { if part { h / (h + p) } else { p / (h + p) } } else { 0.5 };
                *slot = spec[f * bins + k] * m;
            }
            for k in 1..n - bins + 1 {
                full[n - k] = full[k].conj();
            }
            inv.process(&mut full);
            for (i, w) in window.iter().enumerate() {
                if let Some(a) = (f * hop + i).checked_sub(n / 2)
                    && let Some(o) = out.get_mut(a)
                {
                    *o += full[i].re / n as f32 * w;
                }
            }
        }
        for (i, w) in window.iter().enumerate() {
            if let Some(a) = (f * hop + i).checked_sub(n / 2)
                && let Some(o) = norm.get_mut(a)
            {
                *o += w * w;
            }
        }
    }
    for ((h, p), w) in h_out.iter_mut().zip(p_out.iter_mut()).zip(&norm) {
        if *w > 1e-6 {
            *h /= w;
            *p /= w;
        }
    }
    Parts { harmonic: h_out, percussive: p_out }
}

/// `x` low-passed at `hz` (24 dB/octave).
pub fn low_pass(x: &[f32], hz: f32, sample_rate: f32) -> Vec<f32> {
    let mut a = Biquad::design(FilterType::LowPass, hz, 0.707, 0.0, sample_rate);
    let mut b = Biquad::design(FilterType::LowPass, hz, 0.707, 0.0, sample_rate);
    x.iter().map(|v| b.process_sample(a.process_sample(*v))).collect()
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
