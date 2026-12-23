//! Sections: spans of bars that sound alike, labelled A, B, C… by similarity.
//!
//! Each bar gets a feature (its mean chroma plus its loudness). Boundaries are peaks of a novelty
//! curve from a checkerboard kernel along the diagonal of the bars' self-similarity matrix (Foote,
//! "Automatic Audio Segmentation Using a Measure of Audio Novelty", 2000). Sections whose average
//! features are close share a label.

use super::harmony::{Chroma, mean_chroma};

/// One section: start and end in seconds, a letter label and its loudness.
#[derive(Debug, Clone, PartialEq)]
pub struct Section {
    pub start: f32,
    pub end: f32,
    pub label: String,
    /// RMS level, dBFS.
    pub energy_db: f32,
}

/// RMS level in dBFS of `x` (at `rate` Hz) between `start` and `end` seconds.
pub fn rms_db(x: &[f32], rate: f32, start: f32, end: f32) -> f32 {
    let (a, b) = (((start * rate) as usize).min(x.len()), ((end * rate) as usize).min(x.len()));
    let s = x.get(a..b).unwrap_or_default();
    let ms = s.iter().map(|v| v * v).sum::<f32>() / s.len().max(1) as f32;
    crate::gain_to_db(ms.sqrt())
}

fn feature(c: &Chroma, x: &[f32], rate: f32, start: f32, end: f32) -> Vec<f32> {
    let (ch, _) = mean_chroma(c, start, end);
    let norm = ch.iter().map(|v| v * v).sum::<f32>().sqrt().max(1e-9);
    let mut f: Vec<f32> = ch.iter().map(|v| v / norm).collect();
    // Loudness counts like one more pitch class: 0 at -60 dBFS, 1 at 0 dBFS.
    f.push(((rms_db(x, rate, start, end) + 60.0) / 60.0).clamp(0.0, 1.0));
    f
}

fn cosine(a: &[f32], b: &[f32]) -> f32 {
    let dot: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
    let na = a.iter().map(|v| v * v).sum::<f32>().sqrt();
    let nb = b.iter().map(|v| v * v).sum::<f32>().sqrt();
    if na <= 0.0 || nb <= 0.0 { 0.0 } else { dot / (na * nb) }
}

/// Splits the bars (`bars[i]..bars[i + 1]`, seconds) of `x` (mono at `rate` Hz) into sections.
pub fn sections(c: &Chroma, x: &[f32], rate: f32, bars: &[f32]) -> Vec<Section> {
    let spans: Vec<(f32, f32)> = bars.windows(2).map(|w| (w[0], w[1])).collect();
    if spans.is_empty() {
        return Vec::new();
    }
    let feats: Vec<Vec<f32>> = spans.iter().map(|(a, b)| feature(c, x, rate, *a, *b)).collect();
    let n = feats.len();
    let k = if n >= 16 { 4 } else { 2 };
    let sim = |i: usize, j: usize| cosine(&feats[i], &feats[j]);
    // Novelty at the boundary before bar i: within-side similarity minus across-side similarity.
    let novelty: Vec<f32> = (0..n)
        .map(|i| {
            if i < 1 || i + 1 > n {
                return 0.0;
            }
            let (mut v, mut cnt) = (0.0f32, 0usize);
            for a in i.saturating_sub(k)..i {
                for b in i..(i + k).min(n) {
                    v += 1.0 - sim(a, b);
                    cnt += 1;
                }
            }
            v / cnt.max(1) as f32
        })
        .collect();
    let mean = novelty.iter().sum::<f32>() / n as f32;
    let sd = (novelty.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / n as f32).sqrt();
    let mut cuts = vec![0usize];
    for i in 1..n {
        let peak = novelty[i] >= novelty[i - 1] && novelty.get(i + 1).is_none_or(|x| novelty[i] >= *x);
        let strong = novelty[i] > mean + 0.5 * sd && novelty[i] > 0.05;
        if peak && strong && cuts.last().is_some_and(|l| i - l >= 2) {
            cuts.push(i);
        }
    }
    cuts.push(n);
    label(c, x, rate, &spans, &cuts)
}

fn label(c: &Chroma, x: &[f32], rate: f32, spans: &[(f32, f32)], cuts: &[usize]) -> Vec<Section> {
    let mut protos: Vec<(String, Vec<f32>)> = Vec::new();
    let mut out = Vec::new();
    for w in cuts.windows(2) {
        let (Some(first), Some(last)) = (spans.get(w[0]), spans.get(w[1].saturating_sub(1))) else { continue };
        let (start, end) = (first.0, last.1);
        let f = feature(c, x, rate, start, end);
        let found = protos.iter().find(|(_, p)| cosine(p, &f) > 0.93).map(|(l, _)| l.clone());
        let name = found.unwrap_or_else(|| {
            let l = letter(protos.len());
            protos.push((l.clone(), f.clone()));
            l
        });
        out.push(Section { start, end, label: name, energy_db: rms_db(x, rate, start, end) });
    }
    out
}

/// A, B, … Z, then A2, B2, …
fn letter(i: usize) -> String {
    let c = char::from(b'A' + (i % 26) as u8);
    if i < 26 { c.to_string() } else { format!("{c}{}", i / 26 + 1) }
}

#[cfg(test)]
mod tests {
    use super::super::{ANALYSIS_RATE, harmony, midi_to_hz, synth};
    use super::*;

    #[test]
    fn labels_a_verse_chorus_verse_pattern() {
        let sr = ANALYSIS_RATE as f32;
        let bar = 2.0;
        let part = |notes: [u8; 3], amp: f32| {
            let mut x = Vec::new();
            for n in notes {
                synth::mix_at(&mut x, &synth::tone(midi_to_hz(f32::from(n)), bar * 4.0, sr, 6, amp), 0);
            }
            x
        };
        let (a, b) = (part([57, 60, 64], 0.1), part([53, 58, 62], 0.25));
        let mut x = Vec::new();
        for (i, p) in [&a, &b, &a].iter().enumerate() {
            synth::mix_at(&mut x, p, (i as f32 * bar * 4.0 * sr) as usize);
        }
        let c = harmony::chroma(&x);
        let bars: Vec<f32> = (0..=12).map(|i| i as f32 * bar).collect();
        let s = sections(&c, &x, sr, &bars);
        let labels: Vec<&str> = s.iter().map(|x| x.label.as_str()).collect();
        println!("sections: {:?}", s.iter().map(|x| (x.start, x.end, x.label.clone())).collect::<Vec<_>>());
        assert_eq!(labels, ["A", "B", "A"]);
    }
}
