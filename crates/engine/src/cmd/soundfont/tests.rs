use crate::Engine;
use serde_json::{Value, json};
use soundcraft_dsp::pitch_detect::yin;
use soundcraft_dsp::plugins::soundfont::fixture;
use soundcraft_time::Range;
use std::path::PathBuf;

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("sc-sf2-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn import_tiny(e: &mut Engine) -> u64 {
    let data = craft_scraft_format::b64::encode(&fixture::tiny());
    let r = e.execute("soundfont.import", &json!({"data": data, "name": "Tiny.sf2"})).unwrap();
    assert_eq!(r["presets"], 3, "{r}");
    r["asset"].as_u64().unwrap()
}

/// A new instrument track with one held note `pitch` for the first second.
fn track_with_note(e: &mut Engine, pitch: u8, velocity: u8) -> u64 {
    e.execute("track.new", &json!({"kind": "instrument", "format": "stereo"})).unwrap();
    let t = e.session().tracks.last().unwrap().id.0;
    let notes = json!([{"pitch": pitch, "velocity": velocity, "start_ticks": 0, "length_ticks": 1920}]);
    e.execute("midi.new_clip", &json!({"track": t, "start": 0, "end": 96_000, "notes": notes})).unwrap();
    t
}

fn render(e: &Engine) -> Vec<f32> {
    soundcraft_mix::render_range(e.session(), Range::new(0, 48_000), 512).swap_remove(0)
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
}

/// Energy at three times 440 Hz over energy at 440 Hz (Goertzel): near 0 for a sine, about a
/// third for a square.
fn third_harmonic(x: &[f32]) -> f32 {
    let at = |hz: f32| {
        let w = std::f32::consts::TAU * hz / 48_000.0;
        let (mut s1, mut s2) = (0.0f32, 0.0f32);
        for v in &x[9_600..24_000] {
            let s0 = v + 2.0 * w.cos() * s1 - s2;
            s2 = s1;
            s1 = s0;
        }
        (s1 * s1 + s2 * s2 - 2.0 * w.cos() * s1 * s2).max(0.0).sqrt()
    };
    at(1_320.0) / at(440.0)
}

fn pitch(x: &[f32]) -> f32 {
    yin(&x[9_600..14_400], 48_000.0, 50.0, 2_000.0, 0.15).unwrap_or(0.0)
}

#[test]
fn loads_a_font_plays_it_and_undoes() {
    let mut e = Engine::default();
    let asset = import_tiny(&mut e);
    let t = track_with_note(&mut e, 57, 110);
    let steps = e.undo_history().len();
    let r = e.execute("soundfont.load", &json!({"track": t, "asset": asset})).unwrap();
    assert_eq!((r["bank"].as_u64(), r["program"].as_u64(), r["preset"].as_str()), (Some(0), Some(0), Some("Test Sine")), "{r}");
    assert_eq!(e.undo_history().len(), steps + 1, "one undo step");
    let out = render(&e);
    assert!(rms(&out) > 0.01, "the font plays");
    assert!((pitch(&out) / 220.0 - 1.0).abs() < 0.01, "key 57 is 220 Hz: {}", pitch(&out));
    let info = e.execute("instrument.info", &json!({"track": t})).unwrap();
    assert_eq!(info["instrument"], "soundfont");
    assert_eq!(info["soundfont"]["preset"], "Test Sine", "{info}");
    assert_eq!(info["soundfont"]["loaded"], true);
    let params = e.execute("instrument.params", &json!({"track": t})).unwrap();
    let ids: Vec<&str> = params["params"].as_array().unwrap().iter().map(|x| x["id"].as_str().unwrap()).collect();
    for id in ["bank", "program", "gain", "reverb", "chorus"] {
        assert!(ids.contains(&id), "{id} in {ids:?}");
    }
    e.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(e.session().track(soundcraft_model::TrackId(t)).unwrap().instrument.as_ref().unwrap().plugin, "subtractive_synth");
}

