//! Cutting a wavetable out of recorded audio. The fundamental is found with YIN (or given), the
//! period refined to a fraction of a sample, and each frame is one period resampled to
//! [`FRAME_SAMPLES`] points (averaged over a few consecutive periods when the audio allows), so
//! its spectrum is exactly harmonic. Frames are turned to start at the same phase so they morph.

use super::table::{FRAME_SAMPLES, MAX_FRAMES, MAX_HARMONIC, Spectrum, align, analyze_cycle, normalize};
use crate::pitch_detect::yin;

/// Where the frames come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    /// Consecutive cycles from the start of the audio.
    Cycle,
    /// Frames spread evenly across the audio, so the table evolves like the sound.
    Spread,
}

#[derive(Debug, Clone, Copy)]
pub struct Options {
    pub frames: usize,
    pub method: Method,
    /// The fundamental in Hz; found from the audio when None.
    pub fundamental: Option<f32>,
    pub normalize: bool,
}

/// A captured table.
#[derive(Debug, Clone)]
pub struct Captured {
    pub frames: Vec<Spectrum>,
    /// Fundamental used for each frame, Hz.
    pub hz: Vec<f32>,
    /// Where each frame starts, in samples from the start of the audio.
    pub at: Vec<usize>,
}

const MIN_HZ: f32 = 25.0;
const MAX_HZ: f32 = 4000.0;
/// Periods averaged per frame when the audio is long enough.
const AVERAGE: usize = 4;

/// Catmull-Rom read of `x` at fractional index `t` (0 outside).
fn at(x: &[f32], t: f64) -> f32 {
    let i = t.floor();
    let f = (t - i) as f32;
    let i = i as isize;
    let g = |k: isize| if k < 0 { 0.0 } else { x.get(k as usize).copied().unwrap_or(0.0) };
    let (xm, x0, x1, x2) = (g(i - 1), g(i), g(i + 1), g(i + 2));
    let c1 = 0.5 * (x1 - xm);
    let c2 = xm - 2.5 * x0 + 2.0 * x1 - 0.5 * x2;
    let c3 = 0.5 * (x2 - xm) + 1.5 * (x0 - x1);
    ((c3 * f + c2) * f + c1) * f + x0
}

/// The fundamental near sample `pos`, or None where the audio is unpitched.
fn local_pitch(x: &[f32], sr: f32, pos: usize, lo: f32, hi: f32) -> Option<f32> {
    let win = ((3.0 * sr / lo) as usize).max(1024);
    let start = pos.min(x.len().saturating_sub(win));
    let frame = x.get(start..(start + win).min(x.len()))?;
    yin(frame, sr, lo, hi, 0.2)
}

/// The median fundamental over the audio.
fn overall_pitch(x: &[f32], sr: f32) -> Option<f32> {
    let win = (3.0 * sr / MIN_HZ) as usize;
    let probes = 9usize;
    let span = x.len().saturating_sub(win);
    let mut found: Vec<f32> = (0..probes).filter_map(|i| local_pitch(x, sr, span * i / (probes - 1), MIN_HZ, MAX_HZ)).collect();
    if found.is_empty() {
        found.extend(yin(x, sr, MIN_HZ, MAX_HZ, 0.25));
    }
    found.sort_by(f32::total_cmp);
    found.get(found.len() / 2).copied()
}

