//! `audio.compare`: how close a candidate (usually an offline render of the session) is to a
//! reference recording, bar by bar, with the numbers an agent iterates on and a side-by-side
//! piano roll. Offline and read-only.
use super::audio_view::lines;
use super::perception::{self, Features, Grid, Layer, Signal, bar_sample, bass_at, chroma_of, grid, level_db, ms, notes_in, signal};
use super::perception_draw::{self as draw, Canvas, Keys, ROLL_LEFT, Rect};
use super::preview::base64;
use super::{CommandSpec, always, bad, str_param};

use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_dsp::analysis::PITCH_CLASSES;
use soundcraft_dsp::analysis::lanes::{BAND_NAMES, Lane};
use soundcraft_dsp::analysis::pitchgram::note_name;

/// Longest reference or candidate, seconds.
const MAX_SECS: f64 = 60.0;
/// Onsets this close (seconds) count as the same hit.
const ONSET_TOLERANCE: f64 = 0.05;
/// Onset strength that counts as a hit.
const ONSET_FLOOR: f32 = 0.3;
/// A bass slot sounds when its strength is at least this share of the loudest in its signal.
const BASS_VOICED: f32 = 0.15;
/// dB of band or level difference that scores 0.
const DB_SPAN: f32 = 12.0;

pub fn specs() -> Vec<CommandSpec> {
    vec![cmd!(
        query "audio.compare",
        "Compare Audio",
        [],
        None,
        "{reference: {clip | asset, startSec, endSec, grid?, bpm?, downbeatSec?, beatsPerBar?}, candidate: {render: {source?: master|tracks, tracks?}, startBar?: 1} (render only some tracks to score one part against a stem, e.g. your bass track against an imported \"bass\" stem asset) | {clip | asset, startSec, endSec, grid?, bpm?, downbeatSec?}, align?: bars|seconds (bars), bassSource?: auto|harmonic|full (auto = harmonic: the bass is read from the harmonic part below 200 Hz with a pitched kick's tail taken out, so a big-room kick doesn't read as the bass; full reads the whole signal), notes?: \"C1-C7\" (image range), image?: true, width?: ≤1600} → {reference: {source, grid}, candidate: {source, grid}, align, barCount, bars: [{bar, candidateBar, refSec: [start, end], candSec, chroma (cosine 0..1 of pitch-class energy per sixteenth, energy-weighted), bass: {agreement 0..1 (same note 1, same pitch class 0.5), ref, cand (each bar's main bass note or null)}, onsets: {kick|snare|hat: {f (F-score 0..1, hits within 50 ms), ref, cand (16-step patterns, x = hit)}}, bandDb: {sub, low, lowMid, highMid, high} (candidate minus reference, dB), loudnessDb (candidate minus reference RMS, dB), score 0..1}], overall: {chroma, bass, onsets: {kick, snare, hat, mean}, bandDb: {per band mean |difference|, meanAbs}, loudnessDb: {mean, meanAbs}, scores: {chroma, bass, onsets, bandEnergy, loudness} (0..1; band and loudness score 1 - meanAbs/12), score}, worst: [{bar, score, reason, reasons}] (up to 5 bars under 0.995, worst first), sideBySidePngBase64 (reference, candidate and difference piano rolls stacked, all on the reference's time axis: white = both, red = reference only, green = candidate only)} — the reference's whole bars (by its grid) are paired with the candidate's bars from startBar (align: bars, each bar scaled to the other's length, so tempos may differ) or with the same seconds (align: seconds). A render is made offline on a copy of the session (playback, mute/solo and undo untouched); at most 60 s each side. Pitch reads the harmonic part, drums the percussive part. Identical audio scores 1 everywhere with 0 dB differences. Changes nothing",
        always,
        compare
    )]
}

struct Side {
    sig: Signal,
    grid: Grid,
    f: Features,
}

/// One bar pair's numbers.
struct BarResult {
    bar: i64,
    cbar: i64,
    ref_span: (f64, f64),
    cand_span: (f64, f64),
    chroma: f32,
    pcs: (Vec<&'static str>, Vec<&'static str>),
    bass: f32,
    bass_notes: (Option<u8>, Option<u8>),
    onsets: [(f32, String, String); 3],
    band: [f32; 5],
    loud: f32,
    score: f32,
}

