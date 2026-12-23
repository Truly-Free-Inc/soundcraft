//! `audio.transcribe`: notes from an audio clip or asset, optionally written as a MIDI clip. Runs
//! as a job (`crate::jobs`); the algorithms are in `soundcraft_dsp::analysis`.
use super::audio_analysis::{Features, Region, Rhythm, chords_of, ms, region, rhythm_from, spans};
use super::{CommandSpec, always, bad, str_param, track_param};

use crate::jobs::{Cursor, Done, HpssRun, Prep, Work, lost};
use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_dsp::analysis::{ANALYSIS_RATE, harmony, transcribe};
use soundcraft_midi::{Note, Sequence};
use soundcraft_model::{Clip, TrackId};
use soundcraft_time::{SampleRate, TICKS_PER_QUARTER, TempoMap, TimeFormat};

const MAX_TRANSCRIBE_SECS: f64 = 180.0;
const MAX_NOTES_SHOWN: usize = 2000;

pub fn specs() -> Vec<CommandSpec> {
    vec![cmd!(
        "audio.transcribe",
        "Transcribe Audio",
        [],
        None,
        "{clip: audio clip id | asset: source id, startSec?, endSec?, part: melody|bass|chords|drums, range?: [low, high] (MIDI notes kept; melody 60..84 = C4–C6, bass 23..60), minConfidence?: 0..1 (0.3), scaleSnap?: bool (bass true, melody false: an off-key note whose pitch is ambiguous moves onto the detected key's scale), quantize?: off|1/4|1/8|1/16|1/32|1/8t|1/16t (off), chordsPer?: bar|beat (bar), createClip?: {track: MIDI or instrument track id or name, startBar?: bar number}} → {part, source, tempo: {bpm, source: detected|session}, key?, count, notes: [{pitch (MIDI), startSec, endSec, start_ticks, length_ticks, velocity 1..127, confidence 0..1}] (first 2000), clip?} — melody: one line at a time in `range`, from the harmonic part; bass: one line, 35–260 Hz, short notes only where a low onset starts them, drum bleed dropped; chords: block chords from chroma (root in octave 3, other tones above middle C); drums: hits classed as kick 36, snare 38, closed hat 42, open hat 46 or crash 49 by band energy (toms and claps are not told apart; a snare's sizzle can read as a hat). Ticks are 960 per quarter note from the start of the audio read: with createClip they follow the session's tempo map from where the clip is written (the audio's own timeline position, or startBar), and the MIDI clip is written there in one undo step; without it they follow the detected tempo. Quantize only lines up with bars once the session tempo matches the audio. Estimates from signal processing (no trained model); at most 180 s per call; runs a slice at a time, so the app keeps answering other requests",
        always,
        |e, p| crate::jobs::run(e, "audio.transcribe", p)
    )]
}

fn grid(id: &str, p: &Value) -> Result<Option<i64>> {
    let q = TICKS_PER_QUARTER;
    Ok(match str_param(p, "quantize") {
        None | Some("off") => None,
        Some("1/4") => Some(q),
        Some("1/8") => Some(q / 2),
        Some("1/16") => Some(q / 4),
        Some("1/32") => Some(q / 8),
        Some("1/8t") => Some(q / 3),
        Some("1/16t") => Some(q / 6),
        Some(other) => return Err(bad(id, format!("`quantize` `{other}`: use off, 1/4, 1/8, 1/16, 1/32, 1/8t or 1/16t"))),
    })
}

