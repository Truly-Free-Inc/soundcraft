//! `audio.analyze`: tempo, beats, meter, key, chords, sections and loudness of an audio clip or
//! asset, offline. Reads the clip's audio as it is in the file (no clip gain, fades or effects);
//! changes nothing in the session. The algorithms are in `soundcraft_dsp::analysis`.
use super::preview::{bands, base64, measure, mono};
use super::{CommandSpec, always, bad};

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
        "{clip: audio clip id | asset: source id from assets.list, startSec?, endSec? (seconds into the clip or asset), chordsPer?: bar|beat (bar), chromagram?: true, sectionsImage?: true} → {source: {clip, asset, startSec, endSec, durationSec, sampleRate}, tempo: {bpm, confidence 0..1, candidates: [{bpm, score 0..1}] (the estimate, half and double time)} | null, beats: {count, times: [s] (first 1024)}, downbeats: {count, times: [s]}, meter: {beatsPerBar: 3|4, confidence 0..1}, key: {tonic, mode: major|minor, confidence 0..1, candidates: [{tonic, mode, score -1..1}] (top 3)}, chords: {per, count, items: [{startSec, endSec, name, root, quality: maj|min|7|maj7|min7|sus4|sus2|dim, confidence 0..1}] (first 512)}, sections: [{startSec, endSec, label (A, B… alike sections share a letter), energyDb (RMS dBFS), bandEnergyDb: {sub, low, lowMid, highMid, high}}], loudness: {peakDbfs, truePeakDbfs, integratedLufs, shortTermMaxLufs, rmsDbfs, clippedSamples, dcOffset, stereoCorrelation, bandEnergyDb}, chromagramPngBase64 (12 pitch classes, C at the bottom, time left to right, ≤512×96), sectionsPngBase64 (sections coloured by label, RMS level -60..0 dBFS as the curve, 512×96)} — every value is an estimate from signal processing (no trained model), best on clear mixed music at A440; times are seconds from startSec. At most 300 s per call. Reads the clip's audio file (not its gain, fades or effects), changes nothing, and keeps the page busy while it runs (about a second per minute of audio)",
        always,
        analyze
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
    /// Timeline position of the region's start, when it comes from a clip.
    pub at: Option<i64>,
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
        at: timeline.map(|t| t + (start * f64::from(sr)) as i64),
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

pub(crate) fn rhythm_of(x: &[f32]) -> Rhythm {
    let on = rhythm::onsets(x);
    let tempo = rhythm::tempo(&on);
    let frames = tempo.as_ref().map(|t| rhythm::beats(&on, t.bpm)).unwrap_or_default();
    let meter = rhythm::meter(&on, &frames);
    let beats: Vec<f32> = frames.iter().map(|b| on.time(*b)).collect();
    let downbeats = beats.iter().skip(meter.phase).step_by(meter.beats_per_bar.max(1)).copied().collect();
    Rhythm { tempo, beats, downbeats, meter }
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

fn analyze(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "audio.analyze";
    let r = region(e, id, p, MAX_ANALYZE_SECS)?;
    let ch = r.channels();
    let full = mono(&ch);
    let x = soundcraft_dsp::offline::resample(std::slice::from_ref(&full), r.sr, ANALYSIS_RATE).into_iter().next().unwrap_or_default();
    let len = r.secs() as f32;
    let rh = rhythm_of(&x);
    let chroma = harmony::chroma(&x);
    let (avg, _) = harmony::mean_chroma(&chroma, 0.0, f32::MAX);
    let keys = harmony::keys(&avg);
    let per_beat = match super::str_param(p, "chordsPer") {
        None | Some("bar") => false,
        Some("beat") => true,
        Some(other) => return Err(bad(id, format!("`chordsPer` `{other}`: use bar or beat"))),
    };
    let marks = if per_beat { &rh.beats } else { &rh.downbeats };
    let chords = chords_of(&chroma, &spans(marks, len, 2.0));
    let bar_edges = spans(&rh.downbeats, len, 4.0);
    let sections = structure::sections(&chroma, &x, ANALYSIS_RATE as f32, &bar_edges);
    let section_json: Vec<Value> = sections
        .iter()
        .map(|s| {
            let (a, b) = ((s.start * r.sr as f32) as usize, ((s.end * r.sr as f32) as usize).min(full.len()));
            json!({"startSec": ms(s.start), "endSec": ms(s.end), "label": s.label, "energyDb": db(s.energy_db), "bandEnergyDb": bands(full.get(a..b).unwrap_or_default(), r.sr)})
        })
        .collect();
    let flag = |k: &str| p.get(k).and_then(Value::as_bool).unwrap_or(true);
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
        "key": key_json(&keys),
        "chords": {
            "per": if per_beat { "beat" } else { "bar" },
            "count": chords.len(),
            "items": chords.iter().take(MAX_CHORDS).map(|(a, b, c)| json!({"startSec": ms(*a), "endSec": ms(*b), "name": c.name(), "root": analysis::PITCH_CLASSES.get(c.root), "quality": c.quality_name(), "confidence": ms(c.score)})).collect::<Vec<_>>(),
        },
        "sections": section_json,
        "loudness": measure(&ch, r.sr),
    });
    if flag("chromagram") {
        out["chromagramPngBase64"] = json!(base64(&super::analysis_images::chromagram(&chroma).map_err(|m| bad(id, m))?));
    }
    if flag("sectionsImage") {
        out["sectionsPngBase64"] = json!(base64(&super::analysis_images::sections(&sections, &x, len).map_err(|m| bad(id, m))?));
    }
    Ok(out)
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
