//! What `audio.view`, `audio.table` and `audio.compare` share: reading a source (an audio clip,
//! an asset or an offline render of the session), the beat and bar grid it is read against, and
//! the features computed from it (a piano roll of the harmonic part, drum lanes of the percussive
//! part, band power and level of the whole). Everything is offline and changes nothing.
use super::audio_analysis::{region, rhythm_of};
use super::preview::mono;
use super::{bad, str_param, tracks_param};

use crate::{Engine, Result};
use serde_json::{Value, json};
use soundcraft_dsp::analysis::lanes::{self, LANE_RATE, Lanes};
use soundcraft_dsp::analysis::pitchgram::{self, BassTracker, MIDI_LO, Pitchgram};
use soundcraft_dsp::analysis::{ANALYSIS_RATE, separate};
use soundcraft_time::Range;

/// Lowest and highest bass notes tracked (C1..C3).
pub(crate) const BASS_LO: u8 = 24;
pub(crate) const BASS_HI: u8 = 48;
/// Notes folded into pitch classes (C2..C7), as `audio.analyze`'s chroma.
const CHROMA_LO: u8 = 36;
const CHROMA_HI: u8 = 96;

/// Audio to read, mono at its own rate.
pub(crate) struct Signal {
    pub mono: Vec<f32>,
    pub sr: u32,
    /// Seconds of `mono[0]` in the source: into the clip or asset, or on the timeline for a render.
    pub start_sec: f64,
    /// Timeline sample of `mono[0]`, for a clip or a render.
    pub timeline: Option<i64>,
    pub source: Value,
}

impl Signal {
    pub fn secs(&self) -> f64 {
        self.mono.len() as f64 / f64::from(self.sr.max(1))
    }
}

fn int(id: &str, p: &Value, k: &str) -> Result<Option<i64>> {
    match p.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_i64().map(Some).ok_or_else(|| bad(id, format!("`{k}` must be an integer"))),
    }
}

fn num(id: &str, p: &Value, k: &str) -> Result<Option<f64>> {
    match p.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_f64().filter(|x| x.is_finite()).map(Some).ok_or_else(|| bad(id, format!("`{k}` must be a number"))),
    }
}

/// Timeline sample where bar `bar` starts.
pub(crate) fn bar_sample(e: &Engine, bar: i64) -> i64 {
    let s = e.session();
    s.tempo.tick_to_samples(s.tempo.bar_start_tick(bar), s.sample_rate)
}

/// The two `render` objects, quoted in refusals so an agent's next call is a valid one.
pub(crate) const RENDER_TRACKS: &str = r#""render":{"source":"tracks","tracks":[21]}"#;
pub(crate) const RENDER_MASTER: &str = r#""render":{"source":"master"}"#;
/// Whole requests with a render source, one per range form (bars or seconds).
pub(crate) const RENDER_BARS_EXAMPLE: &str = r#"{"render":{"source":"tracks","tracks":[21]},"startBar":1,"bars":4}"#;
pub(crate) const RENDER_SECS_EXAMPLE: &str = r#"{"render":{"source":"master"},"startSec":0,"endSec":4}"#;

pub(crate) fn render_range_refusal() -> String {
    format!(
        "a render needs a timeline range next to `render`: startBar (1 or more) with bars (1..512), or startSec with endSec (timeline seconds, endSec after startSec). For example {RENDER_BARS_EXAMPLE} or {RENDER_SECS_EXAMPLE}."
    )
}

