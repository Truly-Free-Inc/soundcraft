//! Wavetables for the built-in Wavetable Synth: `wavetable.list`, `wavetable.set`, and two ways to
//! make a table: `wavetable.capture` cuts single cycles out of audio in the session (a reference
//! track, a separated stem), `wavetable.from_harmonics` builds one from harmonic amplitudes.
//! A made table is a mono session source named `Wavetable …` holding the frames already built
//! into band-limited mip levels, so it saves, reopens and undoes like any audio, and the synth
//! reads it without work on the audio thread. A track plays one made table at a time: it is
//! the instrument's sample, and either oscillator selects it as `Captured`.
use super::audio_analysis::region;
use super::preview::base64;
use super::{CommandSpec, always, bad, has_tracks, str_param, tracks_required};

use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_dsp::plugins::wavetable::capture::{Method, Options, capture};
use soundcraft_dsp::plugins::wavetable::table::{FRAME_SAMPLES, MAX_FRAMES, MAX_HARMONIC, Spectrum, TableRef, from_amplitudes, normalize, pack};
use soundcraft_dsp::plugins::wavetable::{CAPTURED, TABLES, builtin};
use soundcraft_model::{Insert, SourceId, TrackId, TrackKind};

#[cfg(test)]
mod tests;

const SYNTH: &str = "wavetable_synth";
/// Name prefix of sources that hold a made table.
const PREFIX: &str = "Wavetable ";
/// Longest audio `wavetable.capture` reads, seconds.
const MAX_CAPTURE_SECS: f64 = 60.0;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            query "wavetable.list",
            "List Wavetables",
            [],
            None,
            "{} → {factory: [{id, name, frames, choice}], made: [{id: \"asset:N\", asset, name, frames}], capturedChoice: 6} — tables the Wavetable Synth (wavetable_synth) plays. A table is up to 256 frames, each one cycle of 2048 samples with harmonics up to 512, played band-limited (no aliasing). choice: the value of osc1_table/osc2_table that selects a factory table (6 = Captured: the track's made table). Pick one with wavetable.set; make one with wavetable.capture or wavetable.from_harmonics. Modulation (mod1..4_source/target/amount in instrument.params): sources Env 2, Env 3 (0..1), LFO 1, LFO 2 (-1..1), Velocity (0..1); at amount 100% Position sweeps the whole table, Pitch moves an octave, Cutoff six octaves, Level doubles",
            always,
            list
        ),
        cmd!(
            "wavetable.set",
            "Set Wavetable",
            [],
            None,
            "{track?, osc?: 1|2 (1), table: factory id (basic, classic, saws, formant, digital, pwm) | \"asset:N\" | N (a made table's asset id), position?: 0..100 (% through the table's frames)} → {track, osc, table, frames, choice, choiceName, position, sharedWith?} — an instrument track's oscillator plays the table; the track's instrument becomes the Wavetable Synth (defaults) if it is not already. A track holds one made table: setting a made table on one oscillator also changes it for the other oscillator if that one plays Captured (sharedWith names it). One undo step",
            has_tracks,
            set
        ),
        cmd!(
            "wavetable.capture",
            "Capture Wavetable From Audio",
            [],
            None,
            "{clip: audio clip id | asset: source id from assets.list, startSec?, endSec? (seconds into the clip or asset; at most 60 s), frames: 1..256, method?: cycle|spread (spread), fundamental?: note name (A2, C#4, Eb3) | Hz (number or \"220Hz\") — found by pitch detection when left out, normalize?: true (each frame to peak 1), name?, track?, osc?: 1|2} → {table: \"asset:N\", asset, name, frames, fundamentalHz (median), frameHz: {min, max}, framesAtSec: [s from startSec], source: {clip, asset, startSec, endSec, durationSec, sampleRate}, framesPngBase64 (up to 16 frames as small waveform plots, 4 per row), track?, osc?} — cuts single cycles out of audio: each frame is one period at the fundamental, resampled to 2048 samples (averaged over up to 4 periods with spread). cycle takes consecutive periods from startSec; spread takes frames evenly across the region, so the table evolves like the source. Best on a monophonic, steadily pitched part (a separated lead stem); errors when no pitch is found and no fundamental is given. With track (an instrument track; it becomes a wavetable_synth if it isn't one) the track plays it at once (as wavetable.set); leave out track to only make the table. Saved with the session as a mono source; one undo step",
            always,
            capture_cmd
        ),
        cmd!(
            "wavetable.from_harmonics",
            "Wavetable From Harmonics",
            [],
            None,
            "{harmonics: [[amp of harmonic 1, 2, …] per frame] (1..256 frames, up to 512 harmonics each, amplitudes as sine partials; 1/h is a saw), phases?: [[radians] per frame], normalize?: true (each frame to peak 1), name?, track?, osc?: 1|2} → {table: \"asset:N\", asset, name, frames, framesPngBase64, track?, osc?} — designs a table numerically; frames morph in order as the oscillator's position moves. With track (an instrument track; it becomes a wavetable_synth if it isn't one) the track plays it at once (as wavetable.set); leave out track to only make the table. One undo step",
            always,
            from_harmonics
        ),
    ]
}

