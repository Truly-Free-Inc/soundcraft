use super::*;
use crate::presets::factory_presets;

const SR: f32 = 48_000.0;
const BLOCK: usize = 512;

fn synth(params: &[(&str, f32)]) -> FmSynth {
    let mut s = FmSynth::new();
    s.prepare(SR, BLOCK, 2);
    for (k, v) in params {
        assert!(s.set_param(k, *v), "{k}");
    }
    s
}

/// Renders `len` frames in blocks; returns the left and right channels.
fn run(s: &mut FmSynth, len: usize) -> [Vec<f32>; 2] {
    let mut out = [Vec::with_capacity(len), Vec::with_capacity(len)];
    let mut buf = vec![vec![0.0f32; BLOCK]; 2];
    let mut done = 0;
    while done < len {
        let n = BLOCK.min(len - done);
        s.process(&mut buf, n);
        out[0].extend_from_slice(&buf[0][..n]);
        out[1].extend_from_slice(&buf[1][..n]);
        done += n;
    }
    out
}

/// Amplitude of the `freq` component of `x` (an exact DFT bin when `x` holds whole cycles).
fn amplitude(x: &[f32], freq: f64) -> f64 {
    let (mut re, mut im) = (0.0f64, 0.0f64);
    for (n, v) in x.iter().enumerate() {
        let w = std::f64::consts::TAU * freq * n as f64 / f64::from(SR);
        re += f64::from(*v) * w.cos();
        im += f64::from(*v) * w.sin();
    }
    2.0 * (re * re + im * im).sqrt() / x.len() as f64
}

/// Bessel function of the first kind, J_n(x), by its power series (fine for small x).
fn bessel_j(n: i32, x: f64) -> f64 {
    if n < 0 {
        return if n % 2 == 0 { bessel_j(-n, x) } else { -bessel_j(-n, x) };
    }
    let mut sum = 0.0;
    let mut term = (x / 2.0).powi(n) / (1..=n).map(f64::from).product::<f64>();
    for m in 0..40 {
        sum += term;
        term *= -(x * x / 4.0) / (f64::from(m + 1) * f64::from(m + 1 + n));
    }
    sum
}

#[test]
fn one_unmodulated_operator_is_a_pure_sine_at_the_note() {
    let mut s = synth(&[]);
    s.note_on(0, 69, 127);
    let out = run(&mut s, 60_000);
    // One second is exactly 440 cycles of A4, so a fitted 440 Hz sine leaves only what is not one.
    let x = &out[0][4800..52_800];
    let a = amplitude(x, 440.0);
    let power: f64 = x.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / x.len() as f64;
    let residual = (power - a * a / 2.0).max(0.0) / power;
    assert!(a > 0.05, "audible: {a}");
    assert!(residual < 1e-6, "everything but 440 Hz: {:.1} dB", 10.0 * residual.log10());
}

#[test]
fn modulation_index_sets_the_sidebands_of_a_two_to_one_modulator() {
    // Routing 1 (2>1): the carrier at the note, its modulator at twice the note. The spectrum is
    // sin(wt + b sin(2wt)) = sum J_k(b) sin((1 + 2k)wt): odd harmonics only, with negative
    // frequencies folding back with their sign flipped.
    let f = 220.0;
    let mut spread = Vec::new();
    for level in [70.0, 80.0, 88.0] {
        let beta = f64::from(params::level_gain(level) * MAX_INDEX);
        let mut s = synth(&[("op2_coarse", 2.0), ("op2_level", level)]);
        s.note_on(0, 57, 127);
        let out = run(&mut s, 60_000);
        let x = &out[0][4800..52_800];
        let measured: Vec<f64> = (1..=11).map(|h| amplitude(x, f * f64::from(h))).collect();
        let expected: Vec<f64> = (1..=11)
            .map(|h: i32| {
                let up = if (h - 1) % 2 == 0 { bessel_j((h - 1) / 2, beta) } else { 0.0 };
                let down = if (h + 1) % 2 == 0 { bessel_j(-(h + 1) / 2, beta) } else { 0.0 };
                (up - down).abs()
            })
            .collect();
        let gain = measured[0] / expected[0];
        for (h, (m, e)) in measured.iter().zip(&expected).enumerate() {
            assert!((m / gain - e).abs() < 0.01, "index {beta:.2}, harmonic {}: {:.4} vs Bessel {:.4}", h + 1, m / gain, e);
        }
        for even in [1, 3, 5] {
            assert!(measured[even] / gain < 1e-3, "index {beta:.2}: even harmonic {} at {}", even + 1, measured[even] / gain);
        }
        let total: f64 = measured.iter().map(|m| m * m).sum();
        spread.push(1.0 - measured[0] * measured[0] / total);
    }
    assert!(spread.windows(2).all(|w| w[1] > w[0]), "a deeper index moves power into the sidebands: {spread:?}");
}