#[test]
fn presets_and_set_preset() {
    let mut e = Engine::default();
    let asset = import_tiny(&mut e);
    let t = track_with_note(&mut e, 69, 110);
    let listed = e.execute("soundfont.presets", &json!({"asset": asset})).unwrap();
    let presets = listed["presets"].as_array().unwrap();
    assert_eq!(presets.len(), 3);
    assert_eq!(presets[2], json!({"bank": 128, "program": 0, "name": "Test Kit"}));
    e.execute("soundfont.load", &json!({"track": t, "asset": asset})).unwrap();
    assert_eq!(e.execute("soundfont.presets", &json!({"track": t})).unwrap()["asset"].as_u64(), Some(asset), "by track");
    let sine = render(&e);
    let r = e.execute("soundfont.set_preset", &json!({"track": t, "bank": 0, "program": 1})).unwrap();
    assert_eq!(r["preset"], "Test Square");
    let square = render(&e);
    assert!((pitch(&square) / 440.0 - 1.0).abs() < 0.01, "same pitch");
    let (a, b) = (third_harmonic(&sine), third_harmonic(&square));
    assert!(a < 0.05 && b > 0.2, "the sine, then the square: {a} {b}");
    assert!(e.execute("soundfont.set_preset", &json!({"track": t, "bank": 3, "program": 3})).is_err(), "no preset there");
    assert!(e.execute("soundfont.set_preset", &json!({"track": t, "bank": 0, "program": 200})).is_err(), "out of range");
    e.execute("soundfont.set_preset", &json!({"track": t, "bank": 128, "program": 0})).unwrap();
    e.execute("instrument.load_preset", &json!({"track": t, "preset": "hall"})).unwrap();
    let info = e.execute("instrument.info", &json!({"track": t})).unwrap();
    assert_eq!(
        (info["soundfont"]["asset"].as_u64(), info["soundfont"]["bank"].as_u64()),
        (Some(asset), Some(128)),
        "a preset keeps the font: {info}"
    );
    assert_eq!(e.execute("instrument.info", &json!({"track": t})).unwrap()["soundfont"]["preset"], "Test Kit");
}

#[test]
fn velocity_reaches_the_font() {
    let mut e = Engine::default();
    let asset = import_tiny(&mut e);
    let soft = track_with_note(&mut e, 69, 30);
    e.execute("soundfont.load", &json!({"track": soft, "asset": asset})).unwrap();
    let quiet = rms(&render(&e));
    let mut e = Engine::default();
    let loud = track_with_note(&mut e, 69, 127);
    e.execute("soundfont.load", &json!({"track": loud, "asset": asset})).unwrap();
    assert!(rms(&render(&e)) > 2.0 * quiet, "a harder note is louder");
}

#[test]
fn refuses_bad_input() {
    let mut e = Engine::default();
    let asset = import_tiny(&mut e);
    e.execute("track.new", &json!({"kind": "audio"})).unwrap();
    let audio = e.session().tracks.last().unwrap().id.0;
    let t = track_with_note(&mut e, 60, 100);
    let err = |e: &mut Engine, cmd: &str, p: Value| e.execute(cmd, &p).is_err();
    assert!(err(&mut e, "soundfont.load", json!({"track": audio, "asset": asset})), "an audio track");
    assert!(err(&mut e, "soundfont.load", json!({"track": t, "asset": 999_999})), "no such asset");
    assert!(err(&mut e, "soundfont.load", json!({"track": t})), "no asset");
    assert!(err(&mut e, "soundfont.load", json!({"track": t, "asset": asset, "bank": 9})), "no preset there");
    assert!(err(&mut e, "soundfont.import", json!({"data": "%%%"})), "not base64");
    assert!(err(&mut e, "soundfont.import", json!({"data": craft_scraft_format::b64::encode(b"RIFF....WAVE")})), "not a SoundFont");
    assert!(err(&mut e, "soundfont.import", json!({})), "nothing to import");
    assert!(err(&mut e, "soundfont.presets", json!({"track": t})), "the track's instrument is a synth");
    assert!(err(&mut e, "soundfont.set_preset", json!({"track": t, "bank": 0, "program": 0})), "not a SoundFont track");
    assert_eq!(e.session().track(soundcraft_model::TrackId(t)).unwrap().instrument.as_ref().unwrap().plugin, "subtractive_synth");
}

