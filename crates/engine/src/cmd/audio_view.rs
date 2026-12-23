//! `audio.view` and `audio.table`: what a stretch of audio contains, as a labelled picture or as
//! numbers per beat or sixteenth, for an agent that reads instead of hears. Offline and
//! read-only; the algorithms are in `soundcraft_dsp::analysis::{pitchgram, lanes}`.
use super::perception::{self, Features, Grid, Layer, Signal, bass_at, chroma_of, grid, ms, notes_in, round2, signal};
use super::perception_draw::{self as draw, Canvas, Keys, Line, ROLL_LEFT, Rect};
use super::preview::base64;
use super::{CommandSpec, always, bad, str_param};

use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_dsp::analysis::lanes::{self, LANE_RATE, Lane};
use soundcraft_dsp::analysis::pitchgram::{self, MIDI_LO, note_name};
use soundcraft_dsp::analysis::{ANALYSIS_RATE, PITCH_CLASSES, separate};

/// Longest stretch `audio.view` draws, seconds.
const MAX_VIEW_SECS: f64 = 30.0;
/// Longest stretch `audio.table` reads, seconds.
const MAX_TABLE_SECS: f64 = 60.0;
const MAX_ROWS: usize = 512;
const MAX_W: usize = 1600;
const MAX_H: usize = 900;
const TOP: usize = 22;
const BOTTOM: usize = 6;
const RIGHT: usize = 8;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            query "audio.view",
            "View Audio",
            [],
            None,
            "{clip | asset | render: {source?: master|tracks, tracks?}, startSec, endSec | startBar, bars (bars only with render; at most 30 s), kind: pianoroll|spectrogram|chroma|onsets, notes?: \"C1-C7\" (pianoroll range, default C1-C7), fMin?, fMax? (Hz: spectrogram range, default 30..11025; on a pianoroll, another way to give the range), width?: ≤1600 (1200), height?: ≤900, layer?: full|harmonic|percussive|bass (what is drawn; default full, onsets default percussive), rangeDb?: 10..90 (brightness range below the loudest, default 40 pianoroll, 70 spectrogram), grid?, bpm?, downbeatSec?, beatsPerBar?} → {kind, pngBase64, width, height, source, grid: {source: session|given|detected|default, bpm, beatsPerBar, downbeatSec, bars: [{bar, sec, x}]}, axes: {plot: {x, y, width, height}, time: {startSec, endSec, secPerPixel} (x = plot.x + (sec - startSec) / secPerPixel), pitch (pianoroll): {lowest, highest, pixelsPerSemitone, rows: [{note, midi, y0, y1}]}, freq (spectrogram): {fMin, fMax, scale: log}, rows (chroma: pitch classes; onsets: kick, snare, hat lanes with y ranges)}} — pianoroll: magnitude per third of a semitone, C rows labelled and underlined, black keys shaded darker, a keyboard at the left; bar lines (numbered at the top), beat lines and sixteenth lines (when wide enough) over it. Spectrogram: log frequency with Hz labels. Chroma: 12 pitch classes, C at the bottom. Onsets: kick (35-150 Hz), snare (1-5 kHz) and hat (6-11 kHz) onset strength 0..1 (relative to the strongest hit of that lane in the window), with a cell per sixteenth under each lane. Grid: a clip or render reads the session tempo map; an asset the tempo detected in the window unless bpm is given. A render is an offline mix of the session; the range goes next to `render`, not inside it. Some tracks by bars: {\"render\":{\"source\":\"tracks\",\"tracks\":[21]},\"startBar\":1,\"bars\":4,\"kind\":\"pianoroll\"}; the whole mix by seconds: {\"render\":{\"source\":\"master\"},\"startSec\":0,\"endSec\":4,\"kind\":\"spectrogram\"}. Giving tracks implies source tracks; source master with tracks is refused. Changes nothing",
            always,
            view
        ),
        cmd!(
            query "audio.table",
            "Audio Table",
            [],
            None,
            "{clip | asset | render: {source?: master|tracks, tracks?}, startSec, endSec | startBar, bars (bars only with render; at most 60 s), resolution?: beat|16th (16th), register?: \"C4-C6\", bassSource?: auto|harmonic|full (as audio.compare: auto reads the bass from the harmonic part below 200 Hz without a pitched kick's tail), grid?, bpm?, downbeatSec?, beatsPerBar?} → {source, grid, resolution, columns, rows: [{bar, beat, s (sixteenth 1-4), sec, pc: [[pitch class, strength], …] (top 3), bass: [note, strength] | null, reg: [[note, strength], …] (up to 3 strongest notes in the register), kick, snare, hat}], rowCount, totalSlots, truncated} — at most 512 rows (truncated says when more slots exist: read the rest with a later startSec). Strengths are 0..1 relative to the strongest of their kind in the window. Pitch classes come from the harmonic part between C2 and C7; bass is the strongest note C1..C3 by harmonic summation (null where none sounds); drums from the percussive part. Render forms as audio.view: {\"render\":{\"source\":\"tracks\",\"tracks\":[21]},\"startBar\":1,\"bars\":4} or {\"render\":{\"source\":\"master\"},\"startSec\":0,\"endSec\":4}. Changes nothing",
            always,
            table
        ),
    ]
}

