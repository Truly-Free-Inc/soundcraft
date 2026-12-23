//! SFZ instruments on instrument tracks: `sfz.import` takes a ZIP (an `.sfz` file and its
//! samples) or an unzipped folder, `sfz.instruments` lists what was imported, `sfz.load` makes
//! one the track's instrument, and `sfz.info` summarises the loaded mapping.
//!
//! Loading decodes every sample the instrument's regions use, converts it to the session's rate
//! and packs it into one session source, which the SFZ player plays; the compiled mapping is the
//! instrument's stored state. So a session with an SFZ instrument saves and reopens without the
//! archive, and undo swaps mapping and audio together.

pub(crate) mod archive;
mod pack;

use super::{CommandSpec, always, bad, has_selection, str_param, tracks_required};
use crate::{Engine, EngineError, Result, cmd};
use serde_json::{Value, json};
use soundcraft_dsp::plugins::sfz::program::{Program, Trigger};
use soundcraft_model::{Insert, SourceId, TrackId, TrackKind};
use std::path::Path;

pub use archive::Archives;

const SFZ: &str = "sfz";

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            noundo "sfz.import",
            "Import SFZ Instrument",
            [],
            None,
            "{path: a .zip holding .sfz files and their samples, or an .sfz file in a folder with its samples} → {asset, name, bytes, instruments: [path of each .sfz]} — keeps the archive in memory (not in the session) for sfz.load. The host's soundcraft:open with a .zip does the same",
            always,
            import
        ),
        cmd!(
            query "sfz.instruments",
            "List SFZ Instruments",
            [],
            None,
            "{asset?: id or name from sfz.import} → {asset, name, bytes, instruments: [path]} — the .sfz files in an imported archive; without asset {archives: [...]} lists every imported archive",
            always,
            instruments
        ),
        cmd!(
            "sfz.load",
            "Load SFZ Instrument",
            [],
            None,
            "{track?, asset: id or name from sfz.instruments, instrument?: path of the .sfz inside it (needed when it holds more than one), max_seconds?: shorten every sample to this many seconds (fades the end; for sets too large to load), params?: {level (dB -48..12), transpose (semitones -48..48), tune (cents -100..100)}} → {track, instrument, name, sfz, regions, samples, missing, source, frames, channels, sample_rate, memory_mb, warnings} — the instrument track plays the SFZ instrument (the built-in SFZ Player). Decodes every sample its regions use (WAV, FLAC, OGG, AIFF, MP3) into one session source at the session's rate, at most 512 MiB; undo restores the previous instrument",
            has_selection,
            load
        ),
        cmd!(
            query "sfz.info",
            "SFZ Instrument Info",
            [],
            None,
            "{track?} → {track, name, regions, keys: [lo, hi], key_map: [{keys: [lo, hi], keycenter, velocities: [[lo, hi]…], round_robin, random, trigger, keyswitch}], velocity_layers, round_robins: {regions, longest}, release_regions, keyswitches: {range, default, used}, controllers: [cc], memory_mb, warnings} — what the track's SFZ instrument maps, and what in its file the player ignores",
            has_selection,
            info
        ),
    ]
}

fn archive_json(a: &archive::SfzArchive) -> Value {
    json!({"asset": a.id, "name": a.name, "bytes": a.bytes, "instruments": a.instruments()})
}

/// Keeps a ZIP's bytes for `sfz.load` (what the host's `soundcraft:open` does with a `.zip`).
pub fn import_zip_bytes(e: &mut Engine, name: &str, bytes: Vec<u8>) -> Result<Value> {
    let size = bytes.len() as u64;
    let opened = archive::open_zip(bytes).map_err(|err| EngineError::Io(format!("{name}: {err}")))?;
    keep(e, name, size, opened)
}