type Span = (i64, f64, f64);

fn candidate(e: &Engine, id: &str, cp: &Value, ref_bars: &[Span], by_bars: bool) -> Result<(Signal, Grid, Vec<Span>)> {
    let first = ref_bars.first().map_or(0.0, |b| b.1);
    let ref_len = ref_bars.last().map_or(0.0, |b| b.2) - first;
    if let Some(r) = cp.get("render").filter(|v| !v.is_null()) {
        let sb = cp.get("startBar").or(r.get("startBar")).and_then(Value::as_i64).unwrap_or(1);
        if sb < 1 {
            return Err(bad(id, "`candidate.startBar` must be 1 or more"));
        }
        let sr = e.session().sample_rate;
        let start = bar_sample(e, sb);
        let end = if by_bars { bar_sample(e, sb + ref_bars.len() as i64) } else { start + sr.samples(ref_len) };
        let secs = (end - start) as f64 / sr.as_f64();
        if secs <= 0.0 || secs > MAX_SECS {
            return Err(bad(id, format!("the candidate's {} bars from bar {sb} last {secs:.1} s: at most {MAX_SECS} s", ref_bars.len())));
        }
        let (mono, mut source) = perception::render(e, id, r, start, end)?;
        source["startBar"] = json!(sb);
        source["startSec"] = json!(ms(start as f64 / sr.as_f64()));
        source["endSec"] = json!(ms(end as f64 / sr.as_f64()));
        let sig = Signal { mono, sr: sr.hz(), start_sec: start as f64 / sr.as_f64(), timeline: Some(start), source };
        let g = grid(e, id, &sig, cp)?;
        let bars = pair_bars(&g, &sig, ref_bars, by_bars, 0.0);
        return Ok((sig, g, bars));
    }
    let sig = signal(e, id, cp, MAX_SECS)?;
    let g = grid(e, id, &sig, cp)?;
    let bars = pair_bars(&g, &sig, ref_bars, by_bars, first);
    Ok((sig, g, bars))
}

/// The candidate's bar for each reference bar: its whole bars in order, or the same seconds
/// (offset so the first bars line up at `offset` seconds into the candidate).
fn pair_bars(g: &Grid, sig: &Signal, ref_bars: &[Span], by_bars: bool, offset: f64) -> Vec<Span> {
    let len = sig.secs();
    if by_bars {
        return g.full_bars(len).into_iter().take(ref_bars.len()).collect();
    }
    let first = ref_bars.first().map_or(0.0, |b| b.1);
    ref_bars
        .iter()
        .map(|(_, a, z)| {
            let (ca, cz) = (a - first + offset, z - first + offset);
            (g.bar_at(ca + 1e-6).map_or(0, |b| b.0), ca, cz)
        })
        .filter(|b| b.2 <= len + 0.02)
        .collect()
}

fn compare(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "audio.compare";
    let rp = p.get("reference").filter(|v| v.is_object()).ok_or_else(|| bad(id, "`reference` required: {clip | asset, startSec, endSec}"))?;
    let cp = p
        .get("candidate")
        .filter(|v| v.is_object())
        .ok_or_else(|| bad(id, "`candidate` required: {render: {source, tracks?}, startBar?} or {clip | asset, …}"))?;
    if rp.get("render").is_some() {
        return Err(bad(id, "the reference is a clip or an asset; render the candidate"));
    }
    let by_bars = match str_param(p, "align") {
        None | Some("bars") => true,
        Some("seconds") => false,
        Some(other) => return Err(bad(id, format!("`align` `{other}`: use bars or seconds"))),
    };
    let rsig = signal(e, id, rp, MAX_SECS)?;
    let rgrid = grid(e, id, &rsig, rp)?;
    let ref_bars = rgrid.full_bars(rsig.secs());
    if ref_bars.is_empty() {
        return Err(bad(id, "the reference holds no whole bar on its grid: widen startSec..endSec or pin the grid with bpm and downbeatSec"));
    }
    let (csig, cgrid, cand_bars) = candidate(e, id, cp, &ref_bars, by_bars)?;
    let n = ref_bars.len().min(cand_bars.len());
    if n == 0 {
        return Err(bad(id, "the candidate holds no bar to compare"));
    }
    let bass = perception::bass_source(id, p)?;
    let r = Side { f: perception::features(&rsig, Layer::Harmonic, bass), sig: rsig, grid: rgrid };
    let c = Side { f: perception::features(&csig, Layer::Harmonic, bass), sig: csig, grid: cgrid };
    let pairs: Vec<(Span, Span)> = ref_bars.into_iter().zip(cand_bars).take(n).collect();
    let steps = (r.grid.beats_per_bar.clamp(1, 16) * 4) as usize;
    let results = measure(&r, &c, &pairs, steps);
    let mut out = json!({
        "reference": {"source": r.sig.source, "grid": r.grid.json(r.sig.start_sec, r.f.len)},
        "candidate": {"source": c.sig.source, "grid": c.grid.json(c.sig.start_sec, c.f.len)},
        "align": if by_bars { "bars" } else { "seconds" },
        "barCount": n,
        "bars": results.iter().map(|b| bar_json(b, r.sig.start_sec, c.sig.start_sec)).collect::<Vec<_>>(),
        "overall": overall(&results),
        "worst": worst(&results),
    });
    if p.get("image").and_then(Value::as_bool).unwrap_or(true) {
        let png = side_by_side(id, p, &r, &c, &pairs)?;
        out["sideBySidePngBase64"] = json!(base64(&png));
    }
    Ok(out)
}

