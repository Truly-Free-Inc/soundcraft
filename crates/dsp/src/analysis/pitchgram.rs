//! A piano roll of recorded audio: magnitude per third of a semitone from C1 to C8 over time, and
//! the bass pitch by harmonic summation.
//!
//! The spectrum is constant-Q in spirit but computed with a few FFT sizes: low notes need long
//! windows to tell semitones apart (G1 and A♭1 are 2.9 Hz apart), high notes need short ones to
//! keep their timing. Each band of notes (each starting at an E) reads the FFT whose Hann main
//! lobe is about one semitone wide at its lowest note, zero-padded twice, and every band is
//! resampled onto one frame clock. A full-scale
//! sine reads about 1 in its own bin whatever the band.

use super::{ANALYSIS_RATE, midi_to_hz};
use rustfft::{FftPlanner, num_complex::Complex};

/// Lowest MIDI note covered (C1).
pub const MIDI_LO: u8 = 24;
/// Highest MIDI note covered (C8).
pub const MIDI_HI: u8 = 108;
/// Bins per semitone: bin `k` sits at MIDI note `MIDI_LO + k / BINS_PER_SEMITONE`.
pub const BINS_PER_SEMITONE: usize = 3;
/// Frame hop at [`ANALYSIS_RATE`], samples (about 11.6 ms).
pub const HOP: usize = 128;

/// (lowest frequency in Hz, window in samples at [`ANALYSIS_RATE`]) per band of notes.
const TIERS: [(f32, usize); 5] = [(0.0, 8192), (82.0, 4096), (164.0, 2048), (329.0, 1024), (658.0, 512)];

/// Magnitude per pitch bin and frame.
pub struct Pitchgram {
    /// Frames per second.
    pub fps: f32,
    /// Bins per frame: `(MIDI_HI - MIDI_LO) * BINS_PER_SEMITONE + 1`.
    pub bins: usize,
    /// Row-major by frame: frame `i` is `mag[i * bins..(i + 1) * bins]`.
    pub mag: Vec<f32>,
}

/// Number of pitch bins.
pub const BINS: usize = (MIDI_HI - MIDI_LO) as usize * BINS_PER_SEMITONE + 1;

impl Pitchgram {
    pub fn frames(&self) -> usize {
        self.mag.len().checked_div(self.bins).unwrap_or(0)
    }

    pub fn frame(&self, i: usize) -> &[f32] {
        self.mag.get(i * self.bins..(i + 1) * self.bins).unwrap_or_default()
    }

    /// MIDI note (fractional) of bin `k`.
    pub fn bin_midi(k: usize) -> f32 {
        f32::from(MIDI_LO) + k as f32 / BINS_PER_SEMITONE as f32
    }

    /// Bin of MIDI note `midi` (fractional), clamped to the range.
    pub fn midi_bin(midi: f32) -> f32 {
        ((midi - f32::from(MIDI_LO)) * BINS_PER_SEMITONE as f32).clamp(0.0, (BINS - 1) as f32)
    }

    /// Seconds of frame `i`'s centre.
    pub fn time(&self, i: usize) -> f32 {
        i as f32 / self.fps
    }

    /// Frame index (fractional) at `t` seconds.
    pub fn frame_at(&self, t: f32) -> f32 {
        t * self.fps
    }

    /// Magnitude at `t` seconds and fractional bin `b`, interpolated in time and pitch; 0 outside.
    pub fn at(&self, t: f32, b: f32) -> f32 {
        let f = self.frame_at(t);
        if f < 0.0 || b < 0.0 || f > (self.frames().max(1) - 1) as f32 {
            return 0.0;
        }
        let (i, fi) = (f as usize, f.fract());
        let (k, fk) = (b as usize, b.fract());
        let v = |i: usize, k: usize| self.mag.get(i * self.bins + k.min(self.bins - 1)).copied().unwrap_or(0.0);
        let row = |i: usize| v(i, k) * (1.0 - fk) + v(i, k + 1) * fk;
        let next = if i + 1 < self.frames() { row(i + 1) } else { row(i) };
        row(i) * (1.0 - fi) + next * fi
    }

