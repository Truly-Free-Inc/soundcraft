//! Realtime cost of a stacked-saw arrangement: 3 pads and 2 leads, each holding an 8-note chord
//! with 9 unison copies per note (360 stacks of two oscillators), 48 kHz stereo, 512-frame
//! blocks. `cargo run --release -p soundcraft-dsp --example unison_load`; also builds for
//! `wasm32-wasip1` to measure the WebAssembly cost.
use std::time::Instant;

fn main() {
    let (sr, block, secs) = (48_000.0f32, 512usize, 10usize);
    let chord = [48u8, 55, 60, 64, 67, 71, 74, 79];
    for voices in [1.0f32, 9.0] {
        let mut synths: Vec<_> = (0..5)
            .map(|i| {
                let mut s = soundcraft_dsp::create("subtractive_synth").expect("built-in synth");
                s.prepare(sr, block, 2);
                s.set_param("unison_voices", voices);
                s.set_param("unison_detune", if i < 3 { 20.0 } else { 35.0 });
                s.set_param("unison_spread", 1.0);
                s.set_param("amp_sustain", 100.0);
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
            "unison {voices:>2}: 5 synths x 8 notes, {:.1}% of one core on average, worst block {:.1}% of its {:.1} ms budget",
            el / secs as f64 * 100.0,
            worst / budget * 100.0,
            budget * 1000.0
        );
    }
}
