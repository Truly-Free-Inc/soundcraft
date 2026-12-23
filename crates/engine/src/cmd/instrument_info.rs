//! What an instrument track's built-in instrument is set to, and its factory presets, for agents:
//! `instrument.info`, `instrument.params`, `instrument.presets`, `instrument.load_preset`.
use super::{CommandSpec, always, bad, has_selection, str_param, track_param, tracks_required};

use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_dsp::presets::{factory_presets, kept_by_presets};
use soundcraft_dsp::{PluginInfo, Unit};
use soundcraft_model::{Insert, TrackId, TrackKind};

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            query "instrument.presets",
            "List Instrument Presets",
            [],
            None,
            "{instrument?: built-in instrument id (drum_synth, subtractive_synth, sampler, soundfont, sfz, fm_synth, wavetable_synth) | track id or name} → [{instrument, name, presets: [{id, name}]}] — factory presets of every built-in instrument, or of one; load one with instrument.load_preset. Dance music: subtractive_synth big_room_lead, melodic_pluck, wide_saw_stab, warm_pad, sub_bass, reese_bass, noise_riser (hold the note 4-5 s or more); drum_synth big_room_kick (note 36), edm_clap (39), edm_hats (42 closed, 46 open) — a drum preset sets the whole kit, so use one drum track per preset",
            always,
            presets
        ),
        cmd!(
            "instrument.load_preset",
            "Load Instrument Preset",
            [],
            None,
            "{track?, preset: id from instrument.presets} → {track, instrument, preset, params} — sets every parameter of the track's built-in instrument to the preset (parameters the preset leaves out go to their defaults); the sampler keeps its sample, the SoundFont player its font, bank and program. One undo step",
            has_selection,
            load_preset
        ),
        cmd!(
            query "instrument.info",
            "Instrument Info",
            [],
            None,
            "{track?} → {track, instrument, name, built_in, presets, note_map, sample, soundfont, sfz, algorithms} — algorithms (fm_synth only, else null): its 32 operator routings [{value, number, diagram}]; the algorithm parameter takes `value` (number - 1). A diagram such as `out 1+3; 2>1; 4+5>3; 6>5; fb 6` reads: operators 1 and 3 are heard, 2 modulates 1, 4 and 5 modulate 3, 6 modulates 5, 6 feeds back into itself. A modulator's opN_level sets its modulation index (100 = 4π radians, -0.75 dB per step); a carrier's sets its loudness. An operator runs at opN_coarse × (1 + opN_fine/100) times the note's frequency (opN_coarse rounds to a whole number; 0 means 0.5), or at opN_freq Hz when opN_fixed is 1. note_map lists which MIDI note plays which drum (drum_synth: 36 kick (also 35), 38 snare (40), 37 clap (39), 42 closed hat (44), 46 open hat, 41/43 floor tom, 45 low tom, 47/48 mid tom, 50 high tom, 49/57 crash, 51/59 ride); null for other instruments. sample: the sampler's (or SFZ player's) source id, or the wavetable synth's made table (see wavetable.list). sfz: for an SFZ instrument, what it maps (see sfz.info), else null. soundfont (the `soundfont` player only, else null): {asset, file, loaded, bank, program, preset, silent_keys: keys left silent because their pitch would overrun a sample loop at this rate, usually none}",
            has_selection,
            info
        ),
        cmd!(
            query "instrument.params",
            "Instrument Parameters",
            [],
            None,
            "{track?} → {track, instrument, params: [{id, name, value, default, min, max, unit, choices?, label?}]} — every parameter's effective value after clamping into min..max; unit: Db (dB), Hz, Ms (milliseconds), Percent (0..100), Semitones, Cents, Seconds, Ratio, Toggle (0|1), Choice (an index into choices; label names it), None (plain number such as a MIDI note 0..127). subtractive_synth unison (stacked saws): unison_voices 1..16 copies per note (1 = off), unison_detune 0..100 cents of the outermost copy (inner copies closer, the classic stacked-saw spacing), unison_spread 0..1 stereo width, unison_blend 0..1 (0 only the centre copies, 0.5 equal, 1 only the outer ones), unison_random_phase 0|1; osc waves Saw, Square, Sine, Triangle, Noise. drum_synth also has kick_punch 0..100 %, kick_drive 0..24 dB, clap_decay 50..2000 ms, clap_tone 500..4000 Hz",
            has_selection,
            params
        ),
    ]
}

