//! `audio.transcribe` (notes from an audio clip or asset, optionally written as a MIDI clip) and
//! `audio.separate` (harmonic, percussive and bass parts as new muted tracks). Offline; the
//! algorithms are in `soundcraft_dsp::analysis`.
use super::audio_analysis::{Region, chords_of, ms, region, rhythm_of, spans};
use super::preview::mono;
use super::{CommandSpec, always, bad, str_param, track_param};

use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_dsp::analysis::{ANALYSIS_RATE, harmony, separate, transcribe};
use soundcraft_midi::{Note, Sequence};
use soundcraft_model::{ChannelFormat, Clip, FileFormat, TrackKind};
use soundcraft_time::{TICKS_PER_QUARTER, TimeFormat};

const MAX_TRANSCRIBE_SECS: f64 = 180.0;
const MAX_SEPARATE_SECS: f64 = 60.0;
/// Working memory `audio.separate` may use per channel.
const MAX_SEPARATE_BYTES: u64 = 512 << 20;
const MAX_NOTES_SHOWN: usize = 2000;
const PARTS: [&str; 4] = ["percussive", "harmonic", "bass", "rest"];

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            "audio.transcribe",
            "Transcribe Audio",
            [],
            None,
            "{clip: audio clip id | asset: source id, startSec?, endSec?, part: melody|bass|chords|drums, quantize?: off|1/4|1/8|1/16|1/32|1/8t|1/16t (off), chordsPer?: bar|beat (bar), createClip?: {track: MIDI or instrument track id or name, startBar?: bar number}} → {part, source, tempo: {bpm, source: detected|session}, count, notes: [{pitch (MIDI), startSec, endSec, start_ticks, length_ticks, velocity 1..127, confidence 0..1}] (first 2000), clip?} — melody: one line at a time, 150 Hz–1.6 kHz, from the harmonic part; bass: one line, 35–260 Hz; chords: block chords from chroma (root in octave 3, other tones above middle C); drums: hits classed as kick 36, snare 38, closed hat 42, open hat 46 or crash 49 by band energy (toms and claps are not told apart). Ticks are 960 per quarter note from the start of the audio read: with createClip they follow the session's tempo map from where the clip is written (the audio clip's own position, or startBar), and the MIDI clip is written there in one undo step; without it they follow the detected tempo. Quantize only lines up with bars once the session tempo matches the audio. Estimates from signal processing (no trained model); at most 180 s per call; keeps the page busy while it runs",
            always,
            transcribe_cmd
        ),
        cmd!(
            "audio.separate",
            "Separate Audio Parts",
            [],
            None,
            "{clip | asset, startSec?, endSec?, parts?: [percussive, harmonic, bass, rest] (all)} → {parts: [{part, track, clip, asset}], durationSec} — a rough split by median filtering, NOT neural stem separation: there is no vocals stem, and hits and tones bleed into each other. percussive + harmonic = the original; bass (the harmonic part below 200 Hz) + rest = harmonic. Each part becomes a new audio file and a clip on a new muted audio track, at the clip's position (assets at the session start), all in one undo step. At most 60 s per call; keeps the page busy while it runs",
            always,
            separate_cmd
        ),
    ]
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

fn notes_of(
    id: &str,
    p: &Value,
    part: &str,
    r: &Region,
    full: Vec<f32>,
    x: &[f32],
    rh: &super::audio_analysis::Rhythm,
) -> Result<Vec<transcribe::Note>> {
    Ok(match part {
        "melody" => transcribe::line(x, transcribe::Line::Melody),
        "bass" => transcribe::line(x, transcribe::Line::Bass),
        "chords" => {
            let chroma = harmony::chroma(x);
            let marks = match str_param(p, "chordsPer") {
                None | Some("bar") => &rh.downbeats,
                Some("beat") => &rh.beats,
                Some(other) => return Err(bad(id, format!("`chordsPer` `{other}`: use bar or beat"))),
            };
            transcribe::chord_notes(&chords_of(&chroma, &spans(marks, r.secs() as f32, 2.0)))
        }
        "drums" => transcribe::drums(full, r.sr as f32),
        other => return Err(bad(id, format!("`part` `{other}`: use melody, bass, chords or drums"))),
    })
}

/// Where a transcription is written: a MIDI or instrument track and the timeline sample it starts at.
fn target(e: &Engine, id: &str, create: &Value, r: &Region) -> Result<(soundcraft_model::TrackId, i64)> {
    let s = e.session();
    let t = track_param(e, id, create, "track")?.ok_or_else(|| bad(id, "`createClip.track` required"))?;
    if !s.track(t).is_some_and(|x| x.kind.is_midi()) {
        return Err(bad(id, "`createClip.track` must be a MIDI or instrument track"));
    }
    let bar = create.get("startBar").and_then(Value::as_i64);
    let at = match (bar, r.at) {
        (Some(b), _) => s.parse_position(&format!("{}|1|000", b.max(1)), TimeFormat::BarsBeats).map_err(|err| bad(id, format!("bar {b}: {err}")))?,
        (None, Some(at)) => at,
        (None, None) => 0,
    };
    Ok((t, at.max(0)))
}

