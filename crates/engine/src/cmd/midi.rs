//! MIDI note editing (MIDI Editor, pencil on MIDI tracks).
use super::{CommandSpec, always, bad, clip_id, has_tracks, i64_or, range_param, tracks_required};

use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_midi::{Note, Sequence};
use soundcraft_model::{Clip, ClipContent, ClipId};
use soundcraft_time::TICKS_PER_QUARTER;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(query "midi.notes", "List MIDI Notes", [], None, "{clip} → notes with start and length in ticks (960 ticks per quarter note) from the clip start", always, notes),
        cmd!(
            "midi.new_clip",
            "New MIDI Clip",
            ["Clip"],
            None,
            "{track, start?, end?|length?, notes?: [{pitch, start_ticks, length_ticks?: 480, velocity?: 100, channel?: 0}]} (default: the edit selection, or 1 bar; given notes and no end/length, the clip grows to hold them, to the next bar line) → {clip, start, end, notes, notesPastClipEnd: notes at or after the clip end, which never play} — start/end/length are positions; note times are ticks from the clip start, 960 ticks per quarter note (notes also take start/length, as midi.notes returns them). Every note is checked first: one bad note fails the call, naming its index",
            has_tracks,
            new_clip
        ),
        cmd!(
            "midi.note_add",
            "Add Note",
            [],
            None,
            "{clip, pitch, start_ticks, length_ticks?: 480, velocity?: 100, channel?: 0} → {index, notes, notesPastClipEnd: notes at or after the clip end, which never play} — ticks from the clip start, 960 ticks per quarter note; for many notes use midi.notes_add",
            always,
            note_add
        ),
        cmd!(
            "midi.notes_add",
            "Add Notes",
            [],
            None,
            "{clip, notes: [{pitch, start_ticks, length_ticks?: 480, velocity?: 100, channel?: 0}]} → {added, notes, indices, notesPastClipEnd: notes at or after the clip end, which never play} — one undo step; ticks from the clip start, 960 ticks per quarter note (notes also take start/length, as midi.notes returns them). Every note is checked first: one bad note adds none and names its index",
            always,
            notes_add
        ),
        cmd!(
            "midi.note_edit",
            "Edit Note",
            [],
            None,
            "{clip, index, pitch?, start_ticks?, length_ticks?, velocity?} — 960 ticks per quarter note",
            always,
            note_edit
        ),
        cmd!("midi.note_delete", "Delete Notes", [], None, "{clip, indices: [n]}", always, note_delete),
        cmd!(
            "midi.notes_move",
            "Move Notes",
            [],
            None,
            "{clip, indices: [n], ticks?: 0, semitones?: 0} — 960 ticks per quarter note",
            always,
            notes_move
        ),
    ]
}

// Command hints spell out the tick resolution; keep them in step with the engine's.
const _: () = assert!(TICKS_PER_QUARTER == 960);

fn seq_mut<'a>(e: &'a mut Engine, id: ClipId, cmd: &str) -> Result<&'a mut Sequence> {
    match e.session_mut().find_clip_mut(id).map(|c| &mut c.content) {
        Some(ClipContent::Midi { sequence }) => Ok(sequence),
        Some(_) => Err(bad(cmd, "not a MIDI clip")),
        None => Err(bad(cmd, "no such clip")),
    }
}

fn notes(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = clip_id(p, "midi.notes")?;
    match e.session().find_clip(id).map(|(_, c)| &c.content) {
        Some(ClipContent::Midi { sequence }) => Ok(json!({"notes": sequence.notes})),
        _ => Err(bad("midi.notes", "not a MIDI clip")),
    }
}

