//! Which keys a preset can play without `rustysynth` reading outside its sample data.
//!
//! Its oscillator wraps a looping voice back into the loop once per output sample, so a voice
//! that steps further than the loop is long in one sample (a short loop played far above its
//! root key, or a sample with a huge or negative rate in a damaged file) reads past the samples
//! and panics, which ends a browser app. For every preset and key this works out the lowest
//! synthesizer rate at which the highest pitch the key can reach still steps less than the
//! loop; the player leaves keys at or under that rate silent.

use std::collections::HashMap;

use rustysynth::{LoopMode, SoundFont};

/// Pitch a note can rise above its key while the player keeps its controllers to the defaults it
/// lets through: pitch bend at its 2-semitone range (data entry, which would widen it, is not
/// passed on) and the mod wheel's vibrato (half a semitone).
const HEADROOM: f32 = 2.5;

/// Per preset (`bank << 16 | program`), per key: the synthesizer rate a key needs.
pub(crate) struct Limits {
    by_preset: HashMap<i32, Box<[f32; 128]>>,
    default: i32,
}

impl Limits {
    pub(crate) fn new(sf: &SoundFont) -> Self {
        let mut by_preset = HashMap::new();
        let mut default = i32::MAX;
        for p in sf.get_presets() {
            let id = (p.get_bank_number() << 16) | p.get_patch_number();
            default = default.min(id);
            let mut need = Box::new([0.0f32; 128]);
            for pr in p.get_regions() {
                let Some(inst) = sf.get_instruments().get(pr.get_instrument_id()) else { continue };
                for ir in inst.get_regions() {
                    region_needs(sf, pr, ir, &mut need);
                }
            }
            by_preset.insert(id, need);
        }
        Self { by_preset, default }
    }

    /// The rate `key` needs in the preset the synthesizer plays for `bank`/`program`, which falls
    /// back as it does: to bank 0 (or the first drum kit, 128:0), then to the lowest preset.
    pub(crate) fn min_rate(&self, bank: i32, program: i32, key: u8) -> f32 {
        let id = (bank << 16) | program;
        let gm = if bank < 128 { program } else { 128 << 16 };
        let table = self.by_preset.get(&id).or_else(|| self.by_preset.get(&gm)).or_else(|| self.by_preset.get(&self.default));
        table.and_then(|t| t.get(usize::from(key))).copied().unwrap_or(0.0)
    }
}

/// Raises `need` for the keys one preset region and instrument region play together.
fn region_needs(sf: &SoundFont, pr: &rustysynth::PresetRegion, ir: &rustysynth::InstrumentRegion, need: &mut [f32; 128]) {
    let lo = pr.get_key_range_start().max(ir.get_key_range_start()).max(0);
    let hi = pr.get_key_range_end().min(ir.get_key_range_end()).min(127);
    let (start, end) = (ir.get_sample_start_loop(), ir.get_sample_end_loop());
    if lo > hi || ir.get_sample_modes() == LoopMode::NoLoop || start >= end {
        // A voice that doesn't loop stops at its end, whatever its step.
        return;
    }
    let length = (end - start) as f32;
    let rate = sf.get_sample_headers().get(ir.get_sample_id()).map_or(0, rustysynth::SampleHeader::get_sample_rate) as f32;
    // Preset generators add to the instrument's, as the synthesizer combines them.
    let scale = 0.01 * (ir.get_scale_tuning() + pr.get_scale_tuning()) as f32;
    let tune = (ir.get_coarse_tune() + pr.get_coarse_tune()) as f32 + 0.01 * (ir.get_fine_tune() + pr.get_fine_tune()) as f32;
    let swing = 0.01
        * ((ir.get_vibrato_lfo_to_pitch() + pr.get_vibrato_lfo_to_pitch()).abs()
            + (ir.get_modulation_lfo_to_pitch() + pr.get_modulation_lfo_to_pitch()).abs()
            + (ir.get_modulation_envelope_to_pitch() + pr.get_modulation_envelope_to_pitch()).abs()) as f32;
    let reach = if scale >= 0.0 { HEADROOM + swing } else { -(HEADROOM + swing) };
    let root = ir.get_root_key() as f32;
    for key in lo..=hi {
        let pitch_change = scale * (key as f32 + reach - root) + tune;
        let step = rate * (pitch_change / 12.0).exp2() / length;
        let n = if rate < 0.0 || !step.is_finite() { f32::INFINITY } else { step };
        if let Some(slot) = usize::try_from(key).ok().and_then(|k| need.get_mut(k)) {
            *slot = slot.max(n);
        }
    }
}
