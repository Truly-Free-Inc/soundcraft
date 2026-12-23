//! Factory presets for the built-in instruments: named parameter settings. A preset lists only
//! the parameters it changes; loading one sets every other parameter to its default.

/// One factory preset of a built-in plugin.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub struct Preset {
    pub id: &'static str,
    pub name: &'static str,
    pub params: &'static [(&'static str, f32)],
}

// Waveform indices of `subtractive_synth`'s oscillators.
const SAW: f32 = 0.0;
const SQUARE: f32 = 1.0;
const SINE: f32 = 2.0;
const TRIANGLE: f32 = 3.0;

static SYNTH: [Preset; 8] = [
    Preset { id: "init", name: "Init", params: &[] },
    Preset {
        id: "detuned_saw_lead",
        name: "Detuned Saw Lead",
        params: &[
            ("osc1_wave", SAW),
            ("osc2_wave", SAW),
            ("osc2_detune", 18.0),
            ("cutoff", 6000.0),
            ("resonance", 15.0),
            ("filter_env_amount", 25.0),
            ("amp_attack", 3.0),
            ("amp_decay", 300.0),
            ("amp_sustain", 80.0),
            ("amp_release", 250.0),
            ("level", -9.0),
        ],
    },
    Preset {
        id: "chord_stab",
        name: "Bright Chord Stab",
        params: &[
            ("osc1_wave", SAW),
            ("osc2_wave", SAW),
            ("osc2_detune", 12.0),
            ("cutoff", 2500.0),
            ("resonance", 35.0),
            ("filter_env_amount", 60.0),
            ("filter_attack", 1.0),
            ("filter_decay", 180.0),
            ("filter_sustain", 10.0),
            ("amp_attack", 1.0),
            ("amp_decay", 250.0),
            ("amp_sustain", 0.0),
            ("amp_release", 120.0),
            ("level", -10.0),
        ],
    },
    Preset {
        id: "sub_bass",
        name: "Sub Bass",
        params: &[
            ("osc1_wave", SINE),
            ("osc2_wave", SINE),
            ("osc2_semitones", -12.0),
            ("osc2_detune", 0.0),
            ("osc_mix", 30.0),
            ("cutoff", 400.0),
            ("resonance", 0.0),
            ("filter_env_amount", 0.0),
            ("amp_attack", 2.0),
            ("amp_sustain", 100.0),
            ("amp_release", 80.0),
            ("level", -8.0),
        ],
    },
    Preset {
        id: "resonant_bass",
        name: "Resonant Squelch Bass",
        params: &[
            ("osc1_wave", SQUARE),
            ("osc2_wave", SAW),
            ("osc_mix", 30.0),
            ("cutoff", 500.0),
            ("resonance", 75.0),
            ("filter_env_amount", 70.0),
            ("filter_decay", 220.0),
            ("filter_sustain", 5.0),
            ("amp_sustain", 90.0),
            ("amp_release", 60.0),
            ("glide", 60.0),
            ("level", -10.0),
        ],
    },
    Preset {
        id: "wide_bass",
        name: "Wide Detuned Bass",
        params: &[
            ("osc1_wave", SAW),
            ("osc2_wave", SAW),
            ("osc2_detune", 25.0),
            ("cutoff", 900.0),
            ("resonance", 20.0),
            ("filter_env_amount", 10.0),
            ("amp_sustain", 100.0),
            ("amp_release", 150.0),
            ("level", -10.0),
        ],
    },
    Preset {
        id: "soft_pluck",
        name: "Soft Pluck",
        params: &[
            ("osc1_wave", TRIANGLE),
            ("osc2_wave", SAW),
            ("osc_mix", 35.0),
            ("cutoff", 1800.0),
            ("resonance", 20.0),
            ("filter_env_amount", 50.0),
            ("filter_decay", 150.0),
            ("filter_sustain", 0.0),
            ("amp_attack", 1.0),
            ("amp_decay", 350.0),
            ("amp_sustain", 0.0),
            ("amp_release", 200.0),
            ("level", -8.0),
        ],
    },
    Preset {
        id: "warm_pad",
        name: "Warm Pad",
        params: &[
            ("osc1_wave", SAW),
            ("osc2_wave", SAW),
            ("osc2_detune", 10.0),
            ("cutoff", 1500.0),
            ("resonance", 10.0),
            ("filter_env_amount", 15.0),
            ("filter_attack", 800.0),
            ("amp_attack", 600.0),
            ("amp_decay", 1000.0),
            ("amp_sustain", 85.0),
            ("amp_release", 1500.0),
            ("level", -12.0),
        ],
    },
];

