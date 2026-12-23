//! Wavetable Synth: 16-voice polyphonic. Two oscillators read band-limited wavetables (factory
//! tables, or one captured table per track handed over as the instrument's sample), each a
//! unison stack of up to 16 detuned copies spread in stereo; a sub (one or two octaves down) and
//! noise join them. Drive, a low/high/band-pass filter at 12 or 24 dB, three ADSR envelopes (the
//! first is the amp), two LFOs, four modulation slots (envelopes, LFOs or velocity to table
//! position, pitch, cutoff or level) and portamento.

pub mod builtin;
pub mod capture;
pub mod table;
#[cfg(test)]
mod tests;
mod voice;

use std::sync::Arc;

use super::synth::{AdsrRates, Event, EventKind, EventQueue, MAX_EVENTS};
use crate::params::{Params, choice, lin, log, param_plumbing};
use crate::util::{Rng, Smoother, frames_in, ms_to_samples, note_hz, sane_channels, sane_sr};
use crate::{Category, ParamInfo, Plugin, PluginInfo, SampleSource, Unit, db_to_gain};
use table::{LEVEL_LEN, LEVEL_OFFSET, LEVELS, TableRef};
use voice::{CTRL, Global, Mode, Stack, Voice};

/// Table choices of each oscillator: the factory tables, then the track's captured table.
pub const TABLES: &[&str] = &["Basic Shapes", "Saw to Square to Pulse", "Bright Saws", "Vowel Formants", "Digital Sync", "Pulse Width", "Captured"];
/// Index of "Captured" in [`TABLES`].
pub const CAPTURED: usize = 6;
const SUB_OCTAVES: &[&str] = &["-1 Octave", "-2 Octaves"];
const FILTER_MODES: &[&str] = &["Low-pass", "High-pass", "Band-pass"];
const SLOPES: &[&str] = &["12 dB", "24 dB"];
const LFO_SHAPES: &[&str] = &["Sine", "Triangle", "Saw", "Square", "Random"];
/// Modulation sources. Envelopes and velocity run 0..1, LFOs -1..1.
pub const MOD_SOURCES: &[&str] = &["Off", "Env 2", "Env 3", "LFO 1", "LFO 2", "Velocity"];
/// Modulation targets. At 100%: position moves the whole table, pitch an octave, cutoff six
/// octaves, level doubles (or silences at -100%).
pub const MOD_TARGETS: &[&str] = &["Position", "Osc 1 Position", "Osc 2 Position", "Pitch", "Cutoff", "Level"];

const OSC1: usize = 0;
const OSC2: usize = 5;
const SUB_LEVEL: usize = 10;
const SUB_OCT: usize = 11;
const NOISE: usize = 12;
const UNISON: usize = 13;
const FILTER_MODE: usize = 17;
const SLOPE: usize = 18;
const CUTOFF: usize = 19;
const RESONANCE: usize = 20;
const DRIVE: usize = 21;
const KEY_TRACK: usize = 22;
const ENV: usize = 23;
const LFO: usize = 35;
const MODS: usize = 39;
const GLIDE: usize = 51;
const VELOCITY: usize = 52;
const LEVEL: usize = 53;

