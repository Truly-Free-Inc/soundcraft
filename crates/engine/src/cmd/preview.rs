//! `audio.render_preview`: renders a few bars of the mix offline, in memory, so an agent can hear
//! and measure what it made. Renders a copy of the session: playback, mute/solo, the undo history
//! and the dirty state are untouched.
use super::{CommandSpec, always, bad, str_param, tracks_param};

use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_time::{Range, TimeFormat};

/// Longest excerpt rendered, in seconds: a 48 kHz stereo WAV of it is about 11 MB.
const MAX_SECS: f64 = 60.0;
const RATES: [i64; 3] = [22_050, 44_100, 48_000];
const SPECTROGRAM: (u32, u32) = (512, 160);
/// Loudness and levels at or below this read as silence and are reported as null.
const SILENT_DB: f32 = -140.0;

pub fn specs() -> Vec<CommandSpec> {
    vec![cmd!(
        query "audio.render_preview",
        "Render Preview",
        [],
        None,
        "{startBar?: 1 (bar number, 1 = first bar), bars: 1..16, source?: master|tracks (master: the whole mix after its effects; tracks: only `tracks`, soloed, after their effects), tracks?: [track ids or names], sampleRate?: 22050|44100|48000 (Hz, default 22050), audio?: true, spectrogram?: true} → {dataBase64, durationSec, sampleRate, channels, measurements: {peakDbfs, truePeakDbfs (dBTP), integratedLufs, shortTermMaxLufs, rmsDbfs (dBFS), clippedSamples (count of samples at or over full scale, before 16-bit conversion), dcOffset (mean sample value, -1..1), stereoCorrelation (-1..1; null in mono), bandEnergyDb: {sub (<60 Hz), low (60-250 Hz), lowMid (250 Hz-2 kHz), highMid (2-6 kHz), high (>6 kHz)} (dB, a full-scale sine ≈ 0; compare bands with each other)}, spectrogramPngBase64} — renders offline in memory: playback, mute/solo, undo and the saved state are untouched. dataBase64 is a 16-bit PCM WAV, mono or stereo as the mix is (surround folds to stereo). At most 60 s is rendered (longer fails): the WAV is seconds × sampleRate × channels × 2 bytes, about 88 KB per stereo second at 22050 Hz. The spectrogram is a 512×160 PNG, time left to right, 20 Hz (bottom) to half the session rate (top) on a log scale, -96..0 dB dark to bright. Levels of silence are null. Keys come back sorted, dataBase64 first: pass audio: false and spectrogram: false for the measurements alone",
        always,
        render_preview
    )]
}

/// What `audio.render_preview` was asked for, checked.
struct Request {
    start_bar: i64,
    bars: i64,
    rate: i64,
    source: &'static str,
    solo: Option<Vec<soundcraft_model::TrackId>>,
}

fn request(e: &Engine, id: &str, p: &Value) -> Result<Request> {
    let int = |k: &str| -> Result<Option<i64>> {
        match p.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(v) => v.as_i64().map(Some).ok_or_else(|| bad(id, format!("`{k}` must be an integer"))),
        }
    };
    let start_bar = int("startBar")?.unwrap_or(1);
    if start_bar < 1 {
        return Err(bad(id, "`startBar` must be 1 or more"));
    }
    let bars = int("bars")?.ok_or_else(|| bad(id, "`bars` required: 1..16"))?;
    if !(1..=16).contains(&bars) {
        return Err(bad(id, format!("`bars` {bars} is outside 1..16")));
    }
    let rate = int("sampleRate")?.unwrap_or(RATES[0]);
    if !RATES.contains(&rate) {
        return Err(bad(id, format!("`sampleRate` {rate} must be 22050, 44100 or 48000")));
    }
    let has_tracks = p.get("tracks").is_some_and(|v| !v.is_null());
    let (source, solo) = match (str_param(p, "source"), has_tracks) {
        (None | Some("master"), false) => ("master", None),
        (None | Some("tracks"), true) => {
            let t = tracks_param(e, id, p)?;
            if t.is_empty() {
                return Err(bad(id, "`tracks` names no track"));
            }
            ("tracks", Some(t))
        }
        (Some("master"), true) => return Err(bad(id, "`tracks` goes with source: tracks")),
        (Some("tracks"), false) => return Err(bad(id, "source: tracks needs `tracks`")),
        (Some(other), _) => return Err(bad(id, format!("unknown source `{other}`: use master or tracks"))),
    };
    Ok(Request { start_bar, bars, rate, source, solo })
}

