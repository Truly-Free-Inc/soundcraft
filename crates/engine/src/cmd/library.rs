//! `library.*`: browse the built-in sample library ([`crate::library`]), hear a sample, and load
//! one into an instrument track's Sampler.
use super::{CommandSpec, always, bad, bool_or, i64_or, str_param, track_param};

use crate::library::{self, Entry};
use crate::{Engine, EngineError, Result, cmd};
use serde_json::{Value, json};
use soundcraft_model::{ChannelFormat, Clip, TrackKind};

const DEFAULT_LIMIT: i64 = 50;
const MAX_LIMIT: i64 = 200;
const RATES: [i64; 3] = [22_050, 44_100, 48_000];
/// The Sampler's root note when a sample has none of its own (middle C).
const DEFAULT_ROOT: u8 = 60;
/// The Sampler's `play_mode` choice that plays the whole sample whatever the note length.
const ONE_SHOT: f32 = 1.0;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            query "library.list",
            "List Library Samples",
            [],
            None,
            "{category?: kick|clap|snare|hat|cymbal|perc|snap|riser|downlifter|impact|sweep|fx|loop, query?: words matched against id, name and tags (all must match), limit?: 1..200 (default 50), offset?: 0} → {total, offset, limit, categories: {category: count}, samples: [{id, name, category, durationSec, channels, tags, rootNote (MIDI note of a tonal sample's pitch, else null), bpm, bars, licence}]} — the built-in library of generated EDM one-shots and 130 BPM loops, every one CC0. Load one with library.load, hear it with library.preview",
            always,
            list
        ),
        cmd!(
            "library.load",
            "Load Library Sample",
            [],
            None,
            "{id, track?: instrument track id or name (left out: a new instrument track named after the sample's display name, e.g. kick-punchy-01 → \"Kick Punchy 01\"), asTrackClip?: false (true also puts the sample on a new audio track as a clip at the session start), params?: {root_note, transpose, attack, release, …}} → {track, trackName, source, name, frames, channels, sample_rate, rootNote, playMode, clipTrack?, clipTrackName?, clip?} — imports the sample into the session as an audio asset (listed by assets.list) and makes it the track's Sampler sample, the Sampler becoming its instrument if it is not already; one undo step. The Sampler is set to One Shot, so a short note plays the whole sample, and its root note to the sample's rootNote (60 for untuned samples): that key plays the sample at its own pitch. `params` override both. Later commands name the track by `track` (its id) or `trackName`, not by the sample id",
            always,
            load
        ),
        cmd!(
            query "library.preview",
            "Preview Library Sample",
            [],
            None,
            "{id, sampleRate?: 22050|44100|48000 (default 22050), audio?: true, spectrogram?: true} → {id, name, durationSec, sampleRate, channels, measurements: {peakDbfs, truePeakDbfs, integratedLufs, shortTermMaxLufs, rmsDbfs, clippedSamples, dcOffset, stereoCorrelation, bandEnergyDb}, dataBase64 (16-bit PCM WAV), spectrogramPngBase64} — the sample alone, as audio.render_preview gives a mix; the session is untouched",
            always,
            preview
        ),
    ]
}

fn entries(id: &str) -> Result<&'static [Entry]> {
    library::entries().map_err(|e| bad(id, e))
}

fn entry(cmd: &str, p: &Value) -> Result<&'static Entry> {
    let id = str_param(p, "id").ok_or_else(|| bad(cmd, "`id` required: a sample id from library.list"))?;
    entries(cmd)?.iter().find(|e| e.id == id).ok_or_else(|| bad(cmd, format!("no library sample `{id}`: see library.list")))
}

fn matches(e: &Entry, category: Option<&str>, words: &[String]) -> bool {
    if category.is_some_and(|c| !e.category.eq_ignore_ascii_case(c)) {
        return false;
    }
    let hay = format!("{} {} {}", e.id, e.name, e.tags.join(" ")).to_lowercase();
    words.iter().all(|w| hay.contains(w.as_str()))
}

fn summary(e: &Entry) -> Value {
    json!({
        "id": e.id, "name": e.name, "category": e.category, "durationSec": e.duration_sec, "channels": e.channels,
        "tags": e.tags, "rootNote": e.root_note, "bpm": e.bpm, "bars": e.bars, "licence": e.licence,
    })
}

fn list(_: &mut Engine, p: &Value) -> Result<Value> {
    let id = "library.list";
    let all = entries(id)?;
    let category = str_param(p, "category").filter(|c| !c.is_empty());
    if let Some(c) = category
        && !all.iter().any(|e| e.category.eq_ignore_ascii_case(c))
    {
        let mut known: Vec<&str> = all.iter().map(|e| e.category.as_str()).collect();
        known.dedup();
        return Err(bad(id, format!("no category `{c}`: one of {}", known.join(", "))));
    }
    let limit = i64_or(p, "limit", DEFAULT_LIMIT);
    if !(1..=MAX_LIMIT).contains(&limit) {
        return Err(bad(id, format!("`limit` {limit} is outside 1..{MAX_LIMIT}")));
    }
    let offset = i64_or(p, "offset", 0);
    if offset < 0 {
        return Err(bad(id, "`offset` must be 0 or more"));
    }
    let words: Vec<String> = str_param(p, "query").unwrap_or("").split_whitespace().map(str::to_lowercase).collect();
    let found: Vec<&Entry> = all.iter().filter(|e| matches(e, category, &words)).collect();
    let mut categories = serde_json::Map::new();
    for e in all {
        let n = categories.get(&e.category).and_then(Value::as_u64).unwrap_or(0);
        categories.insert(e.category.clone(), json!(n + 1));
    }
    let (offset, limit) = (usize::try_from(offset).unwrap_or(usize::MAX), usize::try_from(limit).unwrap_or(0));
    let page: Vec<Value> = found.iter().skip(offset).take(limit).map(|e| summary(e)).collect();
    Ok(json!({"total": found.len(), "offset": offset, "limit": limit, "categories": categories, "samples": page}))
}

