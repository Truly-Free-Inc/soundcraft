//! The FM Synth's parameter table: global controls first, then 13 per operator (`op1_*` ..
//! `op6_*`).

use super::algorithms::ALGORITHM_LABELS;
use crate::params::{choice, lin, log, toggle};
use crate::{ParamInfo, Taper, Unit};

pub(crate) const ALGORITHM: usize = 0;
pub(crate) const FEEDBACK: usize = 1;
pub(crate) const LFO_RATE: usize = 2;
pub(crate) const LFO_WAVE: usize = 3;
pub(crate) const LFO_DELAY: usize = 4;
pub(crate) const LFO_PITCH: usize = 5;
pub(crate) const LFO_AMP: usize = 6;
pub(crate) const LFO_INDEX: usize = 7;
pub(crate) const LFO_FILTER: usize = 8;
pub(crate) const FILTER_TYPE: usize = 9;
pub(crate) const CUTOFF: usize = 10;
pub(crate) const RESONANCE: usize = 11;
pub(crate) const UNISON: usize = 12;
pub(crate) const UNISON_DETUNE: usize = 13;
pub(crate) const UNISON_SPREAD: usize = 14;
pub(crate) const GLIDE: usize = 15;
pub(crate) const MONO: usize = 16;
pub(crate) const OVERSAMPLING: usize = 17;
pub(crate) const LEVEL: usize = 18;
const GLOBALS: usize = 19;

// Offsets of an operator's parameters from `op_base(op)`.
pub(crate) const COARSE: usize = 0;
pub(crate) const FINE: usize = 1;
pub(crate) const FIXED: usize = 2;
pub(crate) const FREQ: usize = 3;
pub(crate) const DETUNE: usize = 4;
pub(crate) const OP_LEVEL: usize = 5;
pub(crate) const DELAY: usize = 6;
pub(crate) const ATTACK: usize = 7;
pub(crate) const HOLD: usize = 8;
pub(crate) const DECAY: usize = 9;
pub(crate) const SUSTAIN: usize = 10;
pub(crate) const RELEASE: usize = 11;
pub(crate) const VELOCITY: usize = 12;
const PER_OP: usize = 13;

pub(crate) const OPS: usize = 6;
pub(crate) const COUNT: usize = GLOBALS + OPS * PER_OP;

/// Index of operator `op`'s (0-based) first parameter.
pub(crate) const fn op_base(op: usize) -> usize {
    GLOBALS + op * PER_OP
}

pub(crate) const LFO_WAVES: &[&str] = &["Sine", "Triangle", "Saw Down", "Square", "Random"];
pub(crate) const FILTER_TYPES: &[&str] = &["Off", "Low-pass", "High-pass", "Band-pass"];
pub(crate) const UNISON_VOICES: &[&str] = &["1", "2", "3", "4"];
pub(crate) const OVERSAMPLING_FACTORS: &[&str] = &["1x", "2x", "4x"];

/// Modulation index, in radians, of a modulator at full level.
pub(crate) const MAX_INDEX: f32 = 4.0 * std::f32::consts::PI;

/// Linear gain of an operator level 0..100: 100 is full scale, each step down is 0.75 dB, and 0 is
/// silent. A modulator at gain g modulates its target with index `g * MAX_INDEX` radians.
#[inline]
pub(crate) fn level_gain(level: f32) -> f32 {
    if level.is_finite() && level > 0.0 { crate::db_to_gain((level.min(100.0) - 100.0) * 0.75) } else { 0.0 }
}

macro_rules! op_strings {
    ($($n:literal),*) => {
        [$([
            [concat!("op", $n, "_coarse"), concat!("Op ", $n, " Coarse")],
            [concat!("op", $n, "_fine"), concat!("Op ", $n, " Fine")],
            [concat!("op", $n, "_fixed"), concat!("Op ", $n, " Fixed")],
            [concat!("op", $n, "_freq"), concat!("Op ", $n, " Fixed Freq")],
            [concat!("op", $n, "_detune"), concat!("Op ", $n, " Detune")],
            [concat!("op", $n, "_level"), concat!("Op ", $n, " Level")],
            [concat!("op", $n, "_delay"), concat!("Op ", $n, " Delay")],
            [concat!("op", $n, "_attack"), concat!("Op ", $n, " Attack")],
            [concat!("op", $n, "_hold"), concat!("Op ", $n, " Hold")],
            [concat!("op", $n, "_decay"), concat!("Op ", $n, " Decay")],
            [concat!("op", $n, "_sustain"), concat!("Op ", $n, " Sustain")],
            [concat!("op", $n, "_release"), concat!("Op ", $n, " Release")],
            [concat!("op", $n, "_velocity"), concat!("Op ", $n, " Velocity Sens")],
        ]),*]
    };
}

const OP_STRINGS: [[[&str; 2]; PER_OP]; OPS] = op_strings!(1, 2, 3, 4, 5, 6);