fn render_preview(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "audio.render_preview";
    let flag = |k: &str| p.get(k).and_then(Value::as_bool).unwrap_or(true);
    let Request { start_bar, bars, rate, source, solo } = request(e, id, p)?;
    let s = e.session();
    let sr = s.sample_rate.hz();
    let end_bar = start_bar.checked_add(bars).ok_or_else(|| bad(id, "`startBar` is too large"))?;
    let at = |bar: i64| s.parse_position(&format!("{bar}|1|000"), TimeFormat::BarsBeats).map_err(|err| bad(id, format!("bar {bar}: {err}")));
    let range = Range::new(at(start_bar)?, at(end_bar)?);
    let secs = range.len() as f64 / f64::from(sr.max(1));
    if secs <= 0.0 || secs > MAX_SECS {
        return Err(bad(id, format!("{bars} bars from bar {start_bar} last {secs:.1} s: previews are at most {MAX_SECS} s")));
    }
    let mut doc = (*e.session_arc()).clone();
    if let Some(keep) = &solo {
        for t in &mut doc.tracks {
            t.mixer.solo = keep.contains(&t.id);
        }
    }
    let mix = soundcraft_mix::render_range(&doc, range, 1024);
    let mix = soundcraft_mix::fold_down_stereo(doc.main_format(), &mix);
    let measurements = measure(&mix, sr);
    let mut out = json!({
        "durationSec": secs,
        "sampleRate": rate,
        "channels": mix.len(),
        "startBar": start_bar,
        "bars": bars,
        "source": source,
        "measurements": measurements,
    });
    if flag("audio") {
        let to = u32::try_from(rate).unwrap_or(22_050);
        let channels = if to == sr { mix.clone() } else { soundcraft_dsp::offline::resample(&mix, sr, to) };
        let buf = craft_audio::AudioBuffer { sample_rate: to, channels };
        let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(craft_audio::BitDepth::Int16).with_dither(false);
        let wav = craft_audio::encode(&buf, &opts).map_err(|err| bad(id, format!("cannot encode the preview: {err}")))?;
        out["dataBase64"] = json!(base64(&wav));
    }
    if flag("spectrogram") {
        let png = spectrogram(&mono(&mix), sr).map_err(|err| bad(id, format!("cannot draw the spectrogram: {err}")))?;
        out["spectrogramPngBase64"] = json!(base64(&png));
    }
    Ok(out)
}

fn db_or_null(db: f32) -> Value {
    if db.is_finite() && db > SILENT_DB { json!(db) } else { Value::Null }
}

pub(crate) fn mono<C: AsRef<[f32]>>(ch: &[C]) -> Vec<f32> {
    let n = ch.iter().map(|c| c.as_ref().len()).max().unwrap_or(0);
    let k = ch.len().max(1) as f32;
    (0..n).map(|i| ch.iter().map(|c| c.as_ref().get(i).copied().unwrap_or(0.0)).sum::<f32>() / k).collect()
}

