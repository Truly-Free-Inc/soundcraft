//! Chroma (energy per pitch class), key and chords.
//!
//! Chroma folds the magnitude spectrum between 65 Hz and 2.1 kHz onto the 12 pitch classes at
//! A440. The key is the major or minor Krumhansl–Kessler profile ("Cognitive Foundations of
//! Musical Pitch", 1990) that correlates best with the average chroma. Chords are the triad or
//! seventh template closest (cosine) to a segment's chroma.

use super::{ANALYSIS_RATE, PITCH_CLASSES, Stft, hz_to_midi};

const N: usize = 4096;
const HOP: usize = 1024;
const LOW_HZ: f32 = 65.0;
const HIGH_HZ: f32 = 2100.0;

/// Chroma frames of a signal at [`ANALYSIS_RATE`].
pub struct Chroma {
    /// Frames per second.
    pub fps: f32,
    /// Per frame: 12 pitch-class energies, normalised so the largest is 1 (all 0 in silence).
    pub frames: Vec<[f32; 12]>,
    /// Per frame: total energy in the chroma band, before normalising.
    pub energy: Vec<f32>,
}

impl Chroma {
    /// Seconds of frame `i`'s centre.
    pub fn time(&self, i: usize) -> f32 {
        (i * HOP + N / 2) as f32 / ANALYSIS_RATE as f32
    }
}

/// Chroma of `x`, a mono signal at [`ANALYSIS_RATE`].
pub fn chroma(x: &[f32]) -> Chroma {
    let mut b = ChromaBuilder::new(x.len());
    b.process(x, 0..b.frames());
    b.finish()
}

/// Builds chroma a range of frames at a time.
pub struct ChromaBuilder {
    stft: Stft,
    frames: usize,
    /// (bin, pitch class, weight): bins near a semitone's centre count most.
    map: Vec<(usize, usize, f32)>,
    out: Vec<[f32; 12]>,
    energy: Vec<f32>,
}

impl ChromaBuilder {
    /// For a signal of `len` samples at [`ANALYSIS_RATE`].
    pub fn new(len: usize) -> Self {
        let stft = Stft::new(N, HOP);
        let hz_per_bin = ANALYSIS_RATE as f32 / N as f32;
        let map = (1..=N / 2)
            .filter_map(|k| {
                let hz = k as f32 * hz_per_bin;
                if !(LOW_HZ..=HIGH_HZ).contains(&hz) {
                    return None;
                }
                let m = hz_to_midi(hz);
                let near = m.round();
                let w = 1.0 - 2.0 * (m - near).abs();
                Some((k, (near as i64).rem_euclid(12) as usize, w.max(0.0)))
            })
            .collect();
        let frames = stft.frames(len);
        Self { stft, frames, map, out: Vec::with_capacity(frames), energy: Vec::with_capacity(frames) }
    }

    pub fn frames(&self) -> usize {
        self.frames
    }

    /// Processes `range` of frames; ranges must come in order without gaps.
    pub fn process(&mut self, x: &[f32], range: std::ops::Range<usize>) {
        for i in range.start..range.end.min(self.frames) {
            let mag = self.stft.magnitudes(x, i * HOP);
            let mut c = [0.0f32; 12];
            for &(k, pc, w) in &self.map {
                c[pc] += mag.get(k).copied().unwrap_or(0.0) * w;
            }
            let total: f32 = c.iter().sum();
            let top = c.iter().copied().fold(0.0f32, f32::max);
            if top > 1e-6 {
                c.iter_mut().for_each(|v| *v /= top);
            }
            self.out.push(c);
            self.energy.push(total);
        }
    }

    pub fn finish(self) -> Chroma {
        Chroma { fps: ANALYSIS_RATE as f32 / HOP as f32, frames: self.out, energy: self.energy }
    }
}

/// The energy-weighted mean chroma of frames whose centre lies in `start..end` seconds.
pub fn mean_chroma(c: &Chroma, start: f32, end: f32) -> ([f32; 12], f32) {
    let (mut acc, mut e) = ([0.0f32; 12], 0.0f32);
    for (i, (f, w)) in c.frames.iter().zip(&c.energy).enumerate() {
        let t = c.time(i);
        if (start..end).contains(&t) {
            for (a, v) in acc.iter_mut().zip(f) {
                *a += v * w;
            }
            e += w;
        }
    }
    if e > 0.0 {
        acc.iter_mut().for_each(|v| *v /= e);
    }
    (acc, e)
}

const MAJOR: [f32; 12] = [6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88];
const MINOR: [f32; 12] = [6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17];

fn pearson(a: &[f32; 12], b: &[f32; 12]) -> f32 {
    let (ma, mb) = (a.iter().sum::<f32>() / 12.0, b.iter().sum::<f32>() / 12.0);
    let (mut n, mut da, mut db) = (0.0f32, 0.0f32, 0.0f32);
    for (x, y) in a.iter().zip(b) {
        n += (x - ma) * (y - mb);
        da += (x - ma).powi(2);
        db += (y - mb).powi(2);
    }
    if da <= 0.0 || db <= 0.0 { 0.0 } else { n / (da * db).sqrt() }
}

/// A key: tonic pitch class (0 = C), major or minor, and its profile correlation (-1..1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Key {
    pub tonic: usize,
    pub minor: bool,
    pub score: f32,
}

impl Key {
    pub fn tonic_name(&self) -> &'static str {
        PITCH_CLASSES.get(self.tonic).copied().unwrap_or("C")
    }
}

