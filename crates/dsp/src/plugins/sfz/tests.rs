use std::collections::HashMap;
use std::sync::Arc;

use super::SfzPlayer;
use super::compile::{Placement, key, place};
use super::parse::{SfzFiles, Token, parse, tokens};
use super::program::{LoopMode, Program, Trigger};
use crate::{Plugin, SampleBuffer, SampleSource};

struct Mem(HashMap<String, String>);

impl SfzFiles for Mem {
    fn read_text(&self, path: &str) -> Option<String> {
        self.0.get(path).cloned()
    }
}

fn mem(files: &[(&str, &str)]) -> Mem {
    Mem(files.iter().map(|(k, v)| ((*k).to_string(), (*v).to_string())).collect())
}

#[test]
fn values_keep_spaces_and_sharps_and_end_at_the_next_opcode() {
    let t = tokens("<region> sample=Piano D#1 soft.wav lokey=c#4 sw_label=C2 Sustain Long\nhivel=90<group>pan=-20");
    assert_eq!(
        t,
        vec![
            Token::Header("region"),
            Token::Opcode("sample", "Piano D#1 soft.wav"),
            Token::Opcode("lokey", "c#4"),
            Token::Opcode("sw_label", "C2 Sustain Long"),
            Token::Opcode("hivel", "90"),
            Token::Header("group"),
            Token::Opcode("pan", "-20"),
        ]
    );
}

#[test]
fn note_names_follow_middle_c_as_c4() {
    assert_eq!(key("c4"), Some(60));
    assert_eq!(key("C#4"), Some(61));
    assert_eq!(key("db4"), Some(61));
    assert_eq!(key("C0"), Some(12));
    assert_eq!(key("c-1"), Some(0));
    assert_eq!(key("b3"), Some(59));
    assert_eq!(key("-1"), Some(-1));
    assert_eq!(key("h2"), None);
}

#[test]
fn defines_and_includes_expand_in_order_mid_line() {
    let files = mem(&[
        (
            "inst/main.sfz",
            "#define $EXT wav\n<control> default_path=Samples\\Soft\\ // comment\n<global> volume=-3\n<group> #include \"inc/v1.txt\" lovel=1 hivel=64 #include \"inc/r.txt\"\n<group> #include \"inc/v2.txt\" lovel=65 hivel=127 #include \"inc/r.txt\"\n/* block\ncomment */ <region> sample=../Other/x.$EXT bogus_opcode=1",
        ),
        ("inst/inc/v1.txt", "#define $VEL p"),
        ("inst/inc/v2.txt", "#define $VEL f"),
        ("inst/inc/r.txt", "<region> sample=C4$VEL.$EXT key=60\n<region> sample=D#4$VEL.$EXT key=63"),
    ]);
    let p = parse(&files, "inst/main.sfz").unwrap();
    let samples: Vec<&str> = p.regions.iter().map(|r| r.sample.as_str()).collect();
    let want = ["Samples/Soft/C4p.wav", "Samples/Soft/D#4p.wav", "Samples/Soft/C4f.wav", "Samples/Soft/D#4f.wav", "Samples/Other/x.wav"];
    assert_eq!(samples, want.map(|s| format!("inst/{s}")), "relative to the .sfz file's folder");
    let first = &p.regions[0].region;
    assert_eq!((first.lovel, first.hivel, first.lokey, first.hikey, first.keycenter), (1, 64, 60, 60, 60.0));
    assert!((first.gain - 10f32.powf(-3.0 / 20.0)).abs() < 1e-4, "<global> volume reaches the region");
    assert_eq!((p.regions[2].region.lovel, p.regions[2].region.hivel), (65, 127));
    assert!(p.warnings.lines().iter().any(|w| w.contains("bogus_opcode")), "{:?}", p.warnings.lines());
}

#[test]
fn missing_includes_and_unknown_headers_are_warnings() {
    let files = mem(&[("a.sfz", "#include \"nope.txt\"\n<Slot> x=1\n<effect> type=fverb\n<region> sample=a.wav")]);
    let p = parse(&files, "a.sfz").unwrap();
    assert_eq!(p.regions.len(), 1);
    let w = p.warnings.lines().join("\n");
    assert!(w.contains("nope.txt") && w.contains("<slot>") && w.contains("<effect>"), "{w}");
}

