//! Notes from audio: one line of pitch at a time for melody and bass (YIN, de Cheveigné &
//! Kawahara 2002, on the harmonic part), block chords from chroma, and drum hits classified by
//! where their energy lies in the spectrum.

use super::harmony::Chord;
use super::{ANALYSIS_RATE, Stft, hz_to_midi, midi_to_hz, separate};

/// A transcribed note: seconds from the start of the analysed audio.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Note {
    pub start: f32,
    pub end: f32,
    pub pitch: u8,
    pub velocity: u8,
    /// 0..1: how periodic (pitched parts) or how clearly classified (drums) the note was.
    pub confidence: f32,
}

/// Which line to follow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Line {
    /// A lead line in a register range (default C4–C6), from the harmonic part.
    Melody,
    /// 35 – 260 Hz, from the harmonic part low-passed at 250 Hz.
    Bass,
}

/// How a followed line is cleaned up.
#[derive(Debug, Clone, PartialEq)]
pub struct LineOptions {
    /// Lowest and highest MIDI note kept (melody: also the pitch range searched).
    pub low: u8,
    pub high: u8,
    /// Notes below this confidence (0..1) are dropped.
    pub min_confidence: f32,
    /// In-key pitch classes: an off-key note whose pitch is ambiguous moves to the nearest one.
    pub scale: Option<[bool; 12]>,
    /// Low-frequency onset times (seconds): when given, a short note must start near one.
    pub onsets: Option<Vec<f32>>,
    /// Notes shorter than this (seconds) are dropped.
    pub min_secs: f32,
}

impl LineOptions {
    pub fn for_line(which: Line) -> Self {
        match which {
            Line::Melody => Self { low: 60, high: 84, min_confidence: 0.3, scale: None, onsets: None, min_secs: 0.06 },
            // A kick drum's low thump is a short burst of pitch: bass notes must last.
            Line::Bass => Self { low: 23, high: 60, min_confidence: 0.3, scale: None, onsets: None, min_secs: 0.1 },
        }
    }
}

/// The pitch classes of a major or natural minor key on `tonic` (minor also allows the raised 7th).
pub fn scale(tonic: usize, minor: bool) -> [bool; 12] {
    let steps: &[usize] = if minor { &[0, 2, 3, 5, 7, 8, 10, 11] } else { &[0, 2, 4, 5, 7, 9, 11] };
    let mut out = [false; 12];
    for s in steps {
        out[(tonic + s) % 12] = true;
    }
    out
}

/// Fundamental frequency and aperiodicity (0 = perfectly periodic) of one frame.
fn yin(frame: &[f32], sr: f32, min_hz: f32, max_hz: f32) -> Option<(f32, f32)> {
    let max_tau = ((sr / min_hz) as usize).min(frame.len() / 2);
    let min_tau = ((sr / max_hz) as usize).max(2);
    if max_tau <= min_tau + 2 {
        return None;
    }
    let w = frame.len() - max_tau;
    let mut cmnd = vec![1.0f32; max_tau + 1];
    let mut running = 0.0f32;
    for (tau, slot) in cmnd.iter_mut().enumerate().skip(1) {
        let d: f32 = frame[..w].iter().zip(&frame[tau..tau + w]).map(|(a, b)| (a - b) * (a - b)).sum();
        running += d;
        *slot = if running > 0.0 { d * tau as f32 / running } else { 1.0 };
    }
    let mut tau = min_tau;
    let found = loop {
        if tau >= max_tau {
            break None;
        }
        if cmnd[tau] < 0.2 {
            while tau + 1 < max_tau && cmnd[tau + 1] < cmnd[tau] {
                tau += 1;
            }
            break Some(tau);
        }
        tau += 1;
    };
    let tau = found.or_else(|| (min_tau..max_tau).min_by(|a, b| cmnd[*a].total_cmp(&cmnd[*b])))?;
    let (a, b, c) = (cmnd[tau - 1], cmnd[tau], cmnd[tau + 1]);
    let denom = a - 2.0 * b + c;
    let shift = if denom.abs() > 1e-9 { (0.5 * (a - c) / denom).clamp(-1.0, 1.0) } else { 0.0 };
    Some((sr / (tau as f32 + shift), b.clamp(0.0, 1.0)))
}

struct Frame {
    midi: Option<f32>,
    ap: f32,
    rms: f32,
}

/// Follows one line of `x`, a mono signal at [`ANALYSIS_RATE`], with default options.
pub fn line(x: &[f32], which: Line) -> Vec<Note> {
    let harmonic = separate::hpss(x, ANALYSIS_RATE as f32).harmonic;
    let opts = LineOptions::for_line(which);
    let mut t = LineTracker::new(&harmonic, which, &opts);
    t.process(0..t.frames());
    t.finish(&opts)
}

