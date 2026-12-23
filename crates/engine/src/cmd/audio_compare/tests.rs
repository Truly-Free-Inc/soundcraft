//! `audio.compare` on music synthesized here (no recorded or third-party audio): a 130 BPM loop
//! in E♭ major with bass, chords, a lead and drums, and copies of it with one thing changed.
use crate::Engine;
use crate::cmd::audio_analysis::tests::{SR, asset, mix_at, tone};
use serde_json::{Value, json};
use std::f32::consts::TAU;
use std::time::Instant;

pub(crate) const BPM: f32 = 130.0;
/// E♭, Gm, A♭ and B♭ triads around C5, one per bar.
const CHORDS: [[f32; 3]; 4] = [[63.0, 67.0, 70.0], [67.0, 70.0, 74.0], [68.0, 72.0, 75.0], [70.0, 74.0, 77.0]];
/// Bass roots in the low register: E♭1, G1, A♭1, B♭1.
const BASS: [f32; 4] = [27.0, 31.0, 32.0, 34.0];

/// What to change in [`song`].
#[derive(Default, Clone, Copy)]
pub(crate) struct Changes {
    /// (bar index, bass note) for that whole bar.
    pub bass: Option<(usize, f32)>,
    /// (bar index, beat index): that kick lands a sixteenth late.
    pub late_kick: Option<(usize, usize)>,
}

fn noise(len: usize, seed: u32) -> Vec<f32> {
    let mut s = seed.wrapping_mul(2_654_435_761).max(1);
    (0..len)
        .map(|_| {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            s as f32 / u32::MAX as f32 * 2.0 - 1.0
        })
        .collect()
}

fn kick() -> Vec<f32> {
    let mut phase = 0.0f32;
    (0..(0.3 * SR) as usize)
        .map(|i| {
            let t = i as f32 / SR;
            phase += TAU * (50.0 + 100.0 * (-t / 0.03).exp()) / SR;
            phase.sin() * (-t / 0.12).exp() * (t / 0.002).min(1.0) * 0.7
        })
        .collect()
}

fn snare(seed: u32) -> Vec<f32> {
    let a = (-TAU * 3000.0 / SR).exp();
    let mut lp = [0.0f32; 4];
    let mut last = 0.0f32;
    noise((0.25 * SR) as usize, seed)
        .iter()
        .enumerate()
        .map(|(i, n)| {
            let t = i as f32 / SR;
            // Differenced (bright above 1 kHz, little below 150 Hz), then low-passed four times.
            let mut v = n - last;
            last = *n;
            for s in &mut lp {
                *s = *s * a + v * (1.0 - a);
                v = *s;
            }
            (v * 3.0 + (TAU * 200.0 * t).sin() * 0.25) * (-t / 0.05).exp() * (t / 0.001).min(1.0)
        })
        .collect()
}

fn hat(seed: u32) -> Vec<f32> {
    let n = noise((0.08 * SR) as usize + 2, seed);
    n.windows(3).enumerate().map(|(i, w)| (w[2] - 2.0 * w[1] + w[0]) * 0.08 * (-(i as f32 / SR) / 0.015).exp()).collect()
}

/// `bars` bars of the loop at 130 BPM, starting on a downbeat at 0 s.
pub(crate) fn song(bars: usize, ch: Changes) -> Vec<f32> {
    let beat = 60.0 / BPM;
    let mut x = vec![0.0f32; (bars as f32 * 4.0 * beat * SR) as usize + (0.5 * SR) as usize];
    let (k, hats) = (kick(), hat(7));
    for bar in 0..bars {
        let t0 = bar as f32 * 4.0 * beat;
        let root = match ch.bass {
            Some((b, n)) if b == bar => n,
            _ => BASS[bar % 4],
        };
        for e in 0..8 {
            mix_at(&mut x, &tone(root, beat / 2.0 * 0.9, 6, 0.22), t0 + e as f32 * beat / 2.0);
        }
        for n in CHORDS[bar % 4] {
            mix_at(&mut x, &tone(n, 4.0 * beat - 0.02, 6, 0.045), t0);
        }
        for b in 0..4 {
            let at = t0 + b as f32 * beat;
            mix_at(&mut x, &tone(CHORDS[bar % 4][(b + bar) % 3] + 12.0, beat * 0.9, 3, 0.05), at);
            let late = if ch.late_kick == Some((bar, b)) { beat / 4.0 } else { 0.0 };
            mix_at(&mut x, &k, at + late);
            if b % 2 == 1 {
                mix_at(&mut x, &snare(bar as u32 * 4 + b as u32 + 1), at);
            }
            mix_at(&mut x, &hats, at + beat / 2.0);
        }
    }
    x
}