    /// Notes sounding in frame `i`: peaks along pitch, each credited to its nearest semitone, as
    /// magnitude per semitone from [`MIDI_LO`] (index 0) to [`MIDI_HI`]. Bins that are not a local
    /// peak count nothing, so a note's skirt does not leak into its neighbours.
    pub fn notes(&self, i: usize) -> Vec<f32> {
        let row = self.frame(i);
        let mut out = vec![0.0f32; usize::from(MIDI_HI - MIDI_LO) + 1];
        for (k, &v) in row.iter().enumerate() {
            let left = k.checked_sub(1).and_then(|j| row.get(j)).copied().unwrap_or(0.0);
            let right = row.get(k + 1).copied().unwrap_or(0.0);
            if v > 0.0 && v >= left && v > right {
                let s = ((k as f32) / BINS_PER_SEMITONE as f32).round() as usize;
                if let Some(o) = out.get_mut(s) {
                    *o = o.max(v);
                }
            }
        }
        out
    }
}

/// Hann window of `n` samples.
fn hann(n: usize) -> Vec<f32> {
    (0..n).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos()).collect()
}

/// The pitchgram of `x`, mono at [`ANALYSIS_RATE`].
pub fn pitchgram(x: &[f32]) -> Pitchgram {
    let sr = ANALYSIS_RATE as f32;
    let out_frames = x.len() / HOP + 1;
    let mut mag = vec![0.0f32; out_frames * BINS];
    let mut planner = FftPlanner::<f32>::new();
    for (t, &(from, n)) in TIERS.iter().enumerate() {
        let to = TIERS.get(t + 1).map_or(f32::INFINITY, |next| next.0);
        // (pitch bin, lowest and highest FFT bin it spans, centre FFT bin)
        let m = 2 * n;
        let span = 2f32.powf(1.0 / (2.0 * 12.0 * BINS_PER_SEMITONE as f32));
        let cells: Vec<(usize, f32, f32, f32)> = (0..BINS)
            .filter_map(|k| {
                let hz = midi_to_hz(Pitchgram::bin_midi(k));
                (hz >= from && hz < to && hz < sr / 2.0).then(|| {
                    let at = |f: f32| f * m as f32 / sr;
                    (k, at(hz / span), at(hz * span), at(hz))
                })
            })
            .collect();
        if cells.is_empty() {
            continue;
        }
        let top = cells.iter().map(|c| c.2.ceil() as usize + 1).max().unwrap_or(1).min(m / 2 + 1);
        let hop = (n / 8).max(HOP);
        let frames = x.len() / hop + 1;
        let window = hann(n);
        let fft = planner.plan_fft_forward(m);
        let mut buf = vec![Complex::new(0.0f32, 0.0); m];
        let mut spec = vec![0.0f32; top];
        let scale = 4.0 / n as f32;
        let mut tier = vec![0.0f32; frames * cells.len()];
        for j in 0..frames {
            let centre = j * hop;
            for (i, b) in buf.iter_mut().enumerate() {
                *b = if i < n {
                    let v = (centre + i).checked_sub(n / 2).and_then(|a| x.get(a)).copied().unwrap_or(0.0);
                    Complex::new(v * window[i], 0.0)
                } else {
                    Complex::new(0.0, 0.0)
                };
            }
            fft.process(&mut buf);
            for (s, c) in spec.iter_mut().zip(&buf) {
                *s = c.norm() * scale;
            }
            for (c, (_, lo, hi, mid)) in cells.iter().enumerate() {
                let (a, b) = (lo.ceil() as usize, hi.floor() as usize);
                let interp = {
                    let i = *mid as usize;
                    let f = mid.fract();
                    spec.get(i).copied().unwrap_or(0.0) * (1.0 - f) + spec.get(i + 1).copied().unwrap_or(0.0) * f
                };
                let inside = if b >= a { spec.get(a..=b.min(top - 1)).unwrap_or_default().iter().copied().fold(0.0f32, f32::max) } else { 0.0 };
                tier[j * cells.len() + c] = interp.max(inside);
            }
        }
        for o in 0..out_frames {
            let pos = (o * HOP) as f32 / hop as f32;
            let (j, f) = (pos as usize, pos.fract());
            let j1 = (j + 1).min(frames - 1);
            for (c, (k, ..)) in cells.iter().enumerate() {
                let a = tier.get(j * cells.len() + c).copied().unwrap_or(0.0);
                let b = tier.get(j1 * cells.len() + c).copied().unwrap_or(0.0);
                mag[o * BINS + k] = a * (1.0 - f) + b * f;
            }
        }
    }
    Pitchgram { fps: sr / HOP as f32, bins: BINS, mag }
}

