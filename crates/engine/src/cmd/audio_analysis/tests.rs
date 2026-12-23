//! Accuracy of `audio.analyze` on audio synthesized here (no recorded or third-party audio).
use crate::Engine;
use serde_json::{Value, json};
use std::f32::consts::TAU;

pub(crate) const SR: f32 = 48_000.0;

fn midi_hz(m: f32) -> f32 {
    440.0 * 2f32.powf((m - 69.0) / 12.0)
}

/// A tone with `harmonics` partials at 1/h amplitude and 10 ms fades.
pub(crate) fn tone(midi: f32, secs: f32, harmonics: usize, amp: f32) -> Vec<f32> {
    let hz = midi_hz(midi);
    let n = (secs * SR) as usize;
    let fade = (0.01 * SR) as usize;
    (0..n)
        .map(|i| {
            let t = i as f32 / SR;
            let env = (i.min(n - i) as f32 / fade as f32).min(1.0);
            (1..=harmonics).filter(|h| hz * *h as f32 * 2.0 < SR).map(|h| (TAU * hz * h as f32 * t).sin() / h as f32).sum::<f32>() * amp * env
        })
        .collect()
}

pub(crate) fn mix_at(dst: &mut Vec<f32>, src: &[f32], at_secs: f32) {
    let at = (at_secs * SR) as usize;
    if dst.len() < at + src.len() {
        dst.resize(at + src.len(), 0.0);
    }
    for (d, s) in dst[at..].iter_mut().zip(src) {
        *d += s;
    }
}

/// Short 2 kHz clicks on every beat, downbeats louder and with a low thump.
pub(crate) fn clicks(bpm: f32, secs: f32, amp: f32) -> Vec<f32> {
    let mut out = vec![0.0f32; (secs * SR) as usize];
    let period = 60.0 / bpm;
    let mut k = 0;
    while k as f32 * period < secs - 0.1 {
        let down = k % 4 == 0;
        let a = if down { amp } else { amp * 0.55 };
        let click: Vec<f32> = (0..(0.06 * SR) as usize)
            .map(|i| {
                let t = i as f32 / SR;
                let hi = (TAU * 2000.0 * t).sin() * (-t / 0.004).exp();
                let lo = if down { (TAU * 60.0 * t).sin() * (-t / 0.03).exp() } else { 0.0 };
                (hi + lo) * a
            })
            .collect();
        mix_at(&mut out, &click, k as f32 * period);
        k += 1;
    }
    out
}

/// Adds mono `x` (as stereo) as an asset of `e` and returns its id.
pub(crate) fn asset(e: &mut Engine, name: &str, x: Vec<f32>) -> u64 {
    let buf = craft_audio::AudioBuffer { sample_rate: SR as u32, channels: vec![x.clone(), x] };
    crate::io::add_source(e.session_mut(), name, buf, None, soundcraft_model::FileFormat::Wav).0
}

fn analyze(e: &mut Engine, p: Value) -> Value {
    e.execute("audio.analyze", &p).unwrap()
}

#[test]
fn finds_the_tempo_of_click_tracks() {
    for bpm in [97.0f32, 128.0, 140.0] {
        let mut e = Engine::default();
        let a = asset(&mut e, "clicks", clicks(bpm, 30.0, 0.6));
        let r = analyze(&mut e, json!({"asset": a, "chromagram": false, "sectionsImage": false}));
        let found = r["tempo"]["bpm"].as_f64().unwrap();
        println!("tempo: click track at {bpm} BPM → {found} BPM (confidence {}), meter {}", r["tempo"]["confidence"], r["meter"]["beatsPerBar"]);
        assert!((found - f64::from(bpm)).abs() <= 1.0, "{bpm}: {}", r["tempo"]);
        assert_eq!(r["meter"]["beatsPerBar"], 4);
    }
}

/// 16 bars at 120 BPM of C – G – Am – F (saw chords over a bass an octave below) with clicks.
pub(crate) fn song() -> (Vec<f32>, Vec<&'static str>) {
    let chords: [(&str, [f32; 3]); 4] = [("C", [60.0, 64.0, 67.0]), ("G", [55.0, 59.0, 62.0]), ("Am", [57.0, 60.0, 64.0]), ("F", [53.0, 57.0, 60.0])];
    let mut x = clicks(120.0, 32.0, 0.3);
    let mut names = Vec::new();
    for bar in 0..16 {
        let (name, notes) = chords[bar % 4];
        names.push(name);
        let at = bar as f32 * 2.0;
        mix_at(&mut x, &tone(notes[0] - 12.0, 2.0, 8, 0.12), at);
        for n in notes {
            mix_at(&mut x, &tone(n, 2.0, 8, 0.08), at);
        }
    }
    (x, names)
}

#[test]
fn finds_tempo_meter_key_chords_and_sections_of_a_progression_without_changing_the_session() {
    let mut e = Engine::default();
    let (x, names) = song();
    let a = asset(&mut e, "song", x);
    let doc = e.session_arc();
    let (dirty, undo) = (e.is_dirty(), e.undo_history().len());
    let r = analyze(&mut e, json!({"asset": a}));
    assert!(std::sync::Arc::ptr_eq(&doc, &e.session_arc()));
    assert_eq!((e.is_dirty(), e.undo_history().len()), (dirty, undo));
    let bpm = r["tempo"]["bpm"].as_f64().unwrap();
    println!("progression: tempo {bpm}, meter {}, key {} {}", r["meter"]["beatsPerBar"], r["key"]["tonic"], r["key"]["mode"]);
    assert!((bpm - 120.0).abs() <= 1.0, "{}", r["tempo"]);
    assert_eq!((r["key"]["tonic"].as_str(), r["key"]["mode"].as_str()), (Some("C"), Some("major")), "{}", r["key"]);
    let items = r["chords"]["items"].as_array().unwrap();
    let right = names
        .iter()
        .enumerate()
        .filter(|(i, want)| {
            let mid = *i as f64 * 2.0 + 1.0;
            items.iter().any(|c| c["startSec"].as_f64().unwrap() <= mid && c["endSec"].as_f64().unwrap() > mid && c["name"] == **want)
        })
        .count();
    println!(
        "chords: {right}/{} bars named right; found {:?}",
        names.len(),
        items.iter().map(|c| c["name"].as_str().unwrap_or("")).collect::<Vec<_>>()
    );
    assert!(right * 10 >= names.len() * 9);
    assert!(r["sections"].as_array().is_some_and(|s| !s.is_empty()));
    let png = r["chromagramPngBase64"].as_str().unwrap();
    let sec = r["sectionsPngBase64"].as_str().unwrap();
    println!("image sizes (base64 chars): chromagram {}, sections {}", png.len(), sec.len());
    assert!(png.starts_with("iVBORw0KGgo") && sec.starts_with("iVBORw0KGgo"));
}

#[test]
fn rejects_bad_regions() {
    let mut e = Engine::default();
    let a = asset(&mut e, "clicks", clicks(120.0, 4.0, 0.5));
    for p in [
        json!({}),
        json!({"asset": a, "clip": 1}),
        json!({"asset": 999}),
        json!({"asset": a, "startSec": 3.0, "endSec": 2.0}),
        json!({"asset": a, "startSec": -1}),
    ] {
        assert!(e.execute("audio.analyze", &p).is_err(), "{p}");
    }
}