/// A table an oscillator can select.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Table {
    Factory(usize),
    Made(SourceId),
}

/// Whether session source `src` holds a made table (kept at its stored rate when a session opens).
pub(crate) fn is_table(src: &soundcraft_model::Source) -> bool {
    src.name.starts_with(PREFIX) && src.channels == 1
}

/// Session sources that hold a made table: id, name, frames.
fn made_tables(e: &Engine) -> Vec<(SourceId, String, usize)> {
    let s = e.session();
    s.sources
        .iter()
        .filter(|src| is_table(src))
        .filter_map(|src| {
            let audio = s.pool.get(src.id)?;
            let t = TableRef::new(audio.channel(0)?)?;
            Some((src.id, src.name.clone(), t.frames()))
        })
        .collect()
}

fn parse_table(e: &Engine, id: &str, v: &Value) -> Result<Table> {
    let asset = match v {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => {
            if let Some(i) = builtin::BUILTIN.iter().position(|(k, _)| k == s) {
                return Ok(Table::Factory(i));
            }
            s.strip_prefix("asset:").and_then(|n| n.trim().parse().ok())
        }
        _ => None,
    };
    let ids: Vec<&str> = builtin::BUILTIN.iter().map(|(k, _)| *k).collect();
    let asset = asset
        .ok_or_else(|| bad(id, format!("`table` must be a factory id ({}) or a made table's \"asset:N\" (see wavetable.list)", ids.join(", "))))?;
    if made_tables(e).iter().any(|(src, ..)| src.0 == asset) {
        Ok(Table::Made(SourceId(asset)))
    } else {
        Err(bad(id, format!("asset {asset} is not a made wavetable (see wavetable.list)")))
    }
}

fn osc_param(id: &str, p: &Value) -> Result<usize> {
    match p.get("osc") {
        None | Some(Value::Null) => Ok(1),
        Some(v) => v.as_u64().filter(|o| *o == 1 || *o == 2).map(|o| o as usize).ok_or_else(|| bad(id, "`osc` must be 1 or 2")),
    }
}

fn list(e: &mut Engine, _: &Value) -> Result<Value> {
    builtin::warm();
    let factory: Vec<Value> = builtin::BUILTIN
        .iter()
        .enumerate()
        .map(|(i, (k, name))| json!({"id": k, "name": name, "frames": builtin::builtin(i).map_or(0, |t| t.frames()), "choice": i}))
        .collect();
    let made: Vec<Value> = made_tables(e)
        .into_iter()
        .map(|(src, name, frames)| json!({"id": format!("asset:{}", src.0), "asset": src, "name": name, "frames": frames}))
        .collect();
    Ok(json!({"factory": factory, "made": made, "capturedChoice": CAPTURED}))
}