fn transcribe_cmd(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "audio.transcribe";
    let part = str_param(p, "part").ok_or_else(|| bad(id, "`part` required: melody, bass, chords or drums"))?.to_string();
    let q = grid(id, p)?;
    let r = region(e, id, p, MAX_TRANSCRIBE_SECS)?;
    let full = mono(&r.channels());
    let x = soundcraft_dsp::offline::resample(std::slice::from_ref(&full), r.sr, ANALYSIS_RATE).into_iter().next().unwrap_or_default();
    let rh = rhythm_of(&x);
    let notes = notes_of(id, p, &part, &r, full, &x, &rh)?;
    let create = p.get("createClip").filter(|v| !v.is_null());
    let dest = create.map(|c| target(e, id, c, &r)).transpose()?;
    let s = e.session();
    let sr = s.sample_rate;
    let (to_ticks, tempo): (Box<dyn Fn(f32) -> i64>, Value) = match (dest, rh.tempo.as_ref()) {
        (Some((_, at)), _) => {
            let base = s.tempo.samples_to_ticks(at, sr);
            let map = s.tempo.clone();
            let bpm = map.tempo_at_tick(base);
            (Box::new(move |t| map.samples_to_ticks(at + sr.samples(f64::from(t)), sr) - base), json!({"bpm": bpm, "source": "session"}))
        }
        (None, Some(t)) => {
            let bpm = t.bpm;
            (
                Box::new(move |s| (f64::from(s) * f64::from(bpm) / 60.0 * TICKS_PER_QUARTER as f64).round() as i64),
                json!({"bpm": bpm, "source": "detected"}),
            )
        }
        (None, None) => {
            let map = s.tempo.clone();
            let bpm = map.tempo_at_tick(0);
            (Box::new(move |t| map.samples_to_ticks(sr.samples(f64::from(t)), sr)), json!({"bpm": bpm, "source": "session"}))
        }
    };
    let placed: Vec<(transcribe::Note, i64, i64)> = notes
        .iter()
        .map(|n| {
            let (mut a, mut b) = (to_ticks(n.start), to_ticks(n.end));
            if let Some(g) = q {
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
    let mut out = json!({"part": part, "source": r.source_json(), "tempo": tempo, "count": placed.len(), "notes": shown});
    if let Some((t, at)) = dest {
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
        let s = e.session_mut();
        let cid = s.new_clip_id();
        crate::edit::place_clip(s, t, Clip::midi(cid, format!("{} {part}", r.name), at, len, seq));
        out["clip"] = json!(cid);
    }
    Ok(out)
}

fn separate_cmd(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "audio.separate";
    let wanted: Vec<&str> = match p.get("parts").filter(|v| !v.is_null()) {
        None => PARTS.to_vec(),
        Some(v) => {
            let arr = v.as_array().ok_or_else(|| bad(id, "`parts` must be an array"))?;
            let mut out = Vec::new();
            for x in arr {
                let name = x
                    .as_str()
                    .and_then(|n| PARTS.iter().find(|p| **p == n))
                    .ok_or_else(|| bad(id, format!("unknown part {x}: use percussive, harmonic, bass or rest")))?;
                if !out.contains(name) {
                    out.push(*name);
                }
            }
            out
        }
    };
    if wanted.is_empty() {
        return Err(bad(id, "`parts` names no part"));
    }
    let r = region(e, id, p, MAX_SEPARATE_SECS)?;
    if separate::working_bytes(r.to - r.from, r.sr as f32) > MAX_SEPARATE_BYTES {
        return Err(bad(id, "too much audio to separate at this sample rate: pass a shorter startSec/endSec"));
    }
    let mut parts: Vec<Vec<Vec<f32>>> = vec![Vec::new(); PARTS.len()];
    for c in r.channels() {
        let hp = separate::hpss(c, r.sr as f32);
        let bass = separate::low_pass(&hp.harmonic, separate::BASS_HZ, r.sr as f32);
        let rest: Vec<f32> = hp.harmonic.iter().zip(&bass).map(|(h, b)| h - b).collect();
        for (slot, part) in parts.iter_mut().zip([hp.percussive, hp.harmonic, bass, rest]) {
            slot.push(part);
        }
    }
    let frames = (r.to - r.from) as i64;
    let at = r.at.unwrap_or(0);
    let s = e.session_mut();
    let mut made = Vec::new();
    for (name, channels) in PARTS.iter().zip(parts) {
        if !wanted.contains(name) {
            continue;
        }
        let label = format!("{} {name}", r.name);
        let nch = channels.len();
        let src = crate::io::add_source(s, &label, craft_audio::AudioBuffer { sample_rate: r.sr, channels }, None, FileFormat::Wav);
        let t = s.add_track(TrackKind::Audio, ChannelFormat::for_channels(nch), Some(&label));
        if let Some(tr) = s.track_mut(t) {
            tr.mixer.mute = true;
        }
        let cid = s.new_clip_id();
        crate::edit::place_clip(s, t, Clip::audio(cid, label, src, 0, at, frames));
        made.push(json!({"part": name, "track": t, "clip": cid, "asset": src}));
    }
    Ok(json!({"parts": made, "durationSec": r.secs()}))
}

#[cfg(test)]
mod tests;
