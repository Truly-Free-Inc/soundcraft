//! An SFZ instrument built in the test: three key ranges, two velocity layers, a two-step round
//! robin on the loud layer, a release sample and a looped region, all generated sines (no
//! recorded or third-party audio), zipped with deflate as SFZ sets are shipped.

use crate::Engine;
use craft_audio::{AudioBuffer, BitDepth, EncodeFormat, EncodeOptions};
use serde_json::{Value, json};
use soundcraft_midi::{Note, Sequence};
use soundcraft_model::{Clip, TrackId};
use soundcraft_time::{Range, TICKS_PER_QUARTER};

const SR: f32 = 48_000.0;
/// One quarter note at the default 120 bpm, in frames.
const Q: usize = 24_000;

/// `secs` of a sine at `hz`, encoded at `rate` as WAV (or FLAC), mono or stereo.
fn tone(hz: f32, rate: u32, secs: f32, stereo: bool, format: EncodeFormat) -> Vec<u8> {
    let n = (rate as f32 * secs) as usize;
    let one: Vec<f32> = (0..n).map(|i| 0.5 * (std::f32::consts::TAU * hz * i as f32 / rate as f32).sin()).collect();
    let channels = if stereo { vec![one.clone(), one] } else { vec![one] };
    let opts = EncodeOptions::new(format).with_bit_depth(BitDepth::Int16);
    craft_audio::encode(&AudioBuffer { sample_rate: rate, channels }, &opts).unwrap()
}

/// Which sample sounds is told by its pitch: each is a sine at its own frequency, at its keycenter.
const SOFT: [(&str, f32); 3] = [("low_soft.wav", 200.0), ("mid_soft.wav", 300.0), ("high_soft.flac", 420.0)];
const LOUD: [(&str, f32); 6] = [
    ("low_loud_1.wav", 230.0),
    ("low_loud_2.wav", 260.0),
    ("mid_loud_1.wav", 340.0),
    ("mid_loud_2.wav", 380.0),
    ("high_loud_1.wav", 470.0),
    ("high_loud_2.wav", 520.0),
];
const RELEASE_HZ: f32 = 700.0;
/// The looped sample: 441 Hz at 44.1 kHz, 100 frames a cycle, looping whole cycles.
const LOOP_HZ: f32 = 441.0;

const SFZ: &str = r"// A test instrument.
<control> default_path=Samples\
<global> ampeg_release=0.03 an_unknown_opcode=1
<group> lovel=1 hivel=63
<region> sample=low_soft.wav lokey=48 hikey=59 pitch_keycenter=53
<region> sample=mid_soft.wav lokey=c4 hikey=b4 pitch_keycenter=66
<region> sample=high_soft.flac lokey=72 hikey=83 pitch_keycenter=78
<group> lovel=64 hivel=127 seq_length=2
<region> sample=low_loud_1.wav lokey=48 hikey=59 pitch_keycenter=53 seq_position=1
<region> sample=low_loud_2.wav lokey=48 hikey=59 pitch_keycenter=53 seq_position=2
<region> sample=mid_loud_1.wav lokey=60 hikey=71 pitch_keycenter=66 seq_position=1
<region> sample=mid_loud_2.wav lokey=60 hikey=71 pitch_keycenter=66 seq_position=2
<region> sample=high_loud_1.wav lokey=72 hikey=83 pitch_keycenter=78 seq_position=1
<region> sample=high_loud_2.wav lokey=72 hikey=83 pitch_keycenter=78 seq_position=2
<group> trigger=release
<region> sample=release.wav lokey=48 hikey=83 pitch_keycenter=66 pitch_keytrack=0 amp_veltrack=0
<group>
<region> sample=loop.wav key=90 loop_mode=loop_continuous loop_start=4400 loop_end=8799
";

/// The test instrument as a deflated ZIP: `Test Set/test.sfz` and `Test Set/Samples/…`, at
/// 44.1 kHz (converted to the 48 kHz session on load).
fn sfz_zip(text: &str) -> Vec<u8> {
    let mut w = craft_zip::Writer::new();
    let deflate = craft_zip::Compression::Deflated;
    w.add("Test Set/test.sfz", text.as_bytes(), deflate).unwrap();
    for (name, hz) in SOFT.iter().chain(&LOUD) {
        let format = if name.ends_with(".flac") { EncodeFormat::Flac } else { EncodeFormat::Wav };
        let stereo = name.starts_with("high_loud_2");
        w.add(&format!("Test Set/Samples/{name}"), &tone(*hz, 44_100, 1.0, stereo, format), deflate).unwrap();
    }
    w.add("Test Set/Samples/release.wav", &tone(RELEASE_HZ, 44_100, 0.3, false, EncodeFormat::Wav), deflate).unwrap();
    w.add("Test Set/Samples/loop.wav", &tone(LOOP_HZ, 44_100, 0.2, false, EncodeFormat::Wav), deflate).unwrap();
    w.finish().unwrap()
}

