//! Halving decimator for the oversampled voices: a 63-tap Kaiser-windowed half-band low-pass
//! (about 80 dB stopband; flat to 0.21 and stopped from 0.29 of the input rate).

const TAPS: usize = 63;
const BETA: f64 = 8.0;

/// Zeroth-order modified Bessel function of the first kind (series).
fn bessel_i0(x: f64) -> f64 {
    let (mut sum, mut term) = (1.0, 1.0);
    for k in 1..40 {
        let t = x / (2.0 * k as f64);
        term *= t * t;
        sum += term;
        if term < 1e-12 * sum {
            break;
        }
    }
    sum
}

/// The filter's coefficients, unity gain at DC.
pub(crate) fn coefficients() -> [f32; TAPS] {
    let mid = (TAPS / 2) as f64;
    let mut h = [0.0f64; TAPS];
    for (n, c) in h.iter_mut().enumerate() {
        let m = n as f64 - mid;
        let ideal = if m == 0.0 { 0.5 } else { (std::f64::consts::FRAC_PI_2 * m).sin() / (std::f64::consts::PI * m) };
        let r = m / mid;
        *c = ideal * bessel_i0(BETA * (1.0 - r * r).max(0.0).sqrt()) / bessel_i0(BETA);
    }
    let sum: f64 = h.iter().sum();
    h.map(|c| (c / sum) as f32)
}

/// One channel's decimator state: a doubled ring, so the newest `TAPS` inputs are one slice.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Halfband {
    ring: [f32; 2 * TAPS],
    pos: usize,
}

impl Halfband {
    pub(crate) const fn new() -> Self {
        Self { ring: [0.0; 2 * TAPS], pos: 0 }
    }

    #[inline]
    fn push(&mut self, x: f32) {
        self.pos = if self.pos == 0 { TAPS - 1 } else { self.pos - 1 };
        if let Some(a) = self.ring.get_mut(self.pos) {
            *a = x;
        }
        if let Some(b) = self.ring.get_mut(self.pos + TAPS) {
            *b = x;
        }
    }

    /// Takes two input samples (older first) and returns one output sample.
    #[inline]
    pub(crate) fn decimate(&mut self, h: &[f32; TAPS], x0: f32, x1: f32) -> f32 {
        self.push(x0);
        self.push(x1);
        let window = self.ring.get(self.pos..self.pos + TAPS).unwrap_or(&[]);
        let y: f32 = window.iter().zip(h).map(|(x, c)| x * c).sum();
        crate::util::flush(y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gain_at(freq: f32) -> f32 {
        let h = coefficients();
        let mut d = Halfband::new();
        let x = |n: usize| (std::f32::consts::TAU * freq * n as f32).sin();
        let out: Vec<f32> = (0..4000).map(|n| d.decimate(&h, x(2 * n), x(2 * n + 1))).collect();
        let tail = &out[1000..];
        (tail.iter().map(|v| v * v).sum::<f32>() / tail.len() as f32 * 2.0).sqrt()
    }

    #[test]
    fn passes_the_audio_band_and_stops_what_would_fold_into_it() {
        for f in [0.01, 0.1, 0.2] {
            assert!((gain_at(f) - 1.0).abs() < 0.01, "passband {f}: {}", gain_at(f));
        }
        for f in [0.3, 0.4, 0.49] {
            assert!(gain_at(f) < 1e-3, "stopband {f}: {}", gain_at(f));
        }
    }
}