fn new_clip(e: &mut Engine, p: &Value) -> Result<Value> {
    let t = tracks_required(e, "midi.new_clip", p)?.first().copied().ok_or_else(|| bad("midi.new_clip", "no track"))?;
    if !e.session().track(t).is_some_and(|x| x.kind.is_midi()) {
        return Err(bad("midi.new_clip", "not a MIDI or instrument track"));
    }
    let mut r = range_param(e, "midi.new_clip", p)?;
    if r.is_empty() {
        let s = e.session();
        let bar = soundcraft_time::GridValue::Note { value: soundcraft_time::NoteValue::Bar, dotted: false, triplet: false };
        let start = bar.line_at_or_before(r.start, s.sample_rate, &s.tempo, s.frame_rate);
        r = soundcraft_time::Range::new(start, bar.next_line(start, s.sample_rate, &s.tempo, s.frame_rate));
    }
    let notes = match p.get("notes") {
        None | Some(Value::Null) => None,
        Some(_) => Some(parse_notes("midi.new_clip", p)?),
    };
    // Without an end or length the clip grows to hold its notes, to the next bar line: a note past
    // a clip's end never plays, and nothing else would say so.
    let open_ended = ["end", "length"].iter().all(|k| p.get(*k).is_none_or(Value::is_null));
    if let (true, Some(n)) = (open_ended, &notes)
        && let Some(last) = n.iter().map(|x| x.start.saturating_add(x.length)).max()
    {
        let s = e.session();
        let base = s.tempo.samples_to_ticks(r.start, s.sample_rate);
        let needed = s.tempo.tick_to_samples(base.saturating_add(last), s.sample_rate);
        if needed > r.end {
            let bar = soundcraft_time::GridValue::Note { value: soundcraft_time::NoteValue::Bar, dotted: false, triplet: false };
            let line = bar.line_at_or_before(needed, s.sample_rate, &s.tempo, s.frame_rate);
            let end = if line < needed { bar.next_line(line, s.sample_rate, &s.tempo, s.frame_rate) } else { line };
            r = soundcraft_time::Range::new(r.start, end.max(needed));
        }
    }
    let mut seq = Sequence::default();
    if let Some(n) = &notes {
        seq.notes.extend_from_slice(n);
        seq.sort();
    }
    let s = e.session_mut();
    let id = s.new_clip_id();
    let name = s.track(t).map(|x| x.name.clone()).unwrap_or_default();
    crate::edit::place_clip(s, t, Clip::midi(id, name, r.start, r.len(), seq));
    let mut out = json!({"clip": id, "start": r.start, "end": r.end});
    if let Some(n) = notes {
        out["notes"] = json!(n.len());
        out["notesPastClipEnd"] = json!(past_end(e, id));
    }
    Ok(out)
}

/// Notes of clip `id` that start at or after its end: they never play.
fn past_end(e: &Engine, id: ClipId) -> usize {
    let s = e.session();
    let Some((_, clip)) = s.find_clip(id) else { return 0 };
    let ClipContent::Midi { sequence } = &clip.content else { return 0 };
    let base = s.tempo.samples_to_ticks(clip.start, s.sample_rate);
    let len = s.tempo.samples_to_ticks(clip.end(), s.sample_rate).saturating_sub(base);
    sequence.notes.iter().filter(|n| n.start >= len).count()
}

/// Reads `notes` for a bulk add, checking every note before any is used so a bad one changes nothing.
fn parse_notes(cmd: &str, p: &Value) -> Result<Vec<Note>> {
    let arr = p
        .get("notes")
        .and_then(Value::as_array)
        .ok_or_else(|| bad(cmd, "`notes` must be an array of {pitch, start_ticks, length_ticks?, velocity?, channel?}"))?;
    arr.iter().enumerate().map(|(i, v)| parse_note(v).map_err(|m| bad(cmd, format!("notes[{i}]: {m}")))).collect()
}