/// Renders `start..end` (timeline samples) of the mix offline on a copy of the session: `r` is
/// `{source?: master|tracks, tracks?}`.
pub(crate) fn render(e: &Engine, id: &str, r: &Value, start: i64, end: i64) -> Result<(Vec<f32>, Value)> {
    let has_tracks = r.get("tracks").is_some_and(|v| !v.is_null());
    let (source, solo) = match (str_param(r, "source"), has_tracks) {
        (None | Some("master"), false) => ("master", None),
        (None | Some("tracks"), true) => {
            let t = tracks_param(e, id, r)?;
            if t.is_empty() {
                return Err(bad(id, format!("`render.tracks` names no track: list track ids or names, as in {RENDER_TRACKS}.")));
            }
            ("tracks", Some(t))
        }
        (Some("master"), true) => {
            return Err(bad(
                id,
                format!(
                    "`render.tracks` plays only those tracks, so it goes with source: tracks (or leave out source). Use {RENDER_TRACKS} for those tracks, or {RENDER_MASTER} for the whole mix."
                ),
            ));
        }
        (Some("tracks"), false) => {
            return Err(bad(
                id,
                format!(
                    "render source: tracks needs `render.tracks`, the track ids or names to play, as in {RENDER_TRACKS}. For the whole mix use {RENDER_MASTER}."
                ),
            ));
        }
        (Some(other), _) => return Err(bad(id, format!("unknown render source `{other}`: use {RENDER_MASTER} or {RENDER_TRACKS}."))),
    };
    let mut doc = (*e.session_arc()).clone();
    if let Some(keep) = &solo {
        for t in &mut doc.tracks {
            t.mixer.solo = keep.contains(&t.id);
        }
    }
    let mix = soundcraft_mix::render_range(&doc, Range::new(start, end), 1024);
    let mix = soundcraft_mix::fold_down_stereo(doc.main_format(), &mix);
    let tracks: Vec<u64> = solo.unwrap_or_default().iter().map(|t| t.0).collect();
    Ok((mono(&mix), json!({"render": source, "tracks": tracks})))
}

/// Reads the source of `p`: `{clip | asset, startSec?, endSec?}` or `{render: {source, tracks?},
/// startSec, endSec | startBar, bars}`, at most `max_secs` long.
pub(crate) fn signal(e: &Engine, id: &str, p: &Value, max_secs: f64) -> Result<Signal> {
    let Some(r) = p.get("render").filter(|v| !v.is_null()) else {
        let reg = region(e, id, p, max_secs)?;
        let mut source = reg.source_json();
        source["name"] = json!(reg.name);
        return Ok(Signal { mono: mono(&reg.channels()), sr: reg.sr, start_sec: reg.start_sec, timeline: reg.clip.map(|_| reg.at), source });
    };
    if !r.is_object() {
        return Err(bad(id, format!("`render` is an object: {RENDER_MASTER} or {RENDER_TRACKS}.")));
    }
    if p.get("clip").is_some() || p.get("asset").is_some() {
        return Err(bad(id, "give one of `clip`, `asset` or `render`, not more than one."));
    }
    let s = e.session();
    let sr = s.sample_rate;
    let start_bar = int(id, p, "startBar")?.or(int(id, r, "startBar")?);
    let (start, end) = match (start_bar, int(id, p, "bars")?, num(id, p, "startSec")?, num(id, p, "endSec")?) {
        (Some(b), Some(n), None, None) if b >= 1 && (1..=512).contains(&n) => (bar_sample(e, b), bar_sample(e, b + n)),
        (None, None, Some(a), Some(z)) if a >= 0.0 && z > a => (sr.samples(a), sr.samples(z)),
        _ => return Err(bad(id, render_range_refusal())),
    };
    let secs = (end - start) as f64 / sr.as_f64();
    if secs <= 0.0 || secs > max_secs {
        return Err(bad(
            id,
            format!("{secs:.1} s to render: this command reads at most {max_secs} s per call, so ask for fewer bars or a shorter startSec..endSec."),
        ));
    }
    let (mono, mut source) = render(e, id, r, start, end)?;
    source["startSec"] = json!(start as f64 / sr.as_f64());
    source["endSec"] = json!(end as f64 / sr.as_f64());
    Ok(Signal { mono, sr: sr.hz(), start_sec: start as f64 / sr.as_f64(), timeline: Some(start), source })
}

/// A beat and bar grid over a signal, in its local seconds (0 = the signal's first sample).
pub(crate) struct Grid {
    /// session (the session's tempo map), given (bpm and downbeatSec passed in), detected (tempo
    /// found in the audio) or default (detection failed: the session's first tempo).
    pub source: &'static str,
    pub bpm: f64,
    pub beats_per_bar: u32,
    /// Bar lines (bar number, local seconds), from the last at or before 0 to the first at or
    /// after the end.
    pub bars: Vec<(i64, f64)>,
    /// Beat lines, local seconds, sorted.
    pub beats: Vec<f64>,
    /// Source seconds of a bar line (bar 1 for given and detected grids).
    pub origin_sec: f64,
}

