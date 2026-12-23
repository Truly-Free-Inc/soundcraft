//! One FM voice: six phase-modulated sine operators, each with its own delay-attack-hold-decay-
//! sustain-release envelope, run up to four times over for unison.

use std::sync::OnceLock;

use super::algorithms::Algorithm;
use super::params::OPS;
use crate::util::ms_to_samples;

pub(crate) const MAX_UNISON: usize = 4;
pub(crate) const MAX_OVERSAMPLE: usize = 4;
const SILENT: f32 = 1.0e-5;

const TABLE_BITS: u32 = 12;
const TABLE_LEN: usize = 1 << TABLE_BITS;
const FRAC_BITS: u32 = 32 - TABLE_BITS;
const FRAC_SCALE: f32 = 1.0 / (1u32 << FRAC_BITS) as f32;

/// One cycle of a sine, with a guard point for interpolation; phases are u32 fractions of a turn.
pub(crate) struct SineTable(Box<[f32]>);

impl SineTable {
    #[inline]
    pub(crate) fn at(&self, phase: u32) -> f32 {
        let i = (phase >> FRAC_BITS) as usize;
        let frac = (phase & ((1 << FRAC_BITS) - 1)) as f32 * FRAC_SCALE;
        let a = self.0.get(i).copied().unwrap_or(0.0);
        let b = self.0.get(i + 1).copied().unwrap_or(0.0);
        a + (b - a) * frac
    }
}

/// The shared table, built on first use (from a plugin's constructor, not the audio thread).
pub(crate) fn sine_table() -> &'static SineTable {
    static TABLE: OnceLock<SineTable> = OnceLock::new();
    TABLE.get_or_init(|| SineTable((0..=TABLE_LEN).map(|i| (std::f64::consts::TAU * i as f64 / TABLE_LEN as f64).sin() as f32).collect()))
}

/// Cycles to a u32 phase offset (wrapping, so any number of whole turns drops out).
#[inline]
fn turns(x: f32) -> u32 {
    ((x * 4_294_967_296.0) as i64) as u32
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Stage {
    Idle,
    Delay,
    Attack,
    Hold,
    Decay,
    Sustain,
    Release,
}

/// An operator envelope's per-sample rates. Decay and release times run to -60 dB.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct EnvRates {
    delay: u32,
    attack: f32,
    hold: u32,
    decay: f32,
    sustain: f32,
    release: f32,
}