fn top3(c: &[f32; 12]) -> Vec<&'static str> {
    let mut idx: Vec<usize> = (0..12).filter(|i| c[*i] > 0.0).collect();
    idx.sort_by(|a, b| c[*b].total_cmp(&c[*a]));
    idx.iter().take(3).map(|i| PITCH_CLASSES[*i]).collect()
}

fn cosine(a: &[f32; 12], b: &[f32; 12]) -> f32 {
    let dot: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
    let na = a.iter().map(|x| x * x).sum::<f32>().sqrt();
    let nb = b.iter().map(|x| x * x).sum::<f32>().sqrt();
    if na > 0.0 && nb > 0.0 { (dot / (na * nb)).clamp(0.0, 1.0) } else { 0.0 }
}

/// Slot `i` of `steps` in `span`.
fn slot(span: (f64, f64), i: usize, steps: usize) -> (f64, f64) {
    let w = (span.1 - span.0) / steps as f64;
    (span.0 + w * i as f64, span.0 + w * (i + 1) as f64)
}

/// Per slot: chroma and its energy, for every bar of one side.
fn chroma_slots(f: &Features, spans: &[(f64, f64)], steps: usize) -> Vec<Vec<[f32; 12]>> {
    spans.iter().map(|s| (0..steps).map(|i| slot(*s, i, steps)).map(|(a, b)| chroma_of(&notes_in(&f.pitch, a, b))).collect()).collect()
}

/// Per slot: the bass note when it sounds, for every bar of one side.
fn bass_slots(f: &Features, spans: &[(f64, f64)], steps: usize) -> Vec<Vec<Option<u8>>> {
    let centres: Vec<f64> = spans.iter().flat_map(|s| (0..steps).map(move |i| slot(*s, i, steps)).map(|(a, b)| (a + b) / 2.0)).collect();
    let found = bass_at(f, &centres);
    let top = found.iter().flatten().map(|b| b.1).fold(1e-6, f32::max);
    let voiced: Vec<Option<u8>> = found.iter().map(|b| b.filter(|(_, s)| *s >= BASS_VOICED * top).map(|(m, _)| m)).collect();
    voiced.chunks(steps.max(1)).map(<[Option<u8>]>::to_vec).collect()
}

/// The bar's main note: the one sounding in the most slots (lowest on a tie).
fn main_note(v: &[Option<u8>]) -> Option<u8> {
    let mut count = [0usize; 128];
    for m in v.iter().flatten() {
        count[usize::from(*m).min(127)] += 1;
    }
    (0..128u8).filter(|m| count[usize::from(*m)] > 0).max_by(|a, b| count[usize::from(*a)].cmp(&count[usize::from(*b)]).then(b.cmp(a)))
}

/// Hits among `on` in `span`, as fractions of the bar; the window is shifted back half a step so
/// a hit just before a slot counts in it.
fn hits(on: &[(f32, f32)], span: (f64, f64), steps: usize) -> Vec<f64> {
    let len = span.1 - span.0;
    let half = len / steps as f64 / 2.0;
    on.iter().map(|(t, _)| f64::from(*t)).filter(|t| *t >= span.0 - half && *t < span.1 - half).map(|t| (t - span.0) / len).collect()
}

