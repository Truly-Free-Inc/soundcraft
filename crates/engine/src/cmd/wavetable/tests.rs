use crate::Engine;
use serde_json::{Value, json};
use std::f32::consts::TAU;

const SR: f32 = 48_000.0;

/// A band-limited saw as a stereo asset; returns its id.
fn saw_asset(e: &mut Engine, hz: f32, secs: f32) -> u64 {
    let n = (secs * SR) as usize;
    let top = (SR / 2.0 / hz) as usize;
    let x: Vec<f32> = (0..n).map(|i| (1..=top).map(|h| (TAU * hz * h as f32 * i as f32 / SR).sin() / h as f32).sum::<f32>() * 0.4).collect();
    let buf = craft_audio::AudioBuffer { sample_rate: SR as u32, channels: vec![x.clone(), x] };
    crate::io::add_source(e.session_mut(), "lead.wav", buf, None, soundcraft_model::FileFormat::Wav).0
}

fn instrument_track(e: &mut Engine) -> u64 {
    e.execute("track.new", &json!({"kind": "instrument"})).unwrap();
    e.session().tracks.last().unwrap().id.0
}

fn param(e: &mut Engine, t: u64, id: &str) -> f64 {
    let ps = e.execute("instrument.params", &json!({"track": t})).unwrap();
    ps["params"].as_array().unwrap().iter().find(|x| x["id"] == id).unwrap()["value"].as_f64().unwrap()
}

fn render_peak(e: &Engine, t: u64, notes: &[u8]) -> f32 {
    let mut e = Engine::new(e.session().clone());
    let notes: Vec<Value> = notes.iter().map(|p| json!({"pitch": p, "start_ticks": 0, "length_ticks": 960})).collect();
    e.execute("midi.new_clip", &json!({"track": t, "start": 0, "end": 96_000, "notes": notes})).unwrap();
    let out = soundcraft_mix::render_range(e.session(), soundcraft_time::Range::new(0, 96_000), 512);
    assert!(out.iter().flatten().all(|v| v.is_finite()));
    out.iter().flatten().fold(0.0f32, |m, v| m.max(v.abs()))
}

#[test]
fn a_captured_table_plays_on_a_track_and_undoes() {
    let mut e = Engine::default();
    let a = saw_asset(&mut e, 220.0, 1.5);
    let t = instrument_track(&mut e);
    let r = e
        .execute(
            "wavetable.capture",
            &json!({"asset": a, "startSec": 0.2, "endSec": 1.2, "frames": 16, "method": "spread", "fundamental": "A3", "track": t, "osc": 1}),
        )
        .unwrap();
    println!("capture: {} frames at {} Hz, png {} chars", r["frames"], r["fundamentalHz"], r["framesPngBase64"].as_str().map_or(0, str::len));
    assert_eq!(r["frames"], 16);
    assert!((r["fundamentalHz"].as_f64().unwrap() - 220.0).abs() < 0.5, "{}", r["fundamentalHz"]);
    assert!(r["framesPngBase64"].as_str().is_some_and(|s| s.len() > 100));
    let table = r["table"].as_str().unwrap().to_string();
    let list = e.execute("wavetable.list", &json!({})).unwrap();
    assert!(list["made"].as_array().unwrap().iter().any(|m| m["id"] == table.as_str() && m["frames"] == 16));
    assert_eq!(param(&mut e, t, "osc1_table"), 6.0, "the oscillator plays the captured table");
    let peak = render_peak(&e, t, &[48, 55, 60]);
    assert!(peak > 1e-3 && peak < 1.0, "peak {peak}");
    // The largest table, timed (printed, not asserted).
    let t0 = std::time::Instant::now();
    let big = e.execute("wavetable.capture", &json!({"asset": a, "frames": 256})).unwrap();
    println!("capture: 256 spread frames with pitch detection in {:.0} ms", t0.elapsed().as_secs_f64() * 1000.0);
    assert_eq!(big["frames"], 256);
    e.execute("edit.undo", &json!({})).unwrap();
    // The capture (table and assignment) is one undo step.
    e.execute("edit.undo", &json!({})).unwrap();
    let list = e.execute("wavetable.list", &json!({})).unwrap();
    assert!(list["made"].as_array().unwrap().is_empty());
}

