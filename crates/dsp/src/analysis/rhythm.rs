//! Tempo, beats and meter from an onset-strength envelope.
//!
//! The envelope is log-magnitude spectral flux. Tempo comes from its autocorrelation weighted by a
//! log-Gaussian preference around 120 BPM, then refined by fitting an evenly spaced comb to the
//! envelope; beats are tracked by dynamic programming (Ellis, "Beat Tracking by Dynamic
//! Programming", 2007). The meter is the bar length (3 or 4 beats) and phase whose beats carry the
//! most accent, low-frequency onsets weighted double.

use super::{ANALYSIS_RATE, Stft};

const N: usize = 1024;
const HOP: usize = 128;
/// Bins below about 150 Hz count as the low band (kicks, bass) for downbeat accents.
const LOW_BINS: usize = 14;
const MIN_BPM: f32 = 40.0;
const MAX_BPM: f32 = 240.0;

/// Onset strength per frame, at [`Onsets::fps`] frames per second.
pub struct Onsets {
    pub fps: f32,
    /// Normalised onset strength (mean 0 removed, unit standard deviation, never negative).
    pub env: Vec<f32>,
    /// Low-band onset strength, normalised the same way.
    pub low: Vec<f32>,
}

impl Onsets {
    /// Seconds of frame `i`'s centre.
    pub fn time(&self, i: f32) -> f32 {
        (i * HOP as f32 + N as f32 / 2.0) / ANALYSIS_RATE as f32
    }
}

/// Onset envelope of `x`, a mono signal at [`ANALYSIS_RATE`].
pub fn onsets(x: &[f32]) -> Onsets {
    let mut b = OnsetBuilder::new(x.len());
    b.process(x, 0..b.frames());
    b.finish()
}

/// Builds an onset envelope a range of frames at a time, so a caller can spread the work out.
pub struct OnsetBuilder {
    stft: Stft,
    frames: usize,
    prev: Vec<f32>,
    env: Vec<f32>,
    low: Vec<f32>,
}

impl OnsetBuilder {
    /// For a signal of `len` samples at [`ANALYSIS_RATE`].
    pub fn new(len: usize) -> Self {
        let stft = Stft::new(N, HOP);
        let frames = stft.frames(len);
        Self { stft, frames, prev: Vec::new(), env: Vec::with_capacity(frames), low: Vec::with_capacity(frames) }
    }

    pub fn frames(&self) -> usize {
        self.frames
    }

    /// Processes `range` of frames; ranges must come in order without gaps.
    pub fn process(&mut self, x: &[f32], range: std::ops::Range<usize>) {
        for i in range.start..range.end.min(self.frames) {
            let mag: Vec<f32> = self.stft.magnitudes(x, i * HOP).iter().map(|m| (1.0 + 100.0 * m).ln()).collect();
            let (mut all, mut lo) = (0.0f32, 0.0f32);
            for (k, (m, p)) in mag.iter().zip(self.prev.iter().chain(std::iter::repeat(&0.0))).enumerate() {
                let d = (m - p).max(0.0);
                all += d;
                if k < LOW_BINS {
                    lo += d;
                }
            }
            let first = self.prev.is_empty();
            self.env.push(if first { 0.0 } else { all });
            self.low.push(if first { 0.0 } else { lo });
            self.prev = mag;
        }
    }

    pub fn finish(self) -> Onsets {
        let fps = ANALYSIS_RATE as f32 / HOP as f32;
        Onsets { fps, env: normalise(&self.env, fps), low: normalise(&self.low, fps) }
    }
}

/// Removes the local mean (a 1 s window) and scales to unit deviation, clamping below zero.
fn normalise(x: &[f32], fps: f32) -> Vec<f32> {
    let w = (fps as usize).max(1);
    let mut prefix = vec![0.0f64; x.len() + 1];
    for (i, v) in x.iter().enumerate() {
        prefix[i + 1] = prefix[i] + f64::from(*v);
    }
    let hp: Vec<f32> = (0..x.len())
        .map(|i| {
            let (a, b) = (i.saturating_sub(w / 2), (i + w / 2 + 1).min(x.len()));
            let mean = (prefix[b] - prefix[a]) / (b - a).max(1) as f64;
            (x[i] - mean as f32).max(0.0)
        })
        .collect();
    let sd = (hp.iter().map(|v| v * v).sum::<f32>() / hp.len().max(1) as f32).sqrt();
    if sd > 1e-9 { hp.iter().map(|v| v / sd).collect() } else { hp }
}

