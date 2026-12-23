use crate::Engine;
use crate::library;
use serde_json::{Value, json};
use soundcraft_midi::{Note, Sequence};
use soundcraft_model::{Clip, TrackId};
use soundcraft_time::{Range, TICKS_PER_QUARTER};
use std::collections::HashSet;
use std::path::PathBuf;

fn samples_dir() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../samples"))
}

/// Notes (pitch, start and length in ticks) on track `t`, in a MIDI clip at the session start.
fn add_notes(e: &mut Engine, t: TrackId, notes: &[(u8, i64, i64)]) {
    let mut seq = Sequence::default();
    for &(pitch, start, length) in notes {
        seq.notes.push(Note { pitch, velocity: 127, release_velocity: 64, channel: 0, start, length });
    }
    let s = e.session_mut();
    let cid = s.new_clip_id();
    crate::edit::place_clip(s, t, Clip::midi(cid, "notes", 0, 48_000 * 8, seq));
}

fn render(e: &Engine, secs: f64) -> Vec<Vec<f32>> {
    soundcraft_mix::render_range(e.session(), Range::new(0, (48_000.0 * secs) as i64), 512)
}

fn peak(ch: &[Vec<f32>], from: f64, to: f64) -> f32 {
    let (a, b) = ((from * 48_000.0) as usize, (to * 48_000.0) as usize);
    ch.iter().flat_map(|c| c.get(a..b.min(c.len())).unwrap_or_default()).fold(0.0f32, |m, v| m.max(v.abs()))
}

fn list(e: &mut Engine, p: Value) -> Value {
    e.execute("library.list", &p).unwrap()
}

#[test]
fn list_pages_through_every_sample_once() {
    let mut e = Engine::default();
    let all = library::entries().unwrap();
    let first = list(&mut e, json!({}));
    assert_eq!(first["total"], all.len());
    assert!(first["samples"].as_array().unwrap().len() < all.len(), "the default page is smaller than the library");
    let mut seen = Vec::new();
    let mut offset = 0;
    loop {
        let page = list(&mut e, json!({"limit": 7, "offset": offset}));
        let items = page["samples"].as_array().unwrap();
        assert!(items.len() <= 7);
        if items.is_empty() {
            break;
        }
        seen.extend(items.iter().map(|s| s["id"].as_str().unwrap().to_string()));
        offset += items.len();
    }
    let unique: HashSet<&String> = seen.iter().collect();
    assert_eq!(seen.len(), all.len(), "every sample once");
    assert_eq!(unique.len(), seen.len(), "no sample twice");
    assert!(list(&mut e, json!({"offset": all.len() + 5}))["samples"].as_array().unwrap().is_empty());

    let kicks = list(&mut e, json!({"category": "kick", "limit": 200}));
    let items = kicks["samples"].as_array().unwrap();
    assert!(!items.is_empty() && items.iter().all(|s| s["category"] == "kick" && s["rootNote"].is_u64()), "{kicks}");
    assert_eq!(kicks["categories"]["kick"], items.len());
    let big = list(&mut e, json!({"query": "BIG room", "category": "kick"}));
    let big = big["samples"].as_array().unwrap();
    assert!(!big.is_empty() && big.len() < items.len(), "a query narrows the category");
    assert!(list(&mut e, json!({"query": "no-such-sound-anywhere"}))["samples"].as_array().unwrap().is_empty());
    for bad in [json!({"limit": 0}), json!({"limit": 1000}), json!({"offset": -1}), json!({"category": "vocals"})] {
        assert!(e.execute("library.list", &bad).is_err(), "{bad}");
    }
}