/// Pitch tracking of one line, a range of frames at a time.
pub struct LineTracker {
    sig: Vec<f32>,
    sr: f32,
    size: usize,
    hop: usize,
    lo: f32,
    hi: f32,
    count: usize,
    frames: Vec<Frame>,
}

impl LineTracker {
    /// Prepares `harmonic` (the harmonic part of the signal, at [`ANALYSIS_RATE`]).
    pub fn new(harmonic: &[f32], which: Line, opts: &LineOptions) -> Self {
        let rate = ANALYSIS_RATE as f32;
        let (sig, sr, size, hop, lo, hi) = match which {
            Line::Bass => {
                let low = separate::low_pass(harmonic, 250.0, rate);
                (low.iter().step_by(4).copied().collect::<Vec<f32>>(), rate / 4.0, 256, 32, 35.0, 260.0)
            }
            Line::Melody => {
                let (lo, hi) = (midi_to_hz(f32::from(opts.low) - 0.5), midi_to_hz(f32::from(opts.high) + 0.5).min(rate / 3.0));
                let low = separate::low_pass(harmonic, lo * 0.75, rate);
                let size = ((3.0 * rate / lo) as usize).clamp(256, 1024).next_power_of_two();
                (harmonic.iter().zip(&low).map(|(h, l)| h - l).collect(), rate, size, 128, lo, hi)
            }
        };
        let count = if sig.len() >= size { (sig.len() - size) / hop + 1 } else { 0 };
        Self { sig, sr, size, hop, lo, hi, count, frames: Vec::with_capacity(count) }
    }

    pub fn frames(&self) -> usize {
        self.count
    }

    /// Tracks frames in `range`; ranges must come in order without gaps.
    pub fn process(&mut self, range: std::ops::Range<usize>) {
        for i in range.start..range.end.min(self.count) {
            let f = &self.sig[i * self.hop..i * self.hop + self.size];
            let rms = (f.iter().map(|v| v * v).sum::<f32>() / self.size as f32).sqrt();
            self.frames.push(match yin(f, self.sr, self.lo, self.hi) {
                Some((hz, ap)) => Frame { midi: Some(hz_to_midi(hz)), ap, rms },
                None => Frame { midi: None, ap: 1.0, rms },
            });
        }
    }

    /// The notes, cleaned up as `opts` says.
    pub fn finish(mut self, opts: &LineOptions) -> Vec<Note> {
        let loudest = self.frames.iter().map(|f| f.rms).fold(0.0f32, f32::max);
        let gate = (0.05 * loudest).max(1e-4);
        for f in &mut self.frames {
            if f.ap > 0.25 || f.rms < gate {
                f.midi = None;
            }
        }
        let (hop, sr, size) = (self.hop as f32, self.sr, self.size as f32);
        let notes = segment(&self.frames, |i| i as f32 * hop / sr, size / sr, hop / sr);
        clean(notes, opts)
    }
}

/// A note before clean-up: its fractional pitch and peak level too.
struct Raw {
    note: Note,
    midi: f32,
    peak: f32,
}

/// Drops notes outside the range or confidence, ungated short notes and drum bleed, and moves
/// ambiguous off-key notes onto the scale.
fn clean(notes: Vec<Raw>, o: &LineOptions) -> Vec<Note> {
    let loudest = notes.iter().map(|n| n.peak).fold(0.0f32, f32::max);
    notes
        .into_iter()
        .filter(|r| r.note.confidence >= o.min_confidence && r.peak >= 0.1 * loudest && r.note.end - r.note.start >= o.min_secs)
        .filter(|r| {
            let long = r.note.end - r.note.start >= 0.3;
            long || o.onsets.as_ref().is_none_or(|on| on.iter().any(|t| r.note.start >= t - 0.04 && r.note.start <= t + 0.1))
        })
        .filter_map(|r| {
            let mut n = r.note;
            if let Some(sc) = &o.scale
                && !sc[usize::from(n.pitch) % 12]
            {
                let nearest = [-1i16, 1]
                    .iter()
                    .map(|d| i16::from(n.pitch) + d)
                    .filter(|p| (0..128).contains(p) && sc[(*p as usize) % 12])
                    .min_by(|a, b| (f32::from(*a) - r.midi).abs().total_cmp(&(f32::from(*b) - r.midi).abs()));
                if let Some(p) = nearest
                    && ((f32::from(p) - r.midi).abs() <= 0.8 || n.confidence < 0.6)
                {
                    n.pitch = p as u8;
                }
            }
            (o.low..=o.high).contains(&n.pitch).then_some(n)
        })
        .collect()
}