impl EnvRates {
    pub(crate) fn new(ms: [f32; 4], sustain: f32, release_ms: f32, sr: f32) -> Self {
        let [delay, attack, hold, decay] = ms;
        let exp60 = |ms: f32| (0.001f32.ln() / ms_to_samples(ms, sr).max(1.0)).exp();
        Self {
            delay: ms_to_samples(delay, sr) as u32,
            attack: 1.0 / ms_to_samples(attack, sr).max(1.0),
            hold: ms_to_samples(hold, sr) as u32,
            decay: exp60(decay),
            sustain: sustain.clamp(0.0, 1.0),
            release: exp60(release_ms),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Env {
    pub(crate) stage: Stage,
    level: f32,
    count: u32,
}

impl Env {
    const fn new() -> Self {
        Self { stage: Stage::Idle, level: 0.0, count: 0 }
    }

    /// Starts (or restarts, from the current level) the envelope.
    fn gate_on(&mut self, r: &EnvRates) {
        self.count = 0;
        self.stage = if r.delay > 0 { Stage::Delay } else { Stage::Attack };
    }

    fn gate_off(&mut self) {
        if self.stage != Stage::Idle {
            self.stage = Stage::Release;
        }
    }

    #[inline]
    fn next(&mut self, r: &EnvRates) -> f32 {
        match self.stage {
            Stage::Idle => self.level = 0.0,
            Stage::Delay => {
                self.count += 1;
                if self.count >= r.delay {
                    self.stage = Stage::Attack;
                }
            }
            Stage::Attack => {
                self.level += r.attack;
                if self.level >= 1.0 {
                    self.level = 1.0;
                    self.count = 0;
                    self.stage = if r.hold > 0 { Stage::Hold } else { Stage::Decay };
                }
            }
            Stage::Hold => {
                self.count += 1;
                if self.count >= r.hold {
                    self.stage = Stage::Decay;
                }
            }
            Stage::Decay => {
                self.level = r.sustain + (self.level - r.sustain) * r.decay;
                if (self.level - r.sustain).abs() < 1e-4 {
                    self.level = r.sustain;
                    self.stage = if r.sustain < SILENT { Stage::Idle } else { Stage::Sustain };
                }
            }
            Stage::Sustain => self.level = r.sustain,
            Stage::Release => {
                self.level *= r.release;
                if self.level < SILENT {
                    self.level = 0.0;
                    self.stage = Stage::Idle;
                }
            }
        }
        self.level
    }
}

/// What every voice shares for one output sample.
pub(crate) struct Frame<'a> {
    pub(crate) table: &'a SineTable,
    pub(crate) alg: &'a Algorithm,
    pub(crate) rates: &'a [EnvRates; OPS],
    /// Operator level gain (carriers), or modulation index in turns per unit (modulators).
    pub(crate) scale: [f32; OPS],
    pub(crate) velocity_sens: [f32; OPS],
    /// Operator frequency in Hz: a ratio of the note (`fixed` false) or a fixed frequency.
    pub(crate) ratio: [f32; OPS],
    pub(crate) fixed: [bool; OPS],
    /// Feedback in turns per unit of the feedback operator's last two sine values, summed.
    pub(crate) feedback: f32,
    /// Phase increment per Hz at the oversampled rate, in u32 turns.
    pub(crate) inc_per_hz: f32,
    pub(crate) max_hz: f32,
    pub(crate) pitch: f32,
    pub(crate) unison: usize,
    pub(crate) unison_ratio: [f32; MAX_UNISON],
    pub(crate) pan: [[f32; 2]; MAX_UNISON],
    pub(crate) oversample: usize,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Voice {
    pub(crate) note: u8,
    pub(crate) vel: f32,
    pub(crate) freq: f32,
    pub(crate) target: f32,
    pub(crate) held: bool,
    pub(crate) sustained: bool,
    env: [Env; OPS],
    phase: [[u32; OPS]; MAX_UNISON],
    fb: [[f32; 2]; MAX_UNISON],
}

impl Voice {
    pub(crate) const fn new() -> Self {
        Self {
            note: 0,
            vel: 1.0,
            freq: 440.0,
            target: 440.0,
            held: false,
            sustained: false,
            env: [Env::new(); OPS],
            phase: [[0; OPS]; MAX_UNISON],
            fb: [[0.0; 2]; MAX_UNISON],
        }
    }

    /// Sounding while any carrier's envelope runs.
    pub(crate) fn active(&self, carriers: u8) -> bool {
        self.env.iter().enumerate().any(|(i, e)| carriers & (1 << i) != 0 && e.stage != Stage::Idle)
    }

    /// The loudest carrier envelope level, for choosing a voice to steal.
    pub(crate) fn loudness(&self, carriers: u8) -> f32 {
        self.env.iter().enumerate().filter(|(i, _)| carriers & (1 << i) != 0).fold(0.0, |m, (_, e)| m.max(e.level))
    }

    /// Starts the envelopes; a voice that was silent also restarts its operators' phases, so every
    /// note's attack sounds the same.
    pub(crate) fn trigger(&mut self, rates: &[EnvRates; OPS], fresh: bool) {
        if fresh {
            for (u, ph) in self.phase.iter_mut().enumerate() {
                *ph = [(u as u32).wrapping_mul(0x9E37_79B9); OPS];
            }
            self.fb = [[0.0; 2]; MAX_UNISON];
        }
        for (e, r) in self.env.iter_mut().zip(rates) {
            e.gate_on(r);
        }
    }

    pub(crate) fn release(&mut self) {
        self.env.iter_mut().for_each(Env::gate_off);
    }

    /// Adds `frame.oversample` stereo samples of this voice to `out`.
    pub(crate) fn render(&mut self, f: &Frame, out: &mut [[f32; 2]; MAX_OVERSAMPLE]) {
        let mut gain = [0.0f32; OPS];
        let mut inc = [0u32; OPS];
        for op in 0..OPS {
            let (Some(g), Some(e), Some(r)) = (gain.get_mut(op), self.env.get_mut(op), f.rates.get(op)) else { continue };
            let sens = f.velocity_sens.get(op).copied().unwrap_or(0.0);
            *g = e.next(r) * f.scale.get(op).copied().unwrap_or(0.0) * (1.0 - sens * (1.0 - self.vel));
        }
        let fb_op = f.alg.feedback;
        for u in 0..f.unison.min(MAX_UNISON) {
            let detune = f.unison_ratio.get(u).copied().unwrap_or(1.0);
            for (op, i) in inc.iter_mut().enumerate() {
                let ratio = f.ratio.get(op).copied().unwrap_or(1.0);
                let hz = if f.fixed.get(op).copied().unwrap_or(false) { ratio * detune } else { self.freq * f.pitch * ratio * detune };
                *i = (hz.clamp(0.0, f.max_hz) * f.inc_per_hz) as u32;
            }
            let (Some(phase), Some(fb), Some(pan)) = (self.phase.get_mut(u), self.fb.get_mut(u), f.pan.get(u)) else { continue };
            for o in out.iter_mut().take(f.oversample) {
                let mut y = [0.0f32; OPS];
                let mut heard = 0.0;
                for op in (0..OPS).rev() {
                    let mut m = 0.0;
                    let mut bits = f.alg.mods.get(op).copied().unwrap_or(0);
                    while bits != 0 {
                        m += y.get(bits.trailing_zeros() as usize).copied().unwrap_or(0.0);
                        bits &= bits - 1;
                    }
                    if op == fb_op {
                        m += f.feedback * (fb[0] + fb[1]);
                    }
                    let (Some(p), Some(i)) = (phase.get_mut(op), inc.get(op)) else { continue };
                    *p = p.wrapping_add(*i);
                    let sine = f.table.at(p.wrapping_add(turns(m)));
                    if op == fb_op {
                        *fb = [sine, fb[0]];
                    }
                    let s = sine * gain.get(op).copied().unwrap_or(0.0);
                    if f.alg.carriers & (1 << op) != 0 {
                        heard += s;
                    } else if let Some(slot) = y.get_mut(op) {
                        *slot = s;
                    }
                }
                o[0] += heard * pan[0];
                o[1] += heard * pan[1];
            }
        }
    }
}