#[test]
fn every_indexed_file_exists_with_a_licence() {
    let dir = samples_dir();
    let licences = std::fs::read_to_string(dir.join("LICENSES.md")).unwrap();
    let all = library::entries().unwrap();
    let mut ids = HashSet::new();
    let mut files = HashSet::new();
    for s in all {
        assert!(ids.insert(s.id.as_str()), "duplicate id {}", s.id);
        assert!(files.insert(s.file.as_str()), "two ids share {}", s.file);
        let path = dir.join(&s.file);
        let meta = std::fs::metadata(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        assert!(meta.len() > 0 && meta.len() < 1_000_000, "{} is {} bytes", s.file, meta.len());
        assert_eq!(s.licence, "CC0-1.0", "{}", s.id);
        assert!(!s.author.is_empty() && !s.source.is_empty(), "{}", s.id);
        assert!(licences.contains(&format!("`{}`", s.file)), "LICENSES.md has no row for {}", s.file);
        assert!(s.duration_sec > 0.0 && matches!(s.sample_rate, 44_100 | 48_000), "{}", s.id);
    }
    // No audio file sits in the folder without an index entry (and so without a licence row).
    for cat in std::fs::read_dir(&dir).unwrap().flatten().filter(|d| d.path().is_dir()) {
        for f in std::fs::read_dir(cat.path()).unwrap().flatten() {
            let rel = format!("{}/{}", cat.file_name().to_string_lossy(), f.file_name().to_string_lossy());
            assert!(files.contains(rel.as_str()), "{rel} is not in index.json");
        }
    }
}

#[test]
fn load_plays_the_whole_sample_and_undoes_in_one_step() {
    let mut e = Engine::default();
    let steps = e.undo_history().len();
    let r = e.execute("library.load", &json!({"id": "cymbal-missing"}));
    assert!(r.is_err(), "unknown id");
    let r = e.execute("library.load", &json!({"id": "crash-01"})).unwrap();
    assert_eq!(e.undo_history().len(), steps + 1, "one undo step");
    assert_eq!(e.undo_label(), Some("Load Library Sample"));
    let t = TrackId(r["track"].as_u64().unwrap());
    let ins = e.session().track(t).unwrap().instrument.clone().unwrap();
    assert_eq!(ins.plugin, "sampler");
    assert_eq!(ins.sample.map(|s| s.0), r["source"].as_u64());
    assert_eq!(r["playMode"], "one_shot");
    let assets = e.execute("assets.list", &json!({})).unwrap();
    assert!(assets["assets"].as_array().unwrap().iter().any(|a| a["id"] == r["source"]), "an imported asset: {assets}");
    // A sixteenth note at the root key: the crash rings on long after the note ends.
    add_notes(&mut e, t, &[(60, 0, TICKS_PER_QUARTER / 4)]);
    let out = render(&e, 2.0);
    assert!(peak(&out, 0.0, 0.1) > 0.1, "the sample plays");
    assert!(peak(&out, 0.8, 1.4) > 0.01, "one shot: still sounding well after note-off");
    e.execute("edit.undo", &json!({})).unwrap(); // the notes were placed directly: this undoes the load
    assert!(e.session().track(t).is_none(), "the track made for the sample goes");
    assert!(e.session().sources.is_empty(), "and its asset");
}

#[test]
fn load_into_an_instrument_track_tunes_to_the_root_note() {
    let mut e = Engine::default();
    e.execute("track.new", &json!({"kind": "instrument"})).unwrap();
    let t = e.session().tracks.last().unwrap().id;
    let tracks = e.session().tracks.len();
    let r = e.execute("library.load", &json!({"id": "kick-bigroom-01", "track": t.0})).unwrap();
    assert_eq!(e.session().tracks.len(), tracks, "no new track");
    let root = r["rootNote"].as_f64().unwrap() as u8;
    assert_eq!(Some(root), library::find("kick-bigroom-01").unwrap().root_note);
    add_notes(&mut e, t, &[(root, 0, TICKS_PER_QUARTER / 2)]);
    assert!(peak(&render(&e, 1.0), 0.0, 0.3) > 0.1, "the kick plays");
    let r = e.execute("library.load", &json!({"id": "snare-01", "track": t.0, "params": {"root_note": 40, "play_mode": 0}})).unwrap();
    assert_eq!(r["rootNote"], 40.0);
    assert_eq!(r["playMode"], "gate");
    e.execute("track.new", &json!({"kind": "audio"})).unwrap();
    let audio = e.session().tracks.last().unwrap().id;
    assert!(e.execute("library.load", &json!({"id": "snare-01", "track": audio.0})).is_err(), "an audio track has no sampler");
    assert!(e.execute("library.load", &json!({"id": "snare-01", "track": t.0, "params": {"nope": 1}})).is_err());
}

#[test]
fn as_track_clip_also_places_the_sample_on_a_new_audio_track() {
    let mut e = Engine::default();
    let steps = e.undo_history().len();
    let r = e.execute("library.load", &json!({"id": "loop-bigroom-01", "asTrackClip": true})).unwrap();
    assert_eq!(e.undo_history().len(), steps + 1, "still one undo step");
    assert_eq!(e.session().sources.len(), 1, "the clip and the sampler share one asset");
    let clip_track = TrackId(r["clipTrack"].as_u64().unwrap());
    let clips = e.session().track(clip_track).unwrap().clips();
    assert_eq!(clips.len(), 1);
    assert!(matches!(clips[0].content, soundcraft_model::ClipContent::Audio { source, .. } if Some(source.0) == r["source"].as_u64()));
    assert!(peak(&render(&e, 1.0), 0.0, 1.0) > 0.1, "the clip plays with no notes");
    let plain = e.execute("library.load", &json!({"id": "clap-01"})).unwrap();
    assert!(plain.get("clip").is_none(), "no clip unless asked");
}

#[test]
fn preview_returns_audio_and_measurements_without_touching_the_session() {
    let mut e = Engine::default();
    let steps = e.undo_history().len();
    let r = e.execute("library.preview", &json!({"id": "riser-noise-1bar"})).unwrap();
    assert!(r["dataBase64"].as_str().unwrap().starts_with("UklGR"), "a RIFF WAV");
    assert!(r["spectrogramPngBase64"].as_str().unwrap().starts_with("iVBOR"), "a PNG");
    let peak = r["measurements"]["peakDbfs"].as_f64().unwrap();
    assert!(peak < 0.0 && peak > -3.0, "peak-normalised just under full scale: {peak}");
    assert!(r["durationSec"].as_f64().unwrap() > 1.0);
    assert!(e.session().sources.is_empty());
    assert_eq!(e.undo_history().len(), steps);
    let quiet = e.execute("library.preview", &json!({"id": "riser-noise-1bar", "audio": false, "spectrogram": false})).unwrap();
    assert!(quiet.get("dataBase64").is_none() && quiet.get("spectrogramPngBase64").is_none());
    assert!(e.execute("library.preview", &json!({"id": "riser-noise-1bar", "sampleRate": 8000})).is_err());
}

#[test]
fn provide_takes_only_library_files() {
    assert!(library::provide("../../etc/passwd", vec![1, 2, 3]).is_err());
    let file = &library::entries().unwrap()[0].file;
    let bytes = std::fs::read(samples_dir().join(file)).unwrap();
    library::provide(file, bytes).unwrap();
    assert!(library::provided(file));
}

#[test]
fn load_names_its_new_track_after_the_sample_and_says_so() {
    let mut e = Engine::default();
    let r = e.execute("library.load", &json!({"id": "kick-bigroom-01", "asTrackClip": true})).unwrap();
    let name = library::find("kick-bigroom-01").unwrap().name.clone();
    assert_eq!(r["trackName"], name.as_str(), "{r}");
    assert!(r["clipTrackName"].as_str().is_some_and(|n| n.starts_with(name.as_str())), "{r}");
    // A later command takes the name it was given back.
    e.execute("midi.new_clip", &json!({"track": r["trackName"], "notes": [{"pitch": 36, "start_ticks": 0}]})).unwrap();
}
