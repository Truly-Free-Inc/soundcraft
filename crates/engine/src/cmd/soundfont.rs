//! The SoundFont instrument (`soundfont`): bring in a `.sf2` file as a session asset, give it to
//! an instrument track, and pick its bank and program.
//!
//! A font is parsed once per process and kept in `soundcraft_dsp`'s store under a small key, its
//! asset id; the track's instrument holds that key as its `font` parameter and the file name as
//! its preset name, so the session document stays small. Saving writes each font a track uses to
//! `SoundFonts/<name>` beside `Audio Files/` (inside the bundle in the browser); opening reads it
//! back and gives the instrument the key it has in this process.
use super::{CommandSpec, always, bad, has_selection, str_param, track_param, tracks_required};

use crate::{Engine, EngineError, Result, cmd};
use serde_json::{Value, json};
use soundcraft_dsp::plugins::soundfont::store::{self, Font};
use soundcraft_model::{Insert, TrackId, TrackKind};
use std::path::Path;
use std::sync::Arc;

mod persist;
pub(crate) use persist::{add_to_bundle, relink, write_beside};

const PLUGIN: &str = "soundfont";

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            noundo "soundfont.import",
            "Import SoundFont",
            [],
            None,
            "{path: .sf2 file | data: base64 of the file (64 MiB at most; larger files come in through the host's soundcraft:open), name?: file name for data} → {asset, name, title, bytes, presets} — reads a SoundFont 2 file into the session's assets (listed by assets.list under soundfonts); give it to a track with soundfont.load. The same file twice gives the same asset. Refused: SoundFont 3 (compressed), files over 512 MiB, damaged files",
            always,
            import
        ),
        cmd!(
            "soundfont.load",
            "Load SoundFont",
            [],
            None,
            "{track?, asset: id from soundfont.import or assets.list, bank?: 0..16383, program?: 0..127} → {track, asset, name, bank, program, preset} — the instrument track plays the SoundFont (made its instrument, the `soundfont` player, if it is not already; gain and sends are kept). Without bank/program: the track's current preset if the font has it, else the font's first. One undo step",
            has_selection,
            load
        ),
        cmd!(
            query "soundfont.presets",
            "List SoundFont Presets",
            [],
            None,
            "{asset?: id | track?: id or name} → {asset, name, title, presets: [{bank, program, name}]} — the presets of a loaded SoundFont, by bank (0..16383; 128 holds drum kits in General MIDI sets) then program (0..127). With neither: the selected track's font",
            always,
            presets
        ),
        cmd!(
            "soundfont.set_preset",
            "Set SoundFont Preset",
            [],
            None,
            "{track?, bank: 0..16383, program: 0..127} → {track, asset, bank, program, preset} — the preset a `soundfont` track plays; refused when the font has no preset there (soundfont.presets lists them). One undo step",
            has_selection,
            set_preset
        ),
    ]
}

/// Reads a `.sf2` file into the store; the asset id and a summary.
pub fn import_bytes(name: &str, bytes: Vec<u8>) -> Result<Value> {
    let (asset, font) = store::add(name, bytes).map_err(EngineError::Io)?;
    Ok(summary(asset, &font))
}

fn summary(asset: u32, f: &Font) -> Value {
    json!({"asset": asset, "name": f.name, "title": f.title(), "bytes": f.bytes.len(), "presets": f.presets().len()})
}

fn import(_: &mut Engine, p: &Value) -> Result<Value> {
    let id = "soundfont.import";
    match (str_param(p, "path"), str_param(p, "data")) {
        (Some(path), None) => {
            let bytes = crate::io::read_file(path)?;
            let name = Path::new(path).file_name().and_then(std::ffi::OsStr::to_str).unwrap_or("SoundFont.sf2");
            import_bytes(name, bytes)
        }
        (None, Some(data)) => {
            let bytes = craft_scraft_format::b64::decode(data).ok_or_else(|| bad(id, "`data` is not base64, or is over 64 MiB"))?;
            import_bytes(str_param(p, "name").unwrap_or("SoundFont.sf2"), bytes)
        }
        _ => Err(bad(id, "give one of `path` (a .sf2 file) or `data` (the file as base64)")),
    }
}