/// The instrument track `cmd` acts on, and its built-in instrument.
fn built_in(e: &Engine, cmd: &str, p: &Value) -> Result<(TrackId, &'static PluginInfo)> {
    let t = tracks_required(e, cmd, p)?.first().copied().ok_or_else(|| bad(cmd, "no track"))?;
    let tr = e.session().track(t).ok_or_else(|| bad(cmd, "no track"))?;
    if tr.kind != TrackKind::Instrument {
        return Err(bad(cmd, super::not_instrument_track(t, &tr.name, tr.kind, "subtractive_synth")));
    }
    let plugin =
        tr.instrument.as_ref().map(|i| i.plugin.as_str()).ok_or_else(|| bad(cmd, "the track has no instrument: set one with mix.instrument."))?;
    let info = soundcraft_dsp::plugin_info(plugin)
        .ok_or_else(|| bad(cmd, format!("`{plugin}` is a hosted instrument: its parameters and presets live in the plugin")))?;
    Ok((t, info))
}

fn effective(info: &PluginInfo, ins: Option<&Insert>) -> Vec<Value> {
    info.params
        .iter()
        .map(|pi| {
            let value = pi.clamp(ins.and_then(|i| i.params.get(pi.id).copied()).unwrap_or(pi.default));
            let mut v = json!({"id": pi.id, "name": pi.name, "value": value, "default": pi.default, "min": pi.min, "max": pi.max, "unit": pi.unit});
            if pi.unit == Unit::Choice {
                v["choices"] = json!(pi.choices);
                v["label"] = json!(pi.choices.get(value as usize));
            }
            v
        })
        .collect()
}

fn preset_list(info: &PluginInfo) -> Vec<Value> {
    factory_presets(info.id).iter().map(|x| json!({"id": x.id, "name": x.name})).collect()
}

fn presets(e: &mut Engine, p: &Value) -> Result<Value> {
    let cmd = "instrument.presets";
    let instruments: Vec<&PluginInfo> = soundcraft_dsp::plugins().iter().copied().filter(|i| i.is_instrument).collect();
    let chosen: Vec<&PluginInfo> = match p.get("instrument") {
        None | Some(Value::Null) => instruments,
        Some(Value::String(id)) if soundcraft_dsp::plugin_info(id).is_some() => instruments.into_iter().filter(|i| i.id == id.as_str()).collect(),
        Some(Value::String(name)) if e.session().track_by_name(name).is_none() => {
            let ids: Vec<&str> = instruments.iter().map(|i| i.id).collect();
            return Err(bad(cmd, format!("`{name}` is neither a built-in instrument ({}) nor a track name.", ids.join(", "))));
        }
        Some(_) => {
            let t = track_param(e, cmd, p, "instrument")?.ok_or_else(|| bad(cmd, "no such instrument or track"))?;
            let plugin = e
                .session()
                .track(t)
                .and_then(|tr| tr.instrument.as_ref())
                .map(|i| i.plugin.clone())
                .ok_or_else(|| bad(cmd, "the track has no instrument"))?;
            let info = soundcraft_dsp::plugin_info(&plugin)
                .ok_or_else(|| bad(cmd, format!("`{plugin}` is a hosted instrument: its presets live in the plugin")))?;
            vec![info]
        }
    };
    if chosen.is_empty() {
        return Err(bad(cmd, "not a built-in instrument: instrument.presets with no params lists every built-in instrument."));
    }
    Ok(json!(chosen.iter().map(|i| json!({"instrument": i.id, "name": i.name, "presets": preset_list(i)})).collect::<Vec<_>>()))
}

/// How many preset ids a refusal for an unknown preset lists.
const PRESETS_SHOWN: usize = 12;