static WT_PARAMS: [ParamInfo; 54] = [
    choice("osc1_table", "Osc 1 Table", TABLES, 1),
    lin("osc1_position", "Osc 1 Position", 0.0, 100.0, 0.0, Unit::Percent),
    lin("osc1_semitones", "Osc 1 Pitch", -24.0, 24.0, 0.0, Unit::Semitones),
    lin("osc1_detune", "Osc 1 Fine", -100.0, 100.0, 0.0, Unit::Cents),
    lin("osc1_level", "Osc 1 Level", 0.0, 100.0, 100.0, Unit::Percent),
    choice("osc2_table", "Osc 2 Table", TABLES, 2),
    lin("osc2_position", "Osc 2 Position", 0.0, 100.0, 0.0, Unit::Percent),
    lin("osc2_semitones", "Osc 2 Pitch", -24.0, 24.0, 0.0, Unit::Semitones),
    lin("osc2_detune", "Osc 2 Fine", -100.0, 100.0, 7.0, Unit::Cents),
    lin("osc2_level", "Osc 2 Level", 0.0, 100.0, 0.0, Unit::Percent),
    lin("sub_level", "Sub Level", 0.0, 100.0, 0.0, Unit::Percent),
    choice("sub_octave", "Sub Octave", SUB_OCTAVES, 0),
    lin("noise_level", "Noise Level", 0.0, 100.0, 0.0, Unit::Percent),
    lin("unison_voices", "Unison Voices", 1.0, 16.0, 1.0, Unit::None),
    lin("unison_detune", "Unison Detune", 0.0, 100.0, 25.0, Unit::Cents),
    lin("unison_spread", "Unison Spread", 0.0, 1.0, 0.8, Unit::None),
    lin("unison_blend", "Unison Blend", 0.0, 1.0, 0.5, Unit::None),
    choice("filter_mode", "Filter Mode", FILTER_MODES, 0),
    choice("filter_slope", "Filter Slope", SLOPES, 0),
    log("cutoff", "Cutoff", 20.0, 20000.0, 12000.0, Unit::Hz),
    lin("resonance", "Resonance", 0.0, 100.0, 10.0, Unit::Percent),
    lin("filter_drive", "Filter Drive", 0.0, 24.0, 0.0, Unit::Db),
    lin("filter_key_track", "Filter Key Tracking", 0.0, 100.0, 0.0, Unit::Percent),
    log("amp_attack", "Amp Attack", 0.5, 5000.0, 5.0, Unit::Ms),
    log("amp_decay", "Amp Decay", 1.0, 5000.0, 200.0, Unit::Ms),
    lin("amp_sustain", "Amp Sustain", 0.0, 100.0, 80.0, Unit::Percent),
    log("amp_release", "Amp Release", 1.0, 10000.0, 300.0, Unit::Ms),
    log("env2_attack", "Env 2 Attack", 0.5, 5000.0, 5.0, Unit::Ms),
    log("env2_decay", "Env 2 Decay", 1.0, 5000.0, 300.0, Unit::Ms),
    lin("env2_sustain", "Env 2 Sustain", 0.0, 100.0, 30.0, Unit::Percent),
    log("env2_release", "Env 2 Release", 1.0, 10000.0, 300.0, Unit::Ms),
    log("env3_attack", "Env 3 Attack", 0.5, 5000.0, 500.0, Unit::Ms),
    log("env3_decay", "Env 3 Decay", 1.0, 5000.0, 1000.0, Unit::Ms),
    lin("env3_sustain", "Env 3 Sustain", 0.0, 100.0, 100.0, Unit::Percent),
    log("env3_release", "Env 3 Release", 1.0, 10000.0, 500.0, Unit::Ms),
    choice("lfo1_shape", "LFO 1 Shape", LFO_SHAPES, 0),
    log("lfo1_rate", "LFO 1 Rate", 0.01, 30.0, 2.0, Unit::Hz),
    choice("lfo2_shape", "LFO 2 Shape", LFO_SHAPES, 1),
    log("lfo2_rate", "LFO 2 Rate", 0.01, 30.0, 0.3, Unit::Hz),
    choice("mod1_source", "Mod 1 Source", MOD_SOURCES, 0),
    choice("mod1_target", "Mod 1 Target", MOD_TARGETS, 4),
    lin("mod1_amount", "Mod 1 Amount", -100.0, 100.0, 0.0, Unit::Percent),
    choice("mod2_source", "Mod 2 Source", MOD_SOURCES, 0),
    choice("mod2_target", "Mod 2 Target", MOD_TARGETS, 0),
    lin("mod2_amount", "Mod 2 Amount", -100.0, 100.0, 0.0, Unit::Percent),
    choice("mod3_source", "Mod 3 Source", MOD_SOURCES, 0),
    choice("mod3_target", "Mod 3 Target", MOD_TARGETS, 3),
    lin("mod3_amount", "Mod 3 Amount", -100.0, 100.0, 0.0, Unit::Percent),
    choice("mod4_source", "Mod 4 Source", MOD_SOURCES, 0),
    choice("mod4_target", "Mod 4 Target", MOD_TARGETS, 5),
    lin("mod4_amount", "Mod 4 Amount", -100.0, 100.0, 0.0, Unit::Percent),
    lin("glide", "Portamento", 0.0, 1000.0, 0.0, Unit::Ms),
    lin("velocity", "Velocity Sens", 0.0, 100.0, 70.0, Unit::Percent),
    lin("level", "Level", -48.0, 6.0, -6.0, Unit::Db),
];