fn parse_note(v: &Value) -> std::result::Result<Note, String> {
    if !v.is_object() {
        return Err("must be an object {pitch, start_ticks, length_ticks?, velocity?, channel?}".into());
    }
    let int = |keys: &[&str]| -> std::result::Result<Option<i64>, String> {
        match keys.iter().find_map(|k| v.get(*k).filter(|x| !x.is_null()).map(|x| (*k, x))) {
            None => Ok(None),
            Some((k, x)) => x.as_i64().map(Some).ok_or_else(|| format!("`{k}` must be an integer")),
        }
    };
    let ranged = |keys: &[&str], lo: i64, hi: i64, default: Option<i64>| -> std::result::Result<i64, String> {
        match int(keys)? {
            Some(x) if (lo..=hi).contains(&x) => Ok(x),
            Some(x) => Err(format!("`{}` {x} is outside {lo}..={hi}", keys[0])),
            None => default.ok_or_else(|| format!("`{}` required", keys[0])),
        }
    };
    Ok(Note {
        pitch: ranged(&["pitch"], 0, 127, None)? as u8,
        velocity: ranged(&["velocity"], 1, 127, Some(100))? as u8,
        release_velocity: 64,
        channel: ranged(&["channel"], 0, 15, Some(0))? as u8,
        start: ranged(&["start_ticks", "start"], 0, i64::MAX, None)?,
        length: ranged(&["length_ticks", "length"], 1, i64::MAX, Some(TICKS_PER_QUARTER / 2))?,
    })
}

fn notes_add(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = clip_id(p, "midi.notes_add")?;
    let added = parse_notes("midi.notes_add", p)?;
    let seq = seq_mut(e, id, "midi.notes_add")?;
    seq.notes.extend_from_slice(&added);
    seq.sort();
    // Where the added notes ended up after sorting, as midi.notes indexes them.
    let mut taken = vec![false; seq.notes.len()];
    let mut indices = Vec::with_capacity(added.len());
    for a in &added {
        if let Some(j) = seq.notes.iter().enumerate().position(|(j, n)| !taken[j] && n == a) {
            taken[j] = true;
            indices.push(j);
        }
    }
    indices.sort_unstable();
    let total = seq.notes.len();
    Ok(json!({"added": added.len(), "notes": total, "indices": indices, "notesPastClipEnd": past_end(e, id)}))
}

fn note_add(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = clip_id(p, "midi.note_add")?;
    let n = Note {
        pitch: i64_or(p, "pitch", 60).clamp(0, 127) as u8,
        velocity: i64_or(p, "velocity", 100).clamp(1, 127) as u8,
        release_velocity: 64,
        channel: i64_or(p, "channel", 0).clamp(0, 15) as u8,
        start: i64_or(p, "start_ticks", 0).max(0),
        length: i64_or(p, "length_ticks", TICKS_PER_QUARTER / 2).max(1),
    };
    let seq = seq_mut(e, id, "midi.note_add")?;
    seq.notes.push(n);
    seq.sort();
    let index = seq.notes.iter().position(|x| *x == n).unwrap_or(0);
    let total = seq.notes.len();
    Ok(json!({"index": index, "notes": total, "notesPastClipEnd": past_end(e, id)}))
}

fn note_edit(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = clip_id(p, "midi.note_edit")?;
    let idx = p.get("index").and_then(Value::as_u64).ok_or_else(|| bad("midi.note_edit", "`index` required"))? as usize;
    let seq = seq_mut(e, id, "midi.note_edit")?;
    let n = seq.notes.get_mut(idx).ok_or_else(|| bad("midi.note_edit", "index out of range"))?;
    if let Some(v) = p.get("pitch").and_then(Value::as_i64) {
        n.pitch = v.clamp(0, 127) as u8;
    }
    if let Some(v) = p.get("start_ticks").and_then(Value::as_i64) {
        n.start = v.max(0);
    }
    if let Some(v) = p.get("length_ticks").and_then(Value::as_i64) {
        n.length = v.max(1);
    }
    if let Some(v) = p.get("velocity").and_then(Value::as_i64) {
        n.velocity = v.clamp(1, 127) as u8;
    }
    let edited = *n;
    seq.sort();
    Ok(json!({"note": edited, "index": seq.notes.iter().position(|x| *x == edited)}))
}

fn indices(p: &Value) -> Vec<usize> {
    p.get("indices").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_u64).map(|x| x as usize).collect()).unwrap_or_default()
}