/// Where a transcription is written: a MIDI or instrument track and the timeline sample it starts at.
fn target(e: &Engine, id: &str, create: &Value, r: &Region) -> Result<(TrackId, i64)> {
    let s = e.session();
    let t = track_param(e, id, create, "track")?.ok_or_else(|| bad(id, "`createClip.track` required"))?;
    if !s.track(t).is_some_and(|x| x.kind.is_midi()) {
        return Err(bad(id, "`createClip.track` must be a MIDI or instrument track"));
    }
    let bar = create.get("startBar").and_then(Value::as_i64);
    let at = match bar {
        Some(b) => s.parse_position(&format!("{}|1|000", b.max(1)), TimeFormat::BarsBeats).map_err(|err| bad(id, format!("bar {b}: {err}")))?,
        None => r.at,
    };
    Ok((t, at.max(0)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Melody,
    Bass,
    Chords,
    Drums,
}

fn options(id: &str, p: &Value, which: transcribe::Line) -> Result<transcribe::LineOptions> {
    let mut o = transcribe::LineOptions::for_line(which);
    if let Some(v) = p.get("range").filter(|v| !v.is_null()) {
        let pair = v.as_array().filter(|a| a.len() == 2).map(|a| (a[0].as_u64(), a[1].as_u64()));
        match pair {
            Some((Some(lo), Some(hi))) if lo <= hi && hi <= 127 => (o.low, o.high) = (lo as u8, hi as u8),
            _ => return Err(bad(id, "`range` must be [low, high] MIDI notes, 0..127, low first")),
        }
    }
    if let Some(v) = p.get("minConfidence").filter(|v| !v.is_null()) {
        o.min_confidence = v.as_f64().filter(|c| (0.0..=1.0).contains(c)).ok_or_else(|| bad(id, "`minConfidence` must be 0..1"))? as f32;
    }
    Ok(o)
}

pub(crate) fn start(e: &Engine, p: &Value) -> Result<Box<dyn Work>> {
    let id = "audio.transcribe";
    let part = match str_param(p, "part") {
        Some("melody") => Part::Melody,
        Some("bass") => Part::Bass,
        Some("chords") => Part::Chords,
        Some("drums") => Part::Drums,
        Some(other) => return Err(bad(id, format!("`part` `{other}`: use melody, bass, chords or drums"))),
        None => return Err(bad(id, "`part` required: melody, bass, chords or drums")),
    };
    let q = grid(id, p)?;
    let line = match part {
        Part::Bass => transcribe::Line::Bass,
        _ => transcribe::Line::Melody,
    };
    let opts = options(id, p, line)?;
    let snap = p.get("scaleSnap").and_then(Value::as_bool).unwrap_or(part == Part::Bass);
    let per_beat = match str_param(p, "chordsPer") {
        None | Some("bar") => false,
        Some("beat") => true,
        Some(other) => return Err(bad(id, format!("`chordsPer` `{other}`: use bar or beat"))),
    };
    let r = region(e, id, p, MAX_TRANSCRIBE_SECS)?;
    let create = p.get("createClip").filter(|v| !v.is_null());
    let dest = create.map(|c| target(e, id, c, &r)).transpose()?;
    let s = e.session();
    Ok(Box::new(Transcribe {
        part,
        q,
        opts,
        snap,
        per_beat,
        dest,
        map: s.tempo.clone(),
        sr: s.sample_rate,
        prep: Prep::new(r, true),
        features: None,
        rh: None,
        hpss: None,
        tracker: None,
        cur: Cursor::default(),
        hits: Vec::new(),
        windows: None,
        key: None,
        notes: None,
    }))
}

struct Transcribe {
    part: Part,
    q: Option<i64>,
    opts: transcribe::LineOptions,
    snap: bool,
    per_beat: bool,
    dest: Option<(TrackId, i64)>,
    map: TempoMap,
    sr: SampleRate,
    prep: Prep,
    features: Option<Features>,
    rh: Option<Rhythm>,
    hpss: Option<HpssRun>,
    tracker: Option<transcribe::LineTracker>,
    cur: Cursor,
    hits: Vec<usize>,
    windows: Option<Cursor>,
    key: Option<String>,
    notes: Option<Vec<transcribe::Note>>,
}

/// Low-band onset times (seconds): local peaks of the low onset strength.
fn low_onsets(on: &soundcraft_dsp::analysis::rhythm::Onsets) -> Vec<f32> {
    let low = &on.low;
    (0..low.len())
        .filter(|i| {
            let v = low[*i];
            v > 1.0 && low[i.saturating_sub(3)..(i + 4).min(low.len())].iter().all(|w| *w <= v)
        })
        .map(|i| on.time(i as f32))
        .collect()
}

impl Work for Transcribe {
    fn step(&mut self) -> Result<Option<Done>> {
        let id = "audio.transcribe";
        if !self.prep.step() {
            return Ok(None);
        }
        let x = &self.prep.x;
        let want_chroma = self.part != Part::Drums;
        let features = self.features.get_or_insert_with(|| Features::new(x.len(), want_chroma));
        if !features.step(x) {
            return Ok(None);
        }
        if self.rh.is_none() {
            let on = features.on.as_ref().ok_or_else(|| lost(id))?;
            self.rh = Some(rhythm_from(on));
            if self.part == Part::Bass {
                self.opts.onsets = Some(low_onsets(on));
            }
            if self.snap
                && let Some(c) = &features.chroma_done
            {
                let (avg, _) = harmony::mean_chroma(c, 0.0, f32::MAX);
                if let Some(k) = harmony::keys(&avg).first() {
                    self.opts.scale = Some(transcribe::scale(k.tonic, k.minor));
                    self.key = Some(format!("{} {}", k.tonic_name(), if k.minor { "minor" } else { "major" }));
                }
            }
            return Ok(None);
        }
        if self.notes.is_none() {
            let done = match self.part {
                Part::Melody | Part::Bass => self.line_step(),
                Part::Chords => {
                    let rh = self.rh.as_ref().ok_or_else(|| lost(id))?;
                    let chroma = features.chroma_done.as_ref().ok_or_else(|| lost(id))?;
                    let marks = if self.per_beat { &rh.beats } else { &rh.downbeats };
                    Some(transcribe::chord_notes(&chords_of(chroma, &spans(marks, self.prep.region.secs() as f32, 2.0))))
                }
                Part::Drums => self.drum_step(),
            };
            self.notes = done;
            return Ok(None);
        }
        let notes = self.notes.take().ok_or_else(|| lost(id))?;
        Ok(Some(self.output(notes)))
    }
}

impl Transcribe {
    /// One slice of melody or bass tracking; the notes once done.
    fn line_step(&mut self) -> Option<Vec<transcribe::Note>> {
        let x = &self.prep.x;
        if let Some(t) = &mut self.tracker {
            return match self.cur.next(800) {
                Some(r) => {
                    t.process(r);
                    None
                }
                None => self.tracker.take().map(|t| t.finish(&self.opts)),
            };
        }
        let run = self.hpss.get_or_insert_with(|| HpssRun::new(x.len(), ANALYSIS_RATE as f32));
        if run.step(x) {
            let parts = self.hpss.take().map(|h| h.hpss.finish())?;
            let which = if self.part == Part::Bass { transcribe::Line::Bass } else { transcribe::Line::Melody };
            let t = transcribe::LineTracker::new(&parts.harmonic, which, &self.opts);
            self.cur = Cursor::new(t.frames());
            self.tracker = Some(t);
        }
        None
    }

    /// One slice of drum-hit detection (5 s windows); the notes once done.
    fn drum_step(&mut self) -> Option<Vec<transcribe::Note>> {
        let sr = self.prep.region.sr as usize;
        let m = &self.prep.mono;
        let window = (sr * 5).max(1);
        let cur = self.windows.get_or_insert_with(|| Cursor::new(m.len().div_ceil(window)));
        match cur.next(1) {
            Some(r) => {
                let core = r.start * window..(r.end * window).min(m.len());
                let pad = sr / 4;
                let from = core.start.saturating_sub(pad);
                let slice = m.get(from..(core.end + pad).min(m.len())).unwrap_or_default().to_vec();
                let found = soundcraft_dsp::offline::detect_transients(&[slice], sr as f32, 0.5);
                self.hits.extend(found.into_iter().map(|h| h + from).filter(|h| core.contains(h)));
                None
            }
            None => Some(transcribe::drum_notes(m, sr as f32, &self.hits)),
        }
    }

    fn output(&self, notes: Vec<transcribe::Note>) -> Done {
        let r = &self.prep.region;
        let (sr, map) = (self.sr, &self.map);
        let (to_ticks, tempo): (Box<dyn Fn(f32) -> i64>, Value) = match (self.dest, self.rh.as_ref().and_then(|rh| rh.tempo.as_ref())) {
            (Some((_, at)), _) => {
                let base = map.samples_to_ticks(at, sr);
                let m = map.clone();
                (
                    Box::new(move |t| m.samples_to_ticks(at + sr.samples(f64::from(t)), sr) - base),
                    json!({"bpm": map.tempo_at_tick(base), "source": "session"}),
                )
            }
            (None, Some(t)) => {
                let bpm = t.bpm;
                (
                    Box::new(move |s| (f64::from(s) * f64::from(bpm) / 60.0 * TICKS_PER_QUARTER as f64).round() as i64),
                    json!({"bpm": bpm, "source": "detected"}),
                )
            }
            (None, None) => {
                let m = map.clone();
                (Box::new(move |t| m.samples_to_ticks(sr.samples(f64::from(t)), sr)), json!({"bpm": map.tempo_at_tick(0), "source": "session"}))
            }
        };
        let placed: Vec<(transcribe::Note, i64, i64)> = notes
            .iter()
            .map(|n| {
                let (mut a, mut b) = (to_ticks(n.start), to_ticks(n.end));
                if let Some(g) = self.q {
                    a = (a as f64 / g as f64).round() as i64 * g;
                    b = ((b as f64 / g as f64).round() as i64 * g).max(a + g);
                }
                (*n, a.max(0), (b - a).max(1))
            })
            .collect();
        let shown: Vec<Value> = placed
            .iter()
            .take(MAX_NOTES_SHOWN)
            .map(|(n, a, l)| json!({"pitch": n.pitch, "startSec": ms(n.start), "endSec": ms(n.end), "start_ticks": a, "length_ticks": l, "velocity": n.velocity, "confidence": ms(n.confidence)}))
            .collect();
        let part = match self.part {
            Part::Melody => "melody",
            Part::Bass => "bass",
            Part::Chords => "chords",
            Part::Drums => "drums",
        };
        let mut out = json!({"part": part, "source": r.source_json(), "tempo": tempo, "count": placed.len(), "notes": shown});
        if let Some(k) = &self.key {
            out["scaleSnap"] = json!({"key": k});
        }
        let Some((t, at)) = self.dest else { return Done::Value(out) };
        let mut seq = Sequence::default();
        for (n, a, l) in &placed {
            seq.notes.push(Note {
                pitch: n.pitch.min(127),
                velocity: n.velocity.clamp(1, 127),
                release_velocity: 64,
                channel: 0,
                start: *a,
                length: *l,
            });
        }
        seq.sort();
        let len = sr.samples(r.secs()).max(1);
        let name = format!("{} {part}", r.name);
        Done::Apply(Box::new(move |e: &mut Engine| {
            let id = "audio.transcribe";
            if !e.session().track(t).is_some_and(|x| x.kind.is_midi()) {
                return Err(bad(id, "the createClip track is gone or no longer a MIDI or instrument track"));
            }
            let s = e.session_mut();
            let cid = s.new_clip_id();
            crate::edit::place_clip(s, t, Clip::midi(cid, name, at, len, seq));
            out["clip"] = json!(cid);
            Ok(out)
        }))
    }
}

#[cfg(test)]
mod tests;