/// A slot of the grid: one beat or one sixteenth.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Slot {
    pub bar: i64,
    /// 1-based beat in the bar.
    pub beat: u32,
    /// 1-based sixteenth in the beat (1 for beat slots).
    pub sixteenth: u32,
    pub start: f64,
    pub end: f64,
}

impl Grid {
    fn uniform(source: &'static str, bpm: f64, beats_per_bar: u32, origin_local: f64, start_sec: f64, len: f64) -> Grid {
        let beat = 60.0 / bpm.max(1.0);
        let bar = beat * f64::from(beats_per_bar.max(1));
        let first = ((0.0 - origin_local) / bar).floor() as i64;
        let last = ((len - origin_local) / bar).ceil() as i64;
        let bars: Vec<(i64, f64)> = (first..=last).take(4096).map(|k| (k + 1, origin_local + k as f64 * bar)).collect();
        let beats = bars.iter().flat_map(|(_, t)| (0..beats_per_bar.max(1)).map(move |b| t + f64::from(b) * beat)).collect();
        Grid { source, bpm, beats_per_bar, bars, beats, origin_sec: origin_local + start_sec }
    }

    fn session(e: &Engine, t0: i64, len: f64, start_sec: f64) -> Grid {
        let s = e.session();
        let (map, sr) = (&s.tempo, s.sample_rate);
        let local = |tick: i64| (map.tick_to_samples(tick, sr) - t0) as f64 / sr.as_f64();
        let tick0 = map.samples_to_ticks(t0, sr);
        let first = map.bar_beat_at_tick(tick0).bar;
        let (mut bars, mut beats) = (Vec::new(), Vec::new());
        for bar in (first..).take(4096) {
            let tick = map.bar_start_tick(bar);
            let at = local(tick);
            bars.push((bar, at));
            if at >= len {
                break;
            }
            let m = map.meter_at_tick(tick);
            beats.extend((0..i64::from(m.numerator.max(1))).map(|b| local(tick + b * m.ticks_per_beat())));
        }
        let origin_sec = bars.first().map_or(start_sec, |b| b.1 + start_sec);
        Grid { source: "session", bpm: map.tempo_at_tick(tick0), beats_per_bar: map.meter_at_tick(tick0).numerator, bars, beats, origin_sec }
    }

    /// The bar `t` (local seconds) falls in, and that bar's span.
    pub fn bar_at(&self, t: f64) -> Option<(i64, f64, f64)> {
        self.bars.windows(2).find(|w| t >= w[0].1 && t < w[1].1).map(|w| (w[0].0, w[0].1, w[1].1))
    }

    /// Bars wholly inside `0..len` (20 ms slack): (bar, start, end).
    pub fn full_bars(&self, len: f64) -> Vec<(i64, f64, f64)> {
        self.bars.windows(2).filter(|w| w[0].1 >= -0.02 && w[1].1 <= len + 0.02).map(|w| (w[0].0, w[0].1, w[1].1)).collect()
    }

    /// Beat or sixteenth slots overlapping `0..len`.
    pub fn slots(&self, len: f64, sixteenths: bool) -> Vec<Slot> {
        let mut out = Vec::new();
        for w in self.bars.windows(2) {
            let (bar, a, z) = (w[0].0, w[0].1, w[1].1);
            let inside: Vec<f64> = self.beats.iter().copied().filter(|b| *b >= a - 1e-6 && *b < z - 1e-6).collect();
            for (i, b) in inside.iter().enumerate() {
                let next = inside.get(i + 1).copied().unwrap_or(z);
                let parts = if sixteenths { 4 } else { 1 };
                for k in 0..parts {
                    let s = b + (next - b) * f64::from(k) / f64::from(parts);
                    let e = b + (next - b) * f64::from(k + 1) / f64::from(parts);
                    if e > 0.0 && s < len {
                        out.push(Slot { bar, beat: i as u32 + 1, sixteenth: k + 1, start: s, end: e });
                    }
                }
            }
        }
        out
    }

    pub fn json(&self, start_sec: f64, len: f64) -> Value {
        let mut v = json!({
            "source": self.source,
            "bpm": (self.bpm * 1000.0).round() / 1000.0,
            "beatsPerBar": self.beats_per_bar,
            "downbeatSec": ms(self.origin_sec),
            "bars": self.bars.iter().filter(|b| b.1 >= -1e-6 && b.1 <= len + 1e-6).map(|(n, t)| json!({"bar": n, "sec": ms(t + start_sec)})).collect::<Vec<_>>(),
        });
        if self.source != "session" {
            v["note"] = json!("pass bpm and downbeatSec (seconds into the clip or asset of a bar-1 downbeat) to pin this grid across calls");
        }
        v
    }
}