pub static WAVETABLE_INFO: PluginInfo = PluginInfo {
    id: "wavetable_synth",
    name: "Wavetable Synth",
    short_name: "WaveTbl",
    category: Category::Instrument,
    params: &WT_PARAMS,
    is_instrument: true,
    audiosuite: false,
};

const VOICES: usize = 16;
/// Pitch bend range, semitones each way.
const BEND_RANGE: f32 = 2.0;
/// Headroom for a sum of voices and unison copies.
const OUT_GAIN: f32 = 0.25;

/// A low-frequency oscillator shared by every voice.
#[derive(Debug, Clone, Copy)]
struct Lfo {
    phase: f32,
    held: f32,
}

impl Lfo {
    fn advance(&mut self, shape: usize, hz: f32, samples: usize, sr: f32, rng: &mut Rng) -> f32 {
        self.phase += hz * samples as f32 / sr;
        if self.phase >= 1.0 {
            self.phase = self.phase.fract();
            self.held = rng.bipolar();
        }
        let p = self.phase;
        match shape {
            1 => 1.0 - 4.0 * (p - 0.5).abs(),
            2 => 2.0 * p - 1.0,
            3 => {
                if p < 0.5 {
                    1.0
                } else {
                    -1.0
                }
            }
            4 => self.held,
            _ => (p * std::f32::consts::TAU).sin(),
        }
    }
}

/// Polyphonic wavetable synthesizer.
pub struct WavetableSynth {
    p: Params,
    sr: f32,
    ch: usize,
    voices: [Voice; VOICES],
    events: EventQueue,
    rates: [AdsrRates; 3],
    g: Global,
    lfo: [Lfo; 2],
    rng: Rng,
    sample: Option<Arc<dyn SampleSource>>,
    last_freq: Option<f32>,
    counter: u64,
    level: Smoother,
    sustain: bool,
}

impl Default for WavetableSynth {
    fn default() -> Self {
        Self::new()
    }
}

fn fresh_voices() -> [Voice; VOICES] {
    let mut voices = [Voice::new(1); VOICES];
    for (i, v) in voices.iter_mut().enumerate() {
        *v = Voice::new(0x9E37_79B9 ^ (i as u32 * 0x85EB_CA6B));
    }
    voices
}

impl WavetableSynth {
    pub fn new() -> Self {
        let mut s = Self {
            p: Params::new(&WT_PARAMS),
            sr: 48_000.0,
            ch: 0,
            voices: fresh_voices(),
            events: EventQueue::new(),
            rates: [AdsrRates::default(); 3],
            g: Global {
                sr: 48_000.0,
                bend: 1.0,
                osc: [(0.0, 1.0, 1.0); 2],
                sub_gain: 0.0,
                sub_div: 2.0,
                noise_gain: 0.0,
                stack: Stack::new(1.0, 0.0, 0.0, 0.0),
                mode: Mode::Low,
                two_stage: false,
                cutoff: 12_000.0,
                k: 2.0,
                key_track: 0.0,
                drive: 1.0,
                glide_coef: 0.0,
                mods: [(0, 0, 0.0); 4],
                lfo: [0.0; 2],
            },
            lfo: [Lfo { phase: 0.0, held: 0.0 }; 2],
            rng: Rng::new(0x5EED),
            sample: None,
            last_freq: None,
            counter: 0,
            level: Smoother::new(0.5),
            sustain: false,
        };
        builtin::warm();
        s.update();
        s
    }

    fn update(&mut self) {
        let sr = self.sr;
        let p = &self.p;
        let v = |i: usize| p.v(i);
        for (e, r) in self.rates.iter_mut().enumerate() {
            let b = ENV + 4 * e;
            *r = AdsrRates::new(v(b), v(b + 1), v(b + 2) / 100.0, v(b + 3), sr);
        }
        let g = &mut self.g;
        g.sr = sr;
        for (o, base) in [OSC1, OSC2].into_iter().enumerate() {
            let ratio = 2f32.powf((v(base + 2) + v(base + 3) / 100.0) / 12.0);
            if let Some(x) = g.osc.get_mut(o) {
                *x = (v(base + 1) / 100.0, ratio, v(base + 4) / 100.0);
            }
        }
        g.sub_gain = v(SUB_LEVEL) / 100.0;
        g.sub_div = if p.choice(SUB_OCT) == 1 { 4.0 } else { 2.0 };
        g.noise_gain = v(NOISE) / 100.0 * 0.5;
        g.stack = Stack::new(v(UNISON), v(UNISON + 1), v(UNISON + 2), v(UNISON + 3));
        g.mode = match p.choice(FILTER_MODE) {
            1 => Mode::High,
            2 => Mode::Band,
            _ => Mode::Low,
        };
        g.two_stage = p.choice(SLOPE) == 1;
        g.cutoff = v(CUTOFF);
        g.k = 2.0 - 1.96 * (v(RESONANCE) / 100.0);
        g.key_track = v(KEY_TRACK) / 100.0;
        g.drive = db_to_gain(v(DRIVE));
        let glide = v(GLIDE);
        g.glide_coef = if glide < 0.5 { 0.0 } else { crate::util::time_coef(glide / 3.0, sr) };
        for (k, m) in g.mods.iter_mut().enumerate() {
            let b = MODS + 3 * k;
            *m = (p.choice(b), p.choice(b + 1), v(b + 2) / 100.0);
        }
        self.level.set(db_to_gain(v(LEVEL)) * OUT_GAIN);
    }

