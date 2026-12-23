use super::capture::{Method, Options, capture};
use super::table::{Spectrum, TableRef, from_amplitudes, pack};
use crate::Plugin;
use rustfft::FftPlanner;
use rustfft::num_complex::Complex;
use std::f32::consts::TAU;

const SR: f32 = 48_000.0;

/// A band-limited saw (every harmonic under Nyquist at 1/h).
fn saw(hz: f32, secs: f32) -> Vec<f32> {
    let n = (secs * SR) as usize;
    let top = (SR / 2.0 / hz) as usize;
    (0..n).map(|i| (1..=top).map(|h| (TAU * hz * h as f32 * i as f32 / SR).sin() / h as f32).sum::<f32>() * 0.5).collect()
}

/// RMS difference in dB between a frame's harmonic levels (relative to the fundamental) and a
/// saw's 1/h, over harmonics `1..=top`.
fn saw_distance_db(s: &Spectrum, top: usize) -> f32 {
    let m1 = s.first().map_or(0.0, |c| c.norm()).max(1e-12);
    let sq: f32 =
        (1..=top).map(|h| (20.0 * (s.get(h - 1).map_or(0.0, |c| c.norm()) / m1).max(1e-9).log10() + 20.0 * (h as f32).log10()).powi(2)).sum();
    (sq / top as f32).sqrt()
}

#[test]
fn capturing_a_saw_gives_saw_frames() {
    // 220.5 Hz: a period of 217.69 samples, not a whole number.
    let x = saw(220.5, 1.0);
    for (method, frames) in [(Method::Cycle, 1), (Method::Cycle, 8), (Method::Spread, 16)] {
        let c = capture(&x, SR, Options { frames, method, fundamental: None, normalize: true }).unwrap();
        assert_eq!(c.frames.len(), frames);
        let worst = c.frames.iter().map(|f| saw_distance_db(f, 48)).fold(0.0f32, f32::max);
        let hz = c.hz.iter().sum::<f32>() / c.hz.len() as f32;
        println!("capture {method:?} x{frames}: fundamental {hz:.3} Hz, worst spectral distance to a saw {worst:.3} dB (harmonics 1..48)");
        assert!((hz - 220.5).abs() < 0.05, "{hz}");
        assert!(worst < 1.0, "{worst} dB");
    }
    // A given fundamental is used as is; silence has no pitch to find.
    let given = capture(&x, SR, Options { frames: 4, method: Method::Spread, fundamental: Some(220.5), normalize: false }).unwrap();
    assert!(given.frames.iter().all(|f| saw_distance_db(f, 48) < 1.0));
    assert!(capture(&vec![0.0; 48_000], SR, Options { frames: 4, method: Method::Spread, fundamental: None, normalize: true }).is_err());
}

fn synth(params: &[(&str, f32)]) -> Box<dyn Plugin> {
    let mut s = crate::create("wavetable_synth").unwrap();
    s.prepare(SR, 512, 2);
    for (k, v) in params {
        assert!(s.set_param(k, *v), "{k}");
    }
    s
}

/// Renders `notes` held for `secs` (then released for `tail` seconds), stereo.
fn play(s: &mut dyn Plugin, notes: &[u8], secs: f32, tail: f32) -> [Vec<f32>; 2] {
    let mut out = [Vec::new(), Vec::new()];
    let mut io = vec![vec![0.0f32; 512]; 2];
    for &n in notes {
        s.note_on(0, n, 100);
    }
    let blocks = ((secs + tail) * SR / 512.0) as usize;
    let off = (secs * SR / 512.0) as usize;
    for b in 0..blocks {
        if b == off {
            for &n in notes {
                s.note_off(0, n);
            }
        }
        io.iter_mut().for_each(|c| c.fill(0.0));
        s.process(&mut io, 512);
        out[0].extend_from_slice(&io[0]);
        out[1].extend_from_slice(&io[1]);
    }
    out
}

