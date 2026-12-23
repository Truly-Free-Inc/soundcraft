//! Realtime cost of the wavetable synth: 3 tracks each holding an 8-note chord, every note a
//! stack of 9 unison copies of both oscillators (432 table readers), 48 kHz stereo, 128-frame
//! blocks (the web build's audio worklet size). `cargo run --release -p soundcraft-dsp --example
//! wavetable_load`. For the WebAssembly cost, copy it as `main.rs` of a crate outside the workspace
//! that depends only on `soundcraft-dsp` (the dsp dev-dependencies do not build for WASI), build it
//! for `wasm32-wasip1` and run it in wasmtime.
use std::time::Instant;

fn main() {
    let (sr, block, secs) = (48_000.0f32, 128usize, 10usize);
    let chord = [48u8, 55, 60, 64, 67, 71, 74, 79];
    let t = Instant::now();
    soundcraft_dsp::plugins::wavetable::builtin::warm();
    println!("factory tables built in {:.1} ms", t.elapsed().as_secs_f64() * 1000.0);
    for (voices, osc2) in [(1.0f32, 0.0f32), (9.0, 0.0), (9.0, 50.0)] {
        let mut synths: Vec<_> = (0..3)
            .map(|i| {
                let mut s = soundcraft_dsp::create("wavetable_synth").expect("built-in synth");
                s.prepare(sr, block, 2);
                for (k, v) in [
                    ("osc1_table", 2.0),
                    ("osc1_position", 40.0 + 20.0 * i as f32),
                    ("osc2_level", osc2),
                    ("unison_voices", voices),
                    ("unison_detune", 30.0),
                    ("unison_spread", 1.0),
                    ("filter_slope", 1.0),
                    ("mod1_source", 3.0),
                    ("mod1_target", 0.0),
                    ("mod1_amount", 30.0),
                    ("amp_sustain", 100.0),
                ] {
                    s.set_param(k, v);
                }
                for n in chord {
                    s.note_on(0, n, 100);
                }
                s
            })
            .collect();
        let mut io = vec![vec![0.0f32; block]; 2];
        let blocks = secs * sr as usize / block;
        let mut worst = 0.0f64;
        let t0 = Instant::now();
        for _ in 0..blocks {
            let b0 = Instant::now();
            for s in &mut synths {
                s.process(&mut io, block);
            }
            worst = worst.max(b0.elapsed().as_secs_f64());
        }
        let el = t0.elapsed().as_secs_f64();
        let budget = block as f64 / f64::from(sr);
        println!(
            "unison {voices:>2}, osc 2 {}: 3 tracks x 8 notes, {:.1}% of one core on average, worst block {:.1}% of its {:.2} ms budget",
            if osc2 > 0.0 { "on " } else { "off" },
            el / secs as f64 * 100.0,
            worst / budget * 100.0,
            budget * 1000.0
        );
    }
}