/// Joins voiced frames of a steady pitch into notes, splitting where the level jumps.
fn segment(frames: &[Frame], at: impl Fn(usize) -> f32, size: f32, hop: f32) -> Vec<Raw> {
    const MIN_FRAMES: usize = 4;
    let mut notes = Vec::new();
    let mut cur: Vec<usize> = Vec::new();
    let close = |cur: &mut Vec<usize>, notes: &mut Vec<Raw>| {
        if cur.len() >= MIN_FRAMES {
            let mut ms: Vec<f32> = cur.iter().filter_map(|i| frames[*i].midi).collect();
            ms.sort_by(f32::total_cmp);
            let midi = ms.get(ms.len() / 2).copied().unwrap_or(60.0);
            let peak = cur.iter().map(|i| frames[*i].rms).fold(0.0f32, f32::max);
            let ap = cur.iter().map(|i| frames[*i].ap).sum::<f32>() / cur.len() as f32;
            let (first, last) = (cur[0], cur[cur.len() - 1]);
            let note = Note {
                start: at(first) + size / 4.0,
                end: at(last) + size * 0.75 + hop / 2.0,
                pitch: midi.round().clamp(0.0, 127.0) as u8,
                velocity: (40.0 + 87.0 * (peak / 0.3).min(1.0)) as u8,
                confidence: (1.0 - ap * 4.0).clamp(0.0, 1.0),
            };
            notes.push(Raw { note, midi, peak });
        }
        cur.clear();
    };
    for (i, f) in frames.iter().enumerate() {
        let Some(m) = f.midi else {
            close(&mut cur, &mut notes);
            continue;
        };
        if !cur.is_empty() {
            let mean = cur.iter().filter_map(|j| frames[*j].midi).sum::<f32>() / cur.len() as f32;
            let before = frames[i.saturating_sub(3)..i].iter().map(|x| x.rms).fold(f32::MAX, f32::min);
            let onset = cur.len() >= MIN_FRAMES && f.rms > 1.6 * before;
            if (m - mean).abs() >= 0.75 || onset {
                close(&mut cur, &mut notes);
            }
        }
        cur.push(i);
    }
    close(&mut cur, &mut notes);
    notes
}

/// Block chords: for each `(start, end, chord)`, the root in octave 3 and the other chord tones
/// just above middle C.
pub fn chord_notes(chords: &[(f32, f32, Chord)]) -> Vec<Note> {
    let mut out = Vec::new();
    for (start, end, c) in chords {
        let root = 48 + c.root as u8;
        out.push(Note { start: *start, end: *end, pitch: root, velocity: 90, confidence: c.score });
        for pc in c.pitch_classes().into_iter().skip(1) {
            out.push(Note { start: *start, end: *end, pitch: 60 + pc as u8, velocity: 80, confidence: c.score });
        }
    }
    out
}

/// General-MIDI-style notes the drum classes are written on.
pub const KICK: u8 = 36;
pub const SNARE: u8 = 38;
pub const CLOSED_HAT: u8 = 42;
pub const OPEN_HAT: u8 = 46;
pub const CRASH: u8 = 49;

/// Energy of one hit in four bands, and of the top band 150 ms later.
#[derive(Debug, Clone, Copy, Default)]
pub struct HitBands {
    pub low: f32,
    pub mid: f32,
    pub noise: f32,
    pub high: f32,
    pub high_later: f32,
}

fn band_energy(mag: &[f32], hz_per_bin: f32, lo: f32, hi: f32) -> f32 {
    mag.iter().enumerate().filter(|(k, _)| (lo..hi).contains(&(*k as f32 * hz_per_bin))).map(|(_, m)| m * m).sum()
}

/// Band energies of the hit at sample `at` of `x` (mono at `sr` Hz).
pub fn hit_bands(x: &[f32], sr: f32, at: usize, stft: &mut Stft) -> HitBands {
    let hz = sr / stft.n as f32;
    let top = (sr / 2.0).min(20_000.0);
    let now = stft.magnitudes(x, at);
    let later = stft.magnitudes(x, at + (0.15 * sr) as usize);
    HitBands {
        low: band_energy(&now, hz, 25.0, 130.0),
        mid: band_energy(&now, hz, 130.0, 500.0),
        noise: band_energy(&now, hz, 1000.0, 5000.0),
        high: band_energy(&now, hz, 11_000.0f32.min(top * 0.6), top),
        high_later: band_energy(&later, hz, 11_000.0f32.min(top * 0.6), top),
    }
}

