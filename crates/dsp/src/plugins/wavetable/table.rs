//! Wavetables: a table is up to 256 frames, each one cycle of a waveform held as its harmonic
//! spectrum. For playback every frame is built once into band-limited mip levels, one per octave:
//! level `k` keeps harmonics `1..=512 >> k`, so a note picks the level whose top harmonic stays
//! under Nyquist and nothing aliases. A packed frame is the levels back to back
//! ([`PACKED_FRAME`] floats); a packed table is its frames back to back. Captured tables are
//! saved in that form as a mono session source, so the audio thread only reads.

use rustfft::FftPlanner;
use rustfft::num_complex::Complex;

/// Samples in one frame of a table as agents see it (one cycle).
pub const FRAME_SAMPLES: usize = 2048;
/// Most frames in a table.
pub const MAX_FRAMES: usize = 256;
/// Highest harmonic a frame keeps.
pub const MAX_HARMONIC: usize = 512;
/// Mip levels per frame.
pub const LEVELS: usize = 10;
/// Samples of each level. Linear interpolation images a harmonic `h` of a level `n` long at
/// about `(h/n)^2` of its level, folded back inharmonically; the lengths keep that 60 dB down for
/// bright tables (4 samples per top-harmonic period only on the two longest levels, where the top
/// harmonics are faint).
pub const LEVEL_LEN: [usize; LEVELS] = [2048, 2048, 1024, 1024, 512, 512, 256, 256, 128, 128];
/// Where each level starts in a packed frame.
pub const LEVEL_OFFSET: [usize; LEVELS] = [0, 2048, 4096, 5120, 6144, 6656, 7168, 7424, 7680, 7808];
/// Floats in one packed frame (every level).
pub const PACKED_FRAME: usize = 7936;

/// One frame: complex amplitude of harmonic `h` at index `h - 1`. The cycle is
/// `x(θ) = Σ Re(c_h · e^{i h θ})`, so a sine of amplitude `a` is `c = -i·a`.
pub type Spectrum = Vec<Complex<f32>>;

/// Highest harmonic of level `k`.
pub const fn level_harmonics(k: usize) -> usize {
    MAX_HARMONIC >> k
}

/// A packed table the synth reads.
#[derive(Debug, Clone, Copy)]
pub struct TableRef<'a> {
    pub(crate) data: &'a [f32],
    pub(crate) frames: usize,
}

impl<'a> TableRef<'a> {
    /// `data` as a packed table, or None when it is not one.
    pub fn new(data: &'a [f32]) -> Option<Self> {
        let frames = data.len() / PACKED_FRAME;
        (frames > 0 && frames <= MAX_FRAMES && data.len().is_multiple_of(PACKED_FRAME)).then_some(Self { data, frames })
    }

    pub fn frames(&self) -> usize {
        self.frames
    }

    /// The full-band cycle of frame `f` ([`FRAME_SAMPLES`] samples).
    pub fn cycle(&self, f: usize) -> &'a [f32] {
        let at = f.min(self.frames.saturating_sub(1)) * PACKED_FRAME;
        self.data.get(at..at + FRAME_SAMPLES).unwrap_or_default()
    }
}

/// Builds frames into a packed table. Frames past [`MAX_FRAMES`] and harmonics past
/// [`MAX_HARMONIC`] are dropped; DC is never kept.
pub fn pack(frames: &[Spectrum]) -> Vec<f32> {
    let mut planner = FftPlanner::<f32>::new();
    let plans: Vec<_> = LEVEL_LEN.iter().map(|&n| planner.plan_fft_inverse(n)).collect();
    let mut out = Vec::with_capacity(frames.len().min(MAX_FRAMES) * PACKED_FRAME);
    let mut buf = Vec::with_capacity(FRAME_SAMPLES);
    for spec in frames.iter().take(MAX_FRAMES) {
        for (k, plan) in plans.iter().enumerate() {
            let n = LEVEL_LEN.get(k).copied().unwrap_or(128);
            buf.clear();
            buf.resize(n, Complex::new(0.0, 0.0));
            for (i, c) in spec.iter().take(level_harmonics(k).min(n / 2 - 1)).enumerate() {
                let c = if c.re.is_finite() && c.im.is_finite() { *c } else { Complex::new(0.0, 0.0) };
                let h = i + 1;
                if let Some(b) = buf.get_mut(h) {
                    *b = c * 0.5;
                }
                if let Some(b) = buf.get_mut(n - h) {
                    *b = c.conj() * 0.5;
                }
            }
            plan.process(&mut buf);
            out.extend(buf.iter().map(|c| c.re));
        }
    }
    out
}