/// Window of the bass estimate, samples at [`ANALYSIS_RATE`] (about 0.37 s).
const BASS_N: usize = 4096;
const BASS_HARMONICS: [f32; 5] = [1.0, 0.85, 0.7, 0.55, 0.4];

/// Bass pitch by harmonic summation, with one FFT plan for many calls.
pub struct BassTracker {
    fft: std::sync::Arc<dyn rustfft::Fft<f32>>,
    window: Vec<f32>,
    buf: Vec<Complex<f32>>,
    spec: Vec<f32>,
}

impl Default for BassTracker {
    fn default() -> Self {
        let m = BASS_N * 4;
        Self {
            fft: FftPlanner::<f32>::new().plan_fft_forward(m),
            window: hann(BASS_N),
            buf: vec![Complex::new(0.0, 0.0); m],
            spec: vec![0.0; m / 2 + 1],
        }
    }
}

impl BassTracker {
    /// The strongest bass note of `x` (mono at [`ANALYSIS_RATE`]) around sample `centre`, among
    /// MIDI notes `lo..=hi`: the note whose first five harmonics carry the most energy. Returns
    /// the note and its weighted harmonic magnitude (a full-scale sine ≈ 1).
    pub fn pitch(&mut self, x: &[f32], centre: usize, lo: u8, hi: u8) -> Option<(u8, f32)> {
        self.pitch_without(x, centre, lo, hi, None)
    }

    /// [`BassTracker::pitch`], first taking `floor = (hz, magnitudes)` off the spectrum: a pitched
    /// kick drum's tail, which would otherwise read as a bass note on every beat. `magnitudes` are
    /// the [`BassTracker::band`] bins around `hz`.
    pub fn pitch_without(&mut self, x: &[f32], centre: usize, lo: u8, hi: u8, floor: Option<(f32, &[f32])>) -> Option<(u8, f32)> {
        self.analyse(x, centre);
        let m = self.buf.len();
        let sr = ANALYSIS_RATE as f32;
        if let Some((hz, mags)) = floor {
            let first = ((hz * m as f32 / sr).round() as usize).saturating_sub(mags.len() / 2);
            for (s, f) in self.spec.iter_mut().skip(first).zip(mags) {
                *s = (*s - f).max(0.0);
            }
        }
        let at = |hz: f32| {
            let pos = hz * m as f32 / sr;
            // The peak near `pos`: zero-padding four times leaves a partial within two bins.
            let i = pos.round() as usize;
            (i.saturating_sub(2)..=i + 2).filter_map(|k| self.spec.get(k)).copied().fold(0.0f32, f32::max)
        };
        let weight: f32 = BASS_HARMONICS.iter().sum();
        (lo..=hi)
            .map(|note| {
                let f0 = midi_to_hz(f32::from(note));
                let s: f32 = BASS_HARMONICS.iter().enumerate().map(|(h, w)| w * at(f0 * (h + 1) as f32)).sum();
                (note, s / weight)
            })
            .filter(|(_, s)| *s > 0.0)
            .max_by(|a, b| a.1.total_cmp(&b.1))
    }

    /// The strongest spectral peak between `lo_hz` and `hi_hz` around sample `centre`: (Hz, magnitude).
    pub fn peak(&mut self, x: &[f32], centre: usize, lo_hz: f32, hi_hz: f32) -> Option<(f32, f32)> {
        self.analyse(x, centre);
        let hz_per = ANALYSIS_RATE as f32 / self.buf.len() as f32;
        let (a, b) = ((lo_hz / hz_per) as usize, (hi_hz / hz_per).ceil() as usize);
        self.spec.iter().enumerate().take(b + 1).skip(a).max_by(|x, y| x.1.total_cmp(y.1)).map(|(k, m)| (k as f32 * hz_per, *m))
    }