/// The asset an `asset` param names.
fn asset(id: &str, p: &Value) -> Result<(u32, Arc<Font>)> {
    let key = p.get("asset").and_then(Value::as_u64).ok_or_else(|| bad(id, "`asset` required: an id from soundfont.import or assets.list"))?;
    let key = u32::try_from(key).map_err(|_| bad(id, "no such SoundFont"))?;
    let font = store::get(key).ok_or_else(|| bad(id, format!("no SoundFont with asset id {key} (assets.list lists them)")))?;
    Ok((key, font))
}

fn instrument_track(e: &Engine, id: &str, p: &Value) -> Result<TrackId> {
    let t = tracks_required(e, id, p)?.first().copied().ok_or_else(|| bad(id, "no track"))?;
    if let Some(tr) = e.session().track(t).filter(|tr| tr.kind != TrackKind::Instrument) {
        return Err(bad(id, super::not_instrument_track(t, &tr.name, tr.kind, "soundfont")));
    }
    Ok(t)
}

fn number(id: &str, p: &Value, key: &str, max: u64) -> Result<Option<u64>> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_u64().filter(|x| *x <= max).map(Some).ok_or_else(|| bad(id, format!("`{key}` must be a whole number 0..{max}"))),
    }
}

/// A `soundfont` instrument's font, bank and program.
fn current(ins: &Insert) -> (u32, u16, u8) {
    let v = |k: &str| ins.params.get(k).copied().filter(|x| x.is_finite() && *x >= 0.0).unwrap_or(0.0).round();
    (v("font") as u32, v("bank").min(16_383.0) as u16, v("program").min(127.0) as u8)
}

/// `bank`/`program` from the params, checked against `font`.
fn chosen(id: &str, p: &Value, font: &Font) -> Result<Option<(u16, u8)>> {
    let (bank, program) = (number(id, p, "bank", 16_383)?, number(id, p, "program", 127)?);
    if bank.is_none() && program.is_none() {
        return Ok(None);
    }
    let (bank, program) = (bank.unwrap_or(0) as u16, program.unwrap_or(0) as u8);
    if font.preset_name(bank, program).is_none() {
        let near: Vec<String> = font.presets().iter().filter(|x| x.bank == bank).take(8).map(|x| format!("{} {}", x.program, x.name)).collect();
        let hint = if near.is_empty() { "soundfont.presets lists them".to_string() } else { format!("bank {bank} has: {}", near.join(", ")) };
        return Err(bad(id, format!("`{}` has no preset at bank {bank} program {program} ({hint})", font.name)));
    }
    Ok(Some((bank, program)))
}

fn load(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "soundfont.load";
    let t = instrument_track(e, id, p)?;
    let (key, font) = asset(id, p)?;
    let wanted = chosen(id, p, &font)?;
    let info = soundcraft_dsp::plugin_info(PLUGIN).ok_or_else(|| bad(id, "the SoundFont player is not available"))?;
    let tr = e.session_mut().track_mut(t).ok_or_else(|| bad(id, "no track"))?;
    if tr.instrument.as_ref().is_none_or(|i| i.plugin != PLUGIN) {
        let mut ins = Insert::new(PLUGIN);
        for pi in info.params {
            ins.params.insert(pi.id.to_string(), pi.default);
        }
        tr.instrument = Some(ins);
    }
    let ins = tr.instrument.as_mut().ok_or_else(|| bad(id, "no instrument"))?;
    let (_, bank, program) = current(ins);
    let first = font.presets().first().map(|x| (x.bank, x.program)).unwrap_or_default();
    let (bank, program) = wanted.unwrap_or(if font.preset_name(bank, program).is_some() { (bank, program) } else { first });
    ins.params.insert("font".into(), key as f32);
    ins.params.insert("bank".into(), f32::from(bank));
    ins.params.insert("program".into(), f32::from(program));
    ins.preset.clone_from(&font.name);
    Ok(json!({"track": t, "asset": key, "name": font.name, "bank": bank, "program": program, "preset": font.preset_name(bank, program)}))
}