static DRUMS: [Preset; 5] = [
    Preset { id: "init", name: "Default Kit", params: &[] },
    Preset {
        id: "deep_kit",
        name: "Deep Long-Kick Kit",
        params: &[("kick_tune", -5.0), ("kick_decay", 1200.0), ("snare_snappy", 70.0), ("snare_decay", 250.0), ("hat_decay", 50.0)],
    },
    Preset {
        id: "tight_kit",
        name: "Tight Electro Kit",
        params: &[
            ("kick_tune", 2.0),
            ("kick_decay", 250.0),
            ("snare_tune", 3.0),
            ("snare_snappy", 80.0),
            ("snare_decay", 140.0),
            ("hat_decay", 35.0),
            ("open_hat_decay", 300.0),
        ],
    },
    Preset {
        id: "big_room_kit",
        name: "Big Room Kit",
        params: &[
            ("kick_tune", -2.0),
            ("kick_decay", 700.0),
            ("snare_snappy", 50.0),
            ("snare_decay", 400.0),
            ("open_hat_decay", 900.0),
            ("cymbal_decay", 4000.0),
        ],
    },
    Preset {
        id: "soft_kit",
        name: "Soft Lo-Fi Kit",
        params: &[("kick_decay", 350.0), ("snare_snappy", 30.0), ("snare_decay", 180.0), ("hat_decay", 60.0), ("level", -9.0)],
    },
];

static SAMPLER: [Preset; 4] = [
    Preset { id: "init", name: "Default", params: &[] },
    Preset { id: "one_shot", name: "One-Shot Hit", params: &[("play_mode", 1.0), ("key_track", 0.0), ("release", 2000.0)] },
    Preset { id: "pitched_keys", name: "Pitched Keys", params: &[("key_track", 1.0), ("attack", 2.0), ("sustain", 80.0), ("release", 400.0)] },
    Preset {
        id: "looped_pad",
        name: "Looped Pad",
        params: &[("loop_mode", 1.0), ("loop_start", 20.0), ("loop_end", 80.0), ("attack", 300.0), ("release", 1200.0)],
    },
];

/// The SoundFont player's presets set its level and effect sends; the font and its bank and
/// program (`kept_by_presets`) stay as they are.
static SOUNDFONT: [Preset; 5] = [
    Preset { id: "init", name: "Default", params: &[] },
    Preset { id: "dry", name: "Dry", params: &[("reverb", 0.0), ("chorus", 0.0)] },
    Preset { id: "room", name: "Room", params: &[("reverb", 30.0), ("chorus", 0.0)] },
    Preset { id: "hall", name: "Hall", params: &[("reverb", 60.0), ("chorus", 10.0)] },
    Preset { id: "ensemble", name: "Ensemble", params: &[("reverb", 35.0), ("chorus", 50.0)] },
];

/// Parameters of built-in plugin `plugin` that loading a factory preset leaves alone: what it
/// plays rather than how (the SoundFont player's font, bank and program).
pub fn kept_by_presets(plugin: &str) -> &'static [&'static str] {
    match plugin {
        "soundfont" => &["font", "bank", "program"],
        _ => &[],
    }
}

/// The factory presets of built-in plugin `plugin`, first the one that resets to defaults; none
/// for a plugin without presets.
pub fn factory_presets(plugin: &str) -> &'static [Preset] {
    match plugin {
        "subtractive_synth" => &SYNTH,
        "drum_synth" => &DRUMS,
        "sampler" => &SAMPLER,
        "soundfont" => &SOUNDFONT,
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_preset_sets_real_parameters_within_range() {
        for info in crate::plugins() {
            let presets = factory_presets(info.id);
            if info.is_instrument {
                assert!(!presets.is_empty(), "{} has no factory presets", info.id);
            }
            let mut ids = std::collections::HashSet::new();
            for p in presets {
                assert!(ids.insert(p.id), "{}: preset id `{}` repeats", info.id, p.id);
                for (k, v) in p.params {
                    let pi = info.param(k).unwrap_or_else(|| panic!("{}/{}: no parameter `{k}`", info.id, p.id));
                    assert_eq!(pi.clamp(*v), *v, "{}/{}: `{k}` {v} is outside its range", info.id, p.id);
                }
            }
        }
    }
}