/// Refusal for a preset `plugin` doesn't have: its real preset ids (the first few), which other
/// built-in instrument has `wanted`, and the command that lists them all.
pub(crate) fn no_preset(plugin: &str, wanted: &str) -> String {
    let all = factory_presets(plugin);
    let mut msg = if all.is_empty() {
        format!("`{plugin}` has no preset `{wanted}`: it has no factory presets.")
    } else {
        let ids: Vec<&str> = all.iter().take(PRESETS_SHOWN).map(|x| x.id).collect();
        let more = all.len().saturating_sub(PRESETS_SHOWN);
        let more = if more > 0 { format!(" and {more} more") } else { String::new() };
        format!("`{plugin}` has no preset `{wanted}`. Its presets: {}{more}.", ids.join(", "))
    };
    let elsewhere: Vec<&str> = soundcraft_dsp::plugins()
        .iter()
        .filter(|i| i.is_instrument && i.id != plugin && factory_presets(i.id).iter().any(|x| x.id == wanted))
        .map(|i| i.id)
        .collect();
    if !elsewhere.is_empty() {
        msg.push_str(&format!(" `{wanted}` is a {} preset.", elsewhere.join(" and ")));
    }
    msg.push_str(&format!(" instrument.presets {{instrument: \"{plugin}\"}} lists them all."));
    msg
}

fn load_preset(e: &mut Engine, p: &Value) -> Result<Value> {
    let cmd = "instrument.load_preset";
    let wanted = str_param(p, "preset").ok_or_else(|| bad(cmd, "`preset` required: an id from instrument.presets."))?;
    let (t, info) = built_in(e, cmd, p)?;
    let preset = factory_presets(info.id).iter().find(|x| x.id == wanted).ok_or_else(|| bad(cmd, no_preset(info.id, wanted)))?;
    let ins = e.session_mut().track_mut(t).and_then(|tr| tr.instrument.as_mut()).ok_or_else(|| bad(cmd, "the track has no instrument"))?;
    for pi in info.params.iter().filter(|pi| !kept_by_presets(info.id).contains(&pi.id)) {
        let v = preset.params.iter().find(|(k, _)| *k == pi.id).map_or(pi.default, |(_, v)| *v);
        ins.params.insert(pi.id.to_string(), pi.clamp(v));
    }
    let ins = ins.clone();
    Ok(json!({"track": t, "instrument": info.id, "preset": preset.id, "params": effective(info, Some(&ins))}))
}

fn info(e: &mut Engine, p: &Value) -> Result<Value> {
    let cmd = "instrument.info";
    let t = tracks_required(e, cmd, p)?.first().copied().ok_or_else(|| bad(cmd, "no track"))?;
    let tr = e.session().track(t).ok_or_else(|| bad(cmd, "no track"))?;
    if tr.kind != TrackKind::Instrument {
        return Err(bad(cmd, super::not_instrument_track(t, &tr.name, tr.kind, "subtractive_synth")));
    }
    let ins = tr.instrument.as_ref().ok_or_else(|| bad(cmd, "the track has no instrument: set one with mix.instrument."))?;
    let built = soundcraft_dsp::plugin_info(&ins.plugin);
    let note_map = (ins.plugin == "drum_synth")
        .then(|| soundcraft_dsp::plugins::drums::DRUM_NOTE_MAP.iter().map(|(n, d)| json!({"note": n, "drum": d})).collect::<Vec<_>>());
    Ok(json!({
        "track": t,
        "instrument": ins.plugin,
        "name": built.map(|i| i.name),
        "built_in": built.is_some(),
        "presets": built.map(preset_list).unwrap_or_default(),
        "note_map": note_map,
        "sample": ins.sample,
        "soundfont": super::soundfont::describe(ins, e.session().sample_rate.hz() as f32),
        "algorithms": (ins.plugin == "fm_synth").then(fm_algorithms),
        "sfz": super::sfz::program_of(ins).as_ref().map(super::sfz::summary),
    }))
}

fn fm_algorithms() -> Vec<Value> {
    use soundcraft_dsp::plugins::fm;
    (1..=fm::ALGORITHM_COUNT).map(|n| json!({"value": n - 1, "number": n, "diagram": fm::algorithm_diagram(n)})).collect()
}