/// The drum notes of one hit, given the loudest energy of each band over all hits.
pub fn classify(b: &HitBands, max: &HitBands) -> Vec<(u8, f32)> {
    let share = |v: f32, m: f32| if m > 0.0 { v / m } else { 0.0 };
    let mut out = Vec::new();
    let kick = share(b.low, max.low);
    if kick > 0.2 && b.low > b.mid * 0.5 {
        out.push((KICK, kick.min(1.0)));
    }
    let snare = share(b.noise, max.noise);
    if snare > 0.2 {
        out.push((SNARE, snare.min(1.0)));
    }
    let hat = share(b.high, max.high);
    // A hat under a snare's sizzle can be a tenth of the loudest high band, so the bar is low.
    if hat > 0.05 && hat > 0.25 * snare {
        let decay = if b.high > 0.0 { b.high_later / b.high } else { 0.0 };
        let note = if decay < 0.08 {
            CLOSED_HAT
        } else if decay < 0.45 {
            OPEN_HAT
        } else {
            CRASH
        };
        out.push((note, hat.min(1.0)));
    }
    if out.is_empty() {
        let pick = [(KICK, kick), (SNARE, snare.max(share(b.mid, max.mid))), (CLOSED_HAT, hat)];
        if let Some((n, s)) = pick.into_iter().max_by(|a, b| a.1.total_cmp(&b.1)) {
            out.push((n, s.min(1.0)));
        }
    }
    out
}

/// Drum hits of `x` (mono, full rate `sr`), classified into kick, snare, hats and crash.
pub fn drums(x: Vec<f32>, sr: f32) -> Vec<Note> {
    let ch = vec![x];
    let hits = crate::offline::detect_transients(&ch, sr, 0.5);
    drum_notes(ch.first().map_or(&[][..], Vec::as_slice), sr, &hits)
}

/// Classifies the hits at sample positions `hits` of `x` (mono, full rate `sr`).
pub fn drum_notes(x: &[f32], sr: f32, hits: &[usize]) -> Vec<Note> {
    let mut stft = Stft::new(((sr * 0.04) as usize).next_power_of_two(), 1);
    let bands: Vec<HitBands> = hits.iter().map(|h| hit_bands(x, sr, *h, &mut stft)).collect();
    let max = bands.iter().fold(HitBands::default(), |m, b| HitBands {
        low: m.low.max(b.low),
        mid: m.mid.max(b.mid),
        noise: m.noise.max(b.noise),
        high: m.high.max(b.high),
        high_later: m.high_later.max(b.high_later),
    });
    let mut out = Vec::new();
    for (i, (h, b)) in hits.iter().zip(&bands).enumerate() {
        let start = *h as f32 / sr;
        let next = hits.get(i + 1).map_or(f32::MAX, |n| *n as f32 / sr);
        let end = next.min(start + 0.1);
        let peak = x.get(*h..(*h + (0.03 * sr) as usize).min(x.len())).unwrap_or_default().iter().fold(0.0f32, |m, v| m.max(v.abs()));
        let velocity = (40.0 + 87.0 * (peak / 0.8).min(1.0)) as u8;
        for (pitch, confidence) in classify(b, &max) {
            out.push(Note { start, end, pitch, velocity, confidence });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::{ANALYSIS_RATE, midi_to_hz, synth};
    use super::*;

    #[test]
    fn follows_a_sine_melody_and_a_bass_line() {
        let sr = ANALYSIS_RATE as f32;
        let melody = [60u8, 62, 64, 65, 67, 69, 71, 72, 67, 64, 62, 60, 72, 76, 79, 74];
        let mut x = Vec::new();
        for (i, n) in melody.iter().enumerate() {
            synth::mix_at(&mut x, &synth::tone(midi_to_hz(f32::from(*n)), 0.4, sr, 1, 0.4), (i as f32 * 0.5 * sr) as usize);
        }
        let notes = line(&x, Line::Melody);
        let found = score(&melody, 0.5, 0.4, &notes);
        println!("melody: {found}/{} notes within a semitone ({} detected)", melody.len(), notes.len());
        assert!(found * 10 >= melody.len() * 9);
        let bass = [36u8, 43, 41, 38, 40, 45, 43, 36];
        let mut y = Vec::new();
        for (i, n) in bass.iter().enumerate() {
            synth::mix_at(&mut y, &synth::tone(midi_to_hz(f32::from(*n)), 0.8, sr, 6, 0.4), (i as f32 * 1.0 * sr) as usize);
        }
        let notes = line(&y, Line::Bass);
        let found = score(&bass, 1.0, 0.8, &notes);
        println!("bass: {found}/{} notes within a semitone ({} detected)", bass.len(), notes.len());
        assert!(found * 10 >= bass.len() * 9);
    }

    /// Expected notes found: a detected note sounding at the expected note's midpoint, within a semitone.
    pub(crate) fn score(expected: &[u8], step: f32, len: f32, notes: &[Note]) -> usize {
        expected
            .iter()
            .enumerate()
            .filter(|(i, p)| {
                let mid = *i as f32 * step + len / 2.0;
                notes.iter().any(|n| n.start <= mid && n.end >= mid && (i16::from(n.pitch) - i16::from(**p)).abs() <= 1)
            })
            .count()
    }
}
