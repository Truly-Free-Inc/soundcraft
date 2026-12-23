use super::{SoundFontPlayer, fixture, store};
use crate::Plugin;
use crate::pitch_detect::yin;

const SR: f32 = 48_000.0;
const BLOCK: usize = 512;

fn tiny_key() -> u32 {
    store::add("tiny.sf2", fixture::tiny()).unwrap().0
}

fn player(key: u32, params: &[(&str, f32)]) -> SoundFontPlayer {
    let mut p = SoundFontPlayer::new();
    p.prepare(SR, BLOCK, 2);
    p.set_param("font", key as f32);
    for (k, v) in params {
        assert!(p.set_param(k, *v), "{k}");
    }
    p
}

/// Plays `notes` (key, velocity) from the first frame for `secs`, held, and returns the left channel.
fn play(p: &mut SoundFontPlayer, notes: &[(u8, u8)], secs: f32) -> Vec<f32> {
    for &(k, v) in notes {
        p.note_on(0, k, v);
    }
    let mut out = Vec::new();
    let mut io = vec![vec![0.0; BLOCK]; 2];
    while out.len() < (SR * secs) as usize {
        p.process(&mut io, BLOCK);
        out.extend_from_slice(&io[0]);
    }
    out
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
}

/// Energy at `hz` (Goertzel).
fn energy_at(x: &[f32], hz: f32) -> f32 {
    let w = std::f32::consts::TAU * hz / SR;
    let (mut s1, mut s2) = (0.0f32, 0.0f32);
    for v in x {
        let s0 = v + 2.0 * w.cos() * s1 - s2;
        s2 = s1;
        s1 = s0;
    }
    (s1 * s1 + s2 * s2 - 2.0 * w.cos() * s1 * s2).max(0.0).sqrt() / x.len() as f32
}

#[test]
fn lists_presets_by_bank_and_program() {
    let f = store::get(tiny_key()).unwrap();
    let names: Vec<(u16, u8, String)> = f.presets().into_iter().map(|p| (p.bank, p.program, p.name)).collect();
    assert_eq!(names, vec![(0, 0, "Test Sine".to_string()), (0, 1, "Test Square".to_string()), (128, 0, "Test Kit".to_string())]);
    assert_eq!(f.preset_name(0, 1).as_deref(), Some("Test Square"));
    assert_eq!(f.preset_name(5, 5), None);
    assert_eq!(f.title(), "Tiny Test Font");
    assert_eq!(tiny_key(), tiny_key(), "the same bytes load once");
}

#[test]
fn a_note_plays_at_its_pitch() {
    let key = tiny_key();
    for (note, hz) in [(69u8, 440.0f32), (57, 220.0), (81, 880.0)] {
        let mut p = player(key, &[]);
        let out = play(&mut p, &[(note, 110)], 0.5);
        let seg = &out[4800..9600];
        assert!(rms(seg) > 0.01, "note {note} sounds");
        let f0 = yin(seg, SR, 50.0, 2000.0, 0.15).unwrap_or(0.0);
        assert!((f0 / hz - 1.0).abs() < 0.01, "note {note}: {f0} Hz, want {hz}");
    }
}

#[test]
fn velocity_changes_the_level() {
    let key = tiny_key();
    let soft = rms(&play(&mut player(key, &[]), &[(69, 30)], 0.3)[4800..]);
    let loud = rms(&play(&mut player(key, &[]), &[(69, 127)], 0.3)[4800..]);
    assert!(soft > 0.0 && loud > 2.0 * soft, "soft {soft}, loud {loud}");
}

#[test]
fn program_and_bank_switch_the_sound() {
    let key = tiny_key();
    // The sine has almost nothing at its third harmonic, the square a third of its fundamental.
    let third = |out: &[f32]| energy_at(&out[4800..], 1320.0) / energy_at(&out[4800..], 440.0);
    let sine = third(&play(&mut player(key, &[("program", 0.0)]), &[(69, 110)], 0.3));
    let square = third(&play(&mut player(key, &[("program", 1.0)]), &[(69, 110)], 0.3));
    let kit = third(&play(&mut player(key, &[("bank", 128.0)]), &[(69, 110)], 0.3));
    assert!(sine < 0.05 && square > 0.2, "sine {sine}, square {square}");
    assert!(kit > 0.2, "bank 128 is the kit, a square: {kit}");
    // A program change from the track's MIDI switches it too.
    let mut p = player(key, &[]);
    p.midi(0, [0xC0, 1, 0]);
    assert!(third(&play(&mut p, &[(69, 110)], 0.3)) > 0.2);
}

