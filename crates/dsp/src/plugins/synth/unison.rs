//! Unison: each note plays a stack of up to 16 detuned copies of both oscillators, spread across
//! the stereo field. The voice offsets follow `|x|^1.5` (inner copies close to the pitch, outer
//! ones further out), the spacing of the classic stacked-saw hardware sound, so a stack of saws
//! is a wide "big room" lead or chord.

use super::Svf;
use crate::osc::{Osc, Waveform};
use crate::util::Rng;

/// Most copies a note plays.
pub(crate) const MAX_UNISON: usize = 16;

/// Per-copy pitch ratios and stereo gains, computed when a unison parameter changes.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Shape {
    pub(crate) n: usize,
    ratio: [f32; MAX_UNISON],
    left: [f32; MAX_UNISON],
    right: [f32; MAX_UNISON],
    /// Every copy is centred: left and right are equal and one filter does.
    mono: bool,
}

impl Shape {
    /// `voices` copies, outermost `detune_cents` from the pitch, `spread` 0..1 of the stereo
    /// field, `blend` 0..1 from only the centre copies to only the outer ones.
    pub(crate) fn new(voices: f32, detune_cents: f32, spread: f32, blend: f32) -> Self {
        let n = if voices.is_finite() { (voices.round() as usize).clamp(1, MAX_UNISON) } else { 1 };
        let mut s = Shape { n, ratio: [1.0; MAX_UNISON], left: [0.0; MAX_UNISON], right: [0.0; MAX_UNISON], mono: true };
        if n == 1 {
            return s;
        }
        let spread = spread.clamp(0.0, 1.0);
        let blend = blend.clamp(0.0, 1.0);
        let mid = (n - 1) as f32 / 2.0;
        // Two copies are both centre ones: blend has no outer copies to move to.
        let weight = |k: usize| {
            if n <= 2 {
                1.0
            } else if (k as f32 - mid).abs() <= 0.5 {
                1.0 - blend
            } else {
                blend
            }
        };
        let norm = 1.0 / (0..n).map(|k| weight(k) * weight(k)).sum::<f32>().sqrt().max(1e-6);
        for k in 0..n {
            let x = (k as f32 - mid) / mid;
            let cents = x.signum() * x.abs().powf(1.5) * detune_cents;
            let pan = x * spread;
            let g = weight(k) * norm;
            if let (Some(r), Some(l), Some(rt)) = (s.ratio.get_mut(k), s.left.get_mut(k), s.right.get_mut(k)) {
                *r = 2f32.powf(cents / 1200.0);
                *l = g * (1.0 - pan).min(1.0);
                *rt = g * (1.0 + pan).min(1.0);
            }
        }
        s.mono = spread <= 0.0;
        s
    }
}

/// The oscillator copies and the right channel's filter of one note.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Stack {
    osc1: [Osc; MAX_UNISON],
    osc2: [Osc; MAX_UNISON],
    svf_right: Svf,
}

impl Stack {
    pub(crate) fn new(seed: u32) -> Self {
        let mut osc1 = [Osc::new(seed); MAX_UNISON];
        let mut osc2 = osc1;
        for (k, (a, b)) in osc1.iter_mut().zip(osc2.iter_mut()).enumerate() {
            let s = seed.wrapping_add(k as u32 * 104_729);
            *a = Osc::new(s);
            *b = Osc::new(s.wrapping_mul(7919));
        }
        Stack { osc1, osc2, svf_right: Svf::default() }
    }

    /// A note starts on a silent voice: copies start at random phases (or all at the start of
    /// the cycle), so the stack doesn't open with every copy in phase.
    pub(crate) fn start(&mut self, random_phase: bool, rng: &mut Rng) {
        for (a, b) in self.osc1.iter_mut().zip(self.osc2.iter_mut()) {
            a.reset();
            b.reset();
            if random_phase {
                a.phase = (rng.next_u32() >> 8) as f32 / 16_777_216.0;
                b.phase = (rng.next_u32() >> 8) as f32 / 16_777_216.0;
            } else {
                b.phase = 0.37;
            }
        }
        self.svf_right = Svf::default();
    }

    /// One stereo sample of the stack before the filter: `inc1`/`inc2` are the oscillators'
    /// frequency / sample rate at the note's pitch.
    #[inline]
    pub(crate) fn next(&mut self, shape: &Shape, waves: (Waveform, Waveform), inc1: f32, inc2: f32, mix: f32) -> (f32, f32) {
        let (mut l, mut r) = (0.0, 0.0);
        let copies = self.osc1.iter_mut().zip(self.osc2.iter_mut()).zip(shape.ratio.iter().zip(shape.left.iter().zip(shape.right.iter())));
        for ((a, b), (ratio, (gl, gr))) in copies.take(shape.n) {
            let raw = a.next(waves.0, inc1 * ratio) * (1.0 - mix) + b.next(waves.1, inc2 * ratio) * mix;
            l += raw * gl;
            r += raw * gr;
        }
        (l, r)
    }

    /// Filters a stereo sample: the left channel through the voice's own filter, the right
    /// through the stack's (one filter when every copy is centred).
    #[inline]
    pub(crate) fn filter(&mut self, shape: &Shape, left_svf: &mut Svf, (l, r): (f32, f32), g: f32, k: f32) -> (f32, f32) {
        if shape.mono {
            let y = left_svf.lowpass(l, g, k);
            (y, y)
        } else {
            (left_svf.lowpass(l, g, k), self.svf_right.lowpass(r, g, k))
        }
    }
}