/// Makes the Wavetable Synth track `t`'s instrument (with default parameters) unless it is.
fn ensure_synth(e: &mut Engine, id: &str, t: TrackId) -> Result<()> {
    let info = soundcraft_dsp::plugin_info(SYNTH).ok_or_else(|| bad(id, "the wavetable synth is not available"))?;
    let tr = e.session_mut().track_mut(t).ok_or_else(|| bad(id, "no track"))?;
    if tr.kind != TrackKind::Instrument {
        return Err(bad(id, super::not_instrument_track(t, &tr.name, tr.kind, SYNTH)));
    }
    if tr.instrument.as_ref().is_some_and(|i| i.plugin == SYNTH) {
        return Ok(());
    }
    let mut ins = Insert::new(SYNTH);
    for pi in info.params {
        ins.params.insert(pi.id.to_string(), pi.default);
    }
    tr.instrument = Some(ins);
    Ok(())
}

/// Points oscillator `osc` of track `t` at `table`.
fn assign(e: &mut Engine, id: &str, t: TrackId, osc: usize, table: Table, position: Option<f32>) -> Result<Value> {
    builtin::warm();
    ensure_synth(e, id, t)?;
    let made = made_tables(e);
    let other = if osc == 1 { 2 } else { 1 };
    let ins = e.session_mut().track_mut(t).and_then(|tr| tr.instrument.as_mut()).ok_or_else(|| bad(id, "the track has no instrument"))?;
    let (choice, frames, name) = match table {
        Table::Factory(i) => (i, builtin::builtin(i).map_or(0, |t| t.frames()), builtin::BUILTIN.get(i).map_or("", |b| b.0).to_string()),
        Table::Made(src) => {
            ins.sample = Some(src);
            (CAPTURED, made.iter().find(|m| m.0 == src).map_or(0, |m| m.2), format!("asset:{}", src.0))
        }
    };
    ins.params.insert(format!("osc{osc}_table"), choice as f32);
    if let Some(pos) = position {
        ins.params.insert(format!("osc{osc}_position"), pos.clamp(0.0, 100.0));
    }
    let shared = matches!(table, Table::Made(_)) && ins.params.get(&format!("osc{other}_table")).copied() == Some(CAPTURED as f32);
    let pos = ins.params.get(&format!("osc{osc}_position")).copied().unwrap_or(0.0);
    let mut out =
        json!({"track": t, "osc": osc, "table": name, "frames": frames, "choice": choice, "choiceName": TABLES.get(choice), "position": pos});
    if shared {
        out["sharedWith"] = json!(format!("osc {other} also plays this track's made table"));
    }
    Ok(out)
}

fn set(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "wavetable.set";
    let t = tracks_required(e, id, p)?.first().copied().ok_or_else(|| bad(id, "no track"))?;
    let osc = osc_param(id, p)?;
    let table = parse_table(e, id, p.get("table").ok_or_else(|| bad(id, "`table` required (see wavetable.list)"))?)?;
    let position = match p.get("position") {
        None | Some(Value::Null) => None,
        Some(v) => Some(v.as_f64().filter(|x| x.is_finite()).ok_or_else(|| bad(id, "`position` must be 0..100"))? as f32),
    };
    assign(e, id, t, osc, table, position)
}

/// A note name (A4 = 440 Hz, C4 middle C, sharps `#`, flats `b`), "<n>Hz" or a number of Hz.
fn parse_fundamental(v: &Value) -> std::result::Result<Option<f32>, String> {
    let s = match v {
        Value::Null => return Ok(None),
        Value::Number(n) => return n.as_f64().map(|x| Some(x as f32)).ok_or_else(|| "not a number".into()),
        Value::String(s) => s.trim(),
        _ => return Err("`fundamental` must be a note name or Hz".into()),
    };
    let lower = s.to_ascii_lowercase();
    if let Some(hz) = lower.strip_suffix("hz") {
        return hz.trim().parse::<f32>().map(Some).map_err(|_| format!("`{s}` is not a frequency"));
    }
    let mut chars = s.chars();
    let letter = chars.next().ok_or("empty note name")?;
    let base = match letter.to_ascii_uppercase() {
        'C' => 0,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => return Err(format!("`{s}` is not a note name such as A2 or C#4")),
    };
    let rest: String = chars.collect();
    let (shift, octave) = if let Some(o) = rest.strip_prefix('#') {
        (1, o)
    } else if let Some(o) = rest.strip_prefix('b') {
        (-1, o)
    } else {
        (0, rest.as_str())
    };
    let octave: i32 = octave.parse().map_err(|_| format!("`{s}` needs an octave number, such as A2"))?;
    let midi = (octave + 1) * 12 + base + shift;
    Ok(Some(440.0 * 2f32.powf((midi - 69) as f32 / 12.0)))
}