/// A tempo estimate.
#[derive(Debug, Clone, PartialEq)]
pub struct Tempo {
    pub bpm: f32,
    /// 0..1: how clearly this tempo beats the other candidates.
    pub confidence: f32,
    /// The estimate, its half and its double (when in 40..240 BPM), with relative scores 0..1.
    pub candidates: Vec<(f32, f32)>,
}

fn interp(x: &[f32], t: f32) -> f32 {
    if t < 0.0 {
        return 0.0;
    }
    let i = t as usize;
    let f = t - i as f32;
    let a = x.get(i).copied().unwrap_or(0.0);
    let b = x.get(i + 1).copied().unwrap_or(0.0);
    a + (b - a) * f
}

fn autocorr(env: &[f32], max_lag: usize) -> Vec<f32> {
    (0..=max_lag)
        .map(|l| {
            let n = env.len().saturating_sub(l);
            if n == 0 {
                return 0.0;
            }
            env.iter().zip(&env[l..]).map(|(a, b)| a * b).sum::<f32>() / n as f32
        })
        .collect()
}

/// How strongly the envelope repeats at `bpm`: autocorrelation at one to four periods.
fn periodicity(ac: &[f32], fps: f32, bpm: f32) -> f32 {
    let lag = 60.0 * fps / bpm;
    (1..=4).map(|k| interp(ac, lag * k as f32)).sum::<f32>() / 4.0
}

/// The best comb fit: mean envelope at evenly spaced beats, over every phase.
fn comb_fit(env: &[f32], fps: f32, bpm: f32) -> f32 {
    let period = 60.0 * fps / bpm;
    let len = env.len() as f32;
    let steps = (period.ceil() as usize).max(1);
    (0..steps)
        .map(|ph| {
            let (mut sum, mut n, mut t) = (0.0f32, 0usize, ph as f32);
            while t < len {
                sum += interp(env, t).max(interp(env, t - 1.0)).max(interp(env, t + 1.0));
                n += 1;
                t += period;
            }
            sum / n.max(1) as f32
        })
        .fold(0.0, f32::max)
}

/// Estimates the tempo of an onset envelope.
pub fn tempo(o: &Onsets) -> Option<Tempo> {
    let fps = o.fps;
    let max_lag = (60.0 * fps / MIN_BPM * 4.0).ceil() as usize + 2;
    if o.env.len() < (60.0 * fps / MIN_BPM * 2.0) as usize {
        return None;
    }
    let ac = autocorr(&o.env, max_lag);
    let prior = |bpm: f32| (-0.5 * ((bpm / 120.0).log2() / 0.9).powi(2)).exp();
    let mut grid: Vec<(f32, f32)> = Vec::new();
    let mut bpm = MIN_BPM;
    while bpm <= MAX_BPM {
        grid.push((bpm, periodicity(&ac, fps, bpm)));
        bpm += 0.5;
    }
    let (coarse, _) = grid.iter().copied().max_by(|a, b| (a.1 * prior(a.0)).total_cmp(&(b.1 * prior(b.0))))?;
    let mut best = (coarse, 0.0f32);
    let mut f = coarse - 1.5;
    while f <= coarse + 1.5 {
        let s = comb_fit(&o.env, fps, f);
        if s > best.1 {
            best = (f, s);
        }
        f += 0.02;
    }
    let bpm = best.0;
    let p = |b: f32| periodicity(&ac, fps, b).max(0.0);
    let top = p(bpm).max(1e-9);
    let rival = grid
        .iter()
        .filter(|(b, _)| [0.5f32, 1.0, 1.5, 2.0, 2.0 / 3.0].iter().all(|r| ((b / (bpm * r)) - 1.0).abs() > 0.04))
        .map(|(_, s)| *s)
        .fold(0.0f32, f32::max)
        .max(0.0);
    let confidence = (1.0 - rival / top).clamp(0.0, 1.0);
    let mut candidates = vec![(bpm, 1.0)];
    for r in [0.5f32, 2.0] {
        let b = bpm * r;
        if (MIN_BPM..=MAX_BPM).contains(&b) {
            candidates.push((b, (p(b) / top).clamp(0.0, 1.0)));
        }
    }
    Some(Tempo { bpm, confidence, candidates })
}