#[test]
fn gain_and_note_off() {
    let key = tiny_key();
    let full = rms(&play(&mut player(key, &[]), &[(69, 100)], 0.3)[4800..]);
    let quiet = rms(&play(&mut player(key, &[("gain", -12.0)]), &[(69, 100)], 0.3)[4800..]);
    assert!(quiet < full * 0.4 && quiet > full * 0.1, "{quiet} vs {full}");
    let mut p = player(key, &[]);
    play(&mut p, &[(69, 100)], 0.2);
    p.note_off(0, 69);
    let after = play(&mut p, &[], 2.0);
    assert!(rms(&after[after.len() - 4800..]) < 1e-4, "released");
}

#[test]
fn silent_without_a_font_and_mono_is_a_mix() {
    let mut none = player(0, &[]);
    assert_eq!(rms(&play(&mut none, &[(69, 100)], 0.2)), 0.0);
    let mut unknown = player(9_999_999, &[]);
    assert_eq!(rms(&play(&mut unknown, &[(69, 100)], 0.2)), 0.0);
    let mut p = SoundFontPlayer::new();
    p.prepare(SR, BLOCK, 1);
    p.set_param("font", tiny_key() as f32);
    p.note_on(0, 69, 100);
    let mut io = vec![vec![0.0; BLOCK]];
    let mut level = 0.0f32;
    for _ in 0..20 {
        p.process(&mut io, BLOCK);
        level = level.max(rms(&io[0]));
    }
    assert!(level > 0.01, "a mono track hears it");
}

#[test]
fn a_note_starts_at_its_offset() {
    let mut p = player(tiny_key(), &[]);
    let mut io = vec![vec![0.0; BLOCK]; 2];
    p.process(&mut io, BLOCK);
    p.note_on(300, 69, 120);
    p.process(&mut io, BLOCK);
    assert!(io[0][..300].iter().all(|v| *v == 0.0), "nothing before the offset");
    assert!(io[0][300..].iter().any(|v| v.abs() > 1e-4), "sound after it");
}

#[test]
fn refuses_what_is_not_a_soundfont() {
    assert!(store::add("x.sf2", b"not a soundfont".to_vec()).is_err());
    assert!(store::add("x.sf2", Vec::new()).is_err());
    let mut wav = fixture::tiny();
    wav[8..12].copy_from_slice(b"WAVE");
    assert!(store::add("x.sf2", wav).is_err());
}

/// Damaged files: cut short anywhere, or with bytes changed in the tables, never panic or hang;
/// each either loads and plays or is refused.
#[test]
fn hostile_files_are_refused_or_play() {
    let good = fixture::tiny();
    let pdta = good.windows(4).position(|w| w == b"pdta").unwrap();
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let mut cases: Vec<Vec<u8>> = (0..good.len()).step_by(97).map(|n| good[..n].to_vec()).collect();
    for _ in 0..1500 {
        let mut b = good.clone();
        // Mostly the tables, where the indices are; sometimes the headers and sizes.
        let span = if next() % 4 == 0 { 0..b.len() } else { pdta..b.len() };
        for _ in 0..1 + next() % 3 {
            let at = span.start + (next() as usize) % (span.end - span.start);
            b[at] = match next() % 3 {
                0 => 0xFF,
                1 => 0,
                _ => next() as u8,
            };
        }
        cases.push(b);
    }
    for (i, b) in cases.into_iter().enumerate() {
        let r = std::panic::catch_unwind(move || {
            if let Ok((key, _)) = store::add(&format!("case{i}.sf2"), b) {
                let mut p = player(key, &[]);
                play(&mut p, &[(60, 100), (69, 127)], 0.05);
            }
        });
        assert!(r.is_ok(), "case {i} panicked");
    }
}

#[test]
fn keys_that_would_overrun_a_short_loop_stay_silent() {
    let key = store::add("short.sf2", fixture::short_loop()).unwrap().0;
    let f = store::get(key).unwrap();
    let silent = f.silent_keys(0, 0, SR);
    assert!(!silent.contains(&0) && silent.contains(&60) && silent.contains(&127), "{silent:?}");
    let low = rms(&play(&mut player(key, &[]), &[(0, 120)], 0.2));
    assert!(low > 0.01, "key 0 plays");
    let mut p = player(key, &[]);
    p.midi(0, [0xE0, 0x7F, 0x7F]);
    let high = play(&mut p, &(40..128).map(|k| (k, 120)).collect::<Vec<_>>(), 0.2);
    assert!(high.iter().all(|v| v.is_finite()), "no panic, no garbage");
}
