//! Drum lanes and band energy over time, from audio at [`LANE_RATE`].
//!
//! Onset strength is half-wave-rectified magnitude flux averaged over three bands: kick
//! (35–150 Hz), snare (1–5 kHz) and hats (6–11 kHz), each scaled so its strongest hit in the
//! signal reads 1. Strengths are therefore relative within one signal: compare patterns between
//! signals, and levels with the band energies. Linear (not log) magnitude keeps bleed from one
//! drum into another's band in proportion to its energy there. Feed it the percussive part
//! ([`super::separate::hpss`]) so sustained bass and pads do not read as hits; a clap or snare
//! still lights the hat lane somewhat, as it has energy there.

use rustfft::{FftPlanner, num_complex::Complex};

/// Sample rate the lanes are computed at (Hz): high enough for hats.
pub const LANE_RATE: u32 = 22_050;
const N: usize = 1024;
/// Frame hop, samples (about 5.8 ms).
pub const HOP: usize = 128;
/// Each lane is scaled so its strongest frame reads 1, unless that frame's average per-bin rise
/// in magnitude (a full-scale sine ≈ 1) is under this: a lane of faint bleed then stays faint.
const FLOOR: f32 = 1e-3;

/// Kick, snare and hat bands, Hz.
const KICK: (f32, f32) = (35.0, 150.0);
const SNARE: (f32, f32) = (1000.0, 5000.0);
const HAT: (f32, f32) = (6000.0, 11_000.0);

/// Band edges of [`Lanes::bands`] (Hz): sub, low, lowMid, highMid, high, as `audio.render_preview`
/// reports them.
pub const BAND_EDGES: [(f32, f32); 5] = [(0.0, 60.0), (60.0, 250.0), (250.0, 2000.0), (2000.0, 6000.0), (6000.0, f32::INFINITY)];
pub const BAND_NAMES: [&str; 5] = ["sub", "low", "lowMid", "highMid", "high"];

/// Which drum lane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lane {
    Kick,
    Snare,
    Hat,
}

impl Lane {
    pub const ALL: [Lane; 3] = [Lane::Kick, Lane::Snare, Lane::Hat];

    pub fn name(self) -> &'static str {
        match self {
            Lane::Kick => "kick",
            Lane::Snare => "snare",
            Lane::Hat => "hat",
        }
    }
}

/// Per-frame onset strength in each lane (0..1) and power in each band.
pub struct Lanes {
    /// Frames per second.
    pub fps: f32,
    pub kick: Vec<f32>,
    pub snare: Vec<f32>,
    pub hat: Vec<f32>,
    /// Mean power per band (a full-scale sine ≈ 1), per frame.
    pub bands: Vec<[f32; 5]>,
}

impl Lanes {
    pub fn lane(&self, l: Lane) -> &[f32] {
        match l {
            Lane::Kick => &self.kick,
            Lane::Snare => &self.snare,
            Lane::Hat => &self.hat,
        }
    }

    pub fn frames(&self) -> usize {
        self.kick.len()
    }

    /// Frame range whose times lie in `start..end` seconds.
    pub fn span(&self, start: f32, end: f32) -> std::ops::Range<usize> {
        let f = |t: f32| ((t * self.fps).ceil().max(0.0) as usize).min(self.frames());
        f(start)..f(end).max(f(start))
    }

    /// Strongest onset of lane `l` in `start..end` seconds.
    pub fn peak(&self, l: Lane, start: f32, end: f32) -> f32 {
        self.lane(l).get(self.span(start, end)).unwrap_or_default().iter().copied().fold(0.0, f32::max)
    }

    /// Mean band power over `start..end` seconds, as dB (a full-scale sine ≈ 0), `None` in silence.
    pub fn band_db(&self, start: f32, end: f32) -> [Option<f32>; 5] {
        let span = self.span(start, end);
        let n = span.len().max(1) as f32;
        let mut sum = [0.0f32; 5];
        for b in self.bands.get(span).unwrap_or_default() {
            for (s, v) in sum.iter_mut().zip(b) {
                *s += v;
            }
        }
        sum.map(|s| {
            let db = 10.0 * (s / n).log10();
            (db.is_finite() && db > -120.0).then_some(db)
        })
    }