pub(crate) fn bar_secs() -> f64 {
    f64::from(4.0 * 60.0 / BPM)
}

/// Compares asset `r` against asset `c`, both read as `bars` bars at 130 BPM from 0 s.
fn compare_assets(e: &mut Engine, r: u64, c: u64, bars: usize, image: bool) -> Value {
    let end = bars as f64 * bar_secs() + 0.05;
    let side = |a: u64| json!({"asset": a, "startSec": 0.0, "endSec": end, "bpm": BPM, "downbeatSec": 0.0});
    e.execute("audio.compare", &json!({"reference": side(r), "candidate": side(c), "image": image})).unwrap()
}

pub(crate) fn save_png(name: &str, b64: &str) {
    if let Ok(dir) = std::env::var("SC_PERCEPTION_PNG_DIR") {
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(format!("{dir}/{name}.png"), decode64(b64)).unwrap();
    }
}

pub(crate) fn decode64(s: &str) -> Vec<u8> {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let val = |c: u8| ABC.iter().position(|a| *a == c).unwrap() as u32;
    let bytes: Vec<u8> = s.bytes().filter(|c| *c != b'=').collect();
    let mut out = Vec::new();
    for chunk in bytes.chunks(4) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, c)| n | (val(*c) << (18 - 6 * i)));
        for k in 0..chunk.len() - 1 {
            out.push((n >> (16 - 8 * k)) as u8);
        }
    }
    out
}

#[test]
fn identical_audio_scores_the_maximum() {
    let mut e = Engine::default();
    let x = song(8, Changes::default());
    let (a, b) = (asset(&mut e, "ref", x.clone()), asset(&mut e, "copy", x));
    let r = compare_assets(&mut e, a, b, 8, false);
    let o = &r["overall"];
    println!("identical: overall {o}");
    assert_eq!(r["barCount"], 8);
    for k in ["chroma", "bass"] {
        assert_eq!(o[k].as_f64(), Some(1.0), "{k}: {o}");
    }
    for lane in ["kick", "snare", "hat"] {
        assert_eq!(o["onsets"][lane].as_f64(), Some(1.0), "{lane}: {o}");
    }
    assert_eq!(o["bandDb"]["meanAbs"].as_f64(), Some(0.0));
    assert_eq!(o["loudnessDb"]["meanAbs"].as_f64(), Some(0.0));
    assert_eq!(o["score"].as_f64(), Some(1.0));
    assert!(r["worst"].as_array().unwrap().is_empty(), "{}", r["worst"]);
}

#[test]
fn a_wrong_bass_note_is_flagged_in_its_bar() {
    let mut e = Engine::default();
    let a = asset(&mut e, "ref", song(8, Changes::default()));
    // Bar 6 plays G1 in the reference; the candidate plays A♭1.
    let b = asset(&mut e, "cand", song(8, Changes { bass: Some((5, 32.0)), ..Changes::default() }));
    let r = compare_assets(&mut e, a, b, 8, true);
    let worst = r["worst"].as_array().unwrap();
    println!("wrong bass: worst {}", serde_json::to_string_pretty(&r["worst"]).unwrap());
    println!("bar 6: {}", r["bars"][5]);
    assert_eq!(worst[0]["bar"], 6, "{worst:?}");
    assert_eq!(worst[0]["reason"], "bar 6: bass G1 vs Ab1");
    assert!(r["bars"][5]["bass"]["agreement"].as_f64().unwrap() < 0.5);
    for (i, bar) in r["bars"].as_array().unwrap().iter().enumerate() {
        if i != 5 {
            assert_eq!(bar["bass"]["agreement"].as_f64(), Some(1.0), "bar {}: {}", i + 1, bar["bass"]);
        }
    }
    assert!(r["overall"]["bass"].as_f64().unwrap() < 1.0);
    save_png("compare-wrong-bass", r["sideBySidePngBase64"].as_str().unwrap());
}

