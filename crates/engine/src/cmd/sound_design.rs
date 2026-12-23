//! Sound-design commands for agents: sidechain keys (`mix.compressor_sidechain`) and factory
//! insert chains (`mix.chains`, `mix.load_chain`, such as the loud EDM master chain).
use super::mix::{slot_error, slot_of, track_slot};
use super::{CommandSpec, always, bad, has_tracks, str_param, track_param};

use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_dsp::SIDECHAIN_SOURCE;
use soundcraft_dsp::presets::insert_chains;
use soundcraft_model::{ChannelFormat, INSERT_SLOTS, Insert, TrackId, TrackKind};

/// Largest track id a key can name: insert parameters are `f32`, exact for whole numbers up to
/// 2^24.
const MAX_KEY_ID: u64 = 1 << 24;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            "mix.compressor_sidechain",
            "Compressor Sidechain",
            [],
            None,
            "{track?, slot: 0..9 | a..j (a Compressor insert), source: track id or name | null} → {track, slot, source} — the compressor detects on the source track's audio (after its inserts, before its fader and mute, so a muted ghost-kick track still keys) instead of its own input: classic sidechain pumping from a kick. source null removes the key. The key track can't itself be keyed from another track, and a deleted or inactive source leaves the compressor on its own input. Pumping without routing: the `ducker` insert (mix.insert {plugin: \"ducker\", params: {rate: 0..4 = 1/1, 1/2, 1/4, 1/8, 1/16 (default 2 = quarter notes), depth: 0..60 dB, attack: 0..50 ms, release: 10..2000 ms, curve: 0..100 % (0 straight recovery, 100 stays down longer)}}), synced to the tempo, silent when stopped",
            has_tracks,
            compressor_sidechain
        ),
        cmd!(
            query "mix.chains",
            "List Insert Chains",
            [],
            None,
            "{} → [{id, name, description, inserts: [{plugin, params}]}] — factory insert chains; load one with mix.load_chain. Their plugins include multiband_dynamics (three bands, crossovers low_freq 40..1000 Hz and high_freq 1000..12000 Hz, downward compression above down_threshold -60..0 dB at down_ratio 1..20, upward below up_threshold -80..0 dB at up_ratio 1..20, depth 0..100 %, per-band gains ±24 dB) and maximizer with true_peak 0|1 (detects 4x-interpolated peaks so true peaks stay under the ceiling)",
            always,
            chains
        ),
        cmd!(
            "mix.load_chain",
            "Load Insert Chain",
            [],
            None,
            "{track: id | name | \"master\", chain: id from mix.chains (edm_master), slot?: 0..9 | a..j} → {track, chain, slots: [{slot, plugin}]} — puts the chain's plugins, with its settings, into the track's insert slots in order: from `slot` on (replacing what is there), else into the first free slots. track \"master\" is the master fader (created when the session has none). One undo step",
            always,
            load_chain
        ),
    ]
}

fn compressor_sidechain(e: &mut Engine, p: &Value) -> Result<Value> {
    let cmd = "mix.compressor_sidechain";
    let (t, slot) = track_slot(e, p, cmd, INSERT_SLOTS)?;
    let source = match p.get("source") {
        None => return Err(bad(cmd, "`source` required: a track id or name, or null to remove the key")),
        Some(Value::Null) => None,
        Some(_) => Some(track_param(e, cmd, p, "source")?.ok_or_else(|| bad(cmd, "no such source track"))?),
    };
    if let Some(src) = source {
        if src == t {
            return Err(bad(cmd, "a track can't key its own compressor: that is the compressor's normal input"));
        }
        if src.0 >= MAX_KEY_ID {
            return Err(bad(cmd, format!("track id {} is too large to be a key (at most {})", src.0, MAX_KEY_ID - 1)));
        }
        if e.session().track(src).is_some_and(|s| matches!(s.kind, TrackKind::Master | TrackKind::Vca)) {
            return Err(bad(cmd, "a master fader or VCA has no audio to key from"));
        }
    }
    let ins = e
        .session_mut()
        .track_mut(t)
        .and_then(|tr| tr.mixer.inserts.get_mut(slot))
        .and_then(Option::as_mut)
        .ok_or_else(|| bad(cmd, "empty slot: insert a compressor first with mix.insert {plugin: \"compressor\"}"))?;
    if ins.plugin != "compressor" {
        return Err(bad(cmd, format!("slot holds `{}`: only the `compressor` takes a sidechain key", ins.plugin)));
    }
    match source {
        Some(src) => ins.params.insert(SIDECHAIN_SOURCE.to_string(), src.0 as f32),
        None => ins.params.remove(SIDECHAIN_SOURCE),
    };
    Ok(json!({"track": t, "slot": slot, "source": source}))
}

