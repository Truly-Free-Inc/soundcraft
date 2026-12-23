//! What the `soundfont` instrument costs: peak memory to load a SoundFont of a given size, and
//! render time for a 16-voice chord. `cargo run --release -p soundcraft-dsp --example
//! soundfont_cost -- [megabytes]` (default 150). Memory is read from `/proc/self/status`, so on
//! Linux only; the browser holds the same buffers (the file and its 16-bit samples).

use std::time::Instant;

use soundcraft_dsp::Plugin;
use soundcraft_dsp::plugins::soundfont::{SoundFontPlayer, fixture, store};

fn mib(field: &str) -> String {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let kb = status.lines().find(|l| l.starts_with(field)).and_then(|l| l.split_whitespace().nth(1)).and_then(|v| v.parse::<u64>().ok());
    kb.map_or_else(|| "n/a".to_string(), |kb| format!("{} MiB", kb / 1024))
}

/// Seconds to render `secs` of a chord of `notes` (each held), 512-frame blocks at 48 kHz.
fn chord_cost(key: u32, notes: &[u8], reverb: f32, secs: usize) -> f64 {
    let mut p = SoundFontPlayer::new();
    p.prepare(48_000.0, 512, 2);
    p.set_param("font", key as f32);
    p.set_param("reverb", reverb);
    p.set_param("chorus", reverb);
    for n in notes {
        p.note_on(0, *n, 100);
    }
    let mut io = vec![vec![0.0f32; 512]; 2];
    p.process(&mut io, 512);
    let blocks = secs * 48_000 / 512;
    let t = Instant::now();
    let mut peak = 0.0f32;
    for _ in 0..blocks {
        p.process(&mut io, 512);
        peak = io[0].iter().fold(peak, |m, v| m.max(v.abs()));
    }
    let spent = t.elapsed().as_secs_f64();
    assert!(peak > 0.0, "the chord sounds");
    spent
}

fn main() {
    let mb: usize = std::env::args().nth(1).and_then(|a| a.parse().ok()).unwrap_or(150);
    println!("start: VmRSS {} VmHWM {}", mib("VmRSS"), mib("VmHWM"));
    let bytes = fixture::sized(mb << 20);
    let size = bytes.len();
    println!("generated a {} MiB SoundFont: VmRSS {} VmHWM {}", size >> 20, mib("VmRSS"), mib("VmHWM"));
    let t = Instant::now();
    let (key, font) = store::add("large.sf2", bytes).expect("loads");
    println!(
        "loaded in {:.2} s ({} MiB of samples kept parsed, {} MiB file kept for saving): VmRSS {} VmHWM {}",
        t.elapsed().as_secs_f64(),
        font.sample_bytes() >> 20,
        font.bytes.len() >> 20,
        mib("VmRSS"),
        mib("VmHWM")
    );
    let chord: Vec<u8> = (0..16).map(|i| 36 + i * 3).collect();
    let secs = 10;
    let dry = chord_cost(key, &chord, 0.0, secs);
    let wet = chord_cost(key, &chord, 40.0, secs);
    println!(
        "16-voice chord, {secs} s of audio at 48 kHz: {dry:.3} s dry ({:.1}% of one core), {wet:.3} s with reverb and chorus ({:.1}%)",
        dry * 100.0 / secs as f64,
        wet * 100.0 / secs as f64
    );
    let tiny = store::add("tiny.sf2", fixture::tiny()).expect("loads").0;
    let small = chord_cost(tiny, &chord, 40.0, secs);
    println!("same chord on the tiny font with reverb and chorus: {small:.3} s ({:.1}%)", small * 100.0 / secs as f64);
    println!("end: VmRSS {} VmHWM {}", mib("VmRSS"), mib("VmHWM"));
}