fn instrument_track(e: &mut Engine) -> TrackId {
    e.execute("track.new", &json!({"kind": "instrument", "format": "stereo"})).unwrap();
    e.session().tracks.last().unwrap().id
}

/// Notes `(key, velocity, start quarter, length in quarters)` on the track.
fn add_notes(e: &mut Engine, t: TrackId, notes: &[(u8, u8, i64, i64)]) {
    let q = TICKS_PER_QUARTER;
    let mut seq = Sequence::default();
    for &(pitch, velocity, start, len) in notes {
        seq.notes.push(Note { pitch, velocity, release_velocity: 64, channel: 0, start: start * q, length: len * q });
    }
    let s = e.session_mut();
    let cid = s.new_clip_id();
    crate::edit::place_clip(s, t, Clip::midi(cid, "notes", 0, 48_000 * 60, seq));
}

fn render(e: &Engine, frames: usize) -> Vec<Vec<f32>> {
    soundcraft_mix::render_range(e.session(), Range::new(0, frames as i64), 512)
}

fn pitch(x: &[f32]) -> f32 {
    soundcraft_dsp::pitch_detect::yin(x, SR, 80.0, 2000.0, 0.15).unwrap_or(0.0)
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
}

/// The pitch heard from `q` quarters in, while the note (one quarter long) still sounds.
fn pitch_at(out: &[Vec<f32>], q: usize) -> f32 {
    pitch(&out[0][q * Q + 2400..q * Q + 19_200])
}

fn near(got: f32, want: f32) -> bool {
    (got - want).abs() <= want * 0.01
}

/// An engine with the test instrument imported and loaded on a new track.
fn loaded(e: &mut Engine) -> (TrackId, Value) {
    let imported = crate::io::import_sfz_zip(e, "test set.zip", sfz_zip(SFZ)).unwrap();
    assert_eq!(imported["instruments"], json!(["Test Set/test.sfz"]));
    let t = instrument_track(e);
    let r = e.execute("sfz.load", &json!({"track": t.0, "asset": imported["asset"]})).unwrap();
    (t, r)
}

#[test]
fn keys_and_velocities_pick_their_region_and_round_robins_alternate() {
    let mut e = Engine::default();
    let (t, r) = loaded(&mut e);
    assert_eq!(r["regions"], 11, "{r}");
    assert_eq!(r["samples"], 11);
    assert_eq!(r["sample_rate"], 48_000);
    assert_eq!(r["channels"], 2, "one stereo sample makes the packed audio stereo");
    assert!(r["warnings"].to_string().contains("an_unknown_opcode"), "{r}");
    // key, velocity, start quarter, length
    add_notes(
        &mut e,
        t,
        &[(53, 40, 0, 1), (66, 40, 2, 1), (78, 40, 4, 1), (53, 100, 6, 1), (53, 100, 8, 1), (53, 100, 10, 1), (66, 100, 12, 1), (66, 100, 14, 1)],
    );
    let out = render(&e, 16 * Q);
    let heard: Vec<f32> = (0..8).map(|i| pitch_at(&out, 2 * i)).collect();
    let want = [200.0, 300.0, 420.0, 230.0, 260.0, 230.0, 340.0, 380.0];
    for (i, (got, want)) in heard.iter().zip(want).enumerate() {
        assert!(near(*got, want), "note {i}: heard {got} Hz, the region at {want} Hz should play ({heard:?})");
    }
}

#[test]
fn pitch_keycenter_transposes_by_the_keys_distance() {
    let mut e = Engine::default();
    let (t, _) = loaded(&mut e);
    // The low region (keycenter 53, 200 Hz) across its range, and the stereo FLAC/WAV high layer.
    add_notes(&mut e, t, &[(59, 40, 0, 1), (48, 40, 2, 1), (83, 40, 4, 1), (72, 40, 6, 1)]);
    let out = render(&e, 8 * Q);
    let cases = [
        (0, 200.0 * 2f32.powf(6.0 / 12.0)),
        (2, 200.0 * 2f32.powf(-5.0 / 12.0)),
        (4, 420.0 * 2f32.powf(5.0 / 12.0)),
        (6, 420.0 * 2f32.powf(-6.0 / 12.0)),
    ];
    for (q, want) in cases {
        let got = pitch_at(&out, q);
        assert!(near(got, want), "quarter {q}: {got} Hz, want {want}");
    }
}