    /// Onsets of lane `l`: times (seconds) of local peaks at least `floor` strong, at least 45 ms
    /// apart, standing above the mean of the 150 ms around them.
    pub fn onsets(&self, l: Lane, floor: f32) -> Vec<(f32, f32)> {
        let x = self.lane(l);
        let near = (0.045 * self.fps).round() as usize;
        let wide = (0.15 * self.fps).round() as usize;
        let mut out: Vec<(f32, f32)> = Vec::new();
        for (i, v) in x.iter().copied().enumerate() {
            if v < floor {
                continue;
            }
            let lo = i.saturating_sub(near);
            let hi = (i + near + 1).min(x.len());
            let is_max = x[lo..hi].iter().enumerate().all(|(j, w)| *w < v || (*w == v && lo + j >= i));
            let (a, b) = (i.saturating_sub(wide), (i + wide + 1).min(x.len()));
            let mean = x[a..b].iter().sum::<f32>() / (b - a).max(1) as f32;
            if is_max && v > mean + 0.05 {
                out.push((i as f32 / self.fps, v));
            }
        }
        out
    }
}

/// Lanes and band power of `x`, mono at [`LANE_RATE`].
pub fn lanes(x: &[f32]) -> Lanes {
    let sr = LANE_RATE as f32;
    let frames = x.len() / HOP + 1;
    let fft = FftPlanner::<f32>::new().plan_fft_forward(N);
    let window: Vec<f32> = (0..N).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / N as f32).cos()).collect();
    let mut buf = vec![Complex::new(0.0f32, 0.0); N];
    let hz = sr / N as f32;
    let bins = N / 2 + 1;
    let range = |(lo, hi): (f32, f32)| ((lo / hz).ceil() as usize).max(1)..((hi / hz).floor() as usize + 1).min(bins);
    let (kr, snr, hr) = (range(KICK), range(SNARE), range(HAT));
    let band_of: Vec<Option<usize>> =
        (0..bins).map(|k| BAND_EDGES.iter().position(|(lo, hi)| (k as f32 * hz) >= *lo && (k as f32 * hz) < *hi)).collect();
    let scale = 4.0 / N as f32;
    let mut prev = vec![0.0f32; bins];
    let mut cur = vec![0.0f32; bins];
    let mut raw: [Vec<f32>; 3] = [Vec::with_capacity(frames), Vec::with_capacity(frames), Vec::with_capacity(frames)];
    let mut bands = Vec::with_capacity(frames);
    for f in 0..frames {
        // The window spans three quarters before the frame time and one after, so a hit reads
        // close to when it lands.
        for (i, (b, w)) in buf.iter_mut().zip(&window).enumerate() {
            let v = (f * HOP + i).checked_sub(3 * N / 4).and_then(|a| x.get(a)).copied().unwrap_or(0.0);
            *b = Complex::new(v * w, 0.0);
        }
        fft.process(&mut buf);
        let mut power = [0.0f32; 5];
        for (k, c) in buf.iter().take(bins).enumerate() {
            let m = c.norm() * scale;
            cur[k] = m;
            if let Some(Some(b)) = band_of.get(k) {
                power[*b] += m * m;
            }
        }
        for (lane, r) in raw.iter_mut().zip([&kr, &snr, &hr]) {
            let s: f32 = if f == 0 { 0.0 } else { r.clone().map(|k| (cur[k] - prev[k]).max(0.0)).sum() };
            lane.push(s / r.len().max(1) as f32);
        }
        bands.push(power);
        std::mem::swap(&mut prev, &mut cur);
    }
    let [kick, snare, hat] = raw.map(|lane| {
        let top = lane.iter().copied().fold(0.0f32, f32::max).max(FLOOR);
        lane.iter().map(|v| (v / top).clamp(0.0, 1.0)).collect()
    });
    Lanes { fps: sr / HOP as f32, kick, snare, hat, bands }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::f32::consts::TAU;

    /// A kick: a 150 → 50 Hz sine sweep with a 120 ms decay.
    pub(crate) fn kick(sr: f32) -> Vec<f32> {
        let mut phase = 0.0f32;
        (0..(0.3 * sr) as usize)
            .map(|i| {
                let t = i as f32 / sr;
                phase += TAU * (50.0 + 100.0 * (-t / 0.03).exp()) / sr;
                phase.sin() * (-t / 0.12).exp() * (t / 0.002).min(1.0) * 0.8
            })
            .collect()
    }

    /// Deterministic white noise in -1..1.
    pub(crate) fn noise(len: usize, seed: u32) -> Vec<f32> {
        let mut s = seed.wrapping_mul(2_654_435_761).max(1);
        (0..len)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 17;
                s ^= s << 5;
                s as f32 / u32::MAX as f32 * 2.0 - 1.0
            })
            .collect()
    }

    /// A snare: noise in roughly 1-4 kHz over a 200 Hz body, 50 ms decay.
    pub(crate) fn snare(sr: f32, seed: u32) -> Vec<f32> {
        let a = (-TAU * 3000.0 / sr).exp();
        let mut lp = [0.0f32; 4];
        let mut last = 0.0f32;
        noise((0.25 * sr) as usize, seed)
            .iter()
            .enumerate()
            .map(|(i, n)| {
                let t = i as f32 / sr;
                // Differenced (bright above 1 kHz, little below 150 Hz), then low-passed four times.
                let mut v = n - last;
                last = *n;
                for s in &mut lp {
                    *s = *s * a + v * (1.0 - a);
                    v = *s;
                }
                (v * 3.0 + (TAU * 200.0 * t).sin() * 0.25) * (-t / 0.05).exp() * (t / 0.001).min(1.0)
            })
            .collect()
    }

    /// A closed hat: twice-differenced noise (a steep high-pass), 15 ms decay.
    pub(crate) fn hat(sr: f32, seed: u32) -> Vec<f32> {
        let n = noise((0.08 * sr) as usize + 2, seed);
        n.windows(3).enumerate().map(|(i, w)| (w[2] - 2.0 * w[1] + w[0]) * 0.1 * (-(i as f32 / sr) / 0.015).exp()).collect()
    }

    pub(crate) fn mix_at(dst: &mut Vec<f32>, src: &[f32], at: usize) {
        super::super::synth::mix_at(dst, src, at);
    }

    #[test]
    fn each_drum_lights_its_own_lane_on_time() {
        let sr = LANE_RATE as f32;
        let mut x = vec![0.0f32; (4.0 * sr) as usize];
        // kick at 0.5 s, snare at 1.5 s, hat at 2.5 s
        mix_at(&mut x, &kick(sr), (0.5 * sr) as usize);
        mix_at(&mut x, &snare(sr, 1), (1.5 * sr) as usize);
        mix_at(&mut x, &hat(sr, 2), (2.5 * sr) as usize);
        let l = lanes(&x);
        for (lane, at) in [(Lane::Kick, 0.5f32), (Lane::Snare, 1.5), (Lane::Hat, 2.5)] {
            let on = l.onsets(lane, 0.3);
            let own = l.peak(lane, at - 0.03, at + 0.03);
            let others: Vec<(&str, f32)> = Lane::ALL.iter().filter(|o| **o != lane).map(|o| (o.name(), l.peak(*o, at - 0.03, at + 0.03))).collect();
            println!("{} at {at}: own {own:.2}, others {others:?}, onsets {on:?}", lane.name());
            assert!(on.iter().any(|(t, _)| (t - at).abs() < 0.03), "{} near {at}: {on:?}", lane.name());
            assert!(own > 0.8);
            assert!(others.iter().all(|(_, v)| *v * 1.5 < own), "the {} is clearly the {} lane's", lane.name(), lane.name());
        }
    }
}