/// Pixel column → local seconds span, for a plot `w` wide over `len` seconds.
fn spans(w: usize, len: f64) -> Vec<Option<(f64, f64)>> {
    let dt = len / w.max(1) as f64;
    (0..w).map(|x| Some((x as f64 * dt, (x + 1) as f64 * dt))).collect()
}

/// Grid lines of `g` at the pixel columns `x_of` gives (None outside the plot).
pub(crate) fn lines(g: &Grid, x_of: impl Fn(f64) -> Option<usize>) -> Vec<(usize, Line)> {
    let mut out = Vec::new();
    let beats: Vec<f64> = g.beats.clone();
    for (i, b) in beats.iter().enumerate() {
        let next = beats.get(i + 1).copied().or_else(|| g.bars.last().map(|l| l.1)).unwrap_or(*b);
        for k in 1..4 {
            if let Some(x) = x_of(b + (next - b) * f64::from(k) / 4.0) {
                out.push((x, Line::Sixteenth));
            }
        }
        if let Some(x) = x_of(*b) {
            out.push((x, Line::Beat));
        }
    }
    out.extend(g.bars.iter().filter_map(|(n, t)| x_of(*t).map(|x| (x, Line::Bar(*n)))));
    out
}

/// The layer at [`LANE_RATE`].
fn layer_signal(sig: &Signal, layer: Layer) -> Vec<f32> {
    let full = soundcraft_dsp::offline::resample(std::slice::from_ref(&sig.mono), sig.sr, LANE_RATE).into_iter().next().unwrap_or_default();
    if layer == Layer::Full {
        return full;
    }
    let parts = separate::hpss(&full, LANE_RATE as f32);
    match layer {
        Layer::Percussive => parts.percussive,
        Layer::Bass => separate::low_pass(&parts.harmonic, separate::BASS_HZ, LANE_RATE as f32),
        _ => parts.harmonic,
    }
}

fn to_analysis(x: &[f32]) -> Vec<f32> {
    soundcraft_dsp::offline::resample(&[x.to_vec()], LANE_RATE, ANALYSIS_RATE).into_iter().next().unwrap_or_default()
}

fn usize_param(id: &str, p: &Value, k: &str, lo: usize, hi: usize) -> Result<Option<usize>> {
    match p.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => match v.as_u64().map(|n| n as usize) {
            Some(n) if (lo..=hi).contains(&n) => Ok(Some(n)),
            _ => Err(bad(id, format!("`{k}` must be an integer in {lo}..{hi}"))),
        },
    }
}

fn f_param(id: &str, p: &Value, k: &str) -> Result<Option<f32>> {
    match p.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            v.as_f64().filter(|x| x.is_finite() && *x > 0.0).map(|x| Some(x as f32)).ok_or_else(|| bad(id, format!("`{k}` must be Hz above 0")))
        }
    }
}

