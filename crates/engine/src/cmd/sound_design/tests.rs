use crate::Engine;
use serde_json::{Value, json};
use soundcraft_time::Range;

const SR: f64 = 48_000.0;
const BPM: f64 = 130.0;
/// Samples per quarter note at 130 BPM.
const BEAT: f64 = SR * 60.0 / BPM;

fn engine() -> Engine {
    let mut e = Engine::default();
    e.execute("event.tempo", &json!({"bpm": BPM})).unwrap();
    e
}

/// An instrument track playing `notes` as (pitch, start beat, length in beats).
fn instrument(e: &mut Engine, plugin: &str, preset: &str, notes: &[(u8, f64, f64)], beats: f64) -> u64 {
    e.execute("track.new", &json!({"kind": "instrument"})).unwrap();
    let t = e.session().tracks.last().unwrap().id.0;
    e.execute("mix.instrument", &json!({"track": t, "plugin": plugin})).unwrap();
    e.execute("instrument.load_preset", &json!({"track": t, "preset": preset})).unwrap();
    let notes: Vec<Value> = notes
        .iter()
        .map(|(p, at, len)| json!({"pitch": p, "start_ticks": (at * 960.0) as i64, "length_ticks": (len * 960.0) as i64, "velocity": 110}))
        .collect();
    e.execute("midi.new_clip", &json!({"track": t, "start": 0, "end": (beats * BEAT) as i64, "notes": notes})).unwrap();
    t
}

fn render(e: &Engine, beats: f64) -> Vec<Vec<f32>> {
    soundcraft_mix::render_range(e.session(), Range::new(0, (beats * BEAT) as i64), 512)
}

/// Level in dB of the left channel over 10 ms windows.
fn envelope(out: &[Vec<f32>]) -> Vec<f64> {
    out[0].chunks(480).map(|w| 10.0 * (w.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>() / w.len() as f64).max(1e-20).log10()).collect()
}

/// How far `keyed` sits under `plain`, per 10 ms window (dB, ≥ 0 where it ducks).
fn reduction(plain: &[Vec<f32>], keyed: &[Vec<f32>]) -> Vec<f64> {
    envelope(plain).iter().zip(envelope(keyed)).map(|(a, b)| a - b).collect()
}

/// Number of times the reduction rises from under 1 dB to over `deep` dB: one per duck.
fn ducks(r: &[f64], deep: f64) -> usize {
    let mut armed = true;
    let mut n = 0;
    for &x in r {
        if armed && x > deep {
            n += 1;
            armed = false;
        } else if x < 1.0 {
            armed = true;
        }
    }
    n
}

/// A sustained pad to duck: one held saw chord over `beats`.
fn pad(e: &mut Engine, beats: f64) -> u64 {
    instrument(e, "subtractive_synth", "warm_pad", &[(48, 0.0, beats), (55, 0.0, beats), (60, 0.0, beats)], beats)
}