#[test]
fn imports_from_a_path_and_lists_assets() {
    let d = dir("path");
    let path = d.join("Path Font.sf2");
    let mut bytes = fixture::tiny();
    // Other bytes than the other tests' font (its title), so this is a new asset with this name.
    let title_at = bytes.windows(14).position(|w| w == b"Tiny Test Font").unwrap();
    bytes[title_at..title_at + 4].copy_from_slice(b"Path");
    std::fs::write(&path, &bytes).unwrap();
    let mut e = Engine::default();
    let r = e.execute("soundfont.import", &json!({"path": path.to_string_lossy()})).unwrap();
    assert_eq!(r["name"], "Path Font.sf2");
    assert_eq!(r["title"], "Path Test Font");
    let t = track_with_note(&mut e, 60, 100);
    e.execute("soundfont.load", &json!({"track": t, "asset": r["asset"]})).unwrap();
    let listed = e.execute("assets.list", &json!({})).unwrap();
    let mine = listed["soundfonts"].as_array().unwrap().iter().find(|x| x["asset"] == r["asset"]).cloned().unwrap();
    assert_eq!(mine["tracks"], json!([t]), "{listed}");
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn a_session_saves_its_font_and_reopens_with_it() {
    let d = dir("save");
    let mut e = Engine::default();
    let asset = import_tiny(&mut e);
    let t = track_with_note(&mut e, 69, 110);
    e.execute("soundfont.load", &json!({"track": t, "asset": asset, "bank": 0, "program": 1})).unwrap();
    let before = render(&e);
    let path = d.join("song.scraft");
    e.execute("session.save_as", &json!({"path": path.to_string_lossy()})).unwrap();
    assert!(d.join("SoundFonts/Tiny.sf2").is_file(), "saved beside Audio Files");
    let mut e2 = Engine::default();
    e2.execute("session.open", &json!({"path": path.to_string_lossy()})).unwrap();
    let after = render(&e2);
    let diff = before.iter().zip(&after).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
    assert!(rms(&after) > 0.01 && diff < 1e-5, "the same sound after reopening: {diff}");
    // Without its font the track is silent, says so, and the session still opens.
    std::fs::remove_dir_all(d.join("SoundFonts")).unwrap();
    let mut e3 = Engine::default();
    let missing = crate::io::open_session(&mut e3, &path).unwrap();
    assert!(missing.iter().any(|m| m.contains("Tiny.sf2")), "{missing:?}");
    assert_eq!(rms(&render(&e3)), 0.0);
    let info = e3.execute("instrument.info", &json!({"track": t})).unwrap();
    assert_eq!((info["soundfont"]["loaded"].as_bool(), info["soundfont"]["file"].as_str()), (Some(false), Some("Tiny.sf2")), "{info}");
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn a_bundle_carries_its_font() {
    let mut e = Engine::default();
    let asset = import_tiny(&mut e);
    let t = track_with_note(&mut e, 69, 110);
    e.execute("soundfont.load", &json!({"track": t, "asset": asset})).unwrap();
    let before = render(&e);
    let (bytes, fresh) = crate::io::session_bundle(e.session()).unwrap();
    let bytes = super::add_to_bundle(bytes, &fresh).unwrap();
    let mut e2 = Engine::default();
    let missing = crate::io::open_session_bytes(&mut e2, "song.scraftz", &bytes).unwrap();
    assert!(missing.is_empty(), "{missing:?}");
    let after = render(&e2);
    let diff = before.iter().zip(&after).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
    assert!(rms(&after) > 0.01 && diff < 1e-5, "{diff}");
}
