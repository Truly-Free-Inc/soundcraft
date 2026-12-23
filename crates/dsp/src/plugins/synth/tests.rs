/// The probe the reference values below came from: notes 60 and 64 for ~0.6 s, then released.
fn render(params: &[(&str, f32)]) -> Vec<Vec<f32>> {
    let mut s = crate::create("subtractive_synth").unwrap();
    s.prepare(48_000.0, 512, 2);
    for (k, v) in params {
        assert!(s.set_param(k, *v), "{k}");
    }
    let mut out = vec![Vec::new(), Vec::new()];
    let mut io = vec![vec![0.0f32; 512]; 2];
    for b in 0..94 {
        match b {
            0 => s.note_on(10, 60, 100),
            2 => s.note_on(100, 64, 80),
            60 => {
                s.note_off(7, 60);
                s.note_off(7, 64);
            }
            _ => {}
        }
        io.iter_mut().for_each(|c| c.fill(0.0));
        s.process(&mut io, 512);
        for (o, c) in out.iter_mut().zip(&io) {
            o.extend_from_slice(c);
        }
    }
    out
}

/// Output of the synth before unison existed (soundcraft fd20382e, x86_64 Linux): samples of the
/// left channel at these indices and its total energy, for three patches.
const AT: [usize; 7] = [100, 1000, 5000, 12345, 20000, 33333, 40000];
type Patch = &'static [(&'static str, f32)];
const BEFORE_UNISON: [(Patch, [f32; 7], f64); 3] = [
    (&[], [1.5107321e-2, 1.7897258e-2, -4.2957317e-2, -9.2148315e-3, 6.7736454e-2, -2.0248783e-3, 4.082074e-4], 6.925852993270257e1),
    (
        &[("osc2_detune", 18.0), ("cutoff", 6000.0), ("resonance", 15.0), ("filter_env_amount", 25.0), ("amp_attack", 3.0)],
        [2.5573486e-2, 2.2859449e-2, -7.4735153e-3, -9.977726e-2, 3.2931026e-2, 1.3583912e-2, 6.5224536e-4],
        7.155952929610972e1,
    ),
    (
        &[("osc1_wave", 1.0), ("osc2_wave", 3.0), ("glide", 60.0), ("osc2_semitones", -12.0), ("resonance", 70.0)],
        [1.3372522e-2, 7.313137e-2, 9.8533966e-2, 4.6261147e-2, -3.381236e-2, -3.271067e-2, -2.0527688e-3],
        1.6117783155622124e2,
    ),
];

#[test]
fn one_unison_voice_sounds_as_before_whatever_the_other_unison_settings() {
    let unison = [("unison_voices", 1.0), ("unison_detune", 80.0), ("unison_spread", 1.0), ("unison_blend", 0.1)];
    for (patch, samples, energy) in BEFORE_UNISON {
        for extra in [&[][..], &unison[..]] {
            let params: Vec<_> = patch.iter().chain(extra).copied().collect();
            let out = render(&params);
            assert_eq!(out[0], out[1], "{patch:?}: one voice is the same in both channels");
            for (i, want) in AT.iter().zip(samples) {
                let got = out[0][*i];
                assert!((got - want).abs() <= 1e-6 + want.abs() * 1e-4, "{patch:?} {extra:?}: sample {i} is {got}, was {want}");
            }
            let e: f64 = out[0].iter().map(|x| f64::from(*x) * f64::from(*x)).sum();
            assert!((e - energy).abs() <= energy * 1e-4, "{patch:?} {extra:?}: energy {e}, was {energy}");
        }
    }
}

fn correlation(a: &[f32], b: &[f32]) -> f64 {
    let dot = |x: &[f32], y: &[f32]| x.iter().zip(y).map(|(p, q)| f64::from(*p) * f64::from(*q)).sum::<f64>();
    dot(a, b) / (dot(a, a) * dot(b, b)).sqrt().max(1e-12)
}

fn rms(x: &[f32]) -> f64 {
    (x.iter().map(|v| f64::from(*v) * f64::from(*v)).sum::<f64>() / x.len().max(1) as f64).sqrt()
}

#[test]
fn a_unison_stack_spreads_in_stereo_at_about_the_level_of_one_voice() {
    let one = render(&[]);
    let narrow = render(&[("unison_voices", 9.0), ("unison_spread", 0.0)]);
    let wide = render(&[("unison_voices", 9.0), ("unison_spread", 1.0), ("unison_detune", 40.0)]);
    assert_eq!(narrow[0], narrow[1], "no spread: centred");
    assert!(correlation(&wide[0], &wide[1]) < 0.9, "spread decorrelates the channels");
    assert!(wide.iter().flatten().all(|x| x.is_finite()));
    for stack in [&narrow, &wide] {
        let ratio = rms(&stack[0]) / rms(&one[0]);
        assert!((0.5..2.0).contains(&ratio), "a stack is about as loud as one voice: {ratio}");
    }
}

#[test]
fn unison_detune_beats_and_renders_repeatably() {
    let a = render(&[("unison_voices", 7.0), ("unison_detune", 30.0)]);
    let b = render(&[("unison_voices", 7.0), ("unison_detune", 30.0)]);
    assert_eq!(a, b, "random phases come from a fixed seed");
    let still = render(&[("unison_voices", 7.0), ("unison_detune", 0.0), ("unison_random_phase", 0.0)]);
    // Zero detune with aligned phases is one voice, louder: the copies add up in phase.
    assert!(rms(&still[0]) > rms(&a[0]), "detuned copies drift apart and partly cancel");
}