fn note_delete(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = clip_id(p, "midi.note_delete")?;
    let idx = indices(p);
    let seq = seq_mut(e, id, "midi.note_delete")?;
    let before = seq.notes.len();
    let mut i = 0;
    seq.notes.retain(|_| {
        let keep = !idx.contains(&i);
        i += 1;
        keep
    });
    Ok(json!({"deleted": before - seq.notes.len()}))
}

fn notes_move(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = clip_id(p, "midi.notes_move")?;
    let idx = indices(p);
    let dt = i64_or(p, "ticks", 0);
    let ds = i64_or(p, "semitones", 0);
    let seq = seq_mut(e, id, "midi.notes_move")?;
    // Clamp the shared delta so the earliest selected note stops at tick 0 and the selection keeps its spacing.
    let earliest = seq.notes.iter().enumerate().filter(|(i, _)| idx.contains(i)).map(|(_, n)| n.start).min();
    let dt = match earliest {
        Some(m) => dt.max(0i64.saturating_sub(m).min(0)),
        None => dt,
    };
    for (i, n) in seq.notes.iter_mut().enumerate() {
        if idx.contains(&i) {
            n.start = n.start.saturating_add(dt).max(0);
            n.pitch = i64::from(n.pitch).saturating_add(ds).clamp(0, 127) as u8;
        }
    }
    let moved: Vec<Note> = seq.notes.iter().enumerate().filter(|(i, _)| idx.contains(i)).map(|(_, n)| *n).collect();
    seq.sort();
    // Where the moved notes ended up after sorting, so the editor can keep them selected.
    let mut taken = vec![false; seq.notes.len()];
    let mut indices = Vec::with_capacity(moved.len());
    for m in &moved {
        if let Some(j) = seq.notes.iter().enumerate().position(|(j, n)| !taken[j] && n == m) {
            taken[j] = true;
            indices.push(j);
        }
    }
    indices.sort_unstable();
    Ok(json!({"moved": idx.len(), "indices": indices}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use soundcraft_model::{ChannelFormat, TrackKind};

    #[test]
    fn create_clip_add_edit_move_delete() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let r = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap();
        let clip = r["clip"].as_u64().unwrap();
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": 0})).unwrap();
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": 64, "start_ticks": 480})).unwrap();
        e.execute("midi.note_edit", &json!({"clip": clip, "index": 0, "velocity": 30})).unwrap();
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [1], "semitones": 3})).unwrap();
        let n = e.execute("midi.notes", &json!({"clip": clip})).unwrap();
        assert_eq!(n["notes"][0]["velocity"], 30);
        assert_eq!(n["notes"][1]["pitch"], 67);
        e.execute("midi.note_delete", &json!({"clip": clip, "indices": [0]})).unwrap();
        assert_eq!(e.execute("midi.notes", &json!({"clip": clip})).unwrap()["notes"].as_array().map(Vec::len), Some(1));
        assert!(e.execute("midi.note_edit", &json!({"clip": clip, "index": 99})).is_err());
    }

    #[test]
    fn notes_move_left_past_zero_keeps_spacing() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let r = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap();
        let clip = r["clip"].as_u64().unwrap();
        for s in [100, 200, 300] {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": s})).unwrap();
        }
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0, 1], "ticks": -150})).unwrap();
        let n = e.execute("midi.notes", &json!({"clip": clip})).unwrap();
        let starts: Vec<i64> = n["notes"].as_array().unwrap().iter().map(|x| x["start"].as_i64().unwrap()).collect();
        assert_eq!(starts, [0, 100, 300]);
    }

    #[test]
    fn notes_move_without_left_overflow_does_not_shift_selection() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let clip = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap()["clip"].as_u64().unwrap();
        for s in [0, 100] {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": s})).unwrap();
        }
        seq_mut(&mut e, ClipId(clip), "test").unwrap().notes[0].start = -50;
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0, 1], "ticks": 0})).unwrap();
        let n = e.execute("midi.notes", &json!({"clip": clip})).unwrap();
        let starts: Vec<i64> = n["notes"].as_array().unwrap().iter().map(|x| x["start"].as_i64().unwrap()).collect();
        assert_eq!(starts, [0, 100]);
    }

    #[test]
    fn notes_move_huge_params_do_not_overflow() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let r = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap();
        let clip = r["clip"].as_u64().unwrap();
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": 480})).unwrap();
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0], "ticks": i64::MAX})).unwrap();
        let n = e.execute("midi.notes", &json!({"clip": clip})).unwrap();
        assert_eq!(n["notes"][0]["start"], i64::MAX);
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0], "semitones": i64::MAX})).unwrap();
        let n = e.execute("midi.notes", &json!({"clip": clip})).unwrap();
        assert_eq!(n["notes"][0]["pitch"], 127);
    }

    #[test]
    fn notes_move_reports_where_the_moved_notes_went() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let clip = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap()["clip"].as_u64().unwrap();
        for start in [0, 480, 960] {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": start})).unwrap();
        }
        let r = e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0], "ticks": 720})).unwrap();
        assert_eq!(r["indices"], json!([1]));
        let notes = e.execute("midi.notes", &json!({"clip": clip})).unwrap();
        assert_eq!(notes["notes"][1]["start"], 720);
    }

    #[test]
    fn notes_add_is_one_undo_step() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let clip = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap()["clip"].as_u64().unwrap();
        let chord: Vec<Value> = (0..36).map(|i| json!({"pitch": 36 + i, "start_ticks": 0, "length_ticks": 1920})).collect();
        let steps = e.undo_history().len();
        let r = e.execute("midi.notes_add", &json!({"clip": clip, "notes": chord})).unwrap();
        assert_eq!(r["added"], 36);
        assert_eq!(e.undo_history().len(), steps + 1);
        let n = e.execute("midi.notes", &json!({"clip": clip})).unwrap();
        assert_eq!(n["notes"].as_array().map(Vec::len), Some(36));
        e.execute("edit.undo", &json!({})).unwrap();
        let n = e.execute("midi.notes", &json!({"clip": clip})).unwrap();
        assert_eq!(n["notes"].as_array().map(Vec::len), Some(0));
    }

    #[test]
    fn a_bad_note_adds_none_and_names_its_index() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let clip = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap()["clip"].as_u64().unwrap();
        let notes = json!([{"pitch": 60, "start_ticks": 0}, {"pitch": 64, "start_ticks": 0}, {"pitch": 200, "start_ticks": 0}]);
        let err = e.execute("midi.notes_add", &json!({"clip": clip, "notes": notes})).unwrap_err().to_string();
        assert!(err.contains("notes[2]"), "{err}");
        let n = e.execute("midi.notes", &json!({"clip": clip})).unwrap();
        assert_eq!(n["notes"].as_array().map(Vec::len), Some(0));
        let clips = |e: &Engine| e.session().tracks.iter().map(|t| t.clips().len()).sum::<usize>();
        let before = clips(&e);
        let err = e.execute("midi.new_clip", &json!({"track": t.0, "notes": [{"pitch": 60}]})).unwrap_err().to_string();
        assert!(err.contains("notes[0]"), "{err}");
        assert_eq!(clips(&e), before);
    }

    #[test]
    fn new_clip_takes_notes_in_either_spelling() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let notes = json!([{"pitch": 67, "start_ticks": 960}, {"pitch": 60, "start": 0, "length": 960, "velocity": 90, "channel": 1}]);
        let r = e.execute("midi.new_clip", &json!({"track": t.0, "notes": notes})).unwrap();
        let n = e.execute("midi.notes", &json!({"clip": r["clip"]})).unwrap();
        assert_eq!(n["notes"].as_array().map(Vec::len), Some(2));
        assert!(n["notes"][0]["start"].as_i64() < n["notes"][1]["start"].as_i64(), "sorted by start");
        assert_eq!(n["notes"][0]["channel"], 1);
    }

    #[test]
    fn rejects_audio_tracks() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        assert!(e.execute("midi.new_clip", &json!({"track": t.0})).is_err());
    }
}
