//! `audio.analyze`: tempo, beats, meter, key, chords, sections and loudness of an audio clip or
//! asset, offline. Reads the clip's audio as it is in the file (no clip gain, fades or effects);
//! changes nothing in the session. The algorithms are in `soundcraft_dsp::analysis`.
use super::preview::{BandAcc, Measurer, base64};
use super::{CommandSpec, always, bad};

use crate::jobs::{Cursor, Done, Prep, Work, lost};
use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_dsp::analysis::{self, ANALYSIS_RATE, harmony, rhythm, structure};
use soundcraft_model::{ClipContent, ClipId, SourceAudio, SourceId};
use std::sync::Arc;

/// Longest audio `audio.analyze` reads, seconds.
pub(crate) const MAX_ANALYZE_SECS: f64 = 300.0;
const MAX_BEATS: usize = 1024;
const MAX_CHORDS: usize = 512;

pub fn specs() -> Vec<CommandSpec> {
    vec![cmd!(
        query "audio.analyze",
        "Analyze Audio",
        [],
        None,
        "{clip: audio clip id | asset: source id from assets.list, startSec?, endSec? (seconds into the clip or asset), chordsPer?: bar|beat (bar), chromagram?: true, sectionsImage?: true} → {source: {clip, asset, startSec, endSec, durationSec, sampleRate}, tempo: {bpm, confidence 0..1, candidates: [{bpm, score 0..1}] (the estimate, half and double time)} | null, beats: {count, times: [s] (first 1024)}, downbeats: {count, times: [s]}, meter: {beatsPerBar: 3|4, confidence 0..1}, key: {tonic, mode: major|minor, confidence 0..1, candidates: [{tonic, mode, score -1..1}] (top 3)}, chords: {per, count, items: [{startSec, endSec, name, root, quality: maj|min|7|maj7|min7|sus4|sus2|dim, confidence 0..1}] (first 512)}, sections: [{startSec, endSec, label (A, B… alike sections share a letter), energyDb (RMS dBFS), bandEnergyDb: {sub, low, lowMid, highMid, high}}], loudness: {peakDbfs, truePeakDbfs, integratedLufs, shortTermMaxLufs, rmsDbfs, clippedSamples, dcOffset, stereoCorrelation, bandEnergyDb}, chromagramPngBase64 (12 pitch classes, C at the bottom, time left to right, ≤512×96), sectionsPngBase64 (sections coloured by label, RMS level -60..0 dBFS as the curve, 512×96)} — every value is an estimate from signal processing (no trained model), best on clear mixed music at A440; times are seconds from startSec. At most 300 s per call. Reads the clip's audio file (not its gain, fades or effects), changes nothing. Runs a slice at a time: the app keeps answering other requests while it works (about a second per minute of audio)",
        always,
        |e, p| crate::jobs::run(e, "audio.analyze", p)
    )]
}

/// The audio an analysis command reads: a clip's span or part of an asset.
pub(crate) struct Region {
    pub audio: Arc<SourceAudio>,
    pub clip: Option<ClipId>,
    pub asset: SourceId,
    pub sr: u32,
    /// First and one-past-last sample in the source.
    pub from: usize,
    pub to: usize,
    pub start_sec: f64,
    /// Where the region starts on the timeline: the clip's position plus `startSec`, or `startSec`
    /// for an asset. Parts and notes made from it are placed here.
    pub at: i64,
    pub name: String,
}

impl Region {
    pub fn channels(&self) -> Vec<&[f32]> {
        self.audio.buffer.channels.iter().map(|c| c.get(self.from..self.to.min(c.len())).unwrap_or_default()).collect()
    }

    pub fn secs(&self) -> f64 {
        (self.to - self.from) as f64 / f64::from(self.sr.max(1))
    }

    pub fn source_json(&self) -> Value {
        json!({"clip": self.clip, "asset": self.asset, "startSec": self.start_sec, "endSec": self.start_sec + self.secs(), "durationSec": self.secs(), "sampleRate": self.sr})
    }
}

fn secs_param(id: &str, p: &Value, k: &str) -> Result<Option<f64>> {
    match p.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_f64().filter(|x| x.is_finite() && *x >= 0.0).map(Some).ok_or_else(|| bad(id, format!("`{k}` must be seconds, 0 or more"))),
    }
}

