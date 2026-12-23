//! Accuracy of `audio.transcribe` and `audio.separate` on audio synthesized here.
use crate::Engine;
use crate::cmd::audio_analysis::tests::{asset, clicks, mix_at, tone};
use serde_json::{Value, json};

fn track(e: &mut Engine, plugin: &str) -> u64 {
    e.execute("track.new", &json!({"kind": "instrument"})).unwrap();
    let t = e.session().tracks.last().unwrap().id.0;
    e.execute("mix.instrument", &json!({"track": t, "plugin": plugin})).unwrap();
    t
}

/// Expected (pitch, start, end) notes found: a note sounding at the midpoint within a semitone.
fn hits(expected: &[(u8, f32, f32)], notes: &[Value]) -> (usize, usize) {
    let mut near = 0;
    let mut exact = 0;
    for (p, a, b) in expected {
        let mid = f64::from((a + b) / 2.0);
        let d = notes
            .iter()
            .filter(|n| n["startSec"].as_f64().unwrap() <= mid && n["endSec"].as_f64().unwrap() >= mid)
            .map(|n| (n["pitch"].as_i64().unwrap() - i64::from(*p)).abs())
            .min();
        near += usize::from(d.is_some_and(|d| d <= 1));
        exact += usize::from(d == Some(0));
    }
    (near, exact)
}

#[test]
fn transcribes_a_melody_into_a_quantized_midi_clip_in_one_undo_step() {
    let melody = [60u8, 62, 64, 65, 67, 69, 71, 72, 67, 64, 62, 60, 72, 76, 79, 74];
    let mut x = Vec::new();
    let mut expected = Vec::new();
    for (i, n) in melody.iter().enumerate() {
        let at = i as f32 * 0.5;
        mix_at(&mut x, &tone(f32::from(*n), 0.45, 1, 0.4), at);
        expected.push((*n, at, at + 0.45));
    }
    let mut e = Engine::default();
    let a = asset(&mut e, "melody", x);
    let keys = track(&mut e, "subtractive_synth");
    let steps = e.undo_history().len();
    let plain = e.execute("audio.transcribe", &json!({"asset": a, "part": "melody"})).unwrap();
    assert_eq!(e.undo_history().len(), steps, "no clip, no undo step");
    let r = e
        .execute("audio.transcribe", &json!({"asset": a, "part": "melody", "quantize": "1/8", "createClip": {"track": keys, "startBar": 1}}))
        .unwrap();
    assert_eq!(e.undo_history().len(), steps + 1);
    let notes = r["notes"].as_array().unwrap();
    let (near, exact) = hits(&expected, notes);
    println!("melody: {near}/{} within a semitone, {exact} exact ({} notes found; tempo {})", expected.len(), notes.len(), plain["tempo"]);
    assert!(near * 10 >= expected.len() * 9);
    assert!(notes.iter().all(|n| n["start_ticks"].as_i64().unwrap() % 480 == 0), "quantized to 1/8");
    let clip = r["clip"].as_u64().unwrap();
    let written = e.execute("midi.notes", &json!({"clip": clip})).unwrap();
    assert_eq!(written["notes"].as_array().map(Vec::len), Some(notes.len()));
}

#[test]
fn transcribes_a_bass_line_and_block_chords() {
    let bass = [36u8, 43, 41, 38, 40, 45, 43, 36];
    let mut x = Vec::new();
    let mut expected = Vec::new();
    for (i, n) in bass.iter().enumerate() {
        let at = i as f32;
        mix_at(&mut x, &tone(f32::from(*n), 0.9, 6, 0.4), at);
        expected.push((*n, at, at + 0.9));
    }
    let mut e = Engine::default();
    let a = asset(&mut e, "bass", x);
    let r = e.execute("audio.transcribe", &json!({"asset": a, "part": "bass"})).unwrap();
    let (near, exact) = hits(&expected, r["notes"].as_array().unwrap());
    println!("bass: {near}/{} within a semitone, {exact} exact", expected.len());
    assert!(near * 10 >= expected.len() * 9);

    let (song, names) = crate::cmd::audio_analysis::tests::song();
    let b = asset(&mut e, "song", song);
    let r = e.execute("audio.transcribe", &json!({"asset": b, "part": "chords"})).unwrap();
    let notes = r["notes"].as_array().unwrap();
    let roots = [("C", 0), ("G", 7), ("Am", 9), ("F", 5)];
    let right = names
        .iter()
        .enumerate()
        .filter(|(i, n)| {
            let mid = *i as f64 * 2.0 + 1.0;
            let root = roots.iter().find(|(name, _)| name == *n).map_or(0, |r| r.1);
            notes.iter().any(|x| x["startSec"].as_f64().unwrap() <= mid && x["endSec"].as_f64().unwrap() > mid && x["pitch"] == 48 + root)
        })
        .count();
    println!("block chords: {right}/{} bars with the right root", names.len());
    assert!(right * 10 >= names.len() * 9);
}