/// The spectrum of one cycle of any length (a power of two is fastest), harmonics
/// `1..=max_harmonic`.
pub fn analyze_cycle(cycle: &[f32], max_harmonic: usize) -> Spectrum {
    let n = cycle.len();
    if n < 4 {
        return Vec::new();
    }
    let mut buf: Vec<Complex<f32>> = cycle.iter().map(|&x| Complex::new(if x.is_finite() { x } else { 0.0 }, 0.0)).collect();
    FftPlanner::<f32>::new().plan_fft_forward(n).process(&mut buf);
    let scale = 2.0 / n as f32;
    buf.iter().skip(1).take(max_harmonic.min(MAX_HARMONIC).min(n / 2 - 1)).map(|c| c * scale).collect()
}

/// The full-band cycle of a spectrum, [`FRAME_SAMPLES`] long.
pub fn synthesize(spec: &Spectrum) -> Vec<f32> {
    let n = FRAME_SAMPLES;
    let mut buf = vec![Complex::new(0.0f32, 0.0); n];
    for (i, c) in spec.iter().take(MAX_HARMONIC).enumerate() {
        let h = i + 1;
        if let Some(b) = buf.get_mut(h) {
            *b = c * 0.5;
        }
        if let Some(b) = buf.get_mut(n - h) {
            *b = c.conj() * 0.5;
        }
    }
    FftPlanner::<f32>::new().plan_fft_inverse(n).process(&mut buf);
    buf.iter().map(|c| c.re).collect()
}

/// Scales every frame so its cycle peaks at 1 (silent frames stay silent).
pub fn normalize(frames: &mut [Spectrum]) {
    for spec in frames.iter_mut() {
        let peak = synthesize(spec).iter().fold(0.0f32, |m, x| m.max(x.abs()));
        if peak > 1e-9 && peak.is_finite() {
            let g = 1.0 / peak;
            spec.iter_mut().for_each(|c| *c *= g);
        }
    }
}

/// Rotates a frame in time so its fundamental starts at sine phase, so neighbouring frames
/// taken at arbitrary points of a sound line up and morph without cancelling.
pub fn align(spec: &mut Spectrum) {
    let peak = spec.iter().fold(0.0f32, |m, c| m.max(c.norm()));
    let Some(c1) = spec.first().copied() else { return };
    if c1.norm() <= peak * 1e-3 || peak <= 0.0 {
        return;
    }
    let shift = c1.arg() + std::f32::consts::FRAC_PI_2;
    for (i, c) in spec.iter_mut().enumerate() {
        *c *= Complex::from_polar(1.0, -shift * (i + 1) as f32);
    }
}

/// A frame from sine amplitudes of harmonics `1..` (and optional phases in radians).
pub fn from_amplitudes(amps: &[f32], phases: Option<&[f32]>) -> Spectrum {
    amps.iter()
        .take(MAX_HARMONIC)
        .enumerate()
        .map(|(i, &a)| {
            let a = if a.is_finite() { a } else { 0.0 };
            let ph = phases.and_then(|p| p.get(i)).copied().filter(|p| p.is_finite()).unwrap_or(0.0);
            // a·sin(hθ + φ) = Re(-i·a·e^{iφ}·e^{ihθ})
            Complex::new(0.0, -a) * Complex::from_polar(1.0, ph)
        })
        .collect()
}