fn chains(_: &mut Engine, _: &Value) -> Result<Value> {
    Ok(json!(
        insert_chains()
            .iter()
            .map(|c| json!({
                "id": c.id,
                "name": c.name,
                "description": c.description,
                "inserts": c.inserts.iter().map(|(plugin, params)| json!({"plugin": plugin, "params": params.iter().map(|(k, v)| (k.to_string(), json!(v))).collect::<serde_json::Map<_, _>>()})).collect::<Vec<_>>(),
            }))
            .collect::<Vec<_>>()
    ))
}

/// The track `track` names; `"master"` is the master fader, created when there is none.
fn chain_track(e: &mut Engine, cmd: &str, p: &Value) -> Result<TrackId> {
    if !str_param(p, "track").is_some_and(|n| n.eq_ignore_ascii_case("master")) {
        return track_param(e, cmd, p, "track")?.ok_or_else(|| bad(cmd, "`track` required: a track id or name, or \"master\""));
    }
    if let Some(m) = e.session().master() {
        return Ok(m.id);
    }
    Ok(e.session_mut().add_track(TrackKind::Master, ChannelFormat::Stereo, None))
}

fn load_chain(e: &mut Engine, p: &Value) -> Result<Value> {
    let cmd = "mix.load_chain";
    let wanted = str_param(p, "chain").ok_or_else(|| bad(cmd, "`chain` required: an id from mix.chains"))?;
    let chain = insert_chains().iter().find(|c| c.id == wanted).ok_or_else(|| {
        let ids: Vec<&str> = insert_chains().iter().map(|c| c.id).collect();
        bad(cmd, format!("no chain `{wanted}` (chains: {})", ids.join(", ")))
    })?;
    let start = match p.get("slot") {
        None | Some(Value::Null) => None,
        Some(_) => Some(slot_of(p, "slot", INSERT_SLOTS).ok_or_else(|| slot_error(cmd, INSERT_SLOTS))?),
    };
    let t = chain_track(e, cmd, p)?;
    let tr = e.session_mut().track_mut(t).ok_or_else(|| bad(cmd, "no track"))?;
    let n = chain.inserts.len();
    let slots: Vec<usize> = match start {
        Some(s) if s + n <= INSERT_SLOTS => (s..s + n).collect(),
        Some(s) => return Err(bad(cmd, format!("the chain has {n} plugins: from slot {s} they don't fit in {INSERT_SLOTS} slots"))),
        None => tr.mixer.inserts.iter().enumerate().filter(|(_, x)| x.is_none()).map(|(i, _)| i).take(n).collect(),
    };
    if slots.len() < n {
        return Err(bad(cmd, format!("the chain needs {n} free insert slots and the track has {}: pass `slot` to replace inserts", slots.len())));
    }
    let mut placed = Vec::new();
    for (&slot, (plugin, params)) in slots.iter().zip(chain.inserts) {
        let info = soundcraft_dsp::plugin_info(plugin).ok_or_else(|| bad(cmd, format!("unknown plugin `{plugin}`")))?;
        let mut ins = Insert::new(info.id);
        for pi in info.params {
            let v = params.iter().find(|(k, _)| *k == pi.id).map_or(pi.default, |(_, v)| *v);
            ins.params.insert(pi.id.to_string(), pi.clamp(v));
        }
        ins.preset = chain.name.to_string();
        if let Some(sl) = tr.mixer.inserts.get_mut(slot) {
            *sl = Some(ins);
        }
        placed.push(json!({"slot": slot, "plugin": info.id}));
    }
    Ok(json!({"track": t, "chain": chain.id, "slots": placed}))
}

#[cfg(test)]
mod tests;
