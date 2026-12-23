//! `audio.view` and `audio.table` on audio synthesized here.
use crate::Engine;
use crate::cmd::audio_analysis::tests::{asset, mix_at, tone};
use crate::cmd::audio_compare::tests::{BPM, Changes, bar_secs, decode64, save_png, song};
use serde_json::{Value, json};

fn picture(v: &Value) -> image::RgbImage {
    image::load_from_memory(&decode64(v["pngBase64"].as_str().unwrap())).unwrap().to_rgb8()
}

#[test]
fn pianoroll_rows_and_bar_columns_map_to_notes_and_bars() {
    let mut e = Engine::default();
    // G1 with harmonics and a C4 sine, 4 s.
    let mut x = tone(31.0, 4.0, 6, 0.4);
    mix_at(&mut x, &tone(60.0, 4.0, 1, 0.3), 0.0);
    let a = asset(&mut e, "two notes", x);
    let v = e
        .execute(
            "audio.view",
            &json!({"asset": a, "startSec": 0.0, "endSec": 4.0, "kind": "pianoroll", "notes": "C1-C5", "width": 800, "bpm": 120.0}),
        )
        .unwrap();
    save_png("view-two-notes", v["pngBase64"].as_str().unwrap());
    let img = picture(&v);
    assert_eq!((img.width(), img.height()), (v["width"].as_u64().unwrap() as u32, v["height"].as_u64().unwrap() as u32));
    let plot = &v["axes"]["plot"];
    let x = (plot["x"].as_u64().unwrap() + plot["width"].as_u64().unwrap() / 3) as u32;
    let rows = v["axes"]["pitch"]["rows"].as_array().unwrap();
    let brightness = |name: &str| {
        let r = rows.iter().find(|r| r["note"] == name).unwrap();
        let (y0, y1) = (r["y0"].as_u64().unwrap() as u32, r["y1"].as_u64().unwrap() as u32);
        (y0..=y1).map(|y| img.get_pixel(x, y).0.iter().map(|c| u32::from(*c)).sum::<u32>()).sum::<u32>() / (y1 - y0 + 1)
    };
    let all: Vec<(String, u32)> = rows.iter().map(|r| r["note"].as_str().unwrap().to_string()).map(|n| (n.clone(), brightness(&n))).collect();
    let best = all.iter().max_by_key(|r| r.1).unwrap();
    println!(
        "brightest row {best:?}; G1 {} Ab1 {} F#1 {}; C4 {} B3 {} C#4 {} D4 {}",
        brightness("G1"),
        brightness("Ab1"),
        brightness("F#1"),
        brightness("C4"),
        brightness("B3"),
        brightness("C#4"),
        brightness("D4")
    );
    assert_eq!(best.0, "G1");
    for n in ["B3", "C#4", "D4"] {
        assert!(brightness("C4") > brightness(n), "C4 against {n}");
    }
    for n in ["Ab1", "F#1"] {
        assert!(brightness("G1") > brightness(n) + 60, "G1 against {n}");
    }
    // Bar lines sit where the axes say seconds map: 120 BPM, a bar every 2 s.
    let (x0, spp) = (plot["x"].as_f64().unwrap(), v["axes"]["time"]["secPerPixel"].as_f64().unwrap());
    let bars = v["grid"]["bars"].as_array().unwrap();
    assert_eq!(bars.iter().map(|b| b["bar"].as_i64().unwrap()).collect::<Vec<_>>(), vec![1, 2, 3]);
    for b in bars {
        let want = x0 + b["sec"].as_f64().unwrap() / spp;
        assert!((b["x"].as_f64().unwrap() - want).abs() <= 1.0, "{b}");
    }
}