/// The piano roll's note range and pixels per semitone.
fn keys(id: &str, p: &Value, height: Option<usize>) -> Result<Keys> {
    let (mut lo, mut hi) = match p.get("notes").filter(|v| !v.is_null()) {
        Some(v) => draw::note_range(v).ok_or_else(|| bad(id, "`notes` is a range such as \"C1-C7\" or [\"C1\", \"C7\"]"))?,
        None => (24, 96),
    };
    if let Some(f) = f_param(id, p, "fMin")? {
        lo = soundcraft_dsp::analysis::hz_to_midi(f).floor().clamp(0.0, 127.0) as u8;
    }
    if let Some(f) = f_param(id, p, "fMax")? {
        hi = soundcraft_dsp::analysis::hz_to_midi(f).ceil().clamp(0.0, 127.0) as u8;
    }
    let (lo, hi) = (lo.max(MIDI_LO), hi.min(pitchgram::MIDI_HI));
    if hi <= lo {
        return Err(bad(id, format!("the note range is empty: it must lie within {}..{}", note_name(MIDI_LO), note_name(pitchgram::MIDI_HI))));
    }
    let semis = usize::from(hi - lo) + 1;
    let room = height.map_or(720, |h| h.saturating_sub(TOP + BOTTOM));
    let pps = (room / semis).clamp(1, 24);
    if semis * pps > MAX_H - TOP - BOTTOM {
        return Err(bad(id, "the note range does not fit 900 pixels: narrow `notes`"));
    }
    Ok(Keys { lo, hi, pps })
}

/// A picture being drawn: the canvas, its plot area and each pixel column's time span.
struct View {
    c: Canvas,
    plot: Rect,
    cols: Vec<Option<(f64, f64)>>,
    layer: Option<Layer>,
    range_db: Option<f32>,
}

impl View {
    fn pianoroll(&mut self, sig: &Signal, k: Keys) -> Value {
        let x = to_analysis(&layer_signal(sig, self.layer.unwrap_or(Layer::Full)));
        let pg = pitchgram::pitchgram(&x);
        let roll = draw::roll_columns(&pg, &self.cols);
        draw::roll(&mut self.c, self.plot, k, &roll, draw::loudest(&roll), self.range_db.unwrap_or(40.0));
        json!({"pitch": {
            "lowest": note_name(k.lo), "highest": note_name(k.hi), "pixelsPerSemitone": k.pps, "rows": draw::note_rows(k, self.plot.y),
            "yOf": "row of note n spans y0..y1; y0 = plot.y + (midi(highest) - midi(n)) * pixelsPerSemitone",
        }})
    }

    fn spectrogram(&mut self, id: &str, p: &Value, sig: &Signal) -> Result<Value> {
        let x = layer_signal(sig, self.layer.unwrap_or(Layer::Full));
        let f_min = f_param(id, p, "fMin")?.unwrap_or(30.0).max(10.0);
        let f_max = f_param(id, p, "fMax")?.unwrap_or(11_025.0).min(LANE_RATE as f32 / 2.0);
        if f_max <= f_min * 1.5 {
            return Err(bad(id, "`fMax` must be well above `fMin` (and at most 11025 Hz)"));
        }
        let spec = draw::spectrum_columns(&x, LANE_RATE, &self.cols);
        draw::spectrogram(&mut self.c, self.plot, &spec, LANE_RATE as f32 / 2048.0, f_min, f_max, self.range_db.unwrap_or(70.0));
        Ok(
            json!({"freq": {"fMin": f_min, "fMax": f_max, "scale": "log", "yOf": "y = plot.y + plot.height - 1 - plot.height * ln(f / fMin) / ln(fMax / fMin)"}}),
        )
    }

    fn chroma(&mut self, sig: &Signal) -> Value {
        let x = to_analysis(&layer_signal(sig, self.layer.unwrap_or(Layer::Full)));
        let pg = pitchgram::pitchgram(&x);
        draw::chroma(&mut self.c, self.plot, &draw::chroma_columns(&pg, &self.cols));
        let (plot, row) = (self.plot, self.plot.h / 12);
        json!({"rows": PITCH_CLASSES.iter().enumerate().map(|(i, n)| json!({"pitchClass": n, "y0": plot.y + plot.h - (i + 1) * row, "y1": plot.y + plot.h - i * row - 1})).collect::<Vec<_>>()})
    }

    fn onsets(&mut self, sig: &Signal, slots: &[(usize, usize, f64, f64)]) -> Value {
        let l = lanes::lanes(&layer_signal(sig, self.layer.unwrap_or(Layer::Percussive)));
        draw::onsets(&mut self.c, self.plot, &l, &self.cols, slots);
        let (plot, lane) = (self.plot, self.plot.h / 3);
        json!({"rows": Lane::ALL.iter().enumerate().map(|(i, l)| json!({"lane": l.name(), "y0": plot.y + i * lane, "y1": plot.y + (i + 1) * lane - 1, "cellsY0": plot.y + (i + 1) * lane - draw::CELL_H - 5})).collect::<Vec<_>>()})
    }
}