fn load(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "library.load";
    let entry = entry(id, p)?;
    let as_clip = bool_or(p, "asTrackClip", false);
    let target = track_param(e, id, p, "track")?;
    if let Some(t) = target
        && e.session().track(t).map(|tr| tr.kind) != Some(TrackKind::Instrument)
    {
        return Err(bad(id, "only instrument tracks have a sampler: name an instrument track, or leave out `track` to make one"));
    }
    let info = soundcraft_dsp::plugin_info("sampler").ok_or_else(|| bad(id, "the sampler is not available"))?;
    let root = entry.root_note.unwrap_or(DEFAULT_ROOT);
    let mut values = vec![("root_note".to_string(), f32::from(root)), ("play_mode".to_string(), ONE_SHOT)];
    if let Some(v) = p.get("params") {
        let obj = v.as_object().ok_or_else(|| bad(id, "`params` must be an object"))?;
        for (k, v) in obj {
            let pi = info.param(k).ok_or_else(|| bad(id, format!("the sampler has no parameter `{k}`")))?;
            let x = v.as_f64().filter(|x| x.is_finite()).ok_or_else(|| bad(id, format!("`{k}` must be a number")))?;
            values.retain(|(name, _)| name != k);
            values.push((k.clone(), pi.clamp(x as f32)));
        }
    }
    let bytes = library::read(entry).map_err(EngineError::Io)?;
    let name = entry.file.rsplit('/').next().unwrap_or(&entry.file).to_string();
    let t = match target {
        Some(t) => t,
        None => {
            let s = e.session_mut();
            let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some(&entry.name));
            crate::no_input::assign_first_input(s, t)
        }
    };
    let root_out = values.iter().find(|(k, _)| k == "root_note").map_or(f32::from(root), |(_, v)| *v);
    let play = values.iter().find(|(k, _)| k == "play_mode").map_or(ONE_SHOT, |(_, v)| *v);
    let mut out = super::sampler::attach(e, t, &name, &bytes, None, values)?;
    out["trackName"] = json!(e.session().track(t).map(|x| x.name.clone()));
    out["rootNote"] = json!(root_out);
    out["playMode"] = json!(if play >= 0.5 { "one_shot" } else { "gate" });
    if as_clip {
        let src = out["source"].as_u64().map(soundcraft_model::SourceId).ok_or_else(|| bad(id, "the sample was not added"))?;
        let s = e.session_mut();
        let (frames, channels, stem) =
            s.source(src).map_or((0, 1, String::new()), |x| (i64::try_from(x.frames).unwrap_or(0), x.channels, x.name.clone()));
        let track = s.add_track(TrackKind::Audio, ChannelFormat::for_channels(usize::from(channels)), Some(&entry.name));
        let track = crate::no_input::assign_first_input(s, track);
        let cid = s.new_clip_id();
        crate::edit::place_clip(s, track, Clip::audio(cid, stem, src, 0, 0, frames));
        out["clipTrack"] = json!(track);
        out["clipTrackName"] = json!(s.track(track).map(|x| x.name.clone()));
        out["clip"] = json!(cid);
    }
    Ok(out)
}

fn preview(_: &mut Engine, p: &Value) -> Result<Value> {
    let id = "library.preview";
    let entry = entry(id, p)?;
    let rate = i64_or(p, "sampleRate", RATES[0]);
    if !RATES.contains(&rate) {
        return Err(bad(id, format!("`sampleRate` {rate} must be 22050, 44100 or 48000")));
    }
    let flag = |k: &str| bool_or(p, k, true);
    let bytes = library::read(entry).map_err(EngineError::Io)?;
    let ext = entry.file.rsplit('.').next().map(str::to_ascii_lowercase);
    let (_, buf) = craft_audio::decode(&bytes, ext.as_deref()).map_err(|err| EngineError::Io(format!("{}: {err}", entry.file)))?;
    let sr = buf.sample_rate;
    let channels = buf.channels;
    let mut out = json!({
        "id": entry.id,
        "name": entry.name,
        "durationSec": channels.first().map_or(0.0, |c| c.len() as f64 / f64::from(sr.max(1))),
        "sampleRate": rate,
        "channels": channels.len(),
        "measurements": super::preview::measure(&channels, sr),
    });
    if flag("audio") {
        let to = u32::try_from(rate).unwrap_or(22_050);
        let ch = if to == sr { channels.clone() } else { soundcraft_dsp::offline::resample(&channels, sr, to) };
        let buf = craft_audio::AudioBuffer { sample_rate: to, channels: ch };
        let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(craft_audio::BitDepth::Int16).with_dither(false);
        let wav = craft_audio::encode(&buf, &opts).map_err(|err| bad(id, format!("cannot encode the preview: {err}")))?;
        out["dataBase64"] = json!(super::preview::base64(&wav));
    }
    if flag("spectrogram") {
        let png = super::preview::spectrogram(&super::preview::mono(&channels), sr)
            .map_err(|err| bad(id, format!("cannot draw the spectrogram: {err}")))?;
        out["spectrogramPngBase64"] = json!(super::preview::base64(&png));
    }
    Ok(out)
}

#[cfg(test)]
#[path = "tests_library.rs"]
mod tests;