fn params(e: &mut Engine, p: &Value) -> Result<Value> {
    let (t, info) = built_in(e, "instrument.params", p)?;
    let ins = e.session().track(t).and_then(|tr| tr.instrument.as_ref());
    Ok(json!({"track": t, "instrument": info.id, "params": effective(info, ins)}))
}

#[cfg(test)]
mod tests {
    use crate::Engine;
    use serde_json::json;

    fn instrument_track(e: &mut Engine, plugin: &str) -> u64 {
        e.execute("track.new", &json!({"kind": "instrument"})).unwrap();
        let t = e.session().tracks.last().unwrap().id.0;
        e.execute("mix.instrument", &json!({"track": t, "plugin": plugin})).unwrap();
        t
    }

    #[test]
    fn loads_a_preset_in_one_undo_step_and_reports_effective_values() {
        let mut e = Engine::default();
        let t = instrument_track(&mut e, "subtractive_synth");
        let listed = e.execute("instrument.presets", &json!({"instrument": t})).unwrap();
        let preset = listed[0]["presets"].as_array().unwrap().iter().find(|x| x["id"] != "init").unwrap()["id"].as_str().unwrap().to_string();
        let before = e.execute("instrument.params", &json!({"track": t})).unwrap();
        let steps = e.undo_history().len();
        e.execute("instrument.load_preset", &json!({"track": t, "preset": preset})).unwrap();
        assert_eq!(e.undo_history().len(), steps + 1);
        let after = e.execute("instrument.params", &json!({"track": t})).unwrap();
        assert_ne!(before, after, "the preset changed something");
        for x in after["params"].as_array().unwrap() {
            let v = x["value"].as_f64().unwrap();
            assert!(x["min"].as_f64().unwrap() <= v && v <= x["max"].as_f64().unwrap(), "{x}");
        }
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(e.execute("instrument.params", &json!({"track": t})).unwrap(), before);
        assert!(e.execute("instrument.load_preset", &json!({"track": t, "preset": "no_such"})).is_err());
    }

    #[test]
    fn drum_info_lists_the_note_map() {
        let mut e = Engine::default();
        let t = instrument_track(&mut e, "drum_synth");
        let i = e.execute("instrument.info", &json!({"track": t})).unwrap();
        let map = i["note_map"].as_array().unwrap();
        assert!(map.iter().any(|x| x["note"] == 36 && x["drum"] == "kick"));
        let synth = instrument_track(&mut e, "subtractive_synth");
        assert!(e.execute("instrument.info", &json!({"track": synth})).unwrap()["note_map"].is_null());
        let all = e.execute("instrument.presets", &json!({})).unwrap();
        assert!(all.as_array().unwrap().len() >= 3, "every built-in instrument");
        let fm = instrument_track(&mut e, "fm_synth");
        let i = e.execute("instrument.info", &json!({"track": fm})).unwrap();
        assert_eq!(i["algorithms"].as_array().unwrap().len(), 32);
        assert!(i["algorithms"][0]["diagram"].as_str().unwrap().starts_with("out "));
    }

    #[test]
    fn every_synth_and_drum_preset_sounds_without_clipping() {
        for (plugin, pitches) in [("subtractive_synth", vec![48, 60, 64]), ("drum_synth", vec![36, 38, 42]), ("fm_synth", vec![48, 60, 64])] {
            for preset in soundcraft_dsp::presets::factory_presets(plugin) {
                let mut e = Engine::default();
                let t = instrument_track(&mut e, plugin);
                e.execute("instrument.load_preset", &json!({"track": t, "preset": preset.id})).unwrap();
                let notes: Vec<_> = pitches.iter().map(|p| json!({"pitch": p, "start_ticks": 0, "length_ticks": 960})).collect();
                e.execute("midi.new_clip", &json!({"track": t, "start": 0, "end": 96_000, "notes": notes})).unwrap();
                let out = soundcraft_mix::render_range(e.session(), soundcraft_time::Range::new(0, 96_000), 512);
                let peak = out.iter().flatten().fold(0.0f32, |m, v| m.max(v.abs()));
                assert!(peak > 1e-3 && peak < 1.0, "{plugin}/{}: peak {peak}", preset.id);
            }
        }
    }

