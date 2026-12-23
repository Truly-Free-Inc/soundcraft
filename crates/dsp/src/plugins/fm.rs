//! FM Synth: 16-voice polyphonic phase-modulation synthesizer. Six sine operators per voice, each
//! a ratio of the note (or a fixed frequency) with its own envelope, level and velocity
//! sensitivity, routed by one of 32 algorithms with self-feedback on one operator. A global LFO
//! modulates pitch, amplitude, modulation depth and the filter cutoff; a state-variable filter
//! (low-, high- or band-pass) follows the voices. Unison stacks up to four detuned, panned copies
//! of every voice; glide slides between notes, and mono mode plays legato.
//!
//! High modulation indexes put energy far above the audio band, so the operators run at 2x or 4x
//! the host rate and a half-band decimator removes it before it can fold back.

mod algorithms;
mod halfband;
mod params;
mod presets;
mod voice;

pub use algorithms::{ALGORITHM_COUNT, algorithm_diagram};
pub(crate) use presets::PRESETS;

use super::synth::{Event, EventKind, EventQueue, MAX_EVENTS};
use crate::params::{Params, param_plumbing};
use crate::util::{Smoother, frames_in, ms_to_samples, note_hz, sane_channels, sane_sr};
use crate::{Category, Plugin, PluginInfo, db_to_gain};
use algorithms::ALGORITHMS;
use halfband::Halfband;
use params::{
    ALGORITHM, ATTACK, COARSE, CUTOFF, DECAY, DELAY, DETUNE, FEEDBACK, FILTER_TYPE, FINE, FIXED, FM_PARAMS, FREQ, GLIDE, HOLD, LEVEL, LFO_AMP,
    LFO_DELAY, LFO_FILTER, LFO_INDEX, LFO_PITCH, LFO_RATE, LFO_WAVE, MAX_INDEX, MONO, OP_LEVEL, OPS, OVERSAMPLING, RELEASE, RESONANCE, SUSTAIN,
    UNISON, UNISON_DETUNE, UNISON_SPREAD, VELOCITY, op_base,
};
use voice::{EnvRates, Frame, MAX_OVERSAMPLE, MAX_UNISON, SineTable, Voice};

pub static FM_INFO: PluginInfo = PluginInfo {
    id: "fm_synth",
    name: "FM Synth",
    short_name: "FM Synth",
    category: Category::Instrument,
    params: &FM_PARAMS,
    is_instrument: true,
    audiosuite: false,
};

const VOICES: usize = 16;
const BEND_RANGE: f32 = 2.0;
/// Output headroom: a few full-level notes stay below full scale.
const HEADROOM: f32 = 0.3;
/// Feedback at 100%, in turns of phase per unit of the operator's own output.
const MAX_FEEDBACK: f32 = 0.3;
/// Highest oversampled rate worth running; above it, the factor drops.
const MAX_INTERNAL_SR: f32 = 200_000.0;

/// Per-operator and unison settings derived from the parameters.
#[derive(Debug, Clone, Copy)]
struct Voicing {
    scale: [f32; OPS],
    velocity_sens: [f32; OPS],
    ratio: [f32; OPS],
    fixed: [bool; OPS],
    unison: usize,
    unison_ratio: [f32; MAX_UNISON],
    pan: [[f32; 2]; MAX_UNISON],
}

impl Default for Voicing {
    fn default() -> Self {
        Self {
            scale: [0.0; OPS],
            velocity_sens: [0.0; OPS],
            ratio: [1.0; OPS],
            fixed: [false; OPS],
            unison: 1,
            unison_ratio: [1.0; MAX_UNISON],
            pan: [[1.0; 2]; MAX_UNISON],
        }
    }
}

/// Polyphonic FM synthesizer.
pub struct FmSynth {
    p: Params,
    sr: f32,
    ch: usize,
    table: &'static SineTable,
    voices: [Voice; VOICES],
    events: EventQueue,
    rates: [EnvRates; OPS],
    oversample: usize,
    halfband: [f32; 63],
    decimators: [[Halfband; 2]; 2],
    held: [u8; VOICES],
    held_len: usize,
    last_freq: Option<f32>,
    glide_coef: f32,
    sustain: bool,
    bend: f32,
    lfo_phase: f32,
    lfo_value: f32,
    lfo_rng: u32,
    lfo_fade: f32,
    lfo_fade_inc: f32,
    filter: [[f32; 2]; 2],
    voicing: Voicing,
    level: Smoother,
    cutoff: Smoother,
}