fn keep(e: &mut Engine, name: &str, size: u64, opened: (archive::KindOf, Vec<(String, String)>)) -> Result<Value> {
    if !opened.1.iter().any(|(n, _)| n.to_ascii_lowercase().ends_with(".sfz")) {
        return Err(EngineError::Io(format!("{name}: holds no .sfz file")));
    }
    let id = e.sfz.add(name, size, opened);
    let a = e.sfz.all().iter().find(|a| a.id == id).ok_or_else(|| EngineError::Io("the archive was not kept".into()))?;
    Ok(archive_json(a))
}

fn import(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "sfz.import";
    let path = str_param(p, "path").ok_or_else(|| bad(id, "`path` required: a .zip, or an .sfz file in its folder"))?.to_string();
    let name = Path::new(&path).file_name().and_then(std::ffi::OsStr::to_str).unwrap_or("SFZ").to_string();
    if name.to_ascii_lowercase().ends_with(".sfz") {
        crate::file_access::check_read(Path::new(&path)).map_err(EngineError::Io)?;
        let dir = Path::new(&path).parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
        let opened = archive::open_folder(dir)?;
        return keep(e, &name, 0, opened);
    }
    let bytes = crate::io::read_file(&path)?;
    import_zip_bytes(e, &name, bytes)
}

fn instruments(e: &mut Engine, p: &Value) -> Result<Value> {
    match p.get("asset") {
        None | Some(Value::Null) => Ok(json!({"archives": e.sfz.all().iter().map(archive_json).collect::<Vec<_>>()})),
        Some(key) => e.sfz.find(key).map(archive_json).ok_or_else(|| bad("sfz.instruments", "no such asset: import a .zip with sfz.import first")),
    }
}

/// The instrument track a command acts on.
fn instrument_track(e: &Engine, id: &str, p: &Value) -> Result<TrackId> {
    let t = tracks_required(e, id, p)?.first().copied().ok_or_else(|| bad(id, "no track"))?;
    if e.session().track(t).map(|tr| tr.kind) != Some(TrackKind::Instrument) {
        return Err(bad(id, "only instrument tracks play instruments"));
    }
    Ok(t)
}

/// The `.sfz` to load: the one asked for (by path, or file name, ignoring case), or the only one.
fn choose(id: &str, list: &[String], wanted: Option<&str>) -> Result<String> {
    match wanted {
        Some(w) => {
            let w = w.replace('\\', "/");
            let found = list.iter().find(|x| **x == w).or_else(|| list.iter().find(|x| x.eq_ignore_ascii_case(&w)));
            let by_name = || list.iter().find(|x| Path::new(x).file_name().is_some_and(|n| n.eq_ignore_ascii_case(w.as_str())));
            found.or_else(by_name).cloned().ok_or_else(|| bad(id, format!("no instrument `{w}` (instruments: {})", list.join(", "))))
        }
        None if list.len() == 1 => list.first().cloned().ok_or_else(|| bad(id, "no instruments")),
        None => Err(bad(id, format!("the archive holds {} instruments: pass `instrument` (one of: {})", list.len(), list.join(", ")))),
    }
}

/// SFZ Player parameters given in `params`, checked before the session changes.
fn player_values(id: &str, p: &Value) -> Result<Vec<(String, f32)>> {
    let info = soundcraft_dsp::plugin_info(SFZ).ok_or_else(|| bad(id, "the SFZ player is not available"))?;
    let mut values = Vec::new();
    if let Some(v) = p.get("params") {
        let obj = v.as_object().ok_or_else(|| bad(id, "`params` must be an object"))?;
        for (k, v) in obj {
            let pi = info.param(k).ok_or_else(|| bad(id, format!("the SFZ player has no parameter `{k}`")))?;
            let x = v.as_f64().filter(|x| x.is_finite()).ok_or_else(|| bad(id, format!("`{k}` must be a number")))?;
            values.push((k.clone(), pi.clamp(x as f32)));
        }
    }
    Ok(values)
}