    fn start_note(&mut self, note: u8, vel: u8) {
        if vel == 0 {
            self.stop_note(note);
            return;
        }
        self.counter += 1;
        let freq = note_hz(f32::from(note.min(127)));
        let idx = self
            .voices
            .iter()
            .position(|v| v.active() && v.note == note)
            .or_else(|| self.voices.iter().position(|v| !v.active()))
            .or_else(|| {
                self.voices
                    .iter()
                    .enumerate()
                    .min_by(|(_, a), (_, b)| (a.held, a.env[0].level).partial_cmp(&(b.held, b.env[0].level)).unwrap_or(std::cmp::Ordering::Equal))
                    .map(|(i, _)| i)
            })
            .unwrap_or(0);
        let sens = self.p.v(VELOCITY) / 100.0;
        let glide = self.g.glide_coef > 0.0;
        let start = if glide { self.last_freq.unwrap_or(freq) } else { freq };
        let (counter, copies) = (self.counter, self.g.stack.n);
        if let Some(v) = self.voices.get_mut(idx) {
            let was_active = v.active();
            v.note = note;
            v.vel_raw = f32::from(vel.min(127)) / 127.0;
            v.vel = (1.0 - sens) + sens * v.vel_raw;
            v.target = freq;
            v.freq = if was_active && glide { v.freq } else { start };
            if !was_active {
                v.restart(copies);
            }
            v.gate(true);
            v.age = counter;
            v.held = true;
            v.sustained = false;
        }
        self.last_freq = Some(freq);
    }

    fn stop_note(&mut self, note: u8) {
        let sustain = self.sustain;
        for v in self.voices.iter_mut().filter(|v| v.held && v.note == note) {
            v.held = false;
            if sustain {
                v.sustained = true;
            } else {
                v.gate(false);
            }
        }
    }

    fn set_sustain(&mut self, on: bool) {
        self.sustain = on;
        if !on {
            for v in self.voices.iter_mut().filter(|v| v.sustained) {
                v.sustained = false;
                v.gate(false);
            }
        }
    }

    fn apply(&mut self, kind: EventKind) {
        match kind {
            EventKind::On(n, v) => self.start_note(n, v),
            EventKind::Off(n) => self.stop_note(n),
            EventKind::AllOff => {
                for v in &mut self.voices {
                    v.held = false;
                    v.sustained = false;
                    v.gate(false);
                }
            }
            EventKind::Sustain(on) => self.set_sustain(on),
            EventKind::Bend(ratio) => self.g.bend = ratio,
            EventKind::ResetControllers => {
                self.set_sustain(false);
                self.g.bend = 1.0;
            }
        }
    }