impl Default for FmSynth {
    fn default() -> Self {
        Self::new()
    }
}

impl FmSynth {
    pub fn new() -> Self {
        let mut s = Self {
            p: Params::new(&FM_PARAMS),
            sr: 48_000.0,
            ch: 0,
            table: voice::sine_table(),
            voices: [Voice::new(); VOICES],
            events: EventQueue::new(),
            rates: [EnvRates::default(); OPS],
            oversample: 2,
            halfband: halfband::coefficients(),
            decimators: [[Halfband::new(); 2]; 2],
            held: [0; VOICES],
            held_len: 0,
            last_freq: None,
            glide_coef: 0.0,
            sustain: false,
            bend: 1.0,
            lfo_phase: 0.0,
            lfo_value: 0.0,
            lfo_rng: 0x2545_F491,
            lfo_fade: 1.0,
            lfo_fade_inc: 1.0,
            filter: [[0.0; 2]; 2],
            voicing: Voicing::default(),
            level: Smoother::new(0.5),
            cutoff: Smoother::new(8000.0),
        };
        s.update();
        s
    }

    fn op(&self, op: usize, k: usize) -> f32 {
        self.p.v(op_base(op) + k)
    }

    fn update(&mut self) {
        let sr = self.sr;
        for op in 0..OPS {
            let ms = [self.op(op, DELAY), self.op(op, ATTACK), self.op(op, HOLD), self.op(op, DECAY)];
            let r = EnvRates::new(ms, self.op(op, SUSTAIN) / 100.0, self.op(op, RELEASE), sr);
            if let Some(slot) = self.rates.get_mut(op) {
                *slot = r;
            }
        }
        let factor = [1, 2, 4].get(self.p.choice(OVERSAMPLING)).copied().unwrap_or(2);
        let mut os = factor;
        while os > 1 && sr * os as f32 > MAX_INTERNAL_SR {
            os /= 2;
        }
        if os != self.oversample {
            self.oversample = os;
            self.decimators = [[Halfband::new(); 2]; 2];
        }
        let glide = self.p.v(GLIDE);
        self.glide_coef = if glide < 0.5 { 0.0 } else { crate::util::time_coef(glide / 3.0, sr) };
        self.lfo_fade_inc = 1.0 / ms_to_samples(self.p.v(LFO_DELAY), sr).max(1.0);
        self.level.set(db_to_gain(self.p.v(LEVEL)));
        self.cutoff.set(self.p.v(CUTOFF));
        self.update_voicing();
    }