fn bool_param(p: &Value, k: &str, default: bool) -> bool {
    p.get(k).and_then(Value::as_bool).unwrap_or(default)
}

/// Stores frames as a new made table and returns its source id.
fn store(e: &mut Engine, name: &str, frames: &[Spectrum]) -> SourceId {
    // The name becomes a file name: keep it to one plain path component.
    let name: String = name.chars().take(64).map(|c| if c.is_alphanumeric() || " -_".contains(c) { c } else { '-' }).collect();
    let data = pack(frames);
    let sr = e.session().sample_rate.hz();
    let buf = craft_audio::AudioBuffer { sample_rate: sr, channels: vec![data] };
    crate::io::add_source(e.session_mut(), &format!("{PREFIX}{name}"), buf, None, soundcraft_model::FileFormat::Wav)
}

/// Up to 16 frames of a packed table as small waveform plots, 4 per row (grey on black).
fn frames_png(data: &[f32]) -> std::result::Result<Vec<u8>, String> {
    use image::ImageEncoder;
    let t = TableRef::new(data).ok_or("not a table")?;
    let shown = t.frames().min(16);
    let (cw, chh, cols) = (96usize, 48usize, 4usize);
    let rows = shown.div_ceil(cols);
    let (w, h) = (cw * cols, chh * rows);
    let mut px = vec![0u8; w * h];
    for i in 0..shown {
        let f = if shown > 1 { i * (t.frames() - 1) / (shown - 1) } else { 0 };
        let cycle = t.cycle(f);
        let peak = cycle.iter().fold(1e-9f32, |m, x| m.max(x.abs()));
        let (ox, oy) = ((i % cols) * cw, (i / cols) * chh);
        let y_of = |x: f32| (oy as f32 + (0.5 - 0.45 * x / peak) * (chh - 1) as f32).round() as usize;
        let mut prev = None;
        for c in 0..cw - 2 {
            let x = cycle.get(c * FRAME_SAMPLES / (cw - 2)).copied().unwrap_or(0.0);
            let y = y_of(x);
            let (a, b) = prev.map_or((y, y), |p: usize| (p.min(y), p.max(y)));
            for yy in a..=b {
                if let Some(v) = px.get_mut(yy * w + ox + 1 + c) {
                    *v = 230;
                }
            }
            prev = Some(y);
        }
        if let Some(v) = px.get_mut((oy + chh / 2) * w + ox) {
            *v = 90;
        }
    }
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out).write_image(&px, w as u32, h as u32, image::ExtendedColorType::L8).map_err(|e| e.to_string())?;
    Ok(out)
}

/// The made table's description, and assigns it when `track` is given.
fn finish(e: &mut Engine, id: &str, p: &Value, src: SourceId, mut out: Value) -> Result<Value> {
    let (name, png) = {
        let s = e.session();
        let name = s.source(src).map(|x| x.name.clone()).unwrap_or_default();
        let png = s.pool.get(src).and_then(|a| a.channel(0)).map(frames_png);
        (name, png)
    };
    out["table"] = json!(format!("asset:{}", src.0));
    out["asset"] = json!(src);
    out["name"] = json!(name);
    match png {
        Some(Ok(bytes)) => out["framesPngBase64"] = json!(base64(&bytes)),
        Some(Err(err)) => out["framesPngError"] = json!(err),
        None => {}
    }
    if p.get("track").is_some_and(|v| !v.is_null()) {
        let t = tracks_required(e, id, p)?.first().copied().ok_or_else(|| bad(id, "no track"))?;
        let osc = osc_param(id, p)?;
        let assigned = assign(e, id, t, osc, Table::Made(src), None)?;
        out["track"] = assigned["track"].clone();
        out["osc"] = assigned["osc"].clone();
    }
    Ok(out)
}

