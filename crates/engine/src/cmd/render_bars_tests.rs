//! The last bar of an N-bar render sounds: render_preview, the perception render source and the
//! mixer's offline render all reach the end of the range.
use crate::Engine;
use serde_json::json;

const BARS: i64 = 16;

/// A session at `bpm` with one quarter note at the start of every bar 1..=16 on an instrument track.
fn session(bpm: f64) -> Engine {
    let mut e = Engine::default();
    e.execute("event.tempo", &json!({"bpm": bpm})).unwrap();
    e.execute("track.new", &json!({"kind": "instrument"})).unwrap();
    let t = e.session().tracks.last().unwrap().id.0;
    let notes: Vec<_> = (0..BARS).map(|b| json!({"pitch": 60, "start_ticks": b * 3840, "length_ticks": 960, "velocity": 110})).collect();
    let end = bar(&e, BARS + 1);
    e.execute("midi.new_clip", &json!({"track": t, "start": 0, "end": end, "notes": notes})).unwrap();
    e
}

fn bar(e: &Engine, n: i64) -> i64 {
    e.session().parse_position(&format!("{n}|1|000"), soundcraft_time::TimeFormat::BarsBeats).unwrap()
}

/// RMS of the first quarter of each bar (where its note sounds), `x` starting at bar 1, at `sr`.
fn per_bar(e: &Engine, x: &[f32], sr: f64) -> Vec<f32> {
    let session_sr = e.session().sample_rate.as_f64();
    (1..=BARS)
        .map(|b| {
            let a = ((bar(e, b) - bar(e, 1)) as f64 * sr / session_sr) as usize;
            let len = ((bar(e, b + 1) - bar(e, b)) as f64 * sr / session_sr / 4.0) as usize;
            let s = x.get(a..(a + len).min(x.len())).unwrap_or_default();
            (s.iter().map(|v| v * v).sum::<f32>() / s.len().max(1) as f32).sqrt()
        })
        .collect()
}

fn b64(text: &str) -> Vec<u8> {
    let val = |c: u8| match c {
        b'A'..=b'Z' => c - b'A',
        b'a'..=b'z' => c - b'a' + 26,
        b'0'..=b'9' => c - b'0' + 52,
        b'+' => 62,
        _ => 63,
    };
    let clean: Vec<u8> = text.bytes().filter(|c| *c != b'=').collect();
    let mut out = Vec::with_capacity(clean.len() * 3 / 4);
    for chunk in clean.chunks(4) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, c)| n | (u32::from(val(*c)) << (18 - 6 * i)));
        for k in 0..chunk.len().saturating_sub(1) {
            out.push((n >> (16 - 8 * k)) as u8);
        }
    }
    out
}

fn check(label: &str, levels: &[f32]) {
    println!("{label}: per-bar rms {:?}", levels.iter().map(|v| (v * 1000.0).round() / 1000.0).collect::<Vec<_>>());
    let loudest = levels.iter().copied().fold(0.0f32, f32::max);
    for (i, l) in levels.iter().enumerate() {
        assert!(*l > loudest * 0.2, "{label}: bar {} is silent ({l} vs {loudest})", i + 1);
    }
}

#[test]
fn every_bar_of_a_render_sounds_including_the_last() {
    for bpm in [130.0, 127.3] {
        let mut e = session(bpm);
        let range = soundcraft_time::Range::new(bar(&e, 1), bar(&e, BARS + 1));
        let mix = soundcraft_mix::render_range(e.session(), range, 512);
        check(&format!("{bpm} BPM mixer"), &per_bar(&e, &crate::cmd::preview::mono(&mix), e.session().sample_rate.as_f64()));
        let r = e.execute("audio.render_preview", &json!({"startBar": 1, "bars": BARS, "sampleRate": 48000, "spectrogram": false})).unwrap();
        let (_, wav) = craft_audio::decode(&b64(r["dataBase64"].as_str().unwrap()), Some("wav")).unwrap();
        check(&format!("{bpm} BPM render_preview"), &per_bar(&e, &crate::cmd::preview::mono(&wav.channels), 48_000.0));
        let sig = crate::cmd::perception::signal(&e, "audio.view", &json!({"render": {}, "startBar": 1, "bars": BARS}), 120.0).unwrap();
        check(&format!("{bpm} BPM perception render"), &per_bar(&e, &sig.mono, f64::from(sig.sr)));
    }
}

#[test]
fn a_new_clip_holds_its_notes_and_says_when_some_fall_past_its_end() {
    for bpm in [130.0, 127.3] {
        let mut e = Engine::default();
        e.execute("event.tempo", &json!({"bpm": bpm})).unwrap();
        e.execute("track.new", &json!({"kind": "instrument"})).unwrap();
        let t = e.session().tracks.last().unwrap().id.0;
        let notes: Vec<_> = (0..BARS).map(|b| json!({"pitch": 60, "start_ticks": b * 3840, "length_ticks": 960})).collect();
        // No end: the clip grows from one bar to the bar line after its last note.
        let r = e.execute("midi.new_clip", &json!({"track": t, "start": 0, "notes": notes})).unwrap();
        assert_eq!(r["end"].as_i64(), Some(bar(&e, BARS + 1)), "{bpm} BPM: {r}");
        assert_eq!(r["notesPastClipEnd"], 0);
        let preview = e.execute("audio.render_preview", &json!({"startBar": 1, "bars": BARS, "sampleRate": 48000, "spectrogram": false})).unwrap();
        let (_, wav) = craft_audio::decode(&b64(preview["dataBase64"].as_str().unwrap()), Some("wav")).unwrap();
        check(&format!("{bpm} BPM grown clip"), &per_bar(&e, &crate::cmd::preview::mono(&wav.channels), 48_000.0));
        // An explicit end a bar short: the last note can't play, and the reply says so.
        let short = e.execute("midi.new_clip", &json!({"track": t, "start": bar(&e, 20), "end": bar(&e, 35), "notes": notes})).unwrap();
        assert_eq!(short["notesPastClipEnd"], 1, "{short}");
        let more = e.execute("midi.notes_add", &json!({"clip": short["clip"], "notes": [{"pitch": 62, "start_ticks": 15 * 3840 + 10}]})).unwrap();
        assert_eq!(more["notesPastClipEnd"], 2, "{more}");
    }
}
