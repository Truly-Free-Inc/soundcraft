//! Factory insert chains: several built-in plugins with settings, loaded into a track's insert
//! slots in order (a mastering chain on the master fader, for instance).

/// One plugin of a chain and the parameters it changes from their defaults.
pub type ChainLink = (&'static str, &'static [(&'static str, f32)]);

/// A factory insert chain.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub struct Chain {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub inserts: &'static [ChainLink],
}

static CHAINS: [Chain; 1] = [Chain {
    id: "edm_master",
    name: "Loud EDM Master",
    description: "EQ (24 dB/oct rumble cut at 25 Hz, +1 dB low shelf at 80 Hz, -1 dB at 300 Hz, +1.5 dB air shelf at 10 kHz) → multiband upward/downward compression (depth 60%) → saturation (drive 10 dB, mix 70%) → true-peak maximizer (threshold -16 dB, ceiling -0.8 dB, true peak on). Calibrated on a mix of the factory presets at their default levels (about -20 LUFS integrated, peaks near -8 dBTP), which it brings to about -7 LUFS with true peaks at -0.8 dBTP. A hotter mix comes out more limited: raise the maximizer threshold (the chain's last insert) by as many dB as the mix is hotter, and check with audio.render_preview",
    inserts: &[
        (
            "eq_7band",
            &[
                ("hpf_on", 1.0),
                ("hpf_freq", 25.0),
                ("hpf_slope", 3.0),
                ("low_shelf_freq", 80.0),
                ("low_shelf_gain", 1.0),
                ("low_mid_freq", 300.0),
                ("low_mid_gain", -1.0),
                ("low_mid_q", 0.8),
                ("high_shelf_freq", 10000.0),
                ("high_shelf_gain", 1.5),
            ],
        ),
        (
            "multiband_dynamics",
            &[
                ("depth", 60.0),
                ("down_threshold", -22.0),
                ("down_ratio", 4.0),
                ("up_threshold", -42.0),
                ("up_ratio", 3.0),
                ("attack", 4.0),
                ("release", 120.0),
                ("high_gain", 0.5),
            ],
        ),
        ("saturator", &[("drive", 10.0), ("mix", 70.0)]),
        ("maximizer", &[("threshold", -16.0), ("ceiling", -0.8), ("release", 60.0), ("true_peak", 1.0)]),
    ],
}];

/// Every factory insert chain.
pub fn insert_chains() -> &'static [Chain] {
    &CHAINS
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_chain_link_sets_real_parameters_within_range() {
        for c in super::insert_chains() {
            for (plugin, params) in c.inserts {
                let info = crate::plugin_info(plugin).unwrap_or_else(|| panic!("{}: no plugin `{plugin}`", c.id));
                assert!(!info.is_instrument, "{}: `{plugin}` is an instrument", c.id);
                for (k, v) in *params {
                    let pi = info.param(k).unwrap_or_else(|| panic!("{}/{plugin}: no parameter `{k}`", c.id));
                    assert_eq!(pi.clamp(*v), *v, "{}/{plugin}: `{k}` {v} is outside its range", c.id);
                }
            }
        }
    }
}