fn capture_cmd(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "wavetable.capture";
    let frames =
        p.get("frames").and_then(Value::as_u64).filter(|n| (1..=MAX_FRAMES as u64).contains(n)).ok_or_else(|| bad(id, "`frames` required: 1..256"))?
            as usize;
    let method = match str_param(p, "method") {
        None | Some("spread") => Method::Spread,
        Some("cycle") => Method::Cycle,
        Some(m) => return Err(bad(id, format!("`method` must be cycle or spread, not `{m}`"))),
    };
    let fundamental = parse_fundamental(p.get("fundamental").unwrap_or(&Value::Null)).map_err(|m| bad(id, m))?;
    if p.get("track").is_some_and(|v| !v.is_null()) {
        osc_param(id, p)?;
    }
    let r = region(e, id, p, MAX_CAPTURE_SECS)?;
    let chans = r.channels();
    let n = chans.iter().map(|c| c.len()).min().unwrap_or(0);
    let mono: Vec<f32> = (0..n).map(|i| chans.iter().filter_map(|c| c.get(i)).sum::<f32>() / chans.len().max(1) as f32).collect();
    let got =
        capture(&mono, r.sr as f32, Options { frames, method, fundamental, normalize: bool_param(p, "normalize", true) }).map_err(|m| bad(id, m))?;
    let name = str_param(p, "name").map_or_else(|| r.name.clone(), str::to_string);
    let mut hz = got.hz.clone();
    hz.sort_by(f32::total_cmp);
    let median = hz.get(hz.len() / 2).copied().unwrap_or(0.0);
    let at: Vec<f64> = got.at.iter().map(|&s| (s as f64 / f64::from(r.sr) * 1000.0).round() / 1000.0).collect();
    let src = store(e, &name, &got.frames);
    let out = json!({
        "frames": got.frames.len(),
        "fundamentalHz": (median * 100.0).round() / 100.0,
        "frameHz": {"min": hz.first(), "max": hz.last()},
        "framesAtSec": at,
        "source": r.source_json(),
    });
    finish(e, id, p, src, out)
}

/// A JSON array of arrays of numbers, each at most `max` long.
fn rows(id: &str, p: &Value, k: &str, max: usize) -> Result<Option<Vec<Vec<f32>>>> {
    let Some(v) = p.get(k).filter(|v| !v.is_null()) else { return Ok(None) };
    let arr = v.as_array().ok_or_else(|| bad(id, format!("`{k}` must be an array of frames")))?;
    arr.iter()
        .map(|row| {
            let row = row.as_array().ok_or_else(|| bad(id, format!("each frame of `{k}` must be an array of numbers")))?;
            if row.len() > max {
                return Err(bad(id, format!("a frame of `{k}` has {} values; at most {max}", row.len())));
            }
            row.iter()
                .map(|x| {
                    x.as_f64().filter(|x| x.is_finite()).map(|x| x as f32).ok_or_else(|| bad(id, format!("`{k}` holds a value that is not a number")))
                })
                .collect()
        })
        .collect::<Result<Vec<_>>>()
        .map(Some)
}

fn from_harmonics(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "wavetable.from_harmonics";
    let amps = rows(id, p, "harmonics", MAX_HARMONIC)?.ok_or_else(|| bad(id, "`harmonics` required: [[amp of harmonic 1, 2, …] per frame]"))?;
    if amps.is_empty() || amps.len() > MAX_FRAMES {
        return Err(bad(id, format!("{} frames: give 1..256", amps.len())));
    }
    let phases = rows(id, p, "phases", MAX_HARMONIC)?;
    let mut frames: Vec<Spectrum> =
        amps.iter().enumerate().map(|(i, a)| from_amplitudes(a, phases.as_ref().and_then(|ph| ph.get(i)).map(Vec::as_slice))).collect();
    if frames.iter().all(|f| f.iter().all(|c| c.norm() == 0.0)) {
        return Err(bad(id, "every amplitude is zero: the table would be silent"));
    }
    if bool_param(p, "normalize", true) {
        normalize(&mut frames);
    }
    if p.get("track").is_some_and(|v| !v.is_null()) {
        osc_param(id, p)?;
    }
    let name = str_param(p, "name").unwrap_or("Harmonics").to_string();
    let src = store(e, &name, &frames);
    finish(e, id, p, src, json!({"frames": frames.len()}))
}