/// Reads `{clip | asset, startSec?, endSec?}`, refusing more than `max_secs` of audio.
pub(crate) fn region(e: &Engine, id: &str, p: &Value, max_secs: f64) -> Result<Region> {
    let s = e.session();
    let (clip, asset, base, avail, timeline) = match (p.get("clip").and_then(Value::as_u64), p.get("asset").and_then(Value::as_u64)) {
        (Some(c), None) => {
            let (_, clip) = s.find_clip(ClipId(c)).ok_or_else(|| bad(id, "no such clip"))?;
            let ClipContent::Audio { source, offset } = &clip.content else { return Err(bad(id, "not an audio clip")) };
            (Some(clip.id), *source, (*offset).max(0) as u64, clip.length.max(0) as u64, Some(clip.start))
        }
        (None, Some(a)) => {
            let src = s.source(SourceId(a)).ok_or_else(|| bad(id, "no such asset (see assets.list)"))?;
            (None, src.id, 0, src.frames, None)
        }
        _ => return Err(bad(id, "give one of `clip` (an audio clip id) or `asset` (a source id from assets.list)")),
    };
    let source = s.source(asset).ok_or_else(|| bad(id, "no such asset"))?;
    let audio = s.pool.get(asset).cloned().ok_or_else(|| bad(id, format!("the audio of `{}` is not loaded", source.name)))?;
    let sr = source.sample_rate.max(1);
    let start = secs_param(id, p, "startSec")?.unwrap_or(0.0);
    let avail_secs = avail as f64 / f64::from(sr);
    let end = secs_param(id, p, "endSec")?.unwrap_or(avail_secs).min(avail_secs);
    if end <= start {
        return Err(bad(id, format!("nothing to read: startSec {start} is not before endSec {end} (the audio lasts {avail_secs:.2} s)")));
    }
    if end - start > max_secs {
        return Err(bad(id, format!("{:.1} s of audio: this command reads at most {max_secs} s per call; pass startSec/endSec", end - start)));
    }
    let frames = audio.buffer.channels.first().map_or(0, Vec::len) as u64;
    let from = (base + (start * f64::from(sr)) as u64).min(frames);
    let to = (base + (end * f64::from(sr)) as u64).min(frames);
    Ok(Region {
        audio,
        clip,
        asset,
        sr,
        from: from as usize,
        to: to as usize,
        start_sec: start,
        at: timeline.unwrap_or(0) + (start * f64::from(sr)) as i64,
        name: source.name.clone(),
    })
}

/// Rounds seconds to the millisecond for output.
pub(crate) fn ms(t: f32) -> f64 {
    (f64::from(t) * 1000.0).round() / 1000.0
}

/// What the rhythm analysis found: tempo, beat and downbeat times (seconds).
pub(crate) struct Rhythm {
    pub tempo: Option<rhythm::Tempo>,
    pub beats: Vec<f32>,
    pub downbeats: Vec<f32>,
    pub meter: rhythm::Meter,
}

/// Rhythm of `x` (mono at the analysis rate) in one go.
pub(crate) fn rhythm_of(x: &[f32]) -> Rhythm {
    rhythm_from(&rhythm::onsets(x))
}

pub(crate) fn rhythm_from(on: &rhythm::Onsets) -> Rhythm {
    let tempo = rhythm::tempo(on);
    let frames = tempo.as_ref().map(|t| rhythm::beats(on, t.bpm)).unwrap_or_default();
    let meter = rhythm::meter(on, &frames);
    let beats: Vec<f32> = frames.iter().map(|b| on.time(*b)).collect();
    let downbeats = beats.iter().skip(meter.phase).step_by(meter.beats_per_bar.max(1)).copied().collect();
    Rhythm { tempo, beats, downbeats, meter }
}

/// Onset envelope and chroma of the analysis signal, a slice at a time.
pub(crate) struct Features {
    onsets: Option<rhythm::OnsetBuilder>,
    chroma: Option<harmony::ChromaBuilder>,
    cur: Cursor,
    pub on: Option<rhythm::Onsets>,
    pub chroma_done: Option<harmony::Chroma>,
    done: bool,
}

impl Features {
    pub fn new(len: usize, want_chroma: bool) -> Self {
        let b = rhythm::OnsetBuilder::new(len);
        let cur = Cursor::new(b.frames());
        Self { onsets: Some(b), chroma: want_chroma.then(|| harmony::ChromaBuilder::new(len)), cur, on: None, chroma_done: None, done: false }
    }

    /// One slice. True when done (and from then on, even once a caller took the results).
    pub fn step(&mut self, x: &[f32]) -> bool {
        if self.done {
            return true;
        }
        if let Some(b) = &mut self.onsets {
            match self.cur.next(400) {
                Some(r) => b.process(x, r),
                None => {
                    self.on = self.onsets.take().map(rhythm::OnsetBuilder::finish);
                    self.cur = Cursor::new(self.chroma.as_ref().map_or(0, harmony::ChromaBuilder::frames));
                }
            }
            return false;
        }
        if let Some(b) = &mut self.chroma {
            match self.cur.next(150) {
                Some(r) => b.process(x, r),
                None => self.chroma_done = self.chroma.take().map(harmony::ChromaBuilder::finish),
            }
            return false;
        }
        self.done = true;
        true
    }
}