const fn op_param(op: usize, k: usize) -> ParamInfo {
    let [id, name] = OP_STRINGS[op][k];
    match k {
        COARSE => lin(id, name, 0.0, 32.0, 1.0, Unit::Ratio),
        FINE => lin(id, name, 0.0, 100.0, 0.0, Unit::Percent),
        FIXED => toggle(id, name, false),
        FREQ => log(id, name, 1.0, 20_000.0, 440.0, Unit::Hz),
        DETUNE => lin(id, name, -100.0, 100.0, 0.0, Unit::Cents),
        OP_LEVEL => lin(id, name, 0.0, 100.0, if op == 0 { 100.0 } else { 0.0 }, Unit::Percent),
        DELAY | HOLD => lin(id, name, 0.0, 5000.0, 0.0, Unit::Ms),
        ATTACK => log(id, name, 0.5, 10_000.0, 1.0, Unit::Ms),
        DECAY => log(id, name, 1.0, 20_000.0, 1000.0, Unit::Ms),
        SUSTAIN => lin(id, name, 0.0, 100.0, 100.0, Unit::Percent),
        RELEASE => log(id, name, 1.0, 20_000.0, 300.0, Unit::Ms),
        _ => lin(id, name, 0.0, 100.0, 50.0, Unit::Percent),
    }
}

const PLACEHOLDER: ParamInfo = ParamInfo { id: "", name: "", min: 0.0, max: 0.0, default: 0.0, unit: Unit::None, taper: Taper::Linear, choices: &[] };

const fn table() -> [ParamInfo; COUNT] {
    let mut t = [PLACEHOLDER; COUNT];
    t[ALGORITHM] = choice("algorithm", "Algorithm", ALGORITHM_LABELS, 0);
    t[FEEDBACK] = lin("feedback", "Feedback", 0.0, 100.0, 0.0, Unit::Percent);
    t[LFO_RATE] = log("lfo_rate", "LFO Rate", 0.05, 30.0, 5.0, Unit::Hz);
    t[LFO_WAVE] = choice("lfo_wave", "LFO Wave", LFO_WAVES, 0);
    t[LFO_DELAY] = lin("lfo_delay", "LFO Delay", 0.0, 5000.0, 0.0, Unit::Ms);
    t[LFO_PITCH] = lin("lfo_pitch", "LFO to Pitch", 0.0, 200.0, 0.0, Unit::Cents);
    t[LFO_AMP] = lin("lfo_amp", "LFO to Amp", 0.0, 100.0, 0.0, Unit::Percent);
    t[LFO_INDEX] = lin("lfo_index", "LFO to Mod Index", 0.0, 100.0, 0.0, Unit::Percent);
    t[LFO_FILTER] = lin("lfo_filter", "LFO to Cutoff", 0.0, 100.0, 0.0, Unit::Percent);
    t[FILTER_TYPE] = choice("filter_type", "Filter", FILTER_TYPES, 0);
    t[CUTOFF] = log("cutoff", "Cutoff", 20.0, 20_000.0, 8000.0, Unit::Hz);
    t[RESONANCE] = lin("resonance", "Resonance", 0.0, 100.0, 10.0, Unit::Percent);
    t[UNISON] = choice("unison", "Unison Voices", UNISON_VOICES, 0);
    t[UNISON_DETUNE] = lin("unison_detune", "Unison Detune", 0.0, 100.0, 12.0, Unit::Cents);
    t[UNISON_SPREAD] = lin("unison_spread", "Unison Spread", 0.0, 100.0, 60.0, Unit::Percent);
    t[GLIDE] = lin("glide", "Glide", 0.0, 2000.0, 0.0, Unit::Ms);
    t[MONO] = toggle("mono", "Mono Legato", false);
    t[OVERSAMPLING] = choice("oversampling", "Oversampling", OVERSAMPLING_FACTORS, 1);
    t[LEVEL] = lin("level", "Level", -48.0, 6.0, -6.0, Unit::Db);
    let mut op = 0;
    while op < OPS {
        let mut k = 0;
        while k < PER_OP {
            t[op_base(op) + k] = op_param(op, k);
            k += 1;
        }
        op += 1;
    }
    t
}

pub(crate) static FM_PARAMS: [ParamInfo; COUNT] = table();

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_slot_is_filled_and_operator_ids_line_up() {
        assert!(FM_PARAMS.iter().all(|p| !p.id.is_empty()));
        for op in 0..OPS {
            let level = &FM_PARAMS[op_base(op) + OP_LEVEL];
            assert_eq!(level.id, format!("op{}_level", op + 1));
            assert_eq!(FM_PARAMS[op_base(op) + RELEASE].id, format!("op{}_release", op + 1));
        }
    }

    #[test]
    fn level_steps_are_exponential_and_zero_is_silent() {
        assert_eq!(level_gain(0.0), 0.0);
        assert!((level_gain(100.0) - 1.0).abs() < 1e-6);
        assert!(level_gain(50.0) < level_gain(60.0) && level_gain(60.0) < level_gain(100.0));
    }
}