pub(crate) fn ms(t: f64) -> f64 {
    (t * 1000.0).round() / 1000.0
}

/// The grid for `sig`, from `p`: `bpm` (with `downbeatSec`, `beatsPerBar`) pins one; otherwise a
/// clip or render reads the session's tempo map, and an asset (or `grid: detected`) the tempo
/// found in the audio. `grid: session` reads an asset as if it started at the session's start.
pub(crate) fn grid(e: &Engine, id: &str, sig: &Signal, p: &Value) -> Result<Grid> {
    let len = sig.secs();
    let mode = str_param(p, "grid");
    if !matches!(mode, None | Some("session") | Some("detected")) {
        return Err(bad(id, "`grid` is session or detected (or pass bpm)"));
    }
    let bpb = match int(id, p, "beatsPerBar")? {
        None => 4,
        Some(n @ 1..=16) => n as u32,
        Some(n) => return Err(bad(id, format!("`beatsPerBar` {n} is outside 1..16"))),
    };
    if let Some(bpm) = num(id, p, "bpm")? {
        if !(30.0..=300.0).contains(&bpm) {
            return Err(bad(id, format!("`bpm` {bpm} is outside 30..300")));
        }
        let origin = num(id, p, "downbeatSec")?.unwrap_or(sig.start_sec);
        return Ok(Grid::uniform("given", bpm, bpb, origin - sig.start_sec, sig.start_sec, len));
    }
    if mode == Some("session") || (mode.is_none() && sig.timeline.is_some()) {
        let sr = e.session().sample_rate;
        let t0 = sig.timeline.unwrap_or_else(|| sr.samples(sig.start_sec));
        return Ok(Grid::session(e, t0, len, sig.start_sec));
    }
    let x = soundcraft_dsp::offline::resample(std::slice::from_ref(&sig.mono), sig.sr, ANALYSIS_RATE).into_iter().next().unwrap_or_default();
    let rh = rhythm_of(&x);
    Ok(match rh.tempo {
        Some(t) => {
            let origin = num(id, p, "downbeatSec")?.map(|d| d - sig.start_sec).or(rh.downbeats.first().map(|d| f64::from(*d))).unwrap_or(0.0);
            Grid::uniform("detected", f64::from(t.bpm), rh.meter.beats_per_bar as u32, origin, sig.start_sec, len)
        }
        None => {
            let bpm = e.session().tempo.tempo_at_tick(0);
            Grid::uniform("default", bpm, bpb, num(id, p, "downbeatSec")?.unwrap_or(sig.start_sec) - sig.start_sec, sig.start_sec, len)
        }
    })
}

/// Which part of the audio a view reads.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Layer {
    Full,
    Harmonic,
    Percussive,
    Bass,
}

pub(crate) fn layer(id: &str, p: &Value) -> Result<Option<Layer>> {
    Ok(match str_param(p, "layer") {
        None => None,
        Some("full") => Some(Layer::Full),
        Some("harmonic") => Some(Layer::Harmonic),
        Some("percussive") => Some(Layer::Percussive),
        Some("bass") => Some(Layer::Bass),
        Some(other) => return Err(bad(id, format!("`layer` `{other}`: use full, harmonic, percussive or bass"))),
    })
}

/// What the bass tracker reads: the harmonic part below 200 Hz (`auto`, `harmonic`), so a drum's
/// thump and click stay out, or the `full` signal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BassSource {
    Harmonic,
    Full,
}

pub(crate) fn bass_source(id: &str, p: &Value) -> Result<BassSource> {
    Ok(match str_param(p, "bassSource") {
        None | Some("auto" | "harmonic") => BassSource::Harmonic,
        Some("full") => BassSource::Full,
        Some(other) => return Err(bad(id, format!("`bassSource` `{other}`: use auto, harmonic or full"))),
    })
}