fn view(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "audio.view";
    let kind = str_param(p, "kind").ok_or_else(|| bad(id, "`kind` required: pianoroll, spectrogram, chroma or onsets."))?;
    if !matches!(kind, "pianoroll" | "spectrogram" | "chroma" | "onsets") {
        return Err(bad(id, format!("`kind` `{kind}`: use pianoroll, spectrogram, chroma or onsets")));
    }
    let width = usize_param(id, p, "width", 320, MAX_W)?.unwrap_or(1200);
    let height = usize_param(id, p, "height", 120, MAX_H)?;
    let layer = perception::layer(id, p)?;
    let range_db = match p.get("rangeDb").and_then(Value::as_f64) {
        Some(r) if (10.0..=90.0).contains(&r) => Some(r as f32),
        Some(_) => return Err(bad(id, "`rangeDb` must be in 10..90")),
        None => None,
    };
    let keys = if kind == "pianoroll" { Some(keys(id, p, height)?) } else { None };
    let sig = signal(e, id, p, MAX_VIEW_SECS)?;
    let g = grid(e, id, &sig, p)?;
    let len = sig.secs();
    let left = match kind {
        "pianoroll" => ROLL_LEFT,
        "onsets" => 80,
        _ => 52,
    };
    let plot_h = match (kind, keys) {
        (_, Some(k)) => k.rows(),
        ("chroma", _) => height.map_or(12 * 24, |h| (h.saturating_sub(TOP + BOTTOM) / 12).max(4) * 12),
        ("onsets", _) => height.map_or(3 * 110, |h| (h.saturating_sub(TOP + BOTTOM) / 3).max(40) * 3),
        _ => height.map_or(460, |h| h.saturating_sub(TOP + BOTTOM).max(60)),
    };
    let plot = Rect { x: left, y: TOP, w: width - left - RIGHT, h: plot_h };
    let mut v = View { c: Canvas::new(width, TOP + plot_h + BOTTOM, [10, 10, 14]), plot, cols: spans(plot.w, len), layer, range_db };
    let spp = len / plot.w as f64;
    let x_of = |t: f64| (t >= -spp / 2.0 && t <= len + spp / 2.0).then(|| (plot.x + (t / spp).round().max(0.0) as usize).min(plot.x + plot.w - 1));
    let mut axes = match (kind, keys) {
        ("pianoroll", Some(k)) => v.pianoroll(&sig, k),
        ("spectrogram", _) => v.spectrogram(id, p, &sig)?,
        ("chroma", _) => v.chroma(&sig),
        _ => {
            let slots: Vec<(usize, usize, f64, f64)> =
                g.slots(len, true).iter().filter_map(|s| Some((x_of(s.start.max(0.0))?, x_of(s.end.min(len))?, s.start, s.end))).collect();
            v.onsets(&sig, &slots)
        }
    };
    axes["plot"] = json!({"x": plot.x, "y": plot.y, "width": plot.w, "height": plot.h});
    axes["time"] = json!({"startSec": ms(sig.start_sec), "endSec": ms(sig.start_sec + len), "secPerPixel": spp});
    let mut c = v.c;
    draw::grid_lines(&mut c, plot, &lines(&g, x_of), true);
    let mut gj = g.json(sig.start_sec, len);
    if let Some(bars) = gj.get_mut("bars").and_then(Value::as_array_mut) {
        for b in bars {
            let t = b["sec"].as_f64().unwrap_or(0.0) - sig.start_sec;
            b["x"] = json!(x_of(t));
        }
    }
    let png = c.png().map_err(|m| bad(id, format!("cannot draw the picture: {m}")))?;
    Ok(json!({"kind": kind, "width": c.w, "height": c.h, "source": sig.source, "grid": gj, "axes": axes, "pngBase64": base64(&png)}))
}

fn top_n(v: &[(String, f32)], n: usize, floor: f32) -> Value {
    let mut v: Vec<&(String, f32)> = v.iter().filter(|(_, s)| *s >= floor).collect();
    v.sort_by(|a, b| b.1.total_cmp(&a.1));
    json!(v.iter().take(n).map(|(name, s)| json!([name, round2(*s)])).collect::<Vec<_>>())
}