#[test]
fn an_include_loop_stops() {
    let files = mem(&[("a.sfz", "<region> sample=a.wav #include \"a.sfz\"")]);
    let p = parse(&files, "a.sfz").unwrap();
    assert!(p.regions.len() <= 20, "bounded by the include depth");
}

#[test]
fn programs_survive_storage_and_hostile_bytes_are_refused() {
    let files = mem(&[(
        "a.sfz",
        "<control> set_hdcc20=0.5\n<global> sw_lokey=c1 sw_hikey=d1 sw_default=c1\n<group> sw_last=c1 locc20=1 trigger=release rt_decay=6 seq_length=2 seq_position=2 lorand=0.5 fil_type=hpf_2p cutoff=400 resonance=3 off_by=2 group=1\n<region> sample=a.wav lokey=-1 hikey=-1 on_locc64=127 on_hicc64=127 loop_mode=loop_sustain loop_start=10 loop_end=99 offset=5 end=199 amp_velcurve_64=0.5 ampeg_release_oncc72=2 ampeg_release_curvecc72=9 ampeg_attackcc1=0.5\n<curve>curve_index=9 v063=0.25",
    )]);
    let p = parse(&files, "a.sfz").unwrap();
    let spec = &p.regions[0];
    let r = place(spec, Placement { start: 1000, frames: 400, ratio: 2.0, file_loop: None });
    assert_eq!((r.start, r.len, r.offset, r.loop_start, r.loop_end), (1000, 400, 10, 20, 200), "frames doubled with the rate");
    assert_eq!(r.loop_mode, LoopMode::Sustain);
    assert_eq!(r.trigger, Trigger::Release);
    assert!(!r.key_trigger);
    assert_eq!(r.sw_last, Some(24));
    let program = Program {
        name: "t".into(),
        regions: vec![r],
        sw_range: p.sw_range,
        sw_default: p.sw_default,
        cc_init: p.cc_init.clone(),
        warnings: p.warnings.lines(),
        curves: p.curves.clone(),
    };
    assert_eq!(program.curves.len(), 1);
    assert_eq!(program.regions[0].mods.len(), 2, "{:?}", program.regions[0].mods);
    assert_eq!(program.regions[0].vel_curve, vec![(64, 0.5)]);
    assert_eq!(program.sw_range, Some((24, 26)));
    assert!((program.cc_init[20] - 63.5).abs() < 0.01);
    let bytes = program.to_bytes();
    assert_eq!(Program::from_bytes(&bytes).as_ref(), Some(&program));
    for n in 0..bytes.len() {
        assert!(Program::from_bytes(&bytes[..n]).is_none(), "truncated at {n}");
    }
    assert!(Program::from_bytes(b"anything").is_none());
}

#[test]
fn a_sample_loop_of_its_own_loops_by_default() {
    let files = mem(&[("a.sfz", "<region> sample=a.wav\n<region> sample=a.wav loop_mode=no_loop")]);
    let p = parse(&files, "a.sfz").unwrap();
    let at = Placement { start: 0, frames: 1000, ratio: 1.0, file_loop: Some((100, 900)) };
    let looped = place(&p.regions[0], at);
    assert_eq!((looped.loop_mode, looped.loop_start, looped.loop_end), (LoopMode::Continuous, 100, 900));
    assert_eq!(place(&p.regions[1], at).loop_mode, LoopMode::NoLoop);
}

/// A player with `text`'s regions over generated sines (one per sample name, at `freqs`).
fn player(text: &str, freqs: &[(&str, f32)], secs: f32) -> SfzPlayer {
    let files = mem(&[("i.sfz", text)]);
    let parsed = parse(&files, "i.sfz").unwrap();
    let sr = 48_000.0;
    let mut packed = vec![0.0f32; 4];
    let mut at: HashMap<&str, (u64, u64)> = HashMap::new();
    for (name, hz) in freqs {
        let n = (sr * secs) as usize;
        let start = packed.len() as u64;
        packed.extend((0..n).map(|i| 0.5 * (std::f32::consts::TAU * hz * i as f32 / sr).sin()));
        packed.extend([0.0; 4]);
        at.insert(name, (start, n as u64));
    }
    let regions = parsed
        .regions
        .iter()
        .map(|s| {
            let (start, frames) = at[s.sample.as_str()];
            place(s, Placement { start, frames, ratio: 1.0, file_loop: None })
        })
        .collect();
    let program = Program { regions, sw_range: parsed.sw_range, sw_default: parsed.sw_default, cc_init: parsed.cc_init, ..Program::default() };
    let mut p = SfzPlayer::new();
    p.prepare(sr, 512, 2);
    assert!(p.load_state(&program.to_bytes()));
    let s: Arc<dyn SampleSource> = Arc::new(SampleBuffer { sample_rate: sr, channels: vec![packed.clone(), packed] });
    assert!(p.set_sample(Some(s)));
    p
}