/// The features of one signal.
pub(crate) struct Features {
    /// Seconds.
    pub len: f64,
    /// Piano roll of the pitched layer (harmonic unless asked otherwise).
    pub pitch: Pitchgram,
    /// What the bass tracker reads ([`BassSource`]), at [`ANALYSIS_RATE`].
    pub bass: Vec<f32>,
    /// A pitched kick drum's tail as the bass tracker hears it.
    pub kick_tail: Option<KickTail>,
    /// Drum lanes of the percussive part.
    pub drums: Lanes,
    /// Band power of the whole signal (its lanes are unused).
    pub whole: Lanes,
    /// The whole signal at [`LANE_RATE`].
    pub full: Vec<f32>,
}

fn rate(x: &[f32], from: u32, to: u32) -> Vec<f32> {
    soundcraft_dsp::offline::resample(&[x.to_vec()], from, to).into_iter().next().unwrap_or_default()
}

/// Separates `sig` and computes every feature; `pitched` picks the layer the piano roll reads and
/// `bass` what the bass tracker reads.
pub(crate) fn features(sig: &Signal, pitched: Layer, bass: BassSource) -> Features {
    let full = rate(&sig.mono, sig.sr, LANE_RATE);
    let parts = separate::hpss(&full, LANE_RATE as f32);
    let tonal_full = match pitched {
        Layer::Full => full.clone(),
        Layer::Harmonic => parts.harmonic.clone(),
        Layer::Percussive => parts.percussive.clone(),
        Layer::Bass => separate::low_pass(&parts.harmonic, separate::BASS_HZ, LANE_RATE as f32),
    };
    let tonal = rate(&tonal_full, LANE_RATE, ANALYSIS_RATE);
    let bass = match bass {
        BassSource::Harmonic => rate(&separate::low_pass(&parts.harmonic, separate::BASS_HZ, LANE_RATE as f32), LANE_RATE, ANALYSIS_RATE),
        BassSource::Full => rate(&full, LANE_RATE, ANALYSIS_RATE),
    };
    let drums = lanes::lanes(&parts.percussive);
    let kick_tail = kick_tail(&drums, &bass);
    Features { len: sig.secs(), pitch: pitchgram::pitchgram(&tonal), bass, kick_tail, drums, whole: lanes::lanes(&full), full }
}

/// A pitched kick drum's tail: its frequency, its hits (seconds) and its spectrum around that
/// frequency by time since a hit, as the bass tracker's window sees it.
pub(crate) struct KickTail {
    hz: f32,
    hits: Vec<f32>,
    /// Bins around `hz` at [`LAG_FROM`] + i × [`LAG_STEP`] seconds after a hit (median over hits).
    bands: Vec<Vec<f32>>,
}

const LAG_FROM: f32 = -0.2;
const LAG_STEP: f32 = 0.05;
const LAGS: usize = 17;
/// Bins either side of the kick's frequency to take off: a long window's main lobe and the
/// tail's glide reach well past the peak bin, while a bass note a few semitones up stays clear.
const KICK_BINS: usize = 16;

impl KickTail {
    /// The kick's spectrum for a bass window centred at `t` seconds, by the time since the last hit
    /// before it.
    fn floor(&self, t: f32) -> Option<(f32, Vec<f32>)> {
        let last = self.hits.iter().rev().find(|h| **h <= t - LAG_FROM)?;
        let pos = ((t - last - LAG_FROM) / LAG_STEP).clamp(0.0, (LAGS - 1) as f32);
        let (i, f) = (pos as usize, pos.fract());
        let a = self.bands.get(i)?;
        let b = self.bands.get(i + 1).unwrap_or(a);
        Some((self.hz, a.iter().zip(b).map(|(a, b)| a + (b - a) * f).collect()))
    }
}