#[test]
fn the_release_sample_plays_when_the_key_goes_up() {
    let mut e = Engine::default();
    let (t, _) = loaded(&mut e);
    add_notes(&mut e, t, &[(53, 40, 0, 2)]);
    let out = render(&e, 4 * Q);
    assert!(near(pitch(&out[0][Q..2 * Q - 2400]), 200.0), "the note sounds while held");
    let after = &out[0][2 * Q + 4800..2 * Q + 12_000];
    assert!(rms(after) > 0.05, "something sounds after the key is up");
    assert!(near(pitch(after), RELEASE_HZ), "the release sample: {} Hz", pitch(after));
}

#[test]
fn a_loop_holds_a_note_far_past_its_sample() {
    let mut e = Engine::default();
    let (t, _) = loaded(&mut e);
    add_notes(&mut e, t, &[(90, 100, 0, 4)]);
    let out = render(&e, 5 * Q);
    let late = &out[0][3 * Q..4 * Q - 2400];
    assert!(rms(late) > 0.1, "1.5 s into a 0.2 s sample the loop still sounds: {}", rms(late));
    assert!(near(pitch(late), LOOP_HZ), "at its pitch: {}", pitch(late));
}

#[test]
fn info_and_instrument_queries_describe_the_mapping() {
    let mut e = Engine::default();
    let (t, _) = loaded(&mut e);
    let i = e.execute("sfz.info", &json!({"track": t.0})).unwrap();
    assert_eq!(i["regions"], 11);
    assert_eq!(i["keys"], json!([48, 90]));
    assert_eq!(i["velocity_layers"], 3, "soft, loud, and the loop's full range: {i}");
    assert_eq!(i["round_robins"]["longest"], 2);
    assert_eq!(i["release_regions"], 1);
    assert!(i["memory_mb"].as_f64().unwrap() > 0.0);
    let info = e.execute("instrument.info", &json!({"track": t.0})).unwrap();
    assert_eq!(info["instrument"], "sfz");
    assert_eq!(info["built_in"], true);
    assert_eq!(info["sfz"]["regions"], 11);
    let params = e.execute("instrument.params", &json!({"track": t.0})).unwrap();
    let ids: Vec<&str> = params["params"].as_array().unwrap().iter().filter_map(|p| p["id"].as_str()).collect();
    assert_eq!(ids, ["level", "transpose", "tune"]);
    let listed = e.execute("sfz.instruments", &json!({})).unwrap();
    assert_eq!(listed["archives"].as_array().unwrap().len(), 1);
}

#[test]
fn undo_puts_back_the_previous_mapping_and_audio_together() {
    let mut e = Engine::default();
    let (t, _) = loaded(&mut e);
    add_notes(&mut e, t, &[(53, 40, 0, 1)]);
    let other = SFZ.replace("pitch_keycenter=53\n<region> sample=mid_soft", "pitch_keycenter=41\n<region> sample=mid_soft");
    let b = crate::io::import_sfz_zip(&mut e, "other.zip", sfz_zip(&other)).unwrap();
    e.execute("sfz.load", &json!({"track": t.0, "asset": b["asset"]})).unwrap();
    assert!(near(pitch_at(&render(&e, 2 * Q), 0), 400.0), "B's keycenter is an octave lower");
    e.execute("edit.undo", &json!({})).unwrap();
    assert!(near(pitch_at(&render(&e, 2 * Q), 0), 200.0), "undo brings A's mapping back with A's audio");
    e.execute("edit.undo", &json!({})).unwrap();
    assert_ne!(e.session().track(t).unwrap().instrument.as_ref().map(|i| i.plugin.as_str()), Some("sfz"));
}