/// Beat positions (frame indices, fractional) at `bpm`, by dynamic programming.
pub fn beats(o: &Onsets, bpm: f32) -> Vec<f32> {
    let env = &o.env;
    let period = 60.0 * o.fps / bpm.max(1.0);
    let n = env.len();
    if n == 0 || !period.is_finite() {
        return Vec::new();
    }
    let alpha = 100.0f32;
    let mut score = vec![0.0f32; n];
    let mut back = vec![usize::MAX; n];
    for (t, e) in env.iter().enumerate() {
        let lo = (t as f32 - 2.0 * period).max(0.0) as usize;
        let hi = (t as f32 - period / 2.0).floor();
        let mut best = (0.0f32, usize::MAX);
        if hi >= 0.0 {
            let top = (hi as usize).min(t.saturating_sub(1));
            for (p, prev) in score.iter().enumerate().take(top + 1).skip(lo) {
                let gap = (t - p) as f32 / period;
                let s = prev - alpha * gap.ln().powi(2);
                if best.1 == usize::MAX || s > best.0 {
                    best = (s, p);
                }
            }
        }
        score[t] = e + if best.1 == usize::MAX { 0.0 } else { best.0 };
        back[t] = best.1;
    }
    let tail = n.saturating_sub(period.ceil() as usize);
    let mut t = (tail..n).max_by(|a, b| score[*a].total_cmp(&score[*b])).unwrap_or(n - 1);
    let mut out = vec![t as f32];
    while back[t] != usize::MAX {
        t = back[t];
        out.push(t as f32);
    }
    out.reverse();
    // Drop leading beats before any onset activity.
    let first = env.iter().position(|v| *v > 0.5).unwrap_or(0) as f32;
    out.retain(|b| *b + period / 2.0 >= first);
    out
}

/// A meter guess: beats per bar and which beat starts the first bar.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Meter {
    pub beats_per_bar: usize,
    /// Index into the beat list of the first downbeat.
    pub phase: usize,
    pub confidence: f32,
}

/// Guesses 4 or 3 beats per bar from the accent on each beat.
pub fn meter(o: &Onsets, beats: &[f32]) -> Meter {
    let accent: Vec<f32> = beats
        .iter()
        .map(|b| {
            let i = b.round() as usize;
            let w = |x: &[f32]| (i.saturating_sub(2)..=i + 2).filter_map(|j| x.get(j)).copied().fold(0.0f32, f32::max);
            w(&o.env) + 2.0 * w(&o.low)
        })
        .collect();
    let contrast = |m: usize, ph: usize| {
        let (mut on, mut non, mut off, mut noff) = (0.0f32, 0usize, 0.0f32, 0usize);
        for (i, a) in accent.iter().enumerate() {
            if i % m == ph {
                on += a;
                non += 1;
            } else {
                off += a;
                noff += 1;
            }
        }
        if non == 0 || noff == 0 { 0.0 } else { on / non as f32 - off / noff as f32 }
    };
    let best = |m: usize| (0..m).map(|ph| (ph, contrast(m, ph))).max_by(|a, b| a.1.total_cmp(&b.1)).unwrap_or((0, 0.0));
    let (p4, c4) = best(4);
    let (p3, c3) = best(3);
    let mean = accent.iter().sum::<f32>() / accent.len().max(1) as f32;
    if c3 > c4 * 1.2 && c3 > 0.0 {
        Meter { beats_per_bar: 3, phase: p3, confidence: (c3 / (mean + 1e-6)).clamp(0.0, 1.0) }
    } else {
        Meter { beats_per_bar: 4, phase: p4, confidence: (c4.max(0.0) / (mean + 1e-6)).clamp(0.0, 1.0) }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{ANALYSIS_RATE, synth};
    use super::*;

    #[test]
    fn finds_the_tempo_of_click_tracks_within_one_bpm() {
        for bpm in [97.0f32, 128.0, 140.0] {
            let x = synth::clicks(bpm, 30.0, ANALYSIS_RATE as f32);
            let o = onsets(&x);
            let t = tempo(&o).unwrap();
            println!("click track {bpm} BPM: found {:.2} (confidence {:.2})", t.bpm, t.confidence);
            assert!((t.bpm - bpm).abs() <= 1.0, "{bpm}: {t:?}");
            let b = beats(&o, t.bpm);
            let expected = (30.0 * bpm / 60.0) as usize;
            assert!(b.len().abs_diff(expected) <= 2, "{} beats for {expected}", b.len());
            let m = meter(&o, &b);
            assert_eq!(m.beats_per_bar, 4);
            // The accented first click falls on a downbeat.
            let first_down = o.time(b[m.phase]);
            let bar = 4.0 * 60.0 / bpm;
            let off = (first_down / bar).fract();
            assert!(off < 0.05 || off > 0.95, "downbeat at {first_down}");
        }
    }
}