/// Segment boundaries (seconds) covering `0..len`: the given marks, or every `fallback` seconds.
pub(crate) fn spans(marks: &[f32], len: f32, fallback: f32) -> Vec<f32> {
    let mut v: Vec<f32> = if marks.len() >= 2 { marks.to_vec() } else { (0..).map(|i| i as f32 * fallback).take_while(|t| *t < len).collect() };
    if v.first().is_some_and(|f| *f > 0.25) {
        v.insert(0, 0.0);
    }
    if v.last().is_some_and(|l| len - l > 0.25) {
        v.push(len);
    }
    v
}

/// Chords for each span between consecutive `edges`.
pub(crate) fn chords_of(c: &harmony::Chroma, edges: &[f32]) -> Vec<(f32, f32, harmony::Chord)> {
    let loudest = c.energy.iter().copied().fold(0.0f32, f32::max);
    edges
        .windows(2)
        .filter_map(|w| {
            let (m, e) = harmony::mean_chroma(c, w[0], w[1]);
            let frames = ((w[1] - w[0]) * c.fps).max(1.0);
            if e / frames < 0.01 * loudest {
                return None;
            }
            harmony::chord(&m).map(|ch| (w[0], w[1], ch))
        })
        .collect()
}

pub(crate) fn start(e: &Engine, p: &Value) -> Result<Box<dyn Work>> {
    let id = "audio.analyze";
    let per_beat = match super::str_param(p, "chordsPer") {
        None | Some("bar") => false,
        Some("beat") => true,
        Some(other) => return Err(bad(id, format!("`chordsPer` `{other}`: use bar or beat"))),
    };
    let r = region(e, id, p, MAX_ANALYZE_SECS)?;
    let flag = |k: &str| p.get(k).and_then(Value::as_bool).unwrap_or(true);
    let measurer = Measurer::new(r.channels().len(), r.sr);
    let len = r.to - r.from;
    Ok(Box::new(Analyze {
        per_beat,
        chromagram: flag("chromagram"),
        sections_image: flag("sectionsImage"),
        prep: Prep::new(r, true),
        features: None,
        measurer: Some(measurer),
        loudness: None,
        cur: Cursor::new(len),
        result: None,
        bands: Vec::new(),
        chunks: Vec::new(),
    }))
}

/// What `audio.analyze` found before the per-section band energies.
struct Found {
    rh: Rhythm,
    chroma: harmony::Chroma,
    keys: Vec<harmony::Key>,
    chords: Vec<(f32, f32, harmony::Chord)>,
    sections: Vec<structure::Section>,
}

struct Analyze {
    per_beat: bool,
    chromagram: bool,
    sections_image: bool,
    prep: Prep,
    features: Option<Features>,
    measurer: Option<Measurer>,
    loudness: Option<Value>,
    cur: Cursor,
    result: Option<Found>,
    bands: Vec<BandAcc>,
    /// (section, sample range) pieces of the band-energy pass.
    chunks: Vec<(usize, std::ops::Range<usize>)>,
}

impl Work for Analyze {
    fn step(&mut self) -> Result<Option<Done>> {
        let id = "audio.analyze";
        if !self.prep.step() {
            return Ok(None);
        }
        let x = &self.prep.x;
        let features = self.features.get_or_insert_with(|| Features::new(x.len(), true));
        if !features.step(x) {
            return Ok(None);
        }
        if let Some(m) = &mut self.measurer {
            let ch = self.prep.region.channels();
            match self.cur.next(m.block() * 10) {
                Some(r) => m.feed(&ch, r),
                None => self.loudness = self.measurer.take().map(Measurer::finish),
            }
            return Ok(None);
        }
        if self.result.is_none() {
            let on = features.on.as_ref().ok_or_else(|| lost(id))?;
            let chroma = features.chroma_done.take().ok_or_else(|| lost(id))?;
            self.result = Some(found(on, chroma, x, self.prep.region.secs() as f32, self.per_beat));
            let sr = self.prep.region.sr as f32;
            for (i, s) in self.result.iter().flat_map(|f| f.sections.iter()).enumerate() {
                let (a, b) = ((s.start * sr) as usize, ((s.end * sr) as usize).min(self.prep.mono.len()));
                self.bands.push(BandAcc::new(self.prep.region.sr));
                let step = 40 * 4096;
                self.chunks.extend((a..b).step_by(step).map(|c| (i, c..(c + step).min(b))));
            }
            self.chunks.reverse();
            return Ok(None);
        }
        if let Some((i, r)) = self.chunks.pop() {
            if let (Some(acc), Some(part)) = (self.bands.get_mut(i), self.prep.mono.get(r)) {
                acc.feed(part);
            }
            return Ok(None);
        }
        let f = self.result.take().ok_or_else(|| lost(id))?;
        let bands: Vec<Value> = std::mem::take(&mut self.bands).into_iter().map(BandAcc::finish).collect();
        Ok(Some(Done::Value(self.output(f, bands)?)))
    }
}