    fn algorithm(&self) -> &'static algorithms::Algorithm {
        ALGORITHMS.get(self.p.choice(ALGORITHM)).unwrap_or(&ALGORITHMS[0])
    }

    fn carriers(&self) -> u8 {
        self.algorithm().carriers
    }

    fn hold(&mut self, note: u8) {
        self.release_held(note);
        if self.held_len == VOICES {
            self.held.copy_within(1.., 0);
            self.held_len -= 1;
        }
        if let Some(slot) = self.held.get_mut(self.held_len) {
            *slot = note;
            self.held_len += 1;
        }
    }

    fn release_held(&mut self, note: u8) {
        if let Some(i) = self.held.iter().take(self.held_len).position(|n| *n == note) {
            self.held.copy_within(i + 1..self.held_len, i);
            self.held_len -= 1;
        }
    }

    fn start_note(&mut self, note: u8, vel: u8) {
        if vel == 0 {
            self.stop_note(note);
            return;
        }
        let carriers = self.carriers();
        if !self.voices.iter().any(|v| v.held || v.sustained) {
            self.lfo_phase = 0.0;
            self.lfo_fade = if self.p.v(LFO_DELAY) > 0.0 { 0.0 } else { 1.0 };
        }
        let mono = self.p.on(MONO);
        let legato = mono && self.held_len > 0;
        self.hold(note);
        let freq = note_hz(f32::from(note.min(127)));
        let idx = if mono {
            0
        } else {
            self.voices
                .iter()
                .position(|v| v.active(carriers) && v.note == note)
                .or_else(|| self.voices.iter().position(|v| !v.active(carriers)))
                .or_else(|| {
                    self.voices
                        .iter()
                        .enumerate()
                        .min_by(|(_, a), (_, b)| {
                            (a.held, a.loudness(carriers)).partial_cmp(&(b.held, b.loudness(carriers))).unwrap_or(std::cmp::Ordering::Equal)
                        })
                        .map(|(i, _)| i)
                })
                .unwrap_or(0)
        };
        let glide = self.glide_coef > 0.0;
        let from = if glide { self.last_freq.unwrap_or(freq) } else { freq };
        let rates = self.rates;
        if let Some(v) = self.voices.get_mut(idx) {
            let was_active = v.active(carriers);
            v.note = note;
            v.target = freq;
            if !(was_active && glide) {
                v.freq = from;
            }
            if !legato || !was_active {
                v.vel = f32::from(vel.min(127)) / 127.0;
                v.trigger(&rates, !was_active);
            }
            v.held = true;
            v.sustained = false;
        }
        self.last_freq = Some(freq);
    }

    fn stop_note(&mut self, note: u8) {
        self.release_held(note);
        if self.p.on(MONO) {
            let back = self.held.get(self.held_len.wrapping_sub(1)).copied().filter(|_| self.held_len > 0);
            let glide = self.glide_coef > 0.0;
            if let (Some(v), Some(prev)) = (self.voices.first_mut(), back) {
                if v.held && v.note == note {
                    v.note = prev;
                    v.target = note_hz(f32::from(prev));
                    if !glide {
                        v.freq = v.target;
                    }
                    self.last_freq = Some(v.target);
                }
                return;
            }
        }
        let sustain = self.sustain;
        for v in self.voices.iter_mut().filter(|v| v.held && v.note == note) {
            v.held = false;
            if sustain {
                v.sustained = true;
            } else {
                v.release();
            }
        }
    }

    fn set_sustain(&mut self, on: bool) {
        self.sustain = on;
        if !on {
            for v in self.voices.iter_mut().filter(|v| v.sustained) {
                v.sustained = false;
                v.release();
            }
        }
    }

    fn apply(&mut self, kind: EventKind) {
        match kind {
            EventKind::On(n, v) => self.start_note(n, v),
            EventKind::Off(n) => self.stop_note(n),
            EventKind::AllOff => {
                self.held_len = 0;
                for v in &mut self.voices {
                    v.held = false;
                    v.sustained = false;
                    v.release();
                }
            }
            EventKind::Sustain(on) => self.set_sustain(on),
            EventKind::Bend(ratio) => self.bend = ratio,
            EventKind::ResetControllers => {
                self.set_sustain(false);
                self.bend = 1.0;
            }
        }
    }

    /// Advances the LFO one sample; returns its value in -1..1, faded in after a note starts.
    fn lfo(&mut self) -> f32 {
        let inc = (self.p.v(LFO_RATE) / self.sr).clamp(0.0, 0.5);
        self.lfo_phase += inc;
        let wrapped = self.lfo_phase >= 1.0;
        if wrapped {
            self.lfo_phase -= 1.0;
        }
        let ph = self.lfo_phase;
        self.lfo_value = match self.p.choice(LFO_WAVE) {
            1 => 1.0 - 4.0 * (ph - 0.5).abs(),
            2 => 1.0 - 2.0 * ph,
            3 => {
                if ph < 0.5 {
                    1.0
                } else {
                    -1.0
                }
            }
            4 => {
                if wrapped {
                    self.lfo_rng ^= self.lfo_rng << 13;
                    self.lfo_rng ^= self.lfo_rng >> 17;
                    self.lfo_rng ^= self.lfo_rng << 5;
                    self.lfo_rng as f32 / u32::MAX as f32 * 2.0 - 1.0
                } else {
                    self.lfo_value
                }
            }
            _ => (std::f32::consts::TAU * ph).sin(),
        };
        self.lfo_fade = (self.lfo_fade + self.lfo_fade_inc).min(1.0);
        self.lfo_value * self.lfo_fade
    }

    /// Recomputes what the voices read every sample from the parameters (not the LFO).
    fn update_voicing(&mut self) {
        let alg = self.algorithm();
        let carriers = alg.carriers.count_ones().max(1) as f32;
        let mut v = Voicing { unison: self.p.choice(UNISON) + 1, ..Voicing::default() };
        for op in 0..OPS {
            let g = params::level_gain(self.op(op, OP_LEVEL));
            let detune = 2f32.powf(self.op(op, DETUNE) / 1200.0);
            let is_fixed = self.p.on(op_base(op) + FIXED);
            let coarse = self.op(op, COARSE).round();
            let coarse = if coarse < 0.5 { 0.5 } else { coarse };
            let r = if is_fixed { self.op(op, FREQ) } else { coarse * (1.0 + self.op(op, FINE) / 100.0) };
            let (Some(s), Some(vs), Some(rt), Some(fx)) =
                (v.scale.get_mut(op), v.velocity_sens.get_mut(op), v.ratio.get_mut(op), v.fixed.get_mut(op))
            else {
                continue;
            };
            *s = if alg.carriers & (1 << op) != 0 { g / carriers } else { g * MAX_INDEX / std::f32::consts::TAU };
            *vs = self.op(op, VELOCITY) / 100.0;
            *rt = r * detune;
            *fx = is_fixed;
        }
        let norm = 1.0 / (v.unison as f32).sqrt();
        for u in 0..v.unison.min(MAX_UNISON) {
            let x = if v.unison > 1 { 2.0 * u as f32 / (v.unison - 1) as f32 - 1.0 } else { 0.0 };
            let theta = (x * self.p.v(UNISON_SPREAD) / 100.0 + 1.0) * std::f32::consts::FRAC_PI_4;
            if let (Some(r), Some(g)) = (v.unison_ratio.get_mut(u), v.pan.get_mut(u)) {
                *r = 2f32.powf(x * self.p.v(UNISON_DETUNE) / 1200.0);
                *g = [theta.cos() * std::f32::consts::SQRT_2 * norm, theta.sin() * std::f32::consts::SQRT_2 * norm];
            }
        }
        self.voicing = v;
    }

    /// One output frame (left, right).
    fn render_frame(&mut self) -> [f32; 2] {
        let lfo = self.lfo();
        let dip = |depth: f32| 1.0 - depth / 100.0 * (0.5 - 0.5 * lfo);
        let alg = self.algorithm();
        let index_dip = dip(self.p.v(LFO_INDEX));
        let v = &self.voicing;
        let mut scale = v.scale;
        for (op, s) in scale.iter_mut().enumerate() {
            if alg.carriers & (1 << op) == 0 {
                *s *= index_dip;
            }
        }
        let internal = self.sr * self.oversample as f32;
        let frame = Frame {
            table: self.table,
            alg,
            rates: &self.rates,
            scale,
            velocity_sens: v.velocity_sens,
            ratio: v.ratio,
            fixed: v.fixed,
            feedback: self.p.v(FEEDBACK) / 100.0 * MAX_FEEDBACK * 0.5,
            inc_per_hz: 4_294_967_296.0 / internal,
            max_hz: internal * 0.45,
            pitch: self.bend * 2f32.powf(lfo * self.p.v(LFO_PITCH) / 1200.0),
            unison: v.unison,
            unison_ratio: v.unison_ratio,
            pan: v.pan,
            oversample: self.oversample,
        };
        let mut acc = [[0.0f32; 2]; MAX_OVERSAMPLE];
        let glide = self.glide_coef;
        for v in &mut self.voices {
            if !v.active(alg.carriers) {
                continue;
            }
            v.freq = if glide > 0.0 { v.target + (v.freq - v.target) * glide } else { v.target };
            v.render(&frame, &mut acc);
        }
        let amp = dip(self.p.v(LFO_AMP)) * HEADROOM;
        let [l, r] = self.decimate(&acc);
        self.filter_frame([l * amp, r * amp], lfo)
    }

    fn decimate(&mut self, acc: &[[f32; 2]; MAX_OVERSAMPLE]) -> [f32; 2] {
        let mut out = [0.0f32; 2];
        let h = &self.halfband;
        for (c, o) in out.iter_mut().enumerate() {
            let s = |i: usize| acc.get(i).and_then(|f| f.get(c)).copied().unwrap_or(0.0);
            let [first, second] = &mut self.decimators;
            let (Some(d1), Some(d2)) = (first.get_mut(c), second.get_mut(c)) else { continue };
            *o = match self.oversample {
                4 => {
                    let a = d1.decimate(h, s(0), s(1));
                    let b = d1.decimate(h, s(2), s(3));
                    d2.decimate(h, a, b)
                }
                2 => d1.decimate(h, s(0), s(1)),
                _ => s(0),
            };
        }
        out
    }

    /// The global state-variable filter (topology-preserving transform), per channel.
    fn filter_frame(&mut self, x: [f32; 2], lfo: f32) -> [f32; 2] {
        let kind = self.p.choice(FILTER_TYPE);
        let cutoff = self.cutoff.next();
        if kind == 0 {
            return x;
        }
        let fc = (cutoff * 2f32.powf(lfo * self.p.v(LFO_FILTER) / 100.0 * 4.0)).clamp(20.0, self.sr * 0.45);
        let g = (std::f32::consts::PI * fc / self.sr).tan();
        let k = 2.0 - 1.95 * self.p.v(RESONANCE) / 100.0;
        let a1 = 1.0 / (1.0 + g * (g + k));
        let mut y = [0.0f32; 2];
        for ((s, out), input) in self.filter.iter_mut().zip(&mut y).zip(x) {
            let v3 = input - s[1];
            let v1 = a1 * s[0] + g * a1 * v3;
            let v2 = s[1] + g * v1;
            s[0] = crate::util::flush(2.0 * v1 - s[0]);
            s[1] = crate::util::flush(2.0 * v2 - s[1]);
            *out = match kind {
                1 => v2,
                2 => input - k * v1 - v2,
                _ => v1,
            };
            if !out.is_finite() {
                *s = [0.0; 2];
                *out = 0.0;
            }
        }
        y
    }
}