/// Renders four bars at 120 BPM of the drum synth with `preset`: kick on 1 and 3, snare on 2 and
/// 4, closed hat on every eighth. Returns the audio and the expected (seconds, note) hits.
fn drum_pattern(preset: &str) -> (Vec<f32>, Vec<(f32, u8)>) {
    let mut e = Engine::default();
    let t = track(&mut e, "drum_synth");
    e.execute("instrument.load_preset", &json!({"track": t, "preset": preset})).unwrap();
    let mut notes = Vec::new();
    let mut expected = Vec::new();
    for eighth in 0..32 {
        let tick = eighth * 480;
        let secs = eighth as f32 * 0.25;
        notes.push(json!({"pitch": 42, "start_ticks": tick, "length_ticks": 240, "velocity": 90}));
        expected.push((secs, 42));
        if eighth % 2 == 0 {
            let p = if (eighth / 2) % 2 == 0 { 36 } else { 38 };
            notes.push(json!({"pitch": p, "start_ticks": tick, "length_ticks": 240, "velocity": 110}));
            expected.push((secs, p));
        }
    }
    e.execute("midi.new_clip", &json!({"track": t, "start": 0, "end": 8 * 48_000, "notes": notes})).unwrap();
    let out = soundcraft_mix::render_range(e.session(), soundcraft_time::Range::new(0, 8 * 48_000), 512);
    (crate::cmd::preview::mono(&out), expected)
}

#[test]
fn classifies_drum_hits_of_the_drum_synth() {
    for preset in ["init", "tight_kit"] {
        let (x, expected) = drum_pattern(preset);
        let mut e = Engine::default();
        let a = asset(&mut e, "drums", x);
        let r = e.execute("audio.transcribe", &json!({"asset": a, "part": "drums"})).unwrap();
        let found = r["notes"].as_array().unwrap();
        let class = |p: i64| if p == 46 { 42 } else { p };
        let mut per = std::collections::BTreeMap::new();
        for (t, p) in &expected {
            let ok = found
                .iter()
                .any(|n| (n["startSec"].as_f64().unwrap() - f64::from(*t)).abs() <= 0.035 && class(n["pitch"].as_i64().unwrap()) == i64::from(*p));
            let e = per.entry(*p).or_insert((0, 0));
            e.0 += usize::from(ok);
            e.1 += 1;
        }
        let right: usize = per.values().map(|v| v.0).sum();
        let extra = found.len().saturating_sub(right);
        println!("drums ({preset}): {right}/{} hits classed right, per note {per:?}, {extra} extra notes", expected.len());
        assert!(right * 100 >= expected.len() * 85, "{preset}");
    }
}

#[test]
fn separates_into_muted_tracks_that_sum_back_in_one_undo_step() {
    let mut x = tone(45.0, 4.0, 6, 0.3);
    mix_at(&mut x, &clicks(120.0, 4.0, 0.5), 0.0);
    let mut e = Engine::default();
    let a = asset(&mut e, "loop", x.clone());
    let (tracks, steps) = (e.session().tracks.len(), e.undo_history().len());
    let r = e.execute("audio.separate", &json!({"asset": a})).unwrap();
    assert_eq!(e.undo_history().len(), steps + 1);
    assert_eq!(e.session().tracks.len(), tracks + 4);
    assert!(e.session().tracks.iter().skip(tracks).all(|t| t.mixer.mute));
    let part = |name: &str| {
        let id = r["parts"].as_array().unwrap().iter().find(|p| p["part"] == name).unwrap()["asset"].as_u64().unwrap();
        e.session().pool.get(soundcraft_model::SourceId(id)).unwrap().buffer.channels[0].clone()
    };
    let (h, p, b, rest) = (part("harmonic"), part("percussive"), part("bass"), part("rest"));
    let err: f32 = x.iter().zip(h.iter().zip(&p)).map(|(o, (h, p))| (o - h - p).powi(2)).sum();
    let total: f32 = x.iter().map(|v| v * v).sum();
    println!("separate: harmonic + percussive reconstruct the input to {:.1} dB", 10.0 * (err / total).log10());
    assert!(err < total * 1e-3);
    let err2: f32 = h.iter().zip(b.iter().zip(&rest)).map(|(h, (b, r))| (h - b - r).powi(2)).sum();
    assert!(err2 < total * 1e-6, "bass + rest = harmonic");
    assert!(e.execute("audio.separate", &json!({"asset": a, "parts": ["vocals"]})).is_err());
}