    /// Renders frames `from..to` (at most one control block) into `io`.
    fn render_block(&mut self, io: &mut [Vec<f32>], from: usize, to: usize) {
        let len = to.saturating_sub(from).min(CTRL);
        for (k, l) in self.lfo.iter_mut().enumerate() {
            let b = LFO + 2 * k;
            let v = l.advance(self.p.choice(b), self.p.v(b + 1), len, self.sr, &mut self.rng);
            if let Some(x) = self.g.lfo.get_mut(k) {
                *x = v;
            }
        }
        let captured = self.sample.as_ref().and_then(|s| s.channel(0)).and_then(TableRef::new);
        let pick = |i: usize| if i == CAPTURED { captured } else { builtin::builtin(i) };
        let tables = [pick(self.p.choice(OSC1)), pick(self.p.choice(OSC2))];
        let sine = builtin::builtin(0)
            .map(|t| t.data)
            .and_then(|d| d.get(LEVEL_OFFSET[LEVELS - 1]..LEVEL_OFFSET[LEVELS - 1] + LEVEL_LEN[LEVELS - 1]))
            .unwrap_or_default();
        let mut l = [0.0f32; CTRL];
        let mut r = [0.0f32; CTRL];
        for v in self.voices.iter_mut().filter(|v| v.active()) {
            voice::render(v, &self.g, &self.rates, tables, sine, (&mut l[..len], &mut r[..len]));
        }
        let ch = self.ch.min(io.len());
        for i in 0..len {
            let g = self.level.next();
            let (yl, yr) = (l[i] * g, r[i] * g);
            let n = from + i;
            match io.get_mut(..ch) {
                Some([only]) => {
                    if let Some(x) = only.get_mut(n) {
                        *x = 0.5 * (yl + yr);
                    }
                }
                Some(chans) => {
                    for (c, b) in chans.iter_mut().enumerate() {
                        if let Some(x) = b.get_mut(n) {
                            *x = if c % 2 == 0 { yl } else { yr };
                        }
                    }
                }
                None => {}
            }
        }
    }
}

impl Plugin for WavetableSynth {
    param_plumbing!(WAVETABLE_INFO);

    fn prepare(&mut self, sample_rate: f32, _max_block: usize, channels: usize) {
        self.sr = sane_sr(sample_rate);
        self.ch = sane_channels(channels);
        self.level.set_time(20.0, self.sr);
        self.update();
        self.reset();
    }

    fn reset(&mut self) {
        self.voices = fresh_voices();
        self.events.clear();
        self.last_freq = None;
        self.level.snap();
        self.sustain = false;
        self.g.bend = 1.0;
        self.lfo = [Lfo { phase: 0.0, held: 0.0 }; 2];
    }

    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let ch = self.ch.min(io.len());
        let frames = frames_in(io, frames, ch);
        let mut evs = [Event { offset: 0, kind: EventKind::AllOff }; MAX_EVENTS];
        let count = {
            let sorted = self.events.sorted();
            for (d, s) in evs.iter_mut().zip(sorted) {
                *d = *s;
            }
            sorted.len().min(MAX_EVENTS)
        };
        self.events.clear();
        let mut next = 0;
        let mut n = 0;
        while n < frames {
            while let Some(e) = evs.get(next).filter(|e| next < count && e.offset <= n) {
                let kind = e.kind;
                self.apply(kind);
                next += 1;
            }
            let mut end = (n + CTRL).min(frames);
            if let Some(e) = evs.get(next).filter(|_| next < count) {
                end = end.min(e.offset.max(n + 1));
            }
            self.render_block(io, n, end);
            n = end;
        }
        // Events past the block (or for an empty one) take effect now.
        for e in evs.iter().take(count).skip(next) {
            self.apply(e.kind);
        }
    }

    fn tail_samples(&self) -> usize {
        ms_to_samples(self.p.v(ENV + 3), self.sr) as usize
    }

    fn note_on(&mut self, offset: usize, note: u8, velocity: u8) {
        self.events.push(offset, EventKind::On(note, velocity));
    }

    fn note_off(&mut self, offset: usize, note: u8) {
        self.events.push(offset, EventKind::Off(note));
    }

    fn midi(&mut self, offset: usize, msg: [u8; 3]) {
        let [status, d1, d2] = msg;
        let kind = match (status & 0xF0, d1) {
            (0xB0, 64) => EventKind::Sustain(d2 >= 64),
            (0xB0, 120 | 123) => EventKind::AllOff,
            (0xB0, 121) => EventKind::ResetControllers,
            (0xE0, _) => {
                let v = (i32::from(d2 & 0x7F) << 7 | i32::from(d1 & 0x7F)) - 8192;
                EventKind::Bend(2f32.powf(v as f32 / 8192.0 * BEND_RANGE / 12.0))
            }
            _ => return,
        };
        self.events.push(offset, kind);
    }

    fn all_notes_off(&mut self) {
        self.events.push(0, EventKind::AllOff);
    }

    fn set_sample(&mut self, sample: Option<Arc<dyn SampleSource>>) -> bool {
        self.sample = sample;
        true
    }
}
