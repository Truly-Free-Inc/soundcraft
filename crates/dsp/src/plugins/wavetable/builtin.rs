//! The factory tables, generated from formulas here (no recorded or third-party material; CC0):
//! basic shapes, saw-to-square-to-pulse, bright saws for stacked unison, vowel-like formants, hard
//! digital sync and stepping, and pulse-width sweeps. Built once per process, on first use.

use std::f32::consts::PI;
use std::sync::OnceLock;

use rustfft::num_complex::Complex;

use super::table::{MAX_HARMONIC, Spectrum, TableRef, analyze_cycle, normalize, pack};

/// Factory tables: id, display name.
pub const BUILTIN: [(&str, &str); 6] = [
    ("basic", "Basic Shapes"),
    ("classic", "Saw to Square to Pulse"),
    ("saws", "Bright Saws"),
    ("formant", "Vowel Formants"),
    ("digital", "Digital Sync"),
    ("pwm", "Pulse Width"),
];

static TABLES: OnceLock<Vec<Vec<f32>>> = OnceLock::new();

/// Builds the factory tables now (the first synth to need them otherwise pays on its thread).
pub fn warm() {
    let _ = tables();
}

fn tables() -> &'static [Vec<f32>] {
    TABLES.get_or_init(|| {
        [basic(), classic(), saws(), formant(), digital(), pwm()]
            .into_iter()
            .map(|mut frames| {
                normalize(&mut frames);
                pack(&frames)
            })
            .collect()
    })
}

/// Factory table `i` (an index into [`BUILTIN`]).
pub fn builtin(i: usize) -> Option<TableRef<'static>> {
    tables().get(i).and_then(|d| TableRef::new(d))
}

/// Sine-phase harmonic `h` (1-based) of amplitude `a`.
fn sine(a: f32) -> Complex<f32> {
    Complex::new(0.0, -a)
}

fn spectrum(f: impl Fn(usize) -> Complex<f32>) -> Spectrum {
    (1..=MAX_HARMONIC).map(f).collect()
}

fn saw() -> Spectrum {
    spectrum(|h| sine(2.0 / (PI * h as f32)))
}

fn triangle() -> Spectrum {
    spectrum(|h| if h % 2 == 1 { sine(8.0 / (PI * PI * (h * h) as f32) * if (h / 2) % 2 == 0 { 1.0 } else { -1.0 }) } else { Complex::new(0.0, 0.0) })
}

/// +1 for the first `duty` of the cycle, -1 for the rest (DC dropped). At 50% it is the
/// sine-phase square, so square and pulse frames join smoothly.
fn pulse(duty: f32) -> Spectrum {
    let w = 2.0 * PI * duty.clamp(0.0, 1.0);
    spectrum(|h| {
        let hf = h as f32;
        let k = 2.0 / (PI * hf);
        Complex::new(k * (hf * w).sin(), -k * (1.0 - (hf * w).cos()))
    })
}

fn sine_wave() -> Spectrum {
    spectrum(|h| if h == 1 { sine(1.0) } else { Complex::new(0.0, 0.0) })
}

fn mix(a: &Spectrum, b: &Spectrum, t: f32) -> Spectrum {
    a.iter().zip(b).map(|(x, y)| x * (1.0 - t) + y * t).collect()
}

/// `n` frames morphing through `shapes` in order.
fn morph(shapes: &[Spectrum], n: usize) -> Vec<Spectrum> {
    let segs = shapes.len().saturating_sub(1).max(1) as f32;
    (0..n)
        .map(|i| {
            let x = i as f32 / (n - 1).max(1) as f32 * segs;
            let k = (x as usize).min(shapes.len().saturating_sub(2));
            match (shapes.get(k), shapes.get(k + 1)) {
                (Some(a), Some(b)) => mix(a, b, x - k as f32),
                (Some(a), None) => a.clone(),
                _ => Vec::new(),
            }
        })
        .collect()
}

fn basic() -> Vec<Spectrum> {
    morph(&[sine_wave(), triangle(), saw(), pulse(0.5)], 16)
}

fn classic() -> Vec<Spectrum> {
    let mut frames = morph(&[saw(), pulse(0.5)], 16);
    frames.extend((0..16).map(|i| pulse(0.5 - 0.45 * (i + 1) as f32 / 16.0)));
    frames
}

/// A saw opening from dark to full brightness, then gaining an octave-up saw on top.
fn saws() -> Vec<Spectrum> {
    (0..16)
        .map(|i| {
            let t = i as f32 / 15.0;
            let cutoff = 6.0 * (MAX_HARMONIC as f32 / 6.0).powf((t / 0.7).min(1.0));
            let octave = ((t - 0.7) / 0.3).max(0.0) * 0.35;
            spectrum(|h| {
                let hf = h as f32;
                let tilt = 1.0 / (1.0 + (hf / cutoff).powi(2)).sqrt();
                let up = if h % 2 == 0 { octave * 2.0 / (PI * hf / 2.0) } else { 0.0 };
                sine(2.0 / (PI * hf) * tilt + up)
            })
        })
        .collect()
}

/// Formant centres (Hz) of five vowels, as commonly tabulated for adult speech.
const VOWELS: [[f32; 3]; 5] =
    [[730.0, 1090.0, 2440.0], [530.0, 1840.0, 2480.0], [270.0, 2290.0, 3010.0], [570.0, 840.0, 2410.0], [300.0, 870.0, 2240.0]];

/// A buzz shaped by three formant peaks gliding through the vowels, placed for a 130 Hz note.
fn formant() -> Vec<Spectrum> {
    let base = 130.0f32;
    (0..32)
        .map(|i| {
            let x = i as f32 / 31.0 * 4.0;
            let k = (x as usize).min(3);
            let t = x - k as f32;
            let f = |j: usize| {
                let a = VOWELS.get(k).and_then(|v| v.get(j)).copied().unwrap_or(500.0);
                let b = VOWELS.get(k + 1).and_then(|v| v.get(j)).copied().unwrap_or(500.0);
                a + (b - a) * t
            };
            let peaks = [(f(0), 1.0f32), (f(1), 0.6), (f(2), 0.3)];
            spectrum(|h| {
                let hz = base * h as f32;
                let shape: f32 = peaks.iter().map(|(fc, g)| g * (-((hz / fc).log2() / 0.12).powi(2)).exp()).sum();
                sine((0.04 + shape) / (h as f32).sqrt())
            })
        })
        .collect()
}

/// Hard-synced saw with the slave ratio climbing 1→7, then quantized to fewer and fewer steps.
fn digital() -> Vec<Spectrum> {
    let n = 8192;
    (0..32)
        .map(|i| {
            let t = i as f32 / 31.0;
            let ratio = 1.0 + 6.0 * t.min(0.6) / 0.6;
            let steps = if t > 0.6 { 2f32.powf(6.0 - 4.0 * (t - 0.6) / 0.4) } else { 0.0 };
            let cycle: Vec<f32> = (0..n)
                .map(|j| {
                    let ph = j as f32 / n as f32;
                    let x = 1.0 - 2.0 * (ph * ratio).fract();
                    if steps > 0.0 { (x * steps).round() / steps } else { x }
                })
                .collect();
            analyze_cycle(&cycle, MAX_HARMONIC)
        })
        .collect()
}

fn pwm() -> Vec<Spectrum> {
    (0..32).map(|i| pulse(0.5 - 0.48 * i as f32 / 31.0)).collect()
}