fn pattern(h: &[f64], steps: usize) -> String {
    let mut s = vec!['.'; steps];
    for x in h {
        let i = ((x * steps as f64).round().max(0.0) as usize).min(steps - 1);
        s[i] = 'x';
    }
    s.into_iter().collect()
}

/// F-score of matching `a` against `b` (fractions of a bar) within `tol`; 1 when both are empty.
fn f_score(a: &[f64], b: &[f64], tol: f64) -> f32 {
    if a.is_empty() && b.is_empty() {
        return 1.0;
    }
    let mut used = vec![false; b.len()];
    let mut hit = 0usize;
    for x in a {
        let best =
            b.iter().enumerate().filter(|(j, y)| !used[*j] && (*y - x).abs() <= tol).min_by(|p, q| (p.1 - x).abs().total_cmp(&(q.1 - x).abs()));
        if let Some((j, _)) = best {
            used[j] = true;
            hit += 1;
        }
    }
    (2.0 * hit as f32 / (a.len() + b.len()) as f32).clamp(0.0, 1.0)
}

/// Per-slot features of both sides, for every bar pair.
struct Prepared {
    chroma: (Vec<Vec<[f32; 12]>>, Vec<Vec<[f32; 12]>>),
    /// Loudest slot chroma energy of each side.
    energy: (f32, f32),
    bass: (Vec<Vec<Option<u8>>>, Vec<Vec<Option<u8>>>),
    /// Onsets per lane of each side.
    onsets: (Vec<Vec<(f32, f32)>>, Vec<Vec<(f32, f32)>>),
}

fn prepare(r: &Side, c: &Side, pairs: &[(Span, Span)], steps: usize) -> Prepared {
    let rs: Vec<(f64, f64)> = pairs.iter().map(|(a, _)| (a.1, a.2)).collect();
    let cs: Vec<(f64, f64)> = pairs.iter().map(|(_, b)| (b.1, b.2)).collect();
    let (rc, cc) = (chroma_slots(&r.f, &rs, steps), chroma_slots(&c.f, &cs, steps));
    let energy = |v: &[Vec<[f32; 12]>]| v.iter().flatten().map(|c| c.iter().sum::<f32>()).fold(0.0, f32::max);
    let onsets = |s: &Side| -> Vec<Vec<(f32, f32)>> { Lane::ALL.iter().map(|l| s.f.drums.onsets(*l, ONSET_FLOOR)).collect() };
    Prepared {
        energy: (energy(&rc), energy(&cc)),
        chroma: (rc, cc),
        bass: (bass_slots(&r.f, &rs, steps), bass_slots(&c.f, &cs, steps)),
        onsets: (onsets(r), onsets(c)),
    }
}

/// Energy-weighted mean cosine of the slots' chroma; slots quiet on both sides don't count.
fn chroma_score(a: &[[f32; 12]], b: &[[f32; 12]], energy: (f32, f32)) -> f32 {
    let quiet = |e: f32| e < 0.02;
    let (w, s) = a.iter().zip(b).fold((0.0f32, 0.0f32), |(w, s), (x, y)| {
        let (ex, ey) = (x.iter().sum::<f32>() / energy.0.max(1e-9), y.iter().sum::<f32>() / energy.1.max(1e-9));
        if quiet(ex) && quiet(ey) {
            return (w, s);
        }
        let weight = ex.max(ey);
        let cos = if quiet(ex) || quiet(ey) { 0.0 } else { cosine(x, y) };
        (w + weight, s + weight * cos)
    });
    if w > 0.0 { s / w } else { 1.0 }
}

/// Share of sounding slots whose bass agrees (same note 1, same pitch class 0.5).
fn bass_score(a: &[Option<u8>], b: &[Option<u8>]) -> f32 {
    let (s, n) = a.iter().zip(b).fold((0.0f32, 0usize), |(s, n), pair| match pair {
        (None, None) => (s, n),
        (Some(x), Some(y)) if x == y => (s + 1.0, n + 1),
        (Some(x), Some(y)) if x % 12 == y % 12 => (s + 0.5, n + 1),
        _ => (s, n + 1),
    });
    if n > 0 { s / n as f32 } else { 1.0 }
}