/// Table rows for `slots` of `f`.
fn rows(f: &Features, slots: &[perception::Slot], register: (u8, u8)) -> Vec<Value> {
    let notes: Vec<Vec<f32>> = slots.iter().map(|s| notes_in(&f.pitch, s.start.max(0.0), s.end.min(f.len))).collect();
    let chromas: Vec<[f32; 12]> = notes.iter().map(|n| chroma_of(n)).collect();
    let cmax = chromas.iter().flat_map(|c| c.iter().copied()).fold(1e-9, f32::max);
    let in_reg = |i: usize| (usize::from(register.0)..=usize::from(register.1)).contains(&(usize::from(MIDI_LO) + i));
    let rmax = notes.iter().flat_map(|n| n.iter().enumerate().filter(|(i, _)| in_reg(*i)).map(|(_, v)| *v)).fold(1e-9, f32::max);
    let centres: Vec<f64> = slots.iter().map(|s| (s.start.max(0.0) + s.end.min(f.len)) / 2.0).collect();
    let bass = bass_at(f, &centres);
    let bmax = bass.iter().flatten().map(|b| b.1).fold(1e-9, f32::max);
    // A slot's drum strength is its strongest onset peak, so the rising edge of a hit on the next
    // slot does not count here.
    let onsets: Vec<Vec<(f32, f32)>> = Lane::ALL.iter().map(|l| f.drums.onsets(*l, 0.05)).collect();
    let hit = |lane: usize, a: f32, z: f32| round2(onsets[lane].iter().filter(|(t, _)| *t >= a && *t < z).map(|o| o.1).fold(0.0, f32::max));
    slots
        .iter()
        .zip(notes.iter().zip(&chromas))
        .zip(&bass)
        .map(|((s, (n, c)), b)| {
            let pcs: Vec<(String, f32)> = c.iter().enumerate().map(|(i, v)| (PITCH_CLASSES[i].to_string(), v / cmax)).collect();
            let reg: Vec<(String, f32)> =
                n.iter().enumerate().filter(|(i, _)| in_reg(*i)).map(|(i, v)| (note_name(MIDI_LO + i as u8), v / rmax)).collect();
            let (a, z) = (s.start.max(0.0) as f32, s.end.min(f.len) as f32);
            json!({
                "bar": s.bar, "beat": s.beat, "s": s.sixteenth, "sec": ms(s.start.max(0.0)),
                "pc": top_n(&pcs, 3, 0.05),
                "bass": b.filter(|(_, v)| *v / bmax >= 0.1).map(|(m, v)| json!([note_name(m), round2(v / bmax)])),
                "reg": top_n(&reg, 3, 0.15),
                "kick": hit(0, a, z), "snare": hit(1, a, z), "hat": hit(2, a, z),
            })
        })
        .collect()
}

fn table(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "audio.table";
    let sixteenths = match str_param(p, "resolution") {
        None | Some("16th") => true,
        Some("beat") => false,
        Some(other) => return Err(bad(id, format!("`resolution` `{other}`: use beat or 16th"))),
    };
    let register = match p.get("register").filter(|v| !v.is_null()) {
        Some(v) => draw::note_range(v).ok_or_else(|| bad(id, "`register` is a range such as \"C4-C6\""))?,
        None => (60, 84),
    };
    let sig = signal(e, id, p, MAX_TABLE_SECS)?;
    let g = grid(e, id, &sig, p)?;
    let f = perception::features(&sig, Layer::Harmonic, perception::bass_source(id, p)?);
    let all = g.slots(f.len, sixteenths);
    let slots = &all[..all.len().min(MAX_ROWS)];
    let mut rows = rows(&f, slots, register);
    for r in &mut rows {
        r["sec"] = json!(ms(r["sec"].as_f64().unwrap_or(0.0) + sig.start_sec));
    }
    Ok(json!({
        "source": sig.source,
        "grid": g.json(sig.start_sec, f.len),
        "resolution": if sixteenths { "16th" } else { "beat" },
        "register": format!("{}-{}", note_name(register.0), note_name(register.1)),
        "columns": "bar, beat, s: sixteenth in the beat (1-4); sec: slot start, seconds into the source; pc: top 3 pitch classes [name, strength]; bass: [note, strength] or null; reg: strongest notes in the register; kick, snare, hat: onset strength. Strengths 0..1, relative to the strongest in this window",
        "rows": rows,
        "rowCount": slots.len(),
        "totalSlots": all.len(),
        "truncated": all.len() > MAX_ROWS,
        "rowsCap": MAX_ROWS,
    }))
}

#[cfg(test)]
mod tests;