/// Level, loudness, clipping, balance and band energy of planar audio at `sr` Hz.
pub(crate) fn measure<C: AsRef<[f32]>>(ch: &[C], sr: u32) -> Value {
    let count: usize = ch.iter().map(|c| c.as_ref().len()).sum();
    let (mut peak, mut sq, mut sum, mut clipped) = (0.0f32, 0.0f64, 0.0f64, 0u64);
    for x in ch.iter().flat_map(|c| c.as_ref()) {
        let a = x.abs();
        peak = peak.max(a);
        sq += f64::from(*x) * f64::from(*x);
        sum += f64::from(*x);
        if a >= 1.0 {
            clipped += 1;
        }
    }
    let n = count.max(1) as f64;
    let rms = soundcraft_dsp::gain_to_db((sq / n).sqrt() as f32);
    let correlation = match ch {
        [l, r] => {
            let (l, r) = (l.as_ref(), r.as_ref());
            let (mut lr, mut ll, mut rr) = (0.0f64, 0.0f64, 0.0f64);
            for (a, b) in l.iter().zip(r) {
                lr += f64::from(*a) * f64::from(*b);
                ll += f64::from(*a) * f64::from(*a);
                rr += f64::from(*b) * f64::from(*b);
            }
            if ll > 0.0 && rr > 0.0 { json!(lr / (ll * rr).sqrt()) } else { Value::Null }
        }
        _ => Value::Null,
    };
    let mut meter = soundcraft_dsp::meter::LoudnessMeter::new(sr as f32, ch.len().max(1));
    let block = (sr as usize / 10).max(1);
    let frames = ch.first().map_or(0, |c| c.as_ref().len());
    let mut short_max = f32::NEG_INFINITY;
    let mut pos = 0;
    while pos < frames {
        let end = (pos + block).min(frames);
        let chunk: Vec<Vec<f32>> = ch.iter().map(|c| c.as_ref().get(pos..end).unwrap_or_default().to_vec()).collect();
        meter.process(&chunk, end - pos);
        short_max = short_max.max(meter.short_term_lufs());
        pos = end;
    }
    json!({
        "peakDbfs": db_or_null(soundcraft_dsp::gain_to_db(peak)),
        "truePeakDbfs": db_or_null(meter.true_peak_db()),
        "integratedLufs": db_or_null(meter.integrated_lufs()),
        "shortTermMaxLufs": db_or_null(short_max),
        "rmsDbfs": db_or_null(rms),
        "clippedSamples": clipped,
        "dcOffset": sum / n,
        "stereoCorrelation": correlation,
        "bandEnergyDb": bands(&mono(ch), sr),
    })
}

/// Average energy per frequency band, from Hann-windowed FFT frames of the mono mix.
pub(crate) fn bands(m: &[f32], sr: u32) -> Value {
    const N: usize = 4096;
    const EDGES: [(&str, f32, f32); 5] =
        [("sub", 0.0, 60.0), ("low", 60.0, 250.0), ("lowMid", 250.0, 2000.0), ("highMid", 2000.0, 6000.0), ("high", 6000.0, f32::INFINITY)];
    let mut power = [0.0f64; 5];
    let mut frames = 0usize;
    for chunk in m.chunks(N) {
        let db = soundcraft_dsp::spectrum::magnitude_db(chunk, N);
        for (k, d) in db.iter().enumerate() {
            let hz = soundcraft_dsp::spectrum::bin_hz(k, N, sr as f32);
            if let Some(b) = EDGES.iter().position(|(_, lo, hi)| hz >= *lo && hz < *hi) {
                power[b] += 10f64.powf(f64::from(*d) / 10.0);
            }
        }
        frames += 1;
    }
    let mut out = serde_json::Map::new();
    for ((name, _, _), p) in EDGES.iter().zip(power) {
        out.insert((*name).to_string(), db_or_null((10.0 * (p / frames.max(1) as f64).log10()) as f32));
    }
    Value::Object(out)
}

pub(crate) fn spectrogram(m: &[f32], sr: u32) -> std::result::Result<Vec<u8>, String> {
    use image::ImageEncoder;
    const N: usize = 2048;
    let (w, h) = SPECTROGRAM;
    let (fmin, fmax) = (20.0f32, (sr as f32 / 2.0).max(40.0));
    let hz_per_bin = sr as f32 / N as f32;
    let mut rgb = vec![0u8; (w * h * 3) as usize];
    for x in 0..w as usize {
        let start = (m.len().saturating_sub(N)) * x / (w as usize - 1).max(1);
        let db = soundcraft_dsp::spectrum::magnitude_db(m.get(start..).unwrap_or_default(), N);
        for row in 0..h as usize {
            let f = |r: f32| fmin * (fmax / fmin).powf(r / h as f32);
            let (lo, hi) = (f(row as f32), f(row as f32 + 1.0));
            let (b0, b1) = ((lo / hz_per_bin) as usize, ((hi / hz_per_bin) as usize).max((lo / hz_per_bin) as usize + 1));
            let level = db.get(b0..b1.min(db.len())).unwrap_or_default().iter().copied().fold(-144.0f32, f32::max);
            let t = ((level + 96.0) / 96.0).clamp(0.0, 1.0);
            let y = h as usize - 1 - row;
            let i = (y * w as usize + x) * 3;
            if let Some(px) = rgb.get_mut(i..i + 3) {
                px.copy_from_slice(&heat(t));
            }
        }
    }
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png).write_image(&rgb, w, h, image::ExtendedColorType::Rgb8).map_err(|err| err.to_string())?;
    Ok(png)
}