#[test]
fn wavetable_presets_and_tables_load_through_commands() {
    let mut e = Engine::default();
    let t = instrument_track(&mut e);
    // Setting a table makes the wavetable synth the track's instrument.
    let r = e.execute("wavetable.set", &json!({"track": t, "osc": 2, "table": "formant", "position": 40})).unwrap();
    assert_eq!(r["choice"], 3);
    assert_eq!(e.execute("instrument.info", &json!({"track": t})).unwrap()["instrument"], "wavetable_synth");
    assert_eq!(param(&mut e, t, "osc2_position"), 40.0);
    let presets = e.execute("instrument.presets", &json!({"instrument": "wavetable_synth"})).unwrap();
    let ids: Vec<String> = presets[0]["presets"].as_array().unwrap().iter().map(|p| p["id"].as_str().unwrap().to_string()).collect();
    assert!(ids.len() >= 11, "{ids:?}");
    e.execute("instrument.load_preset", &json!({"track": t, "preset": "growl_reese"})).unwrap();
    assert!(render_peak(&e, t, &[36]) > 1e-3);
    // A table designed from harmonics: frame 1 a sine, frame 2 a 16-harmonic saw.
    let saw: Vec<f64> = (1..=16).map(|h| 1.0 / f64::from(h)).collect();
    let r = e.execute("wavetable.from_harmonics", &json!({"harmonics": [[1.0], saw], "name": "Sine To Saw", "track": t, "osc": 1})).unwrap();
    assert_eq!(r["frames"], 2);
    assert_eq!(param(&mut e, t, "osc1_table"), 6.0);
    for bad in [
        json!({"harmonics": []}),
        json!({"harmonics": [[0.0, 0.0]]}),
        json!({"harmonics": [["x"]]}),
        json!({"harmonics": [[1.0]], "track": t, "osc": 3}),
    ] {
        assert!(e.execute("wavetable.from_harmonics", &bad).is_err(), "{bad}");
    }
    for bad in [json!({"track": t, "table": "nope"}), json!({"track": t, "table": "asset:99999"}), json!({"track": t, "table": "classic", "osc": 0})]
    {
        assert!(e.execute("wavetable.set", &bad).is_err(), "{bad}");
    }
}

#[test]
fn capture_refuses_what_it_cannot_cut() {
    let mut e = Engine::default();
    let a = saw_asset(&mut e, 110.0, 0.5);
    let silence = {
        let buf = craft_audio::AudioBuffer { sample_rate: SR as u32, channels: vec![vec![0.0; 48_000]] };
        crate::io::add_source(e.session_mut(), "quiet.wav", buf, None, soundcraft_model::FileFormat::Wav).0
    };
    for bad in [
        json!({"asset": a}),
        json!({"asset": a, "frames": 0}),
        json!({"asset": a, "frames": 300}),
        json!({"asset": a, "frames": 8, "method": "middle"}),
        json!({"asset": a, "frames": 8, "fundamental": "H2"}),
        json!({"asset": a, "frames": 200, "method": "cycle"}),
        json!({"asset": silence, "frames": 8}),
    ] {
        assert!(e.execute("wavetable.capture", &bad).is_err(), "{bad}");
    }
    assert!(e.execute("wavetable.list", &json!({})).unwrap()["made"].as_array().unwrap().is_empty(), "nothing was stored");
}

#[test]
fn a_made_table_reopens_bit_identical_at_another_session_rate() {
    let dir = std::env::temp_dir().join(format!("soundcraft-wavetable-rate-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("T.scraft").to_string_lossy().into_owned();
    let mut e = Engine::default();
    let harmonics: Vec<Value> = (1..=8).map(|f| json!((1..=24).map(|h| 1.0 / (h * f) as f64).collect::<Vec<_>>())).collect();
    let made = e.execute("wavetable.from_harmonics", &json!({"harmonics": harmonics, "name": "rate check"})).unwrap();
    let asset = soundcraft_model::SourceId(made["asset"].as_u64().unwrap());
    let before = e.session().pool.get(asset).unwrap().buffer.channels[0].clone();
    e.execute("session.save_as", &json!({"path": path})).unwrap();
    // The same session reopened at a different rate: ordinary audio is resampled, a table is not.
    let text = std::fs::read_to_string(&path).unwrap();
    let mut doc: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(doc["sample_rate"], 48_000, "the session file names its rate");
    doc["sample_rate"] = json!(96_000);
    std::fs::write(&path, serde_json::to_string(&doc).unwrap()).unwrap();
    let mut again = Engine::default();
    again.execute("session.open", &json!({"path": path})).unwrap();
    assert_eq!(again.session().sample_rate.hz(), 96_000);
    let src = again.session().sources.iter().find(|s| s.name.contains("rate check")).unwrap().id;
    let after = &again.session().pool.get(src).unwrap().buffer.channels[0];
    assert_eq!(after.len(), before.len(), "same frame count");
    assert!(after.iter().zip(&before).all(|(a, b)| a.to_bits() == b.to_bits()), "bit-identical");
    let list = again.execute("wavetable.list", &json!({})).unwrap();
    assert!(list["made"].as_array().unwrap().iter().any(|m| m["frames"] == 8), "{list}");
    let _ = std::fs::remove_dir_all(&dir);
}
