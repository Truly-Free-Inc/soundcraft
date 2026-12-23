//! Read-only queries for agents.
use super::{CommandInfo, CommandSpec, always, bad, command_specs, has_tracks, position_param, str_param, track_param};

use crate::cmd;
use serde_json::{Value, json};

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(query "session.inspect", "Inspect Session", [], None, "{detail?: summary|full}", always, |e, p| Ok(crate::inspect::session(e, str_param(p, "detail") == Some("full")))),
        cmd!(query "track.inspect", "Inspect Track", [], None, "{track}", has_tracks, |e, p| {
            let t = track_param(e, "track.inspect", p, "track")?.ok_or_else(|| bad("track.inspect", "`track` required"))?;
            crate::inspect::track(e, t).ok_or_else(|| bad("track.inspect", "no such track"))
        }),
        cmd!(query "clip.inspect", "Inspect Clip", [], None, "{clip}", always, |e, p| {
            let id = p.get("clip").and_then(Value::as_u64).ok_or_else(|| bad("clip.inspect", "`clip` id required"))?;
            crate::inspect::clip(e, soundcraft_model::ClipId(id)).ok_or_else(|| bad("clip.inspect", "no such clip"))
        }),
        cmd!(query "engine.commands", "List Commands", [], None, "{filter?}", always, |e, p| {
            let f = str_param(p, "filter").map(str::to_ascii_lowercase);
            let v: Vec<CommandInfo> = command_specs()
                .iter()
                .filter(|c| f.as_ref().is_none_or(|f| c.id.contains(f.as_str()) || c.label.to_ascii_lowercase().contains(f.as_str())))
                .map(|c| c.info(e))
                .collect();
            Ok(json!(v))
        }),
        cmd!(query "engine.history", "Undo History", ["Window"], None, "{}", always, |e, _| Ok(json!({"undo": e.undo_history(), "can_redo": e.can_redo()}))),
        cmd!(
            query "engine.plugins",
            "List Plugins",
            [],
            None,
            "{kind?: instrument|effect, query?: text in name or id, limit?, offset?: 0} — no params: every built-in plugin as a bare array; with any of them: {plugins, total, offset}, where total counts every match before limit/offset",
            always,
            plugins
        ),
        cmd!(
            query "assets.list",
            "List Audio Assets",
            [],
            None,
            "{} → {assets: [{id, name, channels, frames, sample_rate (Hz), original_sample_rate, duration_sec, loaded, clips}]} — the session's audio files (imported, recorded or rendered); clips counts the timeline clips that play each. Imported audio is converted to the session's rate, so sample_rate is always the session's and frames count at it; original_sample_rate is the file's own rate (null when not known, e.g. after reopening). Pass an id as `source` to sampler.load. soundfonts: [{asset, name, title, bytes, presets, tracks}] — SoundFont (.sf2) files loaded with soundfont.import or the host's soundcraft:open, for soundfont.load. sfz: [{asset, name, bytes, instruments}] — SFZ archives (.zip) imported with sfz.import or soundcraft:open, for sfz.load (kept in memory, not saved: a loaded SFZ instrument's samples are session audio)",
            always,
            |e, _| {
                let s = e.session();
                let uses = |id| {
                    s.tracks
                        .iter()
                        .flat_map(|t| t.clips())
                        .filter(|c| matches!(c.content, soundcraft_model::ClipContent::Audio { source, .. } if source == id))
                        .count()
                };
                let assets: Vec<Value> = s
                    .sources
                    .iter()
                    .map(|x| {
                        let secs = x.frames as f64 / f64::from(x.sample_rate.max(1));
                        json!({
                            "id": x.id, "name": x.name, "channels": x.channels, "frames": x.frames, "sample_rate": x.sample_rate,
                            "original_sample_rate": e.original_rates.get(&x.id.0), "duration_sec": secs, "loaded": s.pool.contains(x.id), "clips": uses(x.id),
                        })
                    })
                    .collect();
                Ok(json!({"assets": assets, "soundfonts": super::soundfont::assets(e), "sfz": super::sfz::assets(e)}))
            }
        ),
        cmd!(query "engine.parity", "Parity Report", [], None, "{}", always, |_, _| Ok(crate::catalog::parity_json())),
        cmd!(query "session.format_time", "Format Time", [], None, "{at: samples, format?: bars_beats|min_secs|timecode|feet_frames|samples}", always, |e, p| {
            let at = position_param(e, "session.format_time", p, "at")?.unwrap_or(0);
            let s = e.session();
            let f = str_param(p, "format").and_then(soundcraft_time::TimeFormat::from_id).unwrap_or(s.edit.main_counter);
            Ok(json!({"text": s.format_position(at, f)}))
        }),
    ]
}