    fn refusal(e: &mut Engine, cmd: &str, p: serde_json::Value) -> String {
        let msg = e.execute(cmd, &p).unwrap_err().to_string();
        assert!(msg.ends_with('.'), "a refusal ends with a full stop: {msg}");
        msg
    }

    #[test]
    fn unknown_presets_list_the_real_ones() {
        let mut e = Engine::default();
        let t = instrument_track(&mut e, "wavetable_synth");
        let msg = refusal(&mut e, "instrument.load_preset", json!({"track": t, "preset": "big_room_lead"}));
        let first = soundcraft_dsp::presets::factory_presets("wavetable_synth")[0].id;
        assert!(msg.contains("`wavetable_synth` has no preset `big_room_lead`. Its presets: ") && msg.contains(first), "{msg}");
        assert!(msg.contains("`big_room_lead` is a subtractive_synth preset."), "{msg}");
        assert!(msg.contains(r#"instrument.presets {instrument: "wavetable_synth"} lists them all."#), "{msg}");

        let synth = instrument_track(&mut e, "subtractive_synth");
        let all = soundcraft_dsp::presets::factory_presets("subtractive_synth");
        let msg = refusal(&mut e, "instrument.load_preset", json!({"track": synth, "preset": "no_such"}));
        assert!(msg.contains(all[11].id) && !msg.contains(&format!(", {},", all[12].id)), "the first 12 are listed: {msg}");
        assert!(msg.contains(&format!(" and {} more.", all.len() - 12)), "{msg}");

        let msg = refusal(&mut e, "instrument.presets", json!({"instrument": "wavetable"}));
        assert!(msg.contains("`wavetable` is neither a built-in instrument (") && msg.contains("wavetable_synth"), "{msg}");
    }

    #[test]
    fn unknown_tracks_list_the_real_ones() {
        let mut e = Engine::default();
        let msg = refusal(&mut e, "instrument.info", json!({"track": 9999}));
        assert!(msg.contains("no track with id 9999. The session has no tracks: make one with track.new."), "{msg}");
        e.execute("track.new", &json!({"kind": "midi", "name": "Bass"})).unwrap();
        let lead = instrument_track(&mut e, "wavetable_synth");
        let bass = e.session().tracks[0].id.0;
        let msg = refusal(&mut e, "instrument.info", json!({"track": 9999}));
        let lead_name = e.session().tracks[1].name.clone();
        assert!(msg.contains(&format!("no track with id 9999. Current tracks: {bass} (Bass), {lead} ({lead_name}). session.inspect")), "{msg}");
        let msg = refusal(&mut e, "instrument.info", json!({"track": "Lead"}));
        assert!(msg.contains("no track named `Lead`. Current tracks: "), "{msg}");
    }

    #[test]
    fn non_instrument_tracks_say_their_kind_and_how_to_make_one() {
        let mut e = Engine::default();
        e.execute("track.new", &json!({"kind": "midi", "name": "Notes"})).unwrap();
        let t = e.session().tracks[0].id.0;
        let want = format!("track {t} (Notes) is a midi track, and only instrument tracks have an instrument.");
        for (cmd, p) in [
            ("instrument.info", json!({"track": t})),
            ("instrument.load_preset", json!({"track": t, "preset": "init"})),
            ("wavetable.set", json!({"track": t, "table": "formant"})),
        ] {
            let msg = refusal(&mut e, cmd, p);
            assert!(msg.contains(&want) && msg.contains(r#"track.new {kind: "instrument", instrument: ""#), "{cmd}: {msg}");
        }
        let msg = refusal(&mut e, "wavetable.set", json!({"track": t, "table": "formant"}));
        assert!(msg.contains(r#"instrument: "wavetable_synth"}"#), "{msg}");
        let audio = e.execute("track.new", &json!({"kind": "audio", "name": "Vox"})).unwrap()["tracks"][0].as_u64().unwrap();
        let msg = refusal(&mut e, "wavetable.set", json!({"track": audio, "table": "formant"}));
        assert!(msg.contains(&format!("track {audio} (Vox) is an audio track, and only instrument tracks")), "{msg}");
    }
}
