//! Factory presets for big-room and melodic electronic dance music: stacked-saw leads, stabs and
//! pads, plucks, sub and detuned basses, a noise riser, and kick, clap and hat kits.

use super::Preset;

// Waveform indices of `subtractive_synth`'s oscillators.
const SAW: f32 = 0.0;
const SQUARE: f32 = 1.0;
const SINE: f32 = 2.0;
const NOISE: f32 = 4.0;

pub(super) const BIG_ROOM_LEAD: Preset = Preset {
    id: "big_room_lead",
    name: "Big Room Stacked-Saw Lead",
    params: &[
        ("osc1_wave", SAW),
        ("osc2_wave", SAW),
        ("osc2_semitones", 12.0),
        ("osc2_detune", 0.0),
        ("osc_mix", 35.0),
        ("unison_voices", 9.0),
        ("unison_detune", 35.0),
        ("unison_spread", 0.9),
        ("unison_blend", 0.6),
        ("cutoff", 7000.0),
        ("resonance", 10.0),
        ("filter_env_amount", 20.0),
        ("filter_decay", 400.0),
        ("amp_attack", 2.0),
        ("amp_decay", 400.0),
        ("amp_sustain", 85.0),
        ("amp_release", 220.0),
        ("level", -14.0),
    ],
};

pub(super) const MELODIC_PLUCK: Preset = Preset {
    id: "melodic_pluck",
    name: "Melodic Pluck",
    params: &[
        ("osc1_wave", SAW),
        ("osc2_wave", SQUARE),
        ("osc2_semitones", 12.0),
        ("osc2_detune", 0.0),
        ("osc_mix", 30.0),
        ("unison_voices", 5.0),
        ("unison_detune", 18.0),
        ("unison_spread", 0.6),
        ("cutoff", 900.0),
        ("resonance", 25.0),
        ("filter_env_amount", 65.0),
        ("filter_attack", 0.5),
        ("filter_decay", 220.0),
        ("filter_sustain", 0.0),
        ("amp_attack", 1.0),
        ("amp_decay", 450.0),
        ("amp_sustain", 0.0),
        ("amp_release", 250.0),
        ("level", -12.0),
    ],
};

pub(super) const WIDE_SAW_STAB: Preset = Preset {
    id: "wide_saw_stab",
    name: "Wide Stacked-Saw Chord Stab",
    params: &[
        ("osc1_wave", SAW),
        ("osc2_wave", SAW),
        ("osc2_detune", 0.0),
        ("osc_mix", 40.0),
        ("unison_voices", 9.0),
        ("unison_detune", 40.0),
        ("unison_spread", 1.0),
        ("unison_blend", 0.55),
        ("cutoff", 3500.0),
        ("resonance", 15.0),
        ("filter_env_amount", 45.0),
        ("filter_attack", 0.5),
        ("filter_decay", 250.0),
        ("filter_sustain", 20.0),
        ("amp_attack", 1.0),
        ("amp_decay", 350.0),
        ("amp_sustain", 0.0),
        ("amp_release", 180.0),
        ("level", -16.0),
    ],
};

pub(super) const REESE_BASS: Preset = Preset {
    id: "reese_bass",
    name: "Reese Mid Bass",
    params: &[
        ("osc1_wave", SAW),
        ("osc2_wave", SAW),
        ("osc2_detune", 22.0),
        ("osc_mix", 50.0),
        ("unison_voices", 3.0),
        ("unison_detune", 12.0),
        ("unison_spread", 0.3),
        ("cutoff", 700.0),
        ("resonance", 20.0),
        ("filter_env_amount", 10.0),
        ("amp_attack", 2.0),
        ("amp_sustain", 100.0),
        ("amp_release", 120.0),
        ("level", -12.0),
    ],
};

/// The filter and amp envelopes open over 4–5 s (about 2.5 bars at 130 BPM): hold the note
/// at least that long. For a longer sweep, automate an insert filter (`eq_1band`) after it.
pub(super) const NOISE_RISER: Preset = Preset {
    id: "noise_riser",
    name: "White-Noise Riser (hold the note)",
    params: &[
        ("osc1_wave", NOISE),
        ("osc2_wave", NOISE),
        ("cutoff", 300.0),
        ("resonance", 35.0),
        ("filter_env_amount", 100.0),
        ("filter_attack", 5000.0),
        ("filter_sustain", 100.0),
        ("filter_release", 800.0),
        ("amp_attack", 4000.0),
        ("amp_sustain", 100.0),
        ("amp_release", 800.0),
        ("velocity", 0.0),
        ("level", -4.0),
    ],
};

pub(super) const WARM_PAD: Preset = Preset {
    id: "warm_pad",
    name: "Warm Pad",
    params: &[
        ("osc1_wave", SAW),
        ("osc2_wave", SAW),
        ("osc2_detune", 10.0),
        ("unison_voices", 7.0),
        ("unison_detune", 18.0),
        ("unison_spread", 0.9),
        ("cutoff", 1500.0),
        ("resonance", 10.0),
        ("filter_env_amount", 15.0),
        ("filter_attack", 800.0),
        ("amp_attack", 600.0),
        ("amp_decay", 1000.0),
        ("amp_sustain", 85.0),
        ("amp_release", 1500.0),
        ("level", -14.0),
    ],
};

pub(super) const SUB_BASS: Preset = Preset {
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
};

pub(super) const BIG_ROOM_KICK: Preset = Preset {
    id: "big_room_kick",
    name: "Big Room Kick (note 36, tuned to F, long tail)",
    params: &[("kick_tune", -1.65), ("kick_decay", 1100.0), ("kick_punch", 75.0), ("kick_drive", 9.0), ("level", -6.0)],
};

pub(super) const EDM_CLAP: Preset = Preset {
    id: "edm_clap",
    name: "EDM Clap (note 39)",
    params: &[("clap_decay", 380.0), ("clap_tone", 1400.0), ("snare_snappy", 80.0), ("snare_decay", 260.0), ("level", -6.0)],
};

pub(super) const EDM_HATS: Preset =
    Preset { id: "edm_hats", name: "EDM Hats (note 42 closed, 46 open)", params: &[("hat_decay", 45.0), ("open_hat_decay", 320.0), ("level", -8.0)] };