/// Refines period `p` (samples) at `pos` to the lag where the waveform best repeats over `n`
/// periods: a scan of ±1.5 samples, then a parabola through the best point.
fn refine(x: &[f32], pos: usize, p: f64, n: usize) -> f64 {
    let len = (p * n as f64) as usize;
    if pos + len + (p as usize) + 4 >= x.len() || p < 4.0 {
        return p;
    }
    let err = |q: f64| -> f64 {
        let step = (len / 512).max(1);
        (0..len).step_by(step).map(|j| f64::from(x.get(pos + j).copied().unwrap_or(0.0) - at(x, (pos + j) as f64 + q)).powi(2)).sum()
    };
    let steps = 30;
    let (mut best, mut best_e) = (p, f64::INFINITY);
    let mut errs = Vec::with_capacity(steps + 1);
    for k in 0..=steps {
        let q = p - 1.5 + 3.0 * k as f64 / steps as f64;
        let e = err(q);
        errs.push(e);
        if e < best_e {
            best_e = e;
            best = q;
        }
    }
    let h = 3.0 / steps as f64;
    let i = ((best - (p - 1.5)) / h).round() as usize;
    if let (Some(a), Some(c)) = (i.checked_sub(1).and_then(|j| errs.get(j)), errs.get(i + 1)) {
        let d = a - 2.0 * best_e + c;
        if d > 1e-12 {
            return best + 0.5 * h * (a - c) / d;
        }
    }
    best
}

/// One frame: `n` periods of length `p` from `pos`, resampled and averaged.
fn frame(x: &[f32], pos: usize, p: f64, n: usize) -> Spectrum {
    let cycle: Vec<f32> = (0..FRAME_SAMPLES)
        .map(|j| {
            let t = j as f64 / FRAME_SAMPLES as f64 * p;
            (0..n).map(|q| at(x, pos as f64 + q as f64 * p + t)).sum::<f32>() / n as f32
        })
        .collect();
    // A period of `p` samples holds harmonics up to p/2 (the source's Nyquist); above that is
    // interpolation residue, not the sound.
    let mut s = analyze_cycle(&cycle, ((p * 0.5).floor() as usize).clamp(1, MAX_HARMONIC));
    align(&mut s);
    s
}

/// Cuts a table from mono audio `x` at rate `sr`.
pub fn capture(x: &[f32], sr: f32, o: Options) -> Result<Captured, String> {
    if !(sr.is_finite() && sr > 1000.0) {
        return Err("bad sample rate".into());
    }
    let frames = o.frames.clamp(1, MAX_FRAMES);
    let given = o.fundamental.filter(|f| f.is_finite() && *f > 0.0);
    if let Some(f) = given
        && !(MIN_HZ..=sr / 4.0).contains(&f)
    {
        return Err(format!("fundamental {f:.1} Hz is outside {MIN_HZ}..{:.0} Hz", sr / 4.0));
    }
    let f0 = match given {
        Some(f) => f,
        None => overall_pitch(x, sr).ok_or("no clear pitch in the audio: pass `fundamental` (a note such as A2, or Hz)")?,
    };
    let p0 = f64::from(sr / f0);
    let avail = x.len() as f64 / p0;
    let need = match o.method {
        Method::Cycle => frames as f64 + 1.0,
        Method::Spread => 2.0,
    };
    if avail < need {
        return Err(format!(
            "the audio holds {avail:.1} cycles of {f0:.1} Hz; {} needs at least {need:.0}",
            if o.method == Method::Cycle { "cycle" } else { "spread" }
        ));
    }
    let mut out = Captured { frames: Vec::with_capacity(frames), hz: Vec::with_capacity(frames), at: Vec::with_capacity(frames) };
    let (lo, hi) = (f0 / 1.3, f0 * 1.3);
    for i in 0..frames {
        let (pos, n) = match o.method {
            Method::Cycle => ((i as f64 * p0) as usize, 1),
            Method::Spread => {
                let n = (avail as usize).saturating_sub(1).clamp(1, AVERAGE);
                let room = (x.len() as f64 - (n as f64 + 1.0) * p0).max(0.0);
                let pos = if frames > 1 { room * i as f64 / (frames - 1) as f64 } else { 0.0 };
                (pos as usize, n)
            }
        };
        let local = if given.is_some() { f0 } else { local_pitch(x, sr, pos, lo, hi).unwrap_or(f0) };
        let p = refine(x, pos, f64::from(sr / local), n.max(2));
        out.frames.push(frame(x, pos, p, n));
        out.hz.push((f64::from(sr) / p) as f32);
        out.at.push(pos);
    }
    if o.normalize {
        normalize(&mut out.frames);
    }
    Ok(out)
}