#[test]
fn a_kick_keyed_compressor_ducks_on_every_hit_and_recovers_between() {
    let beats = 8.0;
    let mut e = engine();
    let kicks: Vec<_> = (1..8).map(|b| (36u8, f64::from(b), 0.25)).collect();
    let kick = instrument(&mut e, "drum_synth", "tight_kit", &kicks, beats);
    // A ghost kick: muted, it still keys.
    e.execute("mix.mute", &json!({"tracks": [kick], "value": true})).unwrap();
    let p = pad(&mut e, beats);
    let plain = render(&e, beats);
    let comp = json!({"threshold": -36.0, "ratio": 10.0, "attack": 0.5, "release": 50.0, "knee": 0.0});
    e.execute("mix.insert", &json!({"track": p, "slot": 0, "plugin": "compressor", "params": comp})).unwrap();
    e.execute("mix.compressor_sidechain", &json!({"track": p, "slot": "a", "source": kick})).unwrap();
    let keyed = render(&e, beats);
    let r = reduction(&plain, &keyed);
    let deepest = r.iter().copied().fold(0.0, f64::max);
    println!("sidechain: deepest reduction {deepest:.1} dB, {} ducks for 7 kicks", ducks(&r, 6.0));
    assert!(deepest > 10.0, "the kicks pull the pad down: {deepest:.1} dB");
    assert_eq!(ducks(&r, 6.0), 7, "one duck per kick, recovering in between");
    assert!(r.iter().take((BEAT / 480.0) as usize - 2).all(|x| x.abs() < 0.5), "keyed, the pad itself is not compressed");
    e.execute("mix.compressor_sidechain", &json!({"track": p, "slot": "a", "source": null})).unwrap();
    assert_ne!(render(&e, beats), keyed, "the key is gone");
    assert!(e.execute("mix.compressor_sidechain", &json!({"track": p, "slot": "a", "source": p})).is_err(), "no self key");
    assert!(e.execute("mix.compressor_sidechain", &json!({"track": p, "slot": "b", "source": kick})).is_err(), "empty slot");
}

#[test]
fn the_ducker_pumps_by_its_depth_on_every_beat() {
    let beats = 8.0;
    let mut e = engine();
    let p = pad(&mut e, beats);
    let plain = render(&e, beats);
    e.execute(
        "mix.insert",
        &json!({"track": p, "slot": 0, "plugin": "ducker", "params": {"rate": 2, "depth": 12.0, "attack": 1.0, "release": 250.0}}),
    )
    .unwrap();
    let r = reduction(&plain, &render(&e, beats));
    let deepest = r.iter().copied().fold(0.0, f64::max);
    println!("ducker: deepest reduction {deepest:.1} dB (depth 12 dB), {} ducks in 8 beats", ducks(&r, 6.0));
    assert!((deepest - 12.0).abs() < 1.0, "ducks by its depth: {deepest:.1} dB");
    assert_eq!(ducks(&r, 6.0), 8, "once per quarter note");
}

#[test]
fn every_dance_preset_sounds_without_clipping_or_nan() {
    let chord = [(53u8, 0.0, 3.5), (56, 0.0, 3.5), (60, 0.0, 3.5), (63, 0.0, 3.5), (65, 0.0, 3.5), (68, 0.0, 3.5), (72, 0.0, 3.5), (75, 0.0, 3.5)];
    let cases: [(&str, &str, &[(u8, f64, f64)]); 10] = [
        ("subtractive_synth", "big_room_lead", &chord[..3]),
        ("subtractive_synth", "melodic_pluck", &[(72, 0.0, 0.5), (75, 0.5, 0.5), (79, 1.0, 0.5)]),
        ("subtractive_synth", "wide_saw_stab", &chord),
        ("subtractive_synth", "warm_pad", &chord),
        ("subtractive_synth", "sub_bass", &[(29, 0.0, 3.0)]),
        ("subtractive_synth", "reese_bass", &[(41, 0.0, 3.0)]),
        ("subtractive_synth", "noise_riser", &[(60, 0.0, 12.0)]),
        ("drum_synth", "big_room_kick", &[(36, 0.0, 0.5), (36, 1.0, 0.5)]),
        ("drum_synth", "edm_clap", &[(39, 1.0, 0.5)]),
        ("drum_synth", "edm_hats", &[(42, 0.5, 0.25), (46, 1.5, 0.25), (42, 2.5, 0.25)]),
    ];
    for (plugin, preset, notes) in cases {
        let mut e = engine();
        let beats = notes.iter().map(|(_, at, len)| at + len).fold(4.0, f64::max);
        instrument(&mut e, plugin, preset, notes, beats);
        let out = render(&e, beats);
        let peak = out.iter().flatten().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(out.iter().flatten().all(|x| x.is_finite()), "{preset}: NaN or infinity");
        println!("{preset}: peak {:.1} dBFS", 20.0 * peak.log10());
        assert!(peak > 0.01 && peak < 1.0, "{preset}: peak {peak}");
    }
}