#[test]
fn a_late_kick_is_flagged_in_its_bar_and_lane() {
    let mut e = Engine::default();
    let a = asset(&mut e, "ref", song(8, Changes::default()));
    // Bar 3's third kick lands a sixteenth late.
    let b = asset(&mut e, "cand", song(8, Changes { late_kick: Some((2, 2)), ..Changes::default() }));
    let r = compare_assets(&mut e, a, b, 8, false);
    println!("late kick: worst {}", r["worst"]);
    println!("bar 3 onsets: {}", r["bars"][2]["onsets"]);
    assert_eq!(r["worst"][0]["bar"], 3);
    assert!(r["worst"][0]["reason"].as_str().unwrap().starts_with("bar 3: kick"), "{}", r["worst"][0]);
    let bar3 = &r["bars"][2]["onsets"];
    assert!(bar3["kick"]["f"].as_f64().unwrap() < 1.0);
    assert_eq!((bar3["kick"]["ref"].as_str(), bar3["kick"]["cand"].as_str()), (Some("x...x...x...x..."), Some("x...x....x..x...")));
    for (i, bar) in r["bars"].as_array().unwrap().iter().enumerate() {
        if i != 2 {
            assert_eq!(bar["onsets"]["kick"]["f"].as_f64(), Some(1.0), "bar {}: {}", i + 1, bar["onsets"]);
        }
        assert_eq!(bar["onsets"]["snare"]["f"].as_f64(), Some(1.0), "bar {}: {}", i + 1, bar["onsets"]);
    }
}

/// The song on a track of a 130 BPM session, from bar 1.
fn session_with_song(bars: usize) -> (Engine, u64) {
    let mut e = Engine::default();
    e.execute("event.tempo", &json!({"bpm": BPM})).unwrap();
    let a = asset(&mut e, "song", song(bars, Changes::default()));
    e.execute("clip.place_source", &json!({"source": a, "at": 0})).unwrap();
    (e, a)
}

#[test]
fn a_render_of_the_reference_scores_near_the_maximum_and_leaves_the_session_untouched() {
    let (mut e, a) = session_with_song(8);
    let doc = e.session_arc();
    let (dirty, undo, transport) = (e.is_dirty(), e.undo_history().len(), json!(e.transport));
    let end = 8.0 * bar_secs() + 0.05;
    let p = json!({
        "reference": {"asset": a, "startSec": 0.0, "endSec": end, "bpm": BPM, "downbeatSec": 0.0},
        "candidate": {"render": {"source": "master"}, "startBar": 1},
    });
    let r = e.execute("audio.compare", &p).unwrap();
    assert!(std::sync::Arc::ptr_eq(&doc, &e.session_arc()), "the document is not replaced");
    assert_eq!((e.is_dirty(), e.undo_history().len(), json!(e.transport)), (dirty, undo, transport));
    let o = &r["overall"];
    println!("render vs reference: {o}");
    assert_eq!(r["barCount"], 8);
    assert_eq!(r["candidate"]["grid"]["source"], "session");
    assert!(o["chroma"].as_f64().unwrap() >= 0.95, "{o}");
    assert!(o["bass"].as_f64().unwrap() >= 0.95, "{o}");
    assert!(o["onsets"]["mean"].as_f64().unwrap() >= 0.95, "{o}");
    // A track's level and pan law may move the level; every band moves with it.
    let level = o["loudnessDb"]["mean"].as_f64().unwrap();
    for bar in r["bars"].as_array().unwrap() {
        for (band, d) in bar["bandDb"].as_object().unwrap() {
            if band != "high" {
                assert!((d.as_f64().unwrap() - level).abs() < 1.5, "{band}: {d} against {level}");
            }
        }
    }
    // One bar later in the session is a different bar of the loop: the comparison notices.
    let shifted =
        e.execute("audio.compare", &json!({"reference": p["reference"], "candidate": {"render": {}, "startBar": 2}, "image": false})).unwrap();
    println!("render one bar late: {}", shifted["overall"]);
    assert!(shifted["overall"]["bass"].as_f64().unwrap() < 0.5);
}