/// Power of everything below 20 kHz that is not a harmonic of `f`, relative to the harmonics.
fn inharmonic_db(x: &[f32], f: f32) -> f32 {
    let size = 32_768;
    let db = crate::spectrum::magnitude_db(x, size);
    let (mut harmonic, mut other) = (0.0f64, 0.0f64);
    for (k, d) in db.iter().enumerate().skip(4) {
        let hz = crate::spectrum::bin_hz(k, size, SR);
        if hz > 20_000.0 {
            break;
        }
        let p = 10f64.powf(f64::from(*d) / 10.0);
        let near = (hz / f - (hz / f).round()).abs() * f < 12.0;
        if near { harmonic += p } else { other += p }
    }
    (10.0 * (other / harmonic).log10()) as f32
}

#[test]
fn oversampling_keeps_a_deep_index_on_a_high_note_free_of_aliases() {
    // A ratio-1 modulator at full level (index 4 pi) on C7 spreads energy past 30 kHz.
    let mut db = Vec::new();
    for oversampling in [0.0, 1.0, 2.0] {
        let mut s = synth(&[("op2_level", 100.0), ("oversampling", oversampling)]);
        s.note_on(0, 96, 127);
        let out = run(&mut s, 4800 + 32_768);
        db.push(inharmonic_db(&out[0][4800..], note_hz(96.0)));
    }
    println!("inharmonic energy, 1x / 2x / 4x: {db:?} dB");
    assert!(db[1] < db[0] - 20.0, "2x removes most aliasing: {db:?}");
    assert!(db[1] < -50.0 && db[2] < -50.0, "{db:?}");
}

#[test]
fn every_preset_sounds_without_clipping_or_nan() {
    for preset in factory_presets("fm_synth") {
        for (notes, vel) in [(&[48u8, 60, 64, 67][..], 100u8), (&[36][..], 127), (&[84][..], 127), (&[72][..], 20)] {
            let mut s = synth(preset.params);
            for n in notes {
                s.note_on(0, *n, vel);
            }
            let mut out = run(&mut s, 48_000);
            for n in notes {
                s.note_off(0, *n);
            }
            let tail = run(&mut s, 24_000);
            out[0].extend_from_slice(&tail[0]);
            out[1].extend_from_slice(&tail[1]);
            let all = || out.iter().flatten();
            assert!(all().all(|v| v.is_finite()), "{}: non-finite", preset.id);
            let peak = all().fold(0.0f32, |m, v| m.max(v.abs()));
            let rms = (out[0].iter().map(|v| v * v).sum::<f32>() / out[0].len() as f32).sqrt();
            assert!(peak < 1.0, "{} {notes:?}: peak {peak}", preset.id);
            assert!(rms > 1e-3, "{} {notes:?} velocity {vel}: rms {rms}", preset.id);
        }
    }
}

#[test]
fn mono_legato_glides_without_restarting_the_envelopes() {
    let mut s = synth(&[("mono", 1.0), ("glide", 100.0), ("op1_decay", 100.0), ("op1_sustain", 20.0)]);
    s.note_on(0, 60, 127);
    run(&mut s, 24_000);
    s.note_on(0, 72, 127);
    let out = run(&mut s, 2_000);
    let peak = out[0].iter().fold(0.0f32, |m, v| m.max(v.abs()));
    // Headroom, -6 dB level, one of routing 1's two carriers, 20% sustain.
    let sustained = 0.3 * 0.5 * 0.5 * 0.2;
    assert!(peak < sustained * 1.5, "the second note continues at the sustain level, peak {peak}");
    assert_eq!(s.voices.iter().filter(|v| v.active(s.carriers())).count(), 1);
    s.note_off(0, 72);
    run(&mut s, 64);
    assert_eq!(s.voices[0].note, 60, "releasing the top note returns to the held one");
    assert!(s.voices[0].held);
}

/// Prints how long 16 voices take to render, as a share of real time (native build).
#[test]
fn cpu_time_for_sixteen_voices() {
    let seconds = if cfg!(debug_assertions) { 0.25 } else { 4.0 };
    let len = (SR * seconds) as usize;
    let all_ops = [
        ("op2_level", 80.0),
        ("op3_level", 90.0),
        ("op4_level", 80.0),
        ("op5_level", 90.0),
        ("op6_level", 70.0),
        ("feedback", 50.0),
        ("filter_type", 1.0),
    ];
    let cases: [(&str, &[(&str, f32)]); 5] = [
        ("1x, unison 1", &[("oversampling", 0.0)]),
        ("2x, unison 1 (default)", &[]),
        ("4x, unison 1", &[("oversampling", 2.0)]),
        ("2x, unison 4", &[("unison", 3.0)]),
        ("4x, unison 4", &[("oversampling", 2.0), ("unison", 3.0)]),
    ];
    for (name, extra) in cases {
        let mut s = synth(&all_ops);
        for (k, v) in extra {
            s.set_param(k, *v);
        }
        for n in 0..16 {
            s.note_on(0, 40 + 3 * n, 100);
        }
        let start = std::time::Instant::now();
        let out = run(&mut s, len);
        let took = start.elapsed().as_secs_f64();
        assert!(out[0].iter().any(|v| v.abs() > 1e-3));
        let active = s.voices.iter().filter(|v| v.active(s.carriers())).count();
        println!("fm_synth CPU, 16 voices ({active} sounding), 6 operators, {name}: {:.1}% of real time", 100.0 * took / f64::from(seconds));
    }
}