#[test]
fn a_session_with_an_sfz_instrument_reopens_without_the_archive() {
    let d = std::env::temp_dir().join(format!("sc-sfz-save-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let mut e = Engine::default();
    let (t, _) = loaded(&mut e);
    add_notes(&mut e, t, &[(66, 100, 0, 1), (66, 100, 2, 1)]);
    let before = render(&e, 4 * Q);
    let path = d.join("song.scraft");
    e.execute("session.save_as", &json!({"path": path.to_string_lossy()})).unwrap();
    let mut e2 = Engine::default();
    e2.execute("session.open", &json!({"path": path.to_string_lossy()})).unwrap();
    let after = render(&e2, 4 * Q);
    assert!(near(pitch_at(&after, 0), 340.0) && near(pitch_at(&after, 2), 380.0), "mapping and round robin survive");
    let diff = before[0].iter().zip(&after[0]).fold(0.0f32, |m, (a, b)| m.max((a - b).abs()));
    assert!(diff < 1e-3, "same audio after reopening: {diff}");
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn bad_archives_and_requests_are_refused() {
    let mut e = Engine::default();
    assert!(crate::io::import_sfz_zip(&mut e, "junk.zip", b"not a zip".to_vec()).is_err());
    let mut w = craft_zip::Writer::new();
    w.add("readme.txt", b"hello", craft_zip::Compression::Stored).unwrap();
    assert!(crate::io::import_sfz_zip(&mut e, "none.zip", w.finish().unwrap()).is_err(), "no .sfz inside");
    let mut w = craft_zip::Writer::new();
    w.add("a.sfz", b"<region> sample=missing.wav", craft_zip::Compression::Stored).unwrap();
    w.add("b.sfz", b"<region> sample=missing.wav", craft_zip::Compression::Stored).unwrap();
    let two = crate::io::import_sfz_zip(&mut e, "two.zip", w.finish().unwrap()).unwrap();
    let t = instrument_track(&mut e);
    let load = |e: &mut Engine, extra: Value| {
        let mut p = json!({"track": t.0, "asset": two["asset"]});
        p.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        e.execute("sfz.load", &p)
    };
    let err = load(&mut e, json!({})).unwrap_err().to_string();
    assert!(err.contains("a.sfz") && err.contains("b.sfz"), "names the choices: {err}");
    let err = load(&mut e, json!({"instrument": "A.SFZ"})).unwrap_err().to_string();
    assert!(err.contains("missing"), "every sample missing: {err}");
    assert!(load(&mut e, json!({"instrument": "c.sfz"})).is_err());
    assert!(load(&mut e, json!({"instrument": "a.sfz", "max_seconds": -1})).is_err());
    assert!(e.execute("sfz.load", &json!({"track": t.0, "asset": 999})).is_err());
    e.execute("track.new", &json!({"kind": "audio"})).unwrap();
    let audio = e.session().tracks.last().unwrap().id;
    assert!(e.execute("sfz.load", &json!({"track": audio.0, "asset": two["asset"], "instrument": "a.sfz"})).is_err());
    assert!(e.execute("sfz.info", &json!({"track": t.0})).is_err(), "not an SFZ instrument yet");
    assert!(e.session().sources.is_empty(), "failed loads add nothing");
}

#[test]
fn prints_the_load_time_and_memory() {
    let mut e = Engine::default();
    let zip = sfz_zip(SFZ);
    let size = zip.len();
    let started = std::time::Instant::now();
    let (_, r) = {
        let imported = crate::io::import_sfz_zip(&mut e, "t.zip", zip).unwrap();
        let t = instrument_track(&mut e);
        let r = e.execute("sfz.load", &json!({"track": t.0, "asset": imported["asset"]})).unwrap();
        (t, r)
    };
    println!(
        "sfz load: {size} byte zip, {} samples, {} regions → {:.2} MiB packed in {:.1} ms",
        r["samples"],
        r["regions"],
        r["memory_mb"].as_f64().unwrap_or(0.0),
        started.elapsed().as_secs_f64() * 1000.0
    );
}

/// Every instrument in each published pack ZIP in the folder `SFZ_PACKS` names loads and sounds a
/// note. CI downloads the packs; without the variable there is nothing to check.
#[test]
fn published_packs_load_and_play() {
    let Some(dir) = std::env::var_os("SFZ_PACKS") else {
        println!("SFZ_PACKS not set: no pack zips to load");
        return;
    };
    let mut zips: Vec<_> =
        std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "zip")).collect();
    zips.sort();
    assert!(!zips.is_empty(), "SFZ_PACKS names a folder with no zips");
    for zip in zips {
        let name = zip.file_name().unwrap().to_string_lossy().into_owned();
        let bytes = std::fs::read(&zip).unwrap();
        let listed = crate::io::import_sfz_zip(&mut Engine::default(), &name, bytes.clone()).unwrap();
        for sfz in listed["instruments"].as_array().unwrap() {
            // A fresh engine each, so one instrument's audio is gone before the next loads.
            let mut e = Engine::default();
            let imported = crate::io::import_sfz_zip(&mut e, &name, bytes.clone()).unwrap();
            play_pack_instrument(&mut e, &imported["asset"], sfz.as_str().unwrap(), &name);
        }
    }
}

fn play_pack_instrument(e: &mut Engine, asset: &Value, sfz: &str, pack: &str) {
    let t = instrument_track(e);
    let started = std::time::Instant::now();
    let r = e.execute("sfz.load", &json!({"track": t.0, "asset": asset, "instrument": sfz})).unwrap_or_else(|err| panic!("{pack} {sfz}: {err}"));
    let load_ms = started.elapsed().as_secs_f64() * 1000.0;
    let info = e.execute("sfz.info", &json!({"track": t.0})).unwrap();
    let first = &info["key_map"][0];
    let key = first["keycenter"].as_f64().unwrap_or(60.0).round().clamp(0.0, 127.0) as u8;
    let vel = first["velocities"][0][1].as_u64().unwrap_or(100).clamp(1, 127) as u8;
    add_notes(e, t, &[(key, vel, 0, 2)]);
    let started = std::time::Instant::now();
    let out = render(e, 4 * Q);
    let render_ms = started.elapsed().as_secs_f64() * 1000.0;
    let level = rms(&out[0][..4 * Q]).max(rms(&out[1][..4 * Q]));
    let warnings = r["warnings"].as_array().map_or(0, Vec::len);
    println!(
        "pack {pack} / {sfz}: {} regions, {} samples ({} missing), {:.1} MiB, loaded in {load_ms:.0} ms; key {key} vel {vel} rms {level:.4}, 2 s rendered in {render_ms:.0} ms; {warnings} warnings: {}",
        r["regions"],
        r["samples"],
        r["missing"].as_array().map_or(0, Vec::len),
        r["memory_mb"].as_f64().unwrap_or(0.0),
        r["warnings"]
    );
    assert!(level > 1e-4, "{pack} {sfz}: key {key} is silent");
}

/// `wav` with a `smpl` chunk naming one forward loop over frames `start..=end`.
fn with_smpl_loop(mut wav: Vec<u8>, start: u32, end: u32) -> Vec<u8> {
    let mut body = vec![0u8; 36];
    body[28..32].copy_from_slice(&1u32.to_le_bytes());
    for v in [0u32, 0, start, end, 0, 0] {
        body.extend_from_slice(&v.to_le_bytes());
    }
    wav.extend_from_slice(b"smpl");
    wav.extend_from_slice(&(body.len() as u32).to_le_bytes());
    wav.extend_from_slice(&body);
    let riff = (wav.len() - 8) as u32;
    wav[4..8].copy_from_slice(&riff.to_le_bytes());
    wav
}

#[test]
fn a_loop_written_in_the_wav_file_holds_a_note() {
    let wav = tone(LOOP_HZ, 44_100, 0.2, false, EncodeFormat::Wav);
    let mut w = craft_zip::Writer::new();
    w.add("looped.sfz", b"<region> sample=held.wav key=60\n<region> sample=plain.wav key=62", craft_zip::Compression::Deflated).unwrap();
    w.add("held.wav", &with_smpl_loop(wav.clone(), 4400, 8799), craft_zip::Compression::Deflated).unwrap();
    w.add("plain.wav", &wav, craft_zip::Compression::Deflated).unwrap();
    let mut e = Engine::default();
    let a = crate::io::import_sfz_zip(&mut e, "looped.zip", w.finish().unwrap()).unwrap();
    let t = instrument_track(&mut e);
    e.execute("sfz.load", &json!({"track": t.0, "asset": a["asset"]})).unwrap();
    add_notes(&mut e, t, &[(60, 100, 0, 4), (62, 100, 6, 4)]);
    let out = render(&e, 10 * Q);
    let late = &out[0][3 * Q..4 * Q - 2400];
    assert!(rms(late) > 0.1 && near(pitch(late), LOOP_HZ), "the file's own loop holds the note: rms {}", rms(late));
    assert!(rms(&out[0][9 * Q..10 * Q - 2400]) < 1e-3, "the same sample without a smpl loop has ended by then");
}

#[test]
fn an_sfz_instrument_survives_a_browser_bundle() {
    let mut e = Engine::default();
    let (t, _) = loaded(&mut e);
    add_notes(&mut e, t, &[(66, 40, 0, 1)]);
    let before = render(&e, 2 * Q);
    let (bytes, _) = crate::io::session_bundle(e.session()).unwrap();
    let mut e2 = Engine::default();
    let missing = crate::io::open_session_bytes(&mut e2, "song.scraftz", &bytes).unwrap();
    assert!(missing.is_empty(), "{missing:?}");
    let after = render(&e2, 2 * Q);
    assert!(near(pitch_at(&after, 0), 300.0));
    let diff = before[0].iter().zip(&after[0]).fold(0.0f32, |m, (a, b)| m.max((a - b).abs()));
    assert!(diff < 1e-3, "same audio from the bundle: {diff}");
}