/// Power spectrum (dB) of `x` under a 4-term Blackman-Harris window (sidelobes under -92 dB).
fn spectrum_db(x: &[f32]) -> Vec<f32> {
    let n = x.len();
    let w = |i: usize| {
        let t = TAU * i as f32 / n as f32;
        0.35875 - 0.48829 * t.cos() + 0.14128 * (2.0 * t).cos() - 0.01168 * (3.0 * t).cos()
    };
    let mut buf: Vec<Complex<f32>> = x.iter().enumerate().map(|(i, v)| Complex::new(v * w(i), 0.0)).collect();
    FftPlanner::new().plan_fft_forward(n).process(&mut buf);
    buf.iter().take(n / 2).map(|c| 10.0 * c.norm_sqr().max(1e-30).log10()).collect()
}

/// Strongest bin within ±`guard` bins of harmonics `1..=harmonics` of `hz`, and strongest bin
/// anywhere else above 30 Hz, in dB.
fn tone_vs_rest(spec: &[f32], hz: f32, n: usize, guard: usize, harmonics: usize) -> (f32, f32) {
    let bin = SR / n as f32;
    let (mut tone, mut rest) = (f32::MIN, f32::MIN);
    for (k, &db) in spec.iter().enumerate().skip((30.0 / bin) as usize) {
        let f = k as f32 * bin;
        let h = (f / hz).round();
        let near = h >= 1.0 && h <= harmonics as f32 && (h * hz - f).abs() <= guard as f32 * bin;
        if near {
            tone = tone.max(db);
        } else {
            rest = rest.max(db);
        }
    }
    (tone, rest)
}

#[test]
fn notes_near_nyquist_do_not_alias() {
    // C9 (8372 Hz, the brief's 8 kHz case) does not divide 48 kHz, so folded harmonics would land
    // between real ones; the lower notes use the longer, more harmonic mip levels.
    for (note, table, position) in [64u8, 69, 74, 81, 93, 105, 120].into_iter().flat_map(|n| [(n, 1.0, 0.0), (n, 4.0, 100.0), (n, 2.0, 100.0)]) {
        let hz = crate::util::note_hz(f32::from(note));
        let mut s = synth(&[("osc1_table", table), ("osc1_position", position), ("cutoff", 20_000.0), ("resonance", 0.0), ("amp_sustain", 100.0)]);
        let out = play(s.as_mut(), &[note], 1.0, 0.0);
        let n = 32_768;
        let x = &out[0][4800..4800 + n];
        let (tone, rest) = tone_vs_rest(&spectrum_db(x), hz, n, 8, usize::MAX);
        println!("aliasing: note {note} table {table} at {position}%, {hz:.0} Hz: strongest non-harmonic {:.1} dB below the tone", tone - rest);
        assert!(tone - rest >= 60.0, "note {note} table {table}: aliases only {:.1} dB down", tone - rest);
    }
}

#[test]
fn one_unison_voice_is_a_clean_single_oscillator() {
    // The first frame of the basic table is a sine: one copy must play exactly that, centred,
    // however wide the (unused) detune and spread are.
    let base = [("osc1_table", 0.0), ("osc1_position", 0.0), ("amp_sustain", 100.0), ("cutoff", 20_000.0), ("resonance", 0.0)];
    let mut a = synth(&[base.as_slice(), &[("unison_voices", 1.0), ("unison_detune", 100.0), ("unison_spread", 1.0)]].concat());
    let mut b = synth(&[base.as_slice(), &[("unison_voices", 1.0), ("unison_detune", 0.0), ("unison_spread", 0.0)]].concat());
    let wide = play(a.as_mut(), &[57], 1.0, 0.0);
    let plain = play(b.as_mut(), &[57], 1.0, 0.0);
    assert_eq!(wide[0], wide[1], "one copy is centred");
    assert_eq!(wide[0], plain[0], "detune and spread do nothing to one copy");
    let n = 32_768;
    let (tone, rest) = tone_vs_rest(&spectrum_db(&wide[0][4800..4800 + n]), 220.0, n, 8, 1);
    println!("unison 1: sine at 220 Hz, everything else {:.1} dB down", tone - rest);
    assert!(tone - rest >= 60.0, "{tone} vs {rest}");
}