#[test]
fn timing_for_thirty_seconds() {
    let (mut e, a) = session_with_song(16);
    let end = 16.0 * bar_secs();
    println!("16 bars at {BPM} BPM = {end:.2} s");
    let reference = json!({"asset": a, "startSec": 0.0, "endSec": end + 0.05, "bpm": BPM, "downbeatSec": 0.0});
    let t = Instant::now();
    let v =
        e.execute("audio.view", &json!({"asset": a, "startSec": 0.0, "endSec": 30.0, "kind": "pianoroll", "bpm": BPM, "downbeatSec": 0.0})).unwrap();
    println!("timing: audio.view pianoroll 30 s: {} ms ({}x{})", t.elapsed().as_millis(), v["width"], v["height"]);
    save_png("view-pianoroll-30s", v["pngBase64"].as_str().unwrap());
    for kind in ["spectrogram", "chroma", "onsets"] {
        let t = Instant::now();
        let v = e.execute("audio.view", &json!({"asset": a, "startSec": 0.0, "endSec": 30.0, "kind": kind, "bpm": BPM, "downbeatSec": 0.0})).unwrap();
        println!("timing: audio.view {kind} 30 s: {} ms", t.elapsed().as_millis());
        save_png(&format!("view-{kind}-30s"), v["pngBase64"].as_str().unwrap());
    }
    let v = e
        .execute("audio.view", &json!({"asset": a, "startSec": 4.0 * bar_secs(), "endSec": 8.0 * bar_secs(), "kind": "pianoroll", "notes": "C1-C6", "bpm": BPM, "downbeatSec": 0.0}))
        .unwrap();
    save_png("view-pianoroll-bars-5-8", v["pngBase64"].as_str().unwrap());
    let t = Instant::now();
    let tab = e.execute("audio.table", &json!({"asset": a, "startSec": 0.0, "endSec": 30.0, "bpm": BPM, "downbeatSec": 0.0})).unwrap();
    println!("timing: audio.table 30 s: {} ms ({} rows, {} bytes)", t.elapsed().as_millis(), tab["rowCount"], tab.to_string().len());
    let t = Instant::now();
    let c = e
        .execute(
            "audio.compare",
            &json!({"reference": reference, "candidate": {"asset": a, "startSec": 0.0, "endSec": end + 0.05, "bpm": BPM, "downbeatSec": 0.0}}),
        )
        .unwrap();
    println!("timing: audio.compare asset vs asset, 16 bars: {} ms", t.elapsed().as_millis());
    let t = Instant::now();
    let c2 = e.execute("audio.compare", &json!({"reference": reference, "candidate": {"render": {"source": "master"}, "startBar": 1}})).unwrap();
    println!("timing: audio.compare render vs asset, 16 bars: {} ms (score {})", t.elapsed().as_millis(), c2["overall"]["score"]);
    save_png("compare-render-16-bars", c2["sideBySidePngBase64"].as_str().unwrap());
    println!("compare result without the image: {}", {
        let mut c = c.clone();
        c["sideBySidePngBase64"] = json!(format!("<{} chars>", c["sideBySidePngBase64"].as_str().map_or(0, str::len)));
        c["bars"] = json!([c["bars"][0], "…"]);
        serde_json::to_string_pretty(&c).unwrap()
    });
    println!("table rows 0-3: {}", serde_json::to_string(&tab["rows"].as_array().unwrap()[..4]).unwrap());
    println!("view keys: {}", {
        let mut v = v.clone();
        v["pngBase64"] = json!("<png>");
        v["axes"]["pitch"]["rows"] = json!([v["axes"]["pitch"]["rows"][0], "…"]);
        serde_json::to_string_pretty(&v).unwrap()
    });
}