/// The 24 keys ranked by how well their profile fits the average chroma `c`, best first.
pub fn keys(c: &[f32; 12]) -> Vec<Key> {
    let mut out = Vec::with_capacity(24);
    for tonic in 0..12 {
        for (minor, profile) in [(false, &MAJOR), (true, &MINOR)] {
            let rotated: [f32; 12] = std::array::from_fn(|i| profile[(i + 12 - tonic) % 12]);
            out.push(Key { tonic, minor, score: pearson(c, &rotated) });
        }
    }
    out.sort_by(|a, b| b.score.total_cmp(&a.score));
    out
}

/// Chord qualities: name, intervals above the root, and a small penalty so simpler chords win ties.
pub const QUALITIES: [(&str, &[usize], f32); 8] = [
    ("maj", &[0, 4, 7], 0.0),
    ("min", &[0, 3, 7], 0.0),
    ("7", &[0, 4, 7, 10], 0.03),
    ("maj7", &[0, 4, 7, 11], 0.03),
    ("min7", &[0, 3, 7, 10], 0.03),
    ("sus4", &[0, 5, 7], 0.02),
    ("sus2", &[0, 2, 7], 0.02),
    ("dim", &[0, 3, 6], 0.03),
];

/// A chord guess for one segment.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Chord {
    pub root: usize,
    /// Index into [`QUALITIES`].
    pub quality: usize,
    /// Cosine similarity of the segment's chroma with the chord's template, 0..1.
    pub score: f32,
}

impl Chord {
    pub fn quality_name(&self) -> &'static str {
        QUALITIES.get(self.quality).map_or("maj", |q| q.0)
    }

    /// The chord's pitch classes, root first.
    pub fn pitch_classes(&self) -> Vec<usize> {
        QUALITIES.get(self.quality).map_or(&[0usize, 4, 7][..], |q| q.1).iter().map(|i| (self.root + i) % 12).collect()
    }

    /// A name such as "Am" or "G7".
    pub fn name(&self) -> String {
        let root = PITCH_CLASSES.get(self.root).copied().unwrap_or("C");
        match self.quality_name() {
            "maj" => root.to_string(),
            "min" => format!("{root}m"),
            "min7" => format!("{root}m7"),
            q => format!("{root}{q}"),
        }
    }
}

/// The best-fitting chord for chroma `c`, or None when it is silent.
pub fn chord(c: &[f32; 12]) -> Option<Chord> {
    let norm = c.iter().map(|v| v * v).sum::<f32>().sqrt();
    if norm <= 1e-6 {
        return None;
    }
    let mut best: Option<(Chord, f32)> = None;
    for root in 0..12 {
        for (qi, (_, ivs, penalty)) in QUALITIES.iter().enumerate() {
            // The root weighs a little more than the other tones.
            let mut dot = 0.0f32;
            let mut tnorm = 0.0f32;
            for (k, iv) in ivs.iter().enumerate() {
                let w = if k == 0 { 1.2 } else { 1.0 };
                dot += c[(root + iv) % 12] * w;
                tnorm += w * w;
            }
            let score = dot / (norm * tnorm.sqrt());
            let ranked = score - penalty;
            if best.is_none_or(|(_, r)| ranked > r) {
                best = Some((Chord { root, quality: qi, score: score.clamp(0.0, 1.0) }, ranked));
            }
        }
    }
    best.map(|(c, _)| c)
}

#[cfg(test)]
mod tests {
    use super::super::{ANALYSIS_RATE, midi_to_hz, synth};
    use super::*;

    /// One bar (2 s) of each chord, saw-like tones, with the root an octave below.
    fn progression(chords: &[[u8; 3]], secs: f32) -> Vec<f32> {
        let sr = ANALYSIS_RATE as f32;
        let mut out = Vec::new();
        for (i, notes) in chords.iter().enumerate() {
            let mut bar = synth::tone(midi_to_hz(f32::from(notes[0]) - 12.0), secs, sr, 8, 0.2);
            for n in notes {
                synth::mix_at(&mut bar, &synth::tone(midi_to_hz(f32::from(*n)), secs, sr, 8, 0.15), 0);
            }
            synth::mix_at(&mut out, &bar, (i as f32 * secs * sr) as usize);
        }
        out
    }

    #[test]
    fn names_the_chords_and_key_of_a_saw_progression() {
        // C – G – Am – F, twice, ending on C.
        let (c, g, am, f) = ([60u8, 64, 67], [55u8, 59, 62], [57u8, 60, 64], [53u8, 57, 60]);
        let seq = [c, g, am, f, c, g, am, f, c];
        let expected = ["C", "G", "Am", "F", "C", "G", "Am", "F", "C"];
        let x = progression(&seq, 2.0);
        let ch = chroma(&x);
        let mut right = 0;
        for (i, want) in expected.iter().enumerate() {
            let (m, _) = mean_chroma(&ch, i as f32 * 2.0 + 0.2, i as f32 * 2.0 + 1.8);
            let got = chord(&m).map(|c| c.name()).unwrap_or_default();
            println!("bar {i}: expected {want}, found {got}");
            right += usize::from(got == *want);
        }
        assert_eq!(right, expected.len());
        let (avg, _) = mean_chroma(&ch, 0.0, f32::MAX);
        let k = keys(&avg);
        println!("key: {} {} ({:.2})", k[0].tonic_name(), if k[0].minor { "minor" } else { "major" }, k[0].score);
        assert_eq!((k[0].tonic, k[0].minor), (0, false));
    }
}