/// Black → blue → red → yellow → white for 0..1.
fn heat(t: f32) -> [u8; 3] {
    let stops = [[0.0, 0.0, 0.0], [0.1, 0.1, 0.6], [0.8, 0.1, 0.2], [1.0, 0.8, 0.1], [1.0, 1.0, 1.0]];
    let x = t * (stops.len() - 1) as f32;
    let i = (x as usize).min(stops.len() - 2);
    let f = x - i as f32;
    let (a, b) = (stops[i], stops[i + 1]);
    [0, 1, 2].map(|c| ((a[c] + (b[c] - a[c]) * f) * 255.0).round() as u8)
}

pub(crate) fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        for k in 0..4 {
            if k <= c.len() {
                out.push(char::from(ABC[((n >> (18 - 6 * k)) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::base64;
    use serde_json::json;
    use std::sync::Arc;

    #[test]
    fn base64_matches_the_standard_alphabet() {
        assert_eq!(base64(b"RIFF"), "UklGRg==");
        assert_eq!(base64(b"Man"), "TWFu");
        assert_eq!(base64(b"Ma"), "TWE=");
    }

    #[test]
    fn renders_without_touching_the_session() {
        let mut e = crate::demo::demo_engine();
        let doc = e.session_arc();
        let (dirty, undo, transport) = (e.is_dirty(), e.undo_history().len(), json!(e.transport));
        let solos: Vec<bool> = e.session().tracks.iter().map(|t| t.mixer.solo).collect();
        let r = e.execute("audio.render_preview", &json!({"bars": 2})).unwrap();
        assert!(Arc::ptr_eq(&doc, &e.session_arc()), "the document is not replaced");
        assert_eq!((e.is_dirty(), e.undo_history().len(), json!(e.transport)), (dirty, undo, transport));
        assert!(r["dataBase64"].as_str().unwrap().starts_with("UklGR"), "a RIFF WAV");
        assert!(r["spectrogramPngBase64"].as_str().unwrap().starts_with("iVBORw0KGgo"), "a PNG");
        assert!(r["durationSec"].as_f64().unwrap() > 0.0);
        let m = &r["measurements"];
        assert!(m["peakDbfs"].as_f64().is_some(), "the demo is not silent: {m}");
        assert!(m["truePeakDbfs"].as_f64().unwrap() >= m["peakDbfs"].as_f64().unwrap() - 0.5);
        for band in ["sub", "low", "lowMid", "highMid", "high"] {
            assert!(m["bandEnergyDb"].get(band).is_some(), "{band}");
        }
        let t = e.session().tracks[0].id.0;
        let one = e.execute("audio.render_preview", &json!({"bars": 1, "tracks": [t], "audio": false, "spectrogram": false})).unwrap();
        assert!(one.get("dataBase64").is_none() && one["measurements"].is_object());
        assert_eq!(e.session().tracks.iter().map(|t| t.mixer.solo).collect::<Vec<_>>(), solos, "solo is untouched");
    }

    #[test]
    fn rejects_out_of_range_params() {
        let mut e = crate::demo::demo_engine();
        for p in [
            json!({}),
            json!({"bars": 0}),
            json!({"bars": 17}),
            json!({"bars": 1, "startBar": 0}),
            json!({"bars": 1, "sampleRate": 8000}),
            json!({"bars": 1, "source": "tracks"}),
            json!({"bars": 1, "source": "bus"}),
            json!({"bars": 1, "startBar": i64::MAX}),
        ] {
            assert!(e.execute("audio.render_preview", &p).is_err(), "{p}");
        }
    }
}