fn found(on: &rhythm::Onsets, chroma: harmony::Chroma, x: &[f32], len: f32, per_beat: bool) -> Found {
    let rh = rhythm_from(on);
    let (avg, _) = harmony::mean_chroma(&chroma, 0.0, f32::MAX);
    let keys = harmony::keys(&avg);
    let marks = if per_beat { &rh.beats } else { &rh.downbeats };
    let chords = chords_of(&chroma, &spans(marks, len, 2.0));
    let sections = structure::sections(&chroma, x, ANALYSIS_RATE as f32, &spans(&rh.downbeats, len, 4.0));
    Found { rh, chroma, keys, chords, sections }
}

impl Analyze {
    fn output(&mut self, f: Found, bands: Vec<Value>) -> Result<Value> {
        let id = "audio.analyze";
        let r = &self.prep.region;
        let section_json: Vec<Value> = f
            .sections
            .iter()
            .zip(bands)
            .map(|(s, b)| json!({"startSec": ms(s.start), "endSec": ms(s.end), "label": s.label, "energyDb": db(s.energy_db), "bandEnergyDb": b}))
            .collect();
        let rh = &f.rh;
        let mut out = json!({
            "source": r.source_json(),
            "tempo": rh.tempo.as_ref().map(|t| json!({
                "bpm": (f64::from(t.bpm) * 100.0).round() / 100.0,
                "confidence": ms(t.confidence),
                "candidates": t.candidates.iter().map(|(b, s)| json!({"bpm": (f64::from(*b) * 100.0).round() / 100.0, "score": ms(*s)})).collect::<Vec<_>>(),
            })),
            "beats": {"count": rh.beats.len(), "times": rh.beats.iter().take(MAX_BEATS).map(|t| ms(*t)).collect::<Vec<_>>()},
            "downbeats": {"count": rh.downbeats.len(), "times": rh.downbeats.iter().take(MAX_BEATS).map(|t| ms(*t)).collect::<Vec<_>>()},
            "meter": {"beatsPerBar": rh.meter.beats_per_bar, "confidence": ms(rh.meter.confidence)},
            "key": key_json(&f.keys),
            "chords": {
                "per": if self.per_beat { "beat" } else { "bar" },
                "count": f.chords.len(),
                "items": f.chords.iter().take(MAX_CHORDS).map(|(a, b, c)| json!({"startSec": ms(*a), "endSec": ms(*b), "name": c.name(), "root": analysis::PITCH_CLASSES.get(c.root), "quality": c.quality_name(), "confidence": ms(c.score)})).collect::<Vec<_>>(),
            },
            "sections": section_json,
            "loudness": self.loudness.take().unwrap_or(Value::Null),
        });
        if self.chromagram {
            out["chromagramPngBase64"] = json!(base64(&super::analysis_images::chromagram(&f.chroma).map_err(|m| bad(id, m))?));
        }
        if self.sections_image {
            let len = r.secs() as f32;
            out["sectionsPngBase64"] = json!(base64(&super::analysis_images::sections(&f.sections, &self.prep.x, len).map_err(|m| bad(id, m))?));
        }
        Ok(out)
    }
}

fn db(v: f32) -> Value {
    if v.is_finite() && v > -140.0 { json!((f64::from(v) * 10.0).round() / 10.0) } else { Value::Null }
}

fn key_json(keys: &[harmony::Key]) -> Value {
    let Some(best) = keys.first() else { return Value::Null };
    let mode = |k: &harmony::Key| if k.minor { "minor" } else { "major" };
    let margin = keys.get(1).map_or(0.0, |k| best.score - k.score);
    json!({
        "tonic": best.tonic_name(),
        "mode": mode(best),
        "confidence": ms((best.score.max(0.0) * (margin * 5.0).min(1.0)).clamp(0.0, 1.0)),
        "candidates": keys.iter().take(3).map(|k| json!({"tonic": k.tonic_name(), "mode": mode(k), "score": ms(k.score)})).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
pub(crate) mod tests;