impl Plugin for FmSynth {
    param_plumbing!(FM_INFO);

    fn prepare(&mut self, sample_rate: f32, _max_block: usize, channels: usize) {
        self.sr = sane_sr(sample_rate);
        self.ch = sane_channels(channels);
        self.level.set_time(20.0, self.sr);
        self.cutoff.set_time(20.0, self.sr);
        self.update();
        self.reset();
    }

    fn reset(&mut self) {
        self.voices = [Voice::new(); VOICES];
        self.events.clear();
        self.held_len = 0;
        self.last_freq = None;
        self.sustain = false;
        self.bend = 1.0;
        self.lfo_phase = 0.0;
        self.lfo_fade = 1.0;
        self.decimators = [[Halfband::new(); 2]; 2];
        self.filter = [[0.0; 2]; 2];
        self.level.snap();
        self.cutoff.snap();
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
        for n in 0..frames {
            while let Some(e) = evs.get(next).filter(|_| next < count) {
                if e.offset > n && n + 1 < frames {
                    break;
                }
                let kind = e.kind;
                self.apply(kind);
                next += 1;
            }
            let [l, r] = self.render_frame();
            let gain = self.level.next();
            for (c, b) in io.iter_mut().take(ch).enumerate() {
                if let Some(x) = b.get_mut(n) {
                    *x = gain
                        * match (ch, c) {
                            (1, _) => 0.5 * (l + r),
                            (_, 1) => r,
                            _ => l,
                        };
                }
            }
        }
        for e in evs.iter().take(count).skip(next) {
            self.apply(e.kind);
        }
    }

    fn tail_samples(&self) -> usize {
        let longest = (0..OPS).map(|op| self.op(op, RELEASE)).fold(0.0, f32::max);
        ms_to_samples(longest, self.sr) as usize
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
}

#[cfg(test)]
mod tests;