#[test]
fn table_reads_bass_chords_and_drums_of_the_loop() {
    let mut e = Engine::default();
    let a = asset(&mut e, "loop", song(4, Changes::default()));
    let t = e.execute("audio.table", &json!({"asset": a, "startSec": 0.0, "endSec": 4.0 * bar_secs(), "bpm": BPM, "downbeatSec": 0.0})).unwrap();
    let rows = t["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 64);
    assert_eq!(t["truncated"], false);
    // Bar 2 is G minor over G1.
    let bar2: Vec<&Value> = rows.iter().filter(|r| r["bar"] == 2).collect();
    println!("bar 2, beat 1: {}", serde_json::to_string(&bar2[..4]).unwrap());
    let g1 = bar2.iter().filter(|r| r["bass"][0] == "G1").count();
    assert!(g1 >= 13, "{g1} of 16 sixteenths read G1");
    let pcs = |r: &Value| r["pc"].as_array().unwrap().iter().map(|p| p[0].as_str().unwrap().to_string()).collect::<Vec<_>>();
    let gm = bar2.iter().filter(|r| ["G", "Bb", "D"].iter().all(|n| pcs(r).iter().any(|p| p == n))).count();
    assert!(gm >= 12, "{gm} of 16 sixteenths read G Bb D");
    // Kicks on the beat, hats on the off-beat eighth.
    for r in rows {
        let (s, kick, hat) = (r["s"].as_u64().unwrap(), r["kick"].as_f64().unwrap(), r["hat"].as_f64().unwrap());
        match s {
            1 => assert!(kick > 0.5, "{r}"),
            // A snare lights the hat lane a little (it has energy there); the hat itself more.
            3 => assert!(hat > 0.25 && kick < 0.3, "{r}"),
            _ => assert!(kick < 0.3, "{r}"),
        }
    }
    let beats =
        e.execute("audio.table", &json!({"asset": a, "startSec": 0.0, "endSec": 4.0 * bar_secs(), "bpm": BPM, "resolution": "beat"})).unwrap();
    assert_eq!(beats["rows"].as_array().unwrap().len(), 16);
}

#[test]
fn views_of_a_render_leave_the_session_untouched() {
    let mut e = crate::demo::demo_engine();
    let doc = e.session_arc();
    let (dirty, undo) = (e.is_dirty(), e.undo_history().len());
    for kind in ["pianoroll", "spectrogram", "chroma", "onsets"] {
        let v = e.execute("audio.view", &json!({"render": {"source": "master"}, "startBar": 1, "bars": 2, "kind": kind, "width": 640})).unwrap();
        assert!(v["pngBase64"].as_str().unwrap().starts_with("iVBORw0KGgo"), "{kind}");
        assert_eq!(v["grid"]["source"], "session");
    }
    let t = e.execute("audio.table", &json!({"render": {"source": "master"}, "startBar": 1, "bars": 2, "resolution": "beat"})).unwrap();
    assert!(!t["rows"].as_array().unwrap().is_empty());
    assert!(std::sync::Arc::ptr_eq(&doc, &e.session_arc()));
    assert_eq!((e.is_dirty(), e.undo_history().len()), (dirty, undo));
}

#[test]
fn rejects_bad_requests() {
    let mut e = Engine::default();
    let a = asset(&mut e, "loop", song(2, Changes::default()));
    for p in [
        json!({"asset": a, "startSec": 0.0, "endSec": 2.0}),
        json!({"asset": a, "startSec": 0.0, "endSec": 2.0, "kind": "waveform"}),
        json!({"asset": a, "startSec": 0.0, "endSec": 2.0, "kind": "pianoroll", "notes": "C9-C10"}),
        json!({"asset": a, "startSec": 0.0, "endSec": 2.0, "kind": "pianoroll", "width": 5000}),
        json!({"asset": a, "startSec": 0.0, "endSec": 2.0, "kind": "pianoroll", "layer": "vocals"}),
        json!({"asset": a, "startSec": 0.0, "endSec": 2.0, "kind": "pianoroll", "bpm": 5}),
        json!({"render": {}, "kind": "pianoroll"}),
        json!({"render": {}, "startSec": 0.0, "endSec": 31.0, "kind": "pianoroll"}),
    ] {
        assert!(e.execute("audio.view", &p).is_err(), "{p}");
    }
    assert!(e.execute("audio.table", &json!({"asset": a, "startSec": 0.0, "endSec": 2.0, "resolution": "bar"})).is_err());
}

fn refusal(e: &mut Engine, cmd: &str, p: &Value) -> String {
    let msg = e.execute(cmd, p).unwrap_err().to_string();
    assert!(msg.ends_with('.'), "a refusal ends with a full stop: {msg}");
    msg
}

#[test]
fn render_refusals_quote_a_valid_call() {
    use crate::cmd::perception::{RENDER_BARS_EXAMPLE, RENDER_MASTER, RENDER_SECS_EXAMPLE, RENDER_TRACKS};
    let mut e = crate::demo::demo_engine();
    let t = e.session().tracks[0].id.0;
    let both = refusal(&mut e, "audio.view", &json!({"render": {"source": "master", "tracks": [t]}, "startBar": 1, "bars": 1, "kind": "pianoroll"}));
    assert!(both.contains("goes with source: tracks") && both.contains(RENDER_TRACKS) && both.contains(RENDER_MASTER), "{both}");
    let none = refusal(&mut e, "audio.view", &json!({"render": {"source": "tracks"}, "startBar": 1, "bars": 1, "kind": "pianoroll"}));
    assert!(none.contains(RENDER_TRACKS), "{none}");
    let other = refusal(&mut e, "audio.view", &json!({"render": {"source": "drums"}, "startBar": 1, "bars": 1, "kind": "pianoroll"}));
    assert!(other.contains(RENDER_MASTER) && other.contains(RENDER_TRACKS), "{other}");
    for p in [
        json!({"render": {"source": "master"}, "kind": "pianoroll"}),
        json!({"render": {"source": "master"}, "startBar": 1, "kind": "pianoroll"}),
        json!({"render": {"source": "master"}, "startSec": 0.0, "kind": "pianoroll"}),
    ] {
        let range = refusal(&mut e, "audio.view", &p);
        assert!(range.contains(RENDER_BARS_EXAMPLE) && range.contains(RENDER_SECS_EXAMPLE), "{range}");
    }
    let table = refusal(&mut e, "audio.table", &json!({"render": {"source": "master"}}));
    assert!(table.contains(RENDER_BARS_EXAMPLE), "{table}");
    let long = refusal(&mut e, "audio.view", &json!({"render": {"source": "master"}, "startSec": 0.0, "endSec": 31.0, "kind": "pianoroll"}));
    assert!(long.contains("at most 30 s"), "{long}");

    // The quoted examples are calls that work once their track id is a real one; tracks alone
    // means source tracks.
    let mut bars: Value = serde_json::from_str(RENDER_BARS_EXAMPLE).unwrap();
    bars["render"]["tracks"] = json!([t]);
    bars["kind"] = json!("pianoroll");
    assert_eq!(e.execute("audio.view", &bars).unwrap()["source"]["render"], "tracks");
    let mut secs: Value = serde_json::from_str(RENDER_SECS_EXAMPLE).unwrap();
    secs["kind"] = json!("spectrogram");
    assert_eq!(e.execute("audio.view", &secs).unwrap()["source"]["render"], "master");
    let implied = json!({"render": {"tracks": [t]}, "startBar": 1, "bars": 1, "kind": "chroma"});
    assert_eq!(e.execute("audio.view", &implied).unwrap()["source"]["render"], "tracks");
    for kind in ["audio.view", "audio.table"] {
        let hint = crate::cmd::command_specs().iter().find(|c| c.id == kind).unwrap().params;
        assert!(hint.contains(r#"{"render":{"source":"tracks","tracks":[21]},"startBar":1,"bars":4"#), "{kind}: {hint}");
        assert!(hint.contains(r#"{"render":{"source":"master"},"startSec":0,"endSec":4"#), "{kind}: {hint}");
    }
}

#[test]
fn unknown_render_tracks_list_the_real_ones() {
    let mut e = crate::demo::demo_engine();
    let msg = refusal(&mut e, "audio.view", &json!({"render": {"tracks": [9999]}, "startBar": 1, "bars": 1, "kind": "pianoroll"}));
    let first = &e.session().tracks[0];
    assert!(
        msg.contains("unknown track 9999") && msg.contains(&format!("{} ({})", first.id.0, first.name)) && msg.contains("session.inspect"),
        "{msg}"
    );
    assert!(msg.contains(&format!(" and {} more.", e.session().tracks.len() - 6)), "the demo has more than 6 tracks: {msg}");
}