fn load(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "sfz.load";
    let t = instrument_track(e, id, p)?;
    let key = p.get("asset").ok_or_else(|| bad(id, "`asset` required: an id from sfz.instruments (import a .zip with sfz.import first)"))?;
    let max_seconds = match p.get("max_seconds") {
        None | Some(Value::Null) => None,
        Some(v) => {
            Some(v.as_f64().filter(|x| x.is_finite() && *x > 0.0).ok_or_else(|| bad(id, "`max_seconds` must be a number of seconds above 0"))?)
        }
    };
    let values = player_values(id, p)?;
    let rate = e.session().sample_rate.hz();
    let a = e.sfz.find(key).ok_or_else(|| bad(id, "no such asset: import a .zip with sfz.import, or see sfz.instruments"))?;
    let sfz = choose(id, &a.instruments(), str_param(p, "instrument"))?;
    let asset = a.id;
    let packed = pack::pack(&a.reader(), &sfz, rate, max_seconds)?;
    let (frames, channels) = (packed.audio.frames(), packed.audio.num_channels());
    let s = e.session_mut();
    let old = s.track(t).and_then(|tr| tr.instrument.as_ref()).filter(|i| i.plugin == SFZ).and_then(|i| i.sample);
    let src = crate::io::add_source(s, &format!("{} (SFZ)", packed.program.name), packed.audio, None, soundcraft_model::FileFormat::Wav);
    let tr = s.track_mut(t).ok_or_else(|| bad(id, "no track"))?;
    if tr.instrument.as_ref().is_none_or(|i| i.plugin != SFZ) {
        let mut ins = Insert::new(SFZ);
        if let Some(info) = soundcraft_dsp::plugin_info(SFZ) {
            for pi in info.params {
                ins.params.insert(pi.id.to_string(), pi.default);
            }
        }
        tr.instrument = Some(ins);
    }
    if let Some(ins) = tr.instrument.as_mut() {
        ins.set_state_bytes(&packed.program.to_bytes());
        ins.sample = Some(src);
        ins.preset = packed.program.name.clone();
        ins.params.extend(values);
    }
    if let Some(old) = old {
        forget_unused(e, old);
    }
    Ok(json!({
        "track": t, "instrument": SFZ, "asset": asset, "name": packed.program.name, "sfz": sfz,
        "regions": packed.program.regions.len(), "samples": packed.samples, "missing": packed.missing,
        "trimmed_samples": packed.trimmed, "source": src, "frames": frames, "channels": channels, "sample_rate": rate,
        "memory_mb": mb(frames, usize::from(channels)), "warnings": packed.program.warnings,
    }))
}

fn mb(frames: usize, channels: usize) -> f64 {
    (frames * channels * 4) as f64 / f64::from(1u32 << 20)
}

/// Drops a replaced instrument's packed audio when nothing else plays it (undo still has it).
fn forget_unused(e: &mut Engine, src: SourceId) {
    let s = e.session();
    let in_clip =
        s.tracks.iter().flat_map(|t| t.clips()).any(|c| matches!(c.content, soundcraft_model::ClipContent::Audio { source, .. } if source == src));
    let in_instrument = s.tracks.iter().any(|t| t.instrument.as_ref().is_some_and(|i| i.sample == Some(src)));
    if !in_clip && !in_instrument {
        let s = e.session_mut();
        s.sources.retain(|x| x.id != src);
        s.pool.remove(src);
    }
}

/// The program of an SFZ instrument insert.
pub(crate) fn program_of(ins: &Insert) -> Option<Program> {
    (ins.plugin == SFZ).then(|| ins.state_bytes()).flatten().and_then(|b| Program::from_bytes(&b))
}