    /// The magnitudes of the `2 × half + 1` bins centred on `hz` around sample `centre`.
    pub fn band(&mut self, x: &[f32], centre: usize, hz: f32, half: usize) -> Vec<f32> {
        self.analyse(x, centre);
        let first = ((hz * self.buf.len() as f32 / ANALYSIS_RATE as f32).round() as usize).saturating_sub(half);
        (first..=first + 2 * half).map(|k| self.spec.get(k).copied().unwrap_or(0.0)).collect()
    }

    /// The magnitude spectrum of the window around `centre`, into `self.spec`.
    fn analyse(&mut self, x: &[f32], centre: usize) {
        for (i, b) in self.buf.iter_mut().enumerate() {
            *b = if i < BASS_N {
                let v = (centre + i).checked_sub(BASS_N / 2).and_then(|a| x.get(a)).copied().unwrap_or(0.0);
                Complex::new(v * self.window[i], 0.0)
            } else {
                Complex::new(0.0, 0.0)
            };
        }
        self.fft.process(&mut self.buf);
        let scale = 4.0 / BASS_N as f32;
        for (s, c) in self.spec.iter_mut().zip(&self.buf) {
            *s = c.norm() * scale;
        }
    }
}

/// Pitch-class names with flats, C first, for the keys these views are read in.
pub fn note_name(midi: u8) -> String {
    let pc = super::PITCH_CLASSES.get(usize::from(midi % 12)).copied().unwrap_or("?");
    format!("{pc}{}", i32::from(midi) / 12 - 1)
}

/// Parses a note name such as `C4`, `Eb1`, `E♭1`, `G#2` or `F#-1` into a MIDI note (C4 = 60).
pub fn parse_note(s: &str) -> Option<u8> {
    let s = s.trim();
    let mut chars = s.chars();
    let letter = chars.next()?.to_ascii_uppercase();
    let base: i32 = match letter {
        'C' => 0,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => return None,
    };
    let rest: String = chars.collect();
    let (shift, octave) = if let Some(r) = rest.strip_prefix('#').or_else(|| rest.strip_prefix('♯')) {
        (1, r)
    } else if let Some(r) = rest.strip_prefix('b').or_else(|| rest.strip_prefix('♭')) {
        (-1, r)
    } else {
        (0, rest.as_str())
    };
    let octave: i32 = octave.parse().ok()?;
    let m = (octave + 1) * 12 + base + shift;
    u8::try_from(m).ok().filter(|m| *m <= 127)
}

#[cfg(test)]
mod tests {
    use super::super::synth;
    use super::*;

    #[test]
    fn a_tone_peaks_on_its_own_semitone_across_the_range() {
        let sr = ANALYSIS_RATE as f32;
        for note in [31u8, 32, 39, 43, 55, 67, 79, 96] {
            let x = synth::tone(midi_to_hz(f32::from(note)), 2.0, sr, 1, 0.5);
            let p = pitchgram(&x);
            let mid = p.frames() / 2;
            let notes = p.notes(mid);
            let (best, level) = notes.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).map(|(i, v)| (i as u8 + MIDI_LO, *v)).unwrap();
            let neighbour = notes.get(usize::from(note - MIDI_LO) + 1).copied().unwrap_or(0.0).max(notes[usize::from(note - MIDI_LO) - 1]);
            println!("{}: strongest {} at {level:.2}, neighbours {neighbour:.2}", note_name(note), note_name(best));
            assert_eq!(best, note);
            assert!(level > 0.3 && level < 0.7, "a 0.5 sine reads about 0.5: {level}");
            assert!(neighbour < level * 0.2);
        }
    }

    #[test]
    fn harmonic_summation_tells_g1_from_a_flat_1() {
        let sr = ANALYSIS_RATE as f32;
        let mut t = BassTracker::default();
        for note in [31u8, 32, 39, 43] {
            let x = synth::tone(midi_to_hz(f32::from(note)), 1.0, sr, 6, 0.4);
            let (found, s) = t.pitch(&x, x.len() / 2, 24, 48).unwrap();
            println!("bass {}: found {} ({s:.2})", note_name(note), note_name(found));
            assert_eq!(found, note);
        }
    }

    #[test]
    fn note_names_round_trip() {
        for m in 12u8..=120 {
            assert_eq!(parse_note(&note_name(m)), Some(m));
        }
        assert_eq!(parse_note("E♭1"), Some(27));
        assert_eq!(parse_note("G#2"), Some(44));
        assert_eq!(parse_note("H2"), None);
    }
}