/// A big-room kick's long pitched tail: the low peak 120 ms after the kick drum's hits, when the
/// hits agree on it and its level rises and falls with them (a held bass note stays level), and
/// its spectrum by time since a hit. Needs four hits or more.
fn kick_tail(drums: &Lanes, bass: &[f32]) -> Option<KickTail> {
    let top = drums.kick.iter().copied().fold(0.0f32, f32::max);
    let hits: Vec<f32> = drums.onsets(lanes::Lane::Kick, top * 0.3).into_iter().map(|(t, _)| t).collect();
    if hits.len() < 4 {
        return None;
    }
    let at = |t: f32| (t.max(0.0) * ANALYSIS_RATE as f32) as usize;
    let mut tr = BassTracker::default();
    let mut peaks: Vec<f32> = hits.iter().take(64).filter_map(|h| tr.peak(bass, at(h + 0.12), 30.0, 130.0)).map(|p| p.0).collect();
    peaks.sort_by(f32::total_cmp);
    let hz = *peaks.get(peaks.len() / 2)?;
    // The hits agree when most peaks sit within a semitone of the median.
    if peaks.iter().filter(|h| (*h / hz).log2().abs() < 1.0 / 12.0).count() * 3 < peaks.len() * 2 {
        return None;
    }
    let bands: Vec<Vec<f32>> = (0..LAGS)
        .map(|i| {
            let lag = LAG_FROM + i as f32 * LAG_STEP;
            let each: Vec<Vec<f32>> = hits.iter().take(64).map(|h| tr.band(bass, at(h + lag), hz, KICK_BINS)).collect();
            (0..=2 * KICK_BINS)
                .map(|k| {
                    let mut v: Vec<f32> = each.iter().map(|b| b[k]).collect();
                    v.sort_by(f32::total_cmp);
                    v[v.len() / 2]
                })
                .collect()
        })
        .collect();
    let centre: Vec<f32> = bands.iter().map(|b| b[KICK_BINS]).collect();
    let (lo, hi) = centre.iter().fold((f32::MAX, 0.0f32), |(lo, hi), v| (lo.min(*v), hi.max(*v)));
    if hi < lo * 1.3 {
        return None;
    }
    Some(KickTail { hz, hits, bands })
}

/// Mean notes (magnitude per semitone from MIDI_LO) over `a..b` seconds.
pub(crate) fn notes_in(pg: &Pitchgram, a: f64, b: f64) -> Vec<f32> {
    let i0 = (pg.frame_at(a as f32).ceil().max(0.0) as usize).min(pg.frames());
    let i1 = (pg.frame_at(b as f32).ceil().max(0.0) as usize).min(pg.frames()).max(i0 + 1).min(pg.frames());
    let mut acc = vec![0.0f32; usize::from(pitchgram::MIDI_HI - MIDI_LO) + 1];
    let n = (i1.saturating_sub(i0)).max(1) as f32;
    for i in i0..i1 {
        for (a, v) in acc.iter_mut().zip(pg.notes(i)) {
            *a += v / n;
        }
    }
    acc
}

/// Pitch-class energy of `notes` between C2 and C7.
pub(crate) fn chroma_of(notes: &[f32]) -> [f32; 12] {
    let mut c = [0.0f32; 12];
    for (i, v) in notes.iter().enumerate() {
        let m = MIDI_LO as usize + i;
        if (usize::from(CHROMA_LO)..usize::from(CHROMA_HI)).contains(&m) {
            c[m % 12] += v;
        }
    }
    c
}

/// Strongest bass note around each of `centres` (local seconds), or `None` where nothing sounds.
pub(crate) fn bass_at(f: &Features, centres: &[f64]) -> Vec<Option<(u8, f32)>> {
    let mut t = BassTracker::default();
    centres
        .iter()
        .map(|c| {
            let floor = f.kick_tail.as_ref().and_then(|k| k.floor(*c as f32));
            let floor = floor.as_ref().map(|(hz, b)| (*hz, b.as_slice()));
            t.pitch_without(&f.bass, (c * f64::from(ANALYSIS_RATE)).max(0.0) as usize, BASS_LO, BASS_HI, floor)
        })
        .collect()
}

/// RMS level of `full` over `a..b` seconds, dBFS, `None` in silence.
pub(crate) fn level_db(f: &Features, a: f64, b: f64) -> Option<f32> {
    let r = f64::from(LANE_RATE);
    let (i, j) = ((a * r).max(0.0) as usize, ((b * r).max(0.0) as usize).min(f.full.len()));
    let x = f.full.get(i..j).unwrap_or_default();
    if x.is_empty() {
        return None;
    }
    let ms = x.iter().map(|v| f64::from(*v) * f64::from(*v)).sum::<f64>() / x.len() as f64;
    let db = (10.0 * ms.log10()) as f32;
    (db.is_finite() && db > -120.0).then_some(db)
}

pub(crate) fn round2(v: f32) -> f64 {
    (f64::from(v) * 100.0).round() / 100.0
}