/// Candidate minus reference, dB, with silence at -100 dB; 0 when both are silent.
fn db_diff(r: Option<f32>, c: Option<f32>) -> f32 {
    match (r, c) {
        (None, None) => 0.0,
        (x, y) => (y.unwrap_or(-100.0) - x.unwrap_or(-100.0)).clamp(-60.0, 60.0),
    }
}

fn sum_chroma(v: &[[f32; 12]]) -> [f32; 12] {
    v.iter().fold([0.0f32; 12], |mut acc, c| {
        acc.iter_mut().zip(c).for_each(|(a, b)| *a += b);
        acc
    })
}

fn bar_result(r: &Side, c: &Side, prep: &Prepared, i: usize, (a, b): (Span, Span), steps: usize) -> BarResult {
    let (rc, cc) = (&prep.chroma.0[i], &prep.chroma.1[i]);
    let (rb, cb) = (&prep.bass.0[i], &prep.bass.1[i]);
    let tol = ONSET_TOLERANCE / (a.2 - a.1).max(1e-3);
    let onsets = [0, 1, 2].map(|l| {
        let (hr, hc) = (hits(&prep.onsets.0[l], (a.1, a.2), steps), hits(&prep.onsets.1[l], (b.1, b.2), steps));
        (f_score(&hr, &hc, tol), pattern(&hr, steps), pattern(&hc, steps))
    });
    let (br, bc) = (r.f.whole.band_db(a.1 as f32, a.2 as f32), c.f.whole.band_db(b.1 as f32, b.2 as f32));
    let mut res = BarResult {
        bar: a.0,
        cbar: b.0,
        ref_span: (a.1, a.2),
        cand_span: (b.1, b.2),
        chroma: chroma_score(rc, cc, prep.energy),
        pcs: (top3(&sum_chroma(rc)), top3(&sum_chroma(cc))),
        bass: bass_score(rb, cb),
        bass_notes: (main_note(rb), main_note(cb)),
        onsets,
        band: [0, 1, 2, 3, 4].map(|k| db_diff(br[k], bc[k])),
        loud: db_diff(level_db(&r.f, a.1, a.2), level_db(&c.f, b.1, b.2)),
        score: 0.0,
    };
    res.score = parts(&res).iter().map(|(_, s)| s).sum::<f32>() / 5.0;
    res
}

fn measure(r: &Side, c: &Side, pairs: &[(Span, Span)], steps: usize) -> Vec<BarResult> {
    let prep = prepare(r, c, pairs, steps);
    pairs.iter().enumerate().map(|(i, pair)| bar_result(r, c, &prep, i, *pair, steps)).collect()
}