/// The font of the track or asset a query names.
fn font_of(e: &Engine, id: &str, p: &Value) -> Result<(u32, Arc<Font>)> {
    if p.get("asset").is_some() {
        return asset(id, p);
    }
    let t = match track_param(e, id, p, "track")? {
        Some(t) => t,
        None => e.target_tracks().first().copied().ok_or_else(|| bad(id, "give `asset` (an id from assets.list) or `track`"))?,
    };
    let ins = e.session().track(t).and_then(|tr| tr.instrument.as_ref()).filter(|i| i.plugin == PLUGIN);
    let ins = ins.ok_or_else(|| bad(id, "the track's instrument is not the SoundFont player: give it a font with soundfont.load"))?;
    let (key, _, _) = current(ins);
    let font = store::get(key).ok_or_else(|| bad(id, format!("the track's SoundFont `{}` is not loaded", ins.preset)))?;
    Ok((key, font))
}

fn presets(e: &mut Engine, p: &Value) -> Result<Value> {
    let (key, font) = font_of(e, "soundfont.presets", p)?;
    let list: Vec<Value> = font.presets().into_iter().map(|x| json!({"bank": x.bank, "program": x.program, "name": x.name})).collect();
    Ok(json!({"asset": key, "name": font.name, "title": font.title(), "presets": list}))
}

fn set_preset(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "soundfont.set_preset";
    let t = instrument_track(e, id, p)?;
    let (key, font) = font_of(e, id, &json!({"track": t.0}))?;
    let (bank, program) = chosen(id, p, &font)?.ok_or_else(|| bad(id, "`bank` and `program` required"))?;
    let ins = e.session_mut().track_mut(t).and_then(|tr| tr.instrument.as_mut()).ok_or_else(|| bad(id, "no instrument"))?;
    ins.params.insert("bank".into(), f32::from(bank));
    ins.params.insert("program".into(), f32::from(program));
    Ok(json!({"track": t, "asset": key, "bank": bank, "program": program, "preset": font.preset_name(bank, program)}))
}

/// What `instrument.info` says of a `soundfont` instrument at session rate `rate`: its font,
/// preset, and the keys it leaves silent there. `null` for other instruments.
pub(crate) fn describe(ins: &Insert, rate: f32) -> Value {
    if ins.plugin != PLUGIN {
        return Value::Null;
    }
    let (key, bank, program) = current(ins);
    let font = (key > 0).then(|| store::get(key)).flatten();
    json!({
        "asset": (key > 0).then_some(key),
        "file": (!ins.preset.is_empty()).then_some(&ins.preset),
        "loaded": font.is_some(),
        "bank": bank,
        "program": program,
        "preset": font.as_ref().and_then(|f| f.preset_name(bank, program)),
        "silent_keys": font.as_ref().map(|f| f.silent_keys(bank, program, rate)),
    })
}

/// The SoundFonts `assets.list` reports: every loaded font, with the tracks of this session
/// that play it.
pub(crate) fn assets(e: &Engine) -> Value {
    let s = e.session();
    let list: Vec<Value> = store::all()
        .into_iter()
        .map(|(key, f)| {
            let tracks: Vec<TrackId> =
                s.tracks.iter().filter(|t| t.instrument.as_ref().is_some_and(|i| i.plugin == PLUGIN && current(i).0 == key)).map(|t| t.id).collect();
            let mut v = summary(key, &f);
            v["tracks"] = json!(tracks);
            v
        })
        .collect();
    json!(list)
}

#[cfg(test)]
mod tests;