#[test]
fn rejects_bad_requests() {
    let mut e = Engine::default();
    let a = asset(&mut e, "ref", song(2, Changes::default()));
    let r = json!({"asset": a, "startSec": 0.0, "endSec": 3.0, "bpm": BPM});
    for p in [
        json!({}),
        json!({"reference": r}),
        json!({"reference": {"render": {}}, "candidate": r}),
        json!({"reference": r, "candidate": r, "align": "beats"}),
        json!({"reference": {"asset": a, "startSec": 0.0, "endSec": 1.0, "bpm": BPM}, "candidate": r}),
        json!({"reference": r, "candidate": {"render": {"source": "bus"}}}),
        json!({"reference": r, "candidate": {"render": {}, "startBar": 0}}),
    ] {
        assert!(e.execute("audio.compare", &p).is_err(), "{p}");
    }
}

/// A big-room kick: a sine falling from 160 Hz to A♭1 (52 Hz) with a long tail.
fn tonal_kick() -> Vec<f32> {
    let mut phase = 0.0f32;
    (0..(0.6 * SR) as usize)
        .map(|i| {
            let t = i as f32 / SR;
            let f = 52.0 + 108.0 * (-t / 0.03).exp();
            phase += TAU * f / SR;
            phase.sin() * 0.9 * (-t / 0.35).exp()
        })
        .collect()
}

/// Eight bars at [`BPM`]: the tonal kick on every beat over a sustained saw bass on `bass_note`.
fn kick_and_bass(bass_note: f32) -> Vec<f32> {
    let beat = 60.0 / BPM;
    let secs = 8.0 * 4.0 * beat;
    let mut x = tone(bass_note, secs, 4, 0.25);
    let k = tonal_kick();
    for b in 0..32 {
        mix_at(&mut x, &k, b as f32 * beat);
    }
    x
}

#[test]
fn the_bass_follows_the_bass_line_not_a_pitched_kick() {
    let mut e = Engine::default();
    let secs = 8.0 * 4.0 * 60.0 / f64::from(BPM);
    let reference = asset(&mut e, "ref", kick_and_bass(38.0));
    let same = asset(&mut e, "same", kick_and_bass(38.0));
    let other = asset(&mut e, "other", kick_and_bass(41.0));
    let pin = |a: u64| json!({"asset": a, "startSec": 0.0, "endSec": secs, "bpm": BPM, "downbeatSec": 0.0});
    let cmp = |e: &mut Engine, c: u64, src: &str| {
        e.execute("audio.compare", &json!({"reference": pin(reference), "candidate": pin(c), "image": false, "bassSource": src})).unwrap()
    };
    let r = cmp(&mut e, same, "auto");
    let refs: Vec<String> = r["bars"].as_array().unwrap().iter().map(|b| b["bass"]["ref"].as_str().unwrap_or("-").to_string()).collect();
    println!("kick + D2 vs itself: bass agreement {}, reference bass per bar {refs:?}", r["overall"]["bass"]);
    assert!(refs.iter().filter(|n| *n == "D2").count() >= 6, "the bass reads D2, not the kick: {refs:?}");
    assert!(r["overall"]["bass"].as_f64().unwrap() >= 0.8, "{}", r["overall"]);
    let r = cmp(&mut e, other, "auto");
    println!("kick + D2 vs kick + F2: bass agreement {}", r["overall"]["bass"]);
    assert!(r["overall"]["bass"].as_f64().unwrap() <= 0.4, "a different bass line disagrees: {}", r["overall"]);
    let full = cmp(&mut e, same, "full");
    let full_refs: Vec<String> = full["bars"].as_array().unwrap().iter().map(|b| b["bass"]["ref"].as_str().unwrap_or("-").to_string()).collect();
    println!("bassSource full reads {full_refs:?}");
    let table = e
        .execute("audio.table", &json!({"asset": reference, "startSec": 0.0, "endSec": secs, "bpm": BPM, "downbeatSec": 0.0, "resolution": "beat"}))
        .unwrap();
    let rows = table["rows"].as_array().unwrap();
    let d2 = rows.iter().filter(|r| r["bass"][0] == "D2").count();
    let read: Vec<&str> = rows.iter().map(|r| r["bass"][0].as_str().unwrap_or("-")).collect();
    println!("audio.table: {d2}/{} beats read D2: {read:?}", rows.len());
    assert!(d2 * 10 >= rows.len() * 8);
}

