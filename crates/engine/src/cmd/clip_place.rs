//! `clip.place`: line a moment of an audio clip's source up with a bar and beat.
use super::{CommandSpec, always, bad};

use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_model::{ClipContent, ClipId};
use soundcraft_time::TimeFormat;

pub fn specs() -> Vec<CommandSpec> {
    vec![cmd!(
        "clip.place",
        "Place Clip At Bar",
        [],
        None,
        "{clip: audio clip id, sourceSec: seconds into the clip's audio file, atBar: bar number (1 = first), beat?: 1} → {clip, track, start, offset, length, startSec, offsetSec} — moves the clip so that moment of its file lands exactly on that bar and beat (on the session's tempo map), keeping the part of the file it plays; when that would put the clip before the session start, its start is trimmed instead. One undo step",
        always,
        place
    )]
}

fn place(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "clip.place";
    let cid = p.get("clip").and_then(Value::as_u64).map(ClipId).ok_or_else(|| bad(id, "`clip` required: an audio clip id"))?;
    let source_sec = p
        .get("sourceSec")
        .and_then(Value::as_f64)
        .filter(|s| s.is_finite() && *s >= 0.0)
        .ok_or_else(|| bad(id, "`sourceSec` required: seconds into the file, 0 or more"))?;
    let bar = p.get("atBar").and_then(Value::as_i64).filter(|b| *b >= 1).ok_or_else(|| bad(id, "`atBar` required: a bar number, 1 or more"))?;
    let beat = match p.get("beat").filter(|v| !v.is_null()) {
        None => 1,
        Some(v) => v.as_i64().filter(|b| *b >= 1).ok_or_else(|| bad(id, "`beat` must be 1 or more"))?,
    };
    let s = e.session();
    let target =
        s.parse_position(&format!("{bar}|{beat}|000"), TimeFormat::BarsBeats).map_err(|err| bad(id, format!("bar {bar} beat {beat}: {err}")))?;
    let (track, clip) = s.find_clip(cid).ok_or_else(|| bad(id, "no such clip"))?;
    let ClipContent::Audio { source, offset } = &clip.content else { return Err(bad(id, "not an audio clip")) };
    if clip.time_locked {
        return Err(bad(id, "the clip is time-locked (clip.time_lock)"));
    }
    let (source, offset) = (*source, *offset);
    let src = s.source(source).ok_or_else(|| bad(id, "the clip's audio file is missing"))?;
    let sr = f64::from(s.sample_rate.hz());
    let at = (source_sec * sr).round() as i64;
    if at >= i64::try_from(src.frames).unwrap_or(i64::MAX) {
        return Err(bad(id, format!("`sourceSec` {source_sec} is past the end of the file ({:.2} s)", src.frames as f64 / sr)));
    }
    // Timeline = start + (file sample - offset): put file sample `at` on `target`.
    let mut moved = clip.clone();
    let mut start = target - (at - offset);
    let (mut new_offset, mut length) = (offset, clip.length);
    if start < 0 {
        new_offset -= start;
        length += start;
        start = 0;
    }
    if length <= 0 {
        return Err(bad(id, "the clip would hold nothing once trimmed to the session start: pick a later bar"));
    }
    moved.start = start;
    moved.length = length;
    moved.content = ClipContent::Audio { source, offset: new_offset };
    let s = e.session_mut();
    if let Some(pl) = s.track_mut(track).and_then(|t| t.playlist_mut()) {
        pl.clips.retain(|c| c.id != cid);
    }
    crate::edit::place_clip(s, track, moved);
    Ok(
        json!({"clip": cid, "track": track, "start": start, "offset": new_offset, "length": length, "startSec": start as f64 / sr, "offsetSec": new_offset as f64 / sr}),
    )
}

#[cfg(test)]
mod tests {
    use crate::Engine;
    use serde_json::json;

    #[test]
    fn a_moment_of_the_file_lands_on_the_bar_and_beat_in_one_undo_step() {
        let mut e = Engine::default();
        e.execute("event.tempo", &json!({"bpm": 127.3})).unwrap();
        let x: Vec<f32> = (0..48_000 * 20).map(|i| (i as f32 * 0.01).sin() * 0.3).collect();
        let a = crate::io::add_source(
            e.session_mut(),
            "song",
            craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![x] },
            None,
            soundcraft_model::FileFormat::Wav,
        );
        e.execute("track.new", &json!({"kind": "audio"})).unwrap();
        let t = e.session().tracks.last().unwrap().id;
        let cid = e.session_mut().new_clip_id();
        crate::edit::place_clip(e.session_mut(), t, soundcraft_model::Clip::audio(cid, "song", a, 0, 0, 48_000 * 20));
        let bar =
            |e: &Engine, b: i64, beat: i64| e.session().parse_position(&format!("{b}|{beat}|000"), soundcraft_time::TimeFormat::BarsBeats).unwrap();
        let steps = e.undo_history().len();
        // 2 s into the file on bar 5 beat 3: the clip starts 2 s before that.
        let r = e.execute("clip.place", &json!({"clip": cid.0, "sourceSec": 2.0, "atBar": 5, "beat": 3})).unwrap();
        assert_eq!(e.undo_history().len(), steps + 1);
        assert_eq!(r["start"].as_i64().unwrap() + 96_000 - r["offset"].as_i64().unwrap(), bar(&e, 5, 3), "{r}");
        assert_eq!(r["offset"], 0);
        // 10 s into the file on bar 1: the start is trimmed to the session start.
        let r = e.execute("clip.place", &json!({"clip": cid.0, "sourceSec": 10.0, "atBar": 1})).unwrap();
        assert_eq!((r["start"].as_i64(), r["offset"].as_i64()), (Some(0), Some(480_000)), "{r}");
        assert_eq!(r["length"], 48_000 * 10);
        assert!(e.execute("clip.place", &json!({"clip": cid.0, "sourceSec": 99.0, "atBar": 1})).is_err(), "past the file");
        assert!(e.execute("clip.place", &json!({"clip": cid.0, "sourceSec": 1.0, "atBar": 0})).is_err());
    }
}