#[test]
fn every_preset_renders_audibly_without_clipping() {
    let info = &super::WAVETABLE_INFO;
    for preset in crate::presets::factory_presets(info.id) {
        for chord in [&[48u8, 55, 60][..], &[48, 52, 55, 59, 62, 64, 67, 71][..]] {
            let mut s = synth(&[]);
            for pi in info.params {
                s.set_param(pi.id, pi.default);
            }
            for (k, v) in preset.params {
                assert!(s.set_param(k, *v), "{}: {k}", preset.id);
            }
            let out = play(s.as_mut(), chord, 2.0, 0.5);
            let samples = out.iter().flatten();
            assert!(samples.clone().all(|v| v.is_finite()), "{}: NaN or infinity", preset.id);
            let peak = samples.fold(0.0f32, |m, v| m.max(v.abs()));
            println!("preset {:<18} {} notes: peak {peak:.3}", preset.id, chord.len());
            assert!(peak > 1e-3 && peak < 1.0, "{} ({} notes): peak {peak}", preset.id, chord.len());
        }
    }
}

#[test]
fn a_captured_table_plays_through_the_sample_slot() {
    // A table from harmonics: a single frame with only the third harmonic.
    let mut amps = vec![0.0f32; 3];
    amps[2] = 1.0;
    let packed = pack(&[from_amplitudes(&amps, None)]);
    assert!(TableRef::new(&packed).is_some());
    let src: std::sync::Arc<dyn crate::SampleSource> = std::sync::Arc::new(crate::SampleBuffer { sample_rate: SR, channels: vec![packed] });
    let mut s = synth(&[("osc1_table", super::CAPTURED as f32), ("amp_sustain", 100.0), ("cutoff", 20_000.0), ("resonance", 0.0)]);
    let silent = play(s.as_mut(), &[57], 0.3, 0.0);
    assert!(silent[0].iter().all(|v| *v == 0.0), "no captured table yet: the oscillator is silent");
    assert!(s.set_sample(Some(src)));
    let n = 16_384;
    let out = play(s.as_mut(), &[57], 1.0, 0.0);
    let spec = spectrum_db(&out[0][4800..4800 + n]);
    let bin = SR / n as f32;
    let at = |hz: f32| spec.get((hz / bin).round() as usize).copied().unwrap_or(f32::MIN);
    assert!(at(660.0) > at(220.0) + 40.0, "the table's third harmonic sounds, not the note's fundamental");
}

#[test]
fn prints_the_cost_of_big_stacked_chords() {
    // 3 tracks x 8-note chords x 9 unison copies of both oscillators (432 table readers).
    let (block, secs) = (128usize, 2usize);
    let chord = [48u8, 55, 60, 64, 67, 71, 74, 79];
    let mut synths: Vec<_> = (0..3)
        .map(|_| {
            let mut s = synth(&[("osc1_table", 2.0), ("osc1_position", 70.0), ("osc2_level", 50.0), ("unison_voices", 9.0), ("amp_sustain", 100.0)]);
            for n in chord {
                s.note_on(0, n, 100);
            }
            s
        })
        .collect();
    let mut io = vec![vec![0.0f32; block]; 2];
    let blocks = secs * SR as usize / block;
    let t0 = std::time::Instant::now();
    for _ in 0..blocks {
        for s in &mut synths {
            s.process(&mut io, block);
        }
    }
    let el = t0.elapsed().as_secs_f64();
    println!("cpu: 3 tracks x 8 notes x 9 unison x 2 osc: {:.1}% of one core (debug builds are far slower than release)", el / secs as f64 * 100.0);
}