fn run(p: &mut SfzPlayer, frames: usize) -> Vec<f32> {
    let mut out = Vec::new();
    let mut io = vec![vec![0.0; 512]; 2];
    let mut left = frames;
    while left > 0 {
        let n = left.min(512);
        p.process(&mut io, n);
        out.extend_from_slice(&io[0][..n]);
        left -= n;
    }
    out
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
}

#[test]
fn keyswitches_pick_a_layer_and_cc_conditions_gate_regions() {
    let text = "<global> sw_lokey=c1 sw_hikey=c#1 sw_default=c1\n<group> sw_last=c1\n<region> sample=a key=60\n<group> sw_last=c#1\n<region> sample=b key=60\n<group> locc20=64\n<region> sample=c key=62";
    let mut p = player(text, &[("a", 440.0), ("b", 660.0), ("c", 880.0)], 1.0);
    let hz = |x: &[f32]| crate::pitch_detect::yin(x, 48_000.0, 100.0, 2000.0, 0.15).unwrap_or(0.0);
    p.note_on(0, 60, 100);
    let out = run(&mut p, 9600);
    assert!((hz(&out[2400..9600]) - 440.0).abs() < 5.0, "the default keyswitch plays layer a");
    assert_eq!(p.active_voices(), 1, "only one layer sounds");
    p.note_off(0, 60);
    p.note_on(0, 25, 100);
    p.note_off(0, 25);
    run(&mut p, 4800);
    p.note_on(0, 60, 100);
    let out = run(&mut p, 9600);
    assert!((hz(&out[2400..9600]) - 660.0).abs() < 5.0, "c#1 switched to layer b");
    p.note_on(0, 62, 100);
    run(&mut p, 480);
    assert_eq!(p.active_voices(), 1, "cc20 is 0: the gated region stays quiet");
    p.midi(0, [0xB0, 20, 100]);
    p.note_on(0, 62, 100);
    run(&mut p, 480);
    assert_eq!(p.active_voices(), 2, "cc20 up: it plays");
}

#[test]
fn a_choke_group_cuts_the_open_hat() {
    let text = "<region> sample=a key=42 group=1 off_by=2\n<region> sample=b key=46 group=2 off_by=1";
    let mut p = player(text, &[("a", 440.0), ("b", 660.0)], 2.0);
    p.note_on(0, 46, 100);
    run(&mut p, 4800);
    p.note_on(0, 42, 100);
    let out = run(&mut p, 9600);
    assert_eq!(p.active_voices(), 1, "the open hat was choked");
    assert!(rms(&out[4800..]) > 0.05);
}

#[test]
fn the_sustain_pedal_holds_notes_and_delays_release_samples() {
    let text = "<region> sample=a key=60 ampeg_release=0.01\n<region> sample=b key=60 trigger=release";
    let mut p = player(text, &[("a", 440.0), ("b", 660.0)], 2.0);
    p.midi(0, [0xB0, 64, 127]);
    p.note_on(0, 60, 100);
    run(&mut p, 4800);
    p.note_off(0, 60);
    run(&mut p, 4800);
    assert_eq!(p.active_voices(), 1, "held by the pedal, no release sample yet");
    p.midi(0, [0xB0, 64, 0]);
    run(&mut p, 4800);
    assert_eq!(p.active_voices(), 1, "pedal up: the note released and its release sample plays");
}

#[test]
fn prints_cpu_for_a_sixteen_voice_chord() {
    let text = "<region> sample=a lokey=0 hikey=127 pitch_keycenter=60 ampeg_release=0.3 fil_type=lpf_2p cutoff=3000 resonance=3";
    let mut p = player(text, &[("a", 261.6)], 12.0);
    for k in 0..16u8 {
        p.note_on(0, 48 + k, 100);
    }
    let secs = 10.0;
    let t = std::time::Instant::now();
    run(&mut p, (48_000.0 * secs) as usize);
    let took = t.elapsed().as_secs_f64();
    assert_eq!(p.active_voices(), 16);
    println!(
        "sfz cpu: 16 voices (stereo, cubic, 2-pole filter) for {secs} s of 48 kHz audio took {took:.3} s = {:.2}% of one core",
        100.0 * took / secs
    );
}