/// Groups regions by key range, trigger and keyswitch: what an agent needs to know what plays.
fn key_map(prog: &Program) -> Vec<Value> {
    let mut groups: Vec<((u8, u8, Trigger, Option<u8>), Vec<&soundcraft_dsp::plugins::sfz::program::Region>)> = Vec::new();
    for r in prog.regions.iter().filter(|r| r.key_trigger) {
        let k = (r.lokey, r.hikey, r.trigger, r.sw_last);
        if let Some((_, v)) = groups.iter_mut().find(|(g, _)| *g == k) {
            v.push(r);
        } else if groups.len() < 512 {
            groups.push((k, vec![r]));
        }
    }
    groups.sort_by_key(|((lo, hi, ..), _)| (*lo, *hi));
    groups
        .iter()
        .map(|((lo, hi, trig, sw), rs)| {
            let mut vels: Vec<(u8, u8)> = rs.iter().map(|r| (r.lovel, r.hivel)).collect();
            vels.sort_unstable();
            vels.dedup();
            json!({
                "keys": [lo, hi], "keycenter": rs.first().map(|r| r.keycenter), "velocities": vels,
                "round_robin": rs.iter().map(|r| r.seq_length).max(), "random": rs.iter().filter(|r| r.lorand > 0.0 || r.hirand < 1.0).count(),
                "trigger": format!("{trig:?}").to_lowercase(), "keyswitch": sw,
            })
        })
        .collect()
}

/// A summary of an SFZ program, for `sfz.info` and `instrument.info`.
pub(crate) fn summary(prog: &Program) -> Value {
    let rs = &prog.regions;
    let keyed = rs.iter().filter(|r| r.key_trigger);
    let lo = keyed.clone().map(|r| r.lokey).min();
    let hi = keyed.map(|r| r.hikey).max();
    let mut layers: Vec<(u8, u8)> = rs.iter().filter(|r| r.trigger != Trigger::Release).map(|r| (r.lovel, r.hivel)).collect();
    layers.sort_unstable();
    layers.dedup();
    let mut used: Vec<u8> = rs.iter().filter_map(|r| r.sw_last).collect();
    used.sort_unstable();
    used.dedup();
    let mut ccs: Vec<u8> = rs.iter().flat_map(|r| r.conditions.iter().map(|c| c.cc).chain(r.on_cc.map(|c| c.cc))).collect();
    ccs.sort_unstable();
    ccs.dedup();
    json!({
        "name": prog.name, "regions": rs.len(), "keys": lo.zip(hi).map(|(a, b)| [a, b]), "key_map": key_map(prog),
        "velocity_layers": layers.len(),
        "round_robins": {"regions": rs.iter().filter(|r| r.seq_length > 1).count(), "longest": rs.iter().map(|r| r.seq_length).max().unwrap_or(1)},
        "random_regions": rs.iter().filter(|r| r.lorand > 0.0 || r.hirand < 1.0).count(),
        "release_regions": rs.iter().filter(|r| r.trigger == Trigger::Release).count(),
        "keyswitches": {"range": prog.sw_range.map(|(a, b)| [a, b]), "default": prog.sw_default, "used": used},
        "controllers": ccs, "warnings": prog.warnings,
    })
}

fn info(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "sfz.info";
    let t = instrument_track(e, id, p)?;
    let s = e.session();
    let ins = s
        .track(t)
        .and_then(|tr| tr.instrument.as_ref())
        .filter(|i| i.plugin == SFZ)
        .ok_or_else(|| bad(id, "the track's instrument is not an SFZ instrument: load one with sfz.load"))?;
    let prog = program_of(ins).ok_or_else(|| bad(id, "the SFZ instrument has no mapping: load one with sfz.load"))?;
    let mut v = summary(&prog);
    let audio = ins.sample.and_then(|src| s.source(src));
    v["track"] = json!(t);
    v["source"] = json!(ins.sample);
    v["memory_mb"] = json!(audio.map(|a| mb(usize::try_from(a.frames).unwrap_or(0), usize::from(a.channels))));
    v["loaded"] = json!(ins.sample.is_some_and(|src| s.pool.contains(src)));
    Ok(v)
}

#[cfg(test)]
mod tests;