/// Four bars of a big-room drop at 130 BPM built from the factory presets.
fn edm_loop(e: &mut Engine) -> f64 {
    let beats = 16.0;
    let every = |pitch: u8, from: f64, step: f64, len: f64| -> Vec<(u8, f64, f64)> {
        (0..).map(|i| from + f64::from(i) * step).take_while(|b| *b < beats).map(|b| (pitch, b, len)).collect()
    };
    instrument(e, "drum_synth", "big_room_kick", &every(36, 0.0, 1.0, 0.25), beats);
    instrument(e, "drum_synth", "edm_clap", &every(39, 1.0, 2.0, 0.25), beats);
    let mut hats = every(42, 0.5, 1.0, 0.1);
    hats.extend(every(46, 3.5, 4.0, 0.25));
    instrument(e, "drum_synth", "edm_hats", &hats, beats);
    instrument(e, "subtractive_synth", "sub_bass", &every(29, 0.5, 1.0, 0.45), beats);
    let mut stabs = Vec::new();
    for (bar, root) in [(0.0, 53u8), (4.0, 49), (8.0, 56), (12.0, 51)] {
        for hit in [0.0, 0.75, 1.5, 2.5, 3.0] {
            stabs.extend([root, root + 3, root + 7, root + 12].map(|p| (p, bar + hit, 0.4)));
        }
    }
    instrument(e, "subtractive_synth", "wide_saw_stab", &stabs, beats);
    let lead: Vec<_> = [77u8, 80, 84, 82, 80, 77, 75, 77].iter().enumerate().map(|(i, p)| (*p, i as f64 * 2.0, 1.5)).collect();
    instrument(e, "subtractive_synth", "big_room_lead", &lead, beats);
    beats
}

fn loudness(out: &[Vec<f32>]) -> (f32, f32) {
    let mut m = soundcraft_dsp::meter::LoudnessMeter::new(SR as f32, out.len());
    m.process(out, out[0].len());
    (m.integrated_lufs(), m.true_peak_db())
}

#[test]
fn the_edm_master_chain_lands_a_dance_loop_loud_without_true_peak_overs() {
    let mut e = engine();
    let beats = edm_loop(&mut e);
    let (lufs_in, tp_in) = loudness(&render(&e, beats));
    let chains = e.execute("mix.chains", &json!({})).unwrap();
    assert!(chains.as_array().unwrap().iter().any(|c| c["id"] == "edm_master"));
    let placed = e.execute("mix.load_chain", &json!({"track": "master", "chain": "edm_master"})).unwrap();
    assert_eq!(placed["slots"].as_array().unwrap().len(), 4, "{placed}");
    let t0 = std::time::Instant::now();
    let out = render(&e, beats);
    let secs = beats * 60.0 / BPM;
    let (lufs, tp) = loudness(&out);
    println!(
        "edm_master: loop in {lufs_in:.1} LUFS / {tp_in:.1} dBTP, out {lufs:.1} LUFS / {tp:.2} dBTP; rendered {secs:.1} s of 6 tracks + chain in {:.2} s",
        t0.elapsed().as_secs_f64()
    );
    assert!((-8.5..=-5.5).contains(&lufs), "integrated loudness {lufs:.1} LUFS");
    assert!(tp <= -0.3, "true peak {tp:.2} dBTP");
    // The chain is one undo step, and loading it again needs free slots or a `slot`.
    assert!(e.execute("mix.load_chain", &json!({"track": "master", "chain": "edm_master", "slot": "h"})).is_err(), "doesn't fit");
    e.execute("mix.load_chain", &json!({"track": "master", "chain": "edm_master", "slot": 0})).unwrap();
    assert!(e.execute("mix.load_chain", &json!({"track": "master", "chain": "no_such"})).is_err());
}