#[test]
fn controller_opcodes_set_the_release_and_level_when_a_note_starts() {
    // Salamander's notes take their release from cc72 (0.5 by default) and their level from cc7.
    let text = "<control> set_hdcc72=0.5 set_cc7=127\n<global> ampeg_release_oncc72=2 amplitude_oncc7=100 amplitude_curvecc7=4\n<region> sample=a key=60\n<region> sample=a key=61";
    let mut p = player(text, &[("a", 440.0)], 4.0);
    p.note_on(0, 60, 127);
    let loud = rms(&run(&mut p, 4800));
    p.note_off(0, 60);
    run(&mut p, 24_000);
    assert_eq!(p.active_voices(), 1, "0.5 s after the key went up a 1 s release still sounds");
    run(&mut p, 48_000);
    assert_eq!(p.active_voices(), 0);
    p.midi(0, [0xB0, 7, 64]);
    p.note_on(0, 61, 127);
    let soft = rms(&run(&mut p, 4800));
    assert!(soft < loud * 0.4 && soft > loud * 0.15, "cc7 at half on a square curve is about a quarter: {soft} vs {loud}");
}

#[test]
fn curves_and_velocity_curves_draw_straight_lines_between_points() {
    use super::program::{curve_table, velocity_curve};
    let t = curve_table(&[(63, 0.25)]);
    assert_eq!((t[0], t[63], t[127]), (0.0, 0.25, 1.0));
    assert!((t[95] - (0.25 + 0.75 * 32.0 / 64.0)).abs() < 1e-5);
    let v = [(40, 0.4), (100, 0.9)];
    assert_eq!(velocity_curve(&v, 40), 0.4);
    assert!((velocity_curve(&v, 20) - 0.2).abs() < 1e-5, "from 0 at velocity 0");
    assert!((velocity_curve(&v, 70) - 0.65).abs() < 1e-5);
    assert!((velocity_curve(&v, 127) - 1.0).abs() < 1e-5, "to 1 at 127");
}

#[test]
fn sample_paths_start_from_the_sfz_files_folder() {
    let files = mem(&[("Programs/kit.sfz", "<control> default_path=..\\Samples\\\n<region> sample=kick.wav\n<region> sample=../../../outside.wav")]);
    let p = parse(&files, "Programs/kit.sfz").unwrap();
    let samples: Vec<&str> = p.regions.iter().map(|r| r.sample.as_str()).collect();
    assert_eq!(samples, ["Samples/kick.wav"]);
    assert!(p.warnings.lines().iter().any(|w| w.contains("outside the archive")));
}

#[test]
fn width_narrows_a_stereo_sample() {
    let sine: Vec<f32> = (0..48_000).map(|i| 0.5 * (std::f32::consts::TAU * 440.0 * i as f32 / 48_000.0).sin()).collect();
    let silent = vec![0.0; sine.len()];
    let mut sides = Vec::new();
    for width in [1.0, 0.0] {
        let region = super::program::Region { len: 48_000, lokey: 60, hikey: 60, width, ..Default::default() };
        let mut p = SfzPlayer::new();
        p.prepare(48_000.0, 512, 2);
        assert!(p.load_state(&Program { regions: vec![region], ..Program::default() }.to_bytes()));
        let s: Arc<dyn SampleSource> = Arc::new(SampleBuffer { sample_rate: 48_000.0, channels: vec![sine.clone(), silent.clone()] });
        p.set_sample(Some(s));
        p.note_on(0, 60, 127);
        let mut io = vec![vec![0.0; 4800]; 2];
        p.process(&mut io, 4800);
        sides.push((rms(&io[0]), rms(&io[1])));
    }
    assert!(sides[0].0 > 0.1 && sides[0].1 < 1e-6, "as recorded, the right side is silent: {sides:?}");
    assert!((sides[1].0 - sides[1].1).abs() < 1e-4 && sides[1].1 > 0.05, "width 0 folds it to the middle: {sides:?}");
}