fn plugins(_: &mut crate::Engine, p: &Value) -> crate::Result<Value> {
    let entry = |p: &soundcraft_dsp::PluginInfo| json!({"id": p.id, "name": p.name, "category": p.category, "instrument": p.is_instrument, "params": p.params});
    let all = soundcraft_dsp::plugins();
    if !["kind", "query", "limit", "offset"].iter().any(|k| p.get(*k).is_some_and(|v| !v.is_null())) {
        return Ok(json!(all.iter().map(|x| entry(x)).collect::<Vec<_>>()));
    }
    let instrument = match str_param(p, "kind") {
        None => None,
        Some("instrument") => Some(true),
        Some("effect") => Some(false),
        Some(k) => return Err(bad("engine.plugins", format!("unknown kind `{k}`: use instrument or effect"))),
    };
    let q = str_param(p, "query").map(str::to_lowercase);
    let count = |k: &str| p.get(k).and_then(Value::as_u64).map(|n| usize::try_from(n).unwrap_or(usize::MAX));
    let matches: Vec<_> = all
        .iter()
        .filter(|x| instrument.is_none_or(|i| x.is_instrument == i))
        .filter(|x| q.as_deref().is_none_or(|q| x.name.to_lowercase().contains(q) || x.id.to_lowercase().contains(q)))
        .collect();
    let offset = count("offset").unwrap_or(0);
    let page: Vec<_> = matches.iter().skip(offset).take(count("limit").unwrap_or(usize::MAX)).map(|x| entry(x)).collect();
    Ok(json!({"plugins": page, "total": matches.len(), "offset": offset}))
}

#[cfg(test)]
mod tests {
    use crate::Engine;
    use serde_json::json;

    #[test]
    fn plugins_filter_and_page_without_changing_the_default() {
        let mut e = Engine::default();
        let all = e.execute("engine.plugins", &json!({})).unwrap();
        let all = all.as_array().unwrap();
        let instruments = all.iter().filter(|p| p["instrument"] == true).count();
        let r = e.execute("engine.plugins", &json!({"kind": "instrument"})).unwrap();
        assert_eq!(r["total"], instruments);
        assert!(r["plugins"].as_array().unwrap().iter().all(|p| p["instrument"] == true));
        let r = e.execute("engine.plugins", &json!({"kind": "effect", "limit": 2, "offset": 1})).unwrap();
        assert_eq!(r["total"], all.len() - instruments);
        assert!(r["plugins"].as_array().unwrap().len() <= 2);
        assert_eq!(r["plugins"][0]["id"], all.iter().filter(|p| p["instrument"] == false).nth(1).unwrap()["id"]);
        let name = all[0]["name"].as_str().unwrap().to_uppercase();
        let r = e.execute("engine.plugins", &json!({"query": name})).unwrap();
        assert!(r["plugins"].as_array().unwrap().iter().any(|p| p["id"] == all[0]["id"]));
        assert!(e.execute("engine.plugins", &json!({"kind": "synth"})).is_err());
    }
}