/// The five 0..1 scores of a bar: chroma, bass, onsets, band energy, loudness.
fn parts(b: &BarResult) -> [(&'static str, f32); 5] {
    let onset = b.onsets.iter().map(|o| o.0).sum::<f32>() / 3.0;
    let band = (1.0 - b.band.iter().map(|d| d.abs()).sum::<f32>() / 5.0 / DB_SPAN).max(0.0);
    [("chroma", b.chroma), ("bass", b.bass), ("onsets", onset), ("bandEnergy", band), ("loudness", (1.0 - b.loud.abs() / DB_SPAN).max(0.0))]
}

fn bar_json(b: &BarResult, r0: f64, c0: f64) -> Value {
    let lanes: serde_json::Map<String, Value> =
        Lane::ALL.iter().zip(&b.onsets).map(|(l, (f, pr, pc))| (l.name().to_string(), json!({"f": round3(*f), "ref": pr, "cand": pc}))).collect();
    let bands: serde_json::Map<String, Value> = BAND_NAMES.iter().zip(&b.band).map(|(n, d)| ((*n).to_string(), json!(round1(*d)))).collect();
    json!({
        "bar": b.bar,
        "candidateBar": b.cbar,
        "refSec": [ms(b.ref_span.0 + r0), ms(b.ref_span.1 + r0)],
        "candSec": [ms(b.cand_span.0 + c0), ms(b.cand_span.1 + c0)],
        "chroma": round3(b.chroma),
        "pitchClasses": {"ref": b.pcs.0, "cand": b.pcs.1},
        "bass": {"agreement": round3(b.bass), "ref": b.bass_notes.0.map(note_name), "cand": b.bass_notes.1.map(note_name)},
        "onsets": lanes,
        "bandDb": bands,
        "loudnessDb": round1(b.loud),
        "score": round3(b.score),
    })
}

/// Scores keep three decimals, so a change under 0.01 still shows.
fn round3(v: f32) -> f64 {
    (f64::from(v) * 1000.0).round() / 1000.0
}

fn round1(v: f32) -> f64 {
    (f64::from(v) * 10.0).round() / 10.0
}

fn mean(v: impl Iterator<Item = f32>) -> f32 {
    let (s, n) = v.fold((0.0f32, 0usize), |(s, n), x| (s + x, n + 1));
    if n == 0 { 0.0 } else { s / n as f32 }
}

fn overall(r: &[BarResult]) -> Value {
    let lane = |l: usize| mean(r.iter().map(|b| b.onsets[l].0));
    let band = |k: usize| mean(r.iter().map(|b| b.band[k].abs()));
    let bands: serde_json::Map<String, Value> = BAND_NAMES.iter().enumerate().map(|(k, n)| ((*n).to_string(), json!(round1(band(k))))).collect();
    let scores: Vec<(&str, f32)> = (0..5).map(|k| (parts(&r[0])[k].0, mean(r.iter().map(|b| parts(b)[k].1)))).collect();
    json!({
        "chroma": round3(mean(r.iter().map(|b| b.chroma))),
        "bass": round3(mean(r.iter().map(|b| b.bass))),
        "onsets": {"kick": round3(lane(0)), "snare": round3(lane(1)), "hat": round3(lane(2)), "mean": round3(mean((0..3).map(lane)))},
        "bandDb": {"meanAbsPerBand": bands, "meanAbs": round1(mean((0..5).map(band)))},
        "loudnessDb": {"mean": round1(mean(r.iter().map(|b| b.loud))), "meanAbs": round1(mean(r.iter().map(|b| b.loud.abs())))},
        "scores": scores.iter().map(|(n, s)| ((*n).to_string(), json!(round3(*s)))).collect::<serde_json::Map<String, Value>>(),
        "score": round3(mean(r.iter().map(|b| b.score))),
    })
}

/// Why a bar scores low: each measure under 0.9, worst first.
fn reasons(b: &BarResult) -> Vec<String> {
    let mut v: Vec<(f32, String)> = Vec::new();
    let note = |m: Option<u8>| m.map_or_else(|| "none".to_string(), note_name);
    let p = parts(b);
    if p[1].1 < 0.9 {
        v.push((1.0 - p[1].1, format!("bar {}: bass {} vs {}", b.bar, note(b.bass_notes.0), note(b.bass_notes.1))));
    }
    if p[0].1 < 0.9 {
        v.push((1.0 - p[0].1, format!("bar {}: harmony {} vs {} (chroma {:.2})", b.bar, b.pcs.0.join(" "), b.pcs.1.join(" "), b.chroma)));
    }
    for (l, (f, pr, pc)) in Lane::ALL.iter().zip(&b.onsets) {
        if *f < 0.9 {
            v.push(((1.0 - f) / 1.5, format!("bar {}: {} {pr} vs {pc}", b.bar, l.name())));
        }
    }
    if p[3].1 < 0.9 {
        let (k, d) = b.band.iter().enumerate().max_by(|x, y| x.1.abs().total_cmp(&y.1.abs())).map_or((0, 0.0), |(k, d)| (k, *d));
        v.push((1.0 - p[3].1, format!("bar {}: {} band {:+.1} dB against the reference", b.bar, BAND_NAMES[k], d)));
    }
    if p[4].1 < 0.9 {
        let word = if b.loud < 0.0 { "quieter" } else { "louder" };
        v.push((1.0 - p[4].1, format!("bar {}: {:.1} dB {word} than the reference", b.bar, b.loud.abs())));
    }
    v.sort_by(|a, c| c.0.total_cmp(&a.0));
    v.into_iter().map(|(_, s)| s).collect()
}

fn worst(r: &[BarResult]) -> Value {
    let mut idx: Vec<usize> = (0..r.len()).filter(|i| r[*i].score < 0.995).collect();
    idx.sort_by(|a, b| r[*a].score.total_cmp(&r[*b].score));
    json!(
        idx.iter()
            .take(5)
            .map(|i| {
                let b = &r[*i];
                let why = reasons(b);
                json!({"bar": b.bar, "score": round3(b.score), "reason": why.first().cloned().unwrap_or_else(|| format!("bar {}: small differences across measures", b.bar)), "reasons": why})
            })
            .collect::<Vec<_>>()
    )
}

/// Reference, candidate and difference piano rolls on the reference's time axis.
fn side_by_side(id: &str, p: &Value, r: &Side, c: &Side, pairs: &[(Span, Span)]) -> Result<Vec<u8>> {
    let width = match p.get("width").and_then(Value::as_u64) {
        None => 1200,
        Some(w @ 320..=1600) => w as usize,
        Some(_) => return Err(bad(id, "`width` must be in 320..1600")),
    };
    let (lo, hi) = match p.get("notes").filter(|v| !v.is_null()) {
        Some(v) => draw::note_range(v).ok_or_else(|| bad(id, "`notes` is a range such as \"C1-C7\""))?,
        None => (24, 96),
    };
    let (lo, hi) = (lo.max(24), hi.min(108).max(lo.max(24) + 1));
    let semis = usize::from(hi - lo) + 1;
    let (top, gap, bottom) = (22usize, 16usize, 6usize);
    let pps = ((900 - top - 2 * gap - bottom) / (3 * semis)).clamp(1, 6);
    let keys = Keys { lo, hi, pps };
    let panel = keys.rows();
    let mut canvas = Canvas::new(width, top + 3 * panel + 2 * gap + bottom, [10, 10, 14]);
    let (r0, r1) = (pairs.first().map_or(0.0, |x| x.0.1), pairs.last().map_or(0.0, |x| x.0.2));
    let plot_w = width - ROLL_LEFT - 8;
    let spp = (r1 - r0) / plot_w as f64;
    let warp =
        |t: f64| pairs.iter().find(|(a, _)| t >= a.1 - 1e-9 && t <= a.2 + 1e-9).map(|(a, b)| b.1 + (t - a.1) / (a.2 - a.1).max(1e-9) * (b.2 - b.1));
    let rspans: Vec<Option<(f64, f64)>> = (0..plot_w).map(|x| Some((r0 + x as f64 * spp, r0 + (x + 1) as f64 * spp))).collect();
    let cspans: Vec<Option<(f64, f64)>> = rspans.iter().map(|s| s.and_then(|(a, b)| Some((warp(a)?, warp(b - 1e-9)?)))).collect();
    let (rc, cc) = (draw::roll_columns(&r.f.pitch, &rspans), draw::roll_columns(&c.f.pitch, &cspans));
    let x_of = |t: f64| {
        (t >= r0 - spp / 2.0 && t <= r1 + spp / 2.0).then(|| (ROLL_LEFT + ((t - r0) / spp).round().max(0.0) as usize).min(ROLL_LEFT + plot_w - 1))
    };
    let grid = lines(&r.grid, x_of);
    let areas = [0, 1, 2].map(|k| Rect { x: ROLL_LEFT, y: top + k * (panel + gap), w: plot_w, h: panel });
    draw::roll(&mut canvas, areas[0], keys, &rc, draw::loudest(&rc), 40.0);
    draw::roll(&mut canvas, areas[1], keys, &cc, draw::loudest(&cc), 40.0);
    draw::roll_diff(&mut canvas, areas[2], keys, &rc, &cc, 40.0);
    draw::grid_lines(&mut canvas, areas[0], &grid, true);
    draw::grid_lines(&mut canvas, areas[1], &grid, false);
    draw::grid_lines(&mut canvas, areas[2], &grid, false);
    canvas.text(ROLL_LEFT + 2, areas[1].y - 11, "CANDIDATE", [120, 230, 140], 1);
    canvas.text(ROLL_LEFT + 2, areas[2].y - 11, "DIFF: WHITE BOTH  RED REFERENCE ONLY  GREEN CANDIDATE ONLY", [230, 230, 230], 1);
    canvas.text(4, 2, "REFERENCE", [240, 120, 120], 1);
    canvas.png().map_err(|m| bad(id, format!("cannot draw the comparison: {m}")))
}

#[cfg(test)]
pub(crate) mod tests;