#[test]
fn one_rendered_part_scores_against_its_stem() {
    let mut e = Engine::default();
    e.execute("event.tempo", &json!({"bpm": BPM})).unwrap();
    let bar = |e: &Engine, b: i64| e.session().parse_position(&format!("{b}|1|000"), soundcraft_time::TimeFormat::BarsBeats).unwrap();
    // A bass track (one note per bar) and a drum track (kick on every beat), four bars.
    e.execute("track.new", &json!({"kind": "instrument"})).unwrap();
    let bass = e.session().tracks.last().unwrap().id.0;
    e.execute("instrument.load_preset", &json!({"track": bass, "preset": "sub_bass"})).unwrap();
    let roots = [38, 41, 43, 36];
    let notes: Vec<Value> = roots.iter().enumerate().map(|(i, n)| json!({"pitch": n, "start_ticks": i * 3840, "length_ticks": 3600})).collect();
    e.execute("midi.new_clip", &json!({"track": bass, "start": 0, "notes": notes})).unwrap();
    e.execute("track.new", &json!({"kind": "instrument"})).unwrap();
    let drums = e.session().tracks.last().unwrap().id.0;
    e.execute("mix.instrument", &json!({"track": drums, "plugin": "drum_synth"})).unwrap();
    let kicks: Vec<Value> = (0..16).map(|b| json!({"pitch": 36, "start_ticks": b * 960, "length_ticks": 240})).collect();
    e.execute("midi.new_clip", &json!({"track": drums, "start": 0, "notes": kicks})).unwrap();
    // The "stem": the bass track alone, rendered and imported as an asset.
    let mut solo = e.session().clone();
    for t in &mut solo.tracks {
        t.mixer.solo = t.id.0 == bass;
    }
    let stem = soundcraft_mix::render_range(&solo, soundcraft_time::Range::new(0, bar(&e, 5)), 512);
    let a = crate::io::add_source(
        e.session_mut(),
        "bass stem",
        craft_audio::AudioBuffer { sample_rate: 48_000, channels: stem },
        None,
        soundcraft_model::FileFormat::Wav,
    )
    .0;
    let secs = bar(&e, 5) as f64 / 48_000.0;
    let reference = json!({"asset": a, "startSec": 0.0, "endSec": secs, "bpm": BPM, "downbeatSec": 0.0});
    let score = |e: &mut Engine, render: Value| {
        let r = e.execute("audio.compare", &json!({"reference": reference, "candidate": {"render": render, "startBar": 1}, "image": false})).unwrap();
        println!("{render}: overall {}", r["overall"]);
        r["overall"].clone()
    };
    let part = score(&mut e, json!({"source": "tracks", "tracks": [bass]}));
    let mix = score(&mut e, json!({"source": "master"}));
    assert!(part["bass"].as_f64().unwrap() >= 0.8, "the bass part matches its stem: {part}");
    assert!(part["score"].as_f64().unwrap() > mix["score"].as_f64().unwrap(), "the part alone scores above the whole mix");
}

/// Scores keep three decimals: two candidates 0.004 apart no longer report the same score.
#[test]
fn scores_keep_three_decimals() {
    assert_eq!(super::round3(0.9876), 0.988);
    assert_eq!(super::round3(0.7214), 0.721);
    assert_ne!(super::round3(0.712), super::round3(0.716));
    assert_eq!(super::round3(1.0), 1.0);
}
