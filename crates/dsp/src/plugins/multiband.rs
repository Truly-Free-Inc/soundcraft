//! Multiband Dynamics: three bands (Linkwitz-Riley 24 dB/oct crossovers), each compressed
//! downward above one threshold and upward below another. Pushed hard it is the dense, bright
//! "everything loud" sound of electronic dance masters; `depth` sets how much of the dynamic gain
//! is applied.

use super::dynamics::compress_gr;
use crate::biquad::{Biquad, FilterType};
use crate::params::{Params, lin, log, param_plumbing};
use crate::util::{Smoother, frames_in, sane_channels, sane_sr, time_coef};
use crate::{Category, ParamInfo, Plugin, PluginInfo, Unit, db_to_gain, gain_to_db};

static MB_PARAMS: [ParamInfo; 13] = [
    log("low_freq", "Low/Mid Crossover", 40.0, 1000.0, 120.0, Unit::Hz),
    log("high_freq", "Mid/High Crossover", 1000.0, 12000.0, 2500.0, Unit::Hz),
    lin("depth", "Depth", 0.0, 100.0, 50.0, Unit::Percent),
    lin("down_threshold", "Downward Threshold", -60.0, 0.0, -24.0, Unit::Db),
    log("down_ratio", "Downward Ratio", 1.0, 20.0, 4.0, Unit::Ratio),
    lin("up_threshold", "Upward Threshold", -80.0, 0.0, -40.0, Unit::Db),
    log("up_ratio", "Upward Ratio", 1.0, 20.0, 3.0, Unit::Ratio),
    log("attack", "Attack", 0.1, 200.0, 5.0, Unit::Ms),
    log("release", "Release", 5.0, 2000.0, 120.0, Unit::Ms),
    lin("low_gain", "Low Gain", -24.0, 24.0, 0.0, Unit::Db),
    lin("mid_gain", "Mid Gain", -24.0, 24.0, 0.0, Unit::Db),
    lin("high_gain", "High Gain", -24.0, 24.0, 0.0, Unit::Db),
    lin("output", "Output", -24.0, 24.0, 0.0, Unit::Db),
];

pub static MB_INFO: PluginInfo = PluginInfo {
    id: "multiband_dynamics",
    name: "Multiband Dynamics",
    short_name: "MBDyn",
    category: Category::Dynamics,
    params: &MB_PARAMS,
    is_instrument: false,
    audiosuite: true,
};

/// Most upward gain a band gets, so near-silence is not raised into hiss.
const MAX_UP_DB: f32 = 18.0;
const BUTTERWORTH_Q: f32 = std::f32::consts::FRAC_1_SQRT_2;

/// A 24 dB/oct Linkwitz-Riley section: two cascaded Butterworth biquads.
#[derive(Debug, Clone, Copy, Default)]
struct Lr4([Biquad; 2]);

impl Lr4 {
    fn set(&mut self, kind: FilterType, freq: f32, sr: f32) {
        for b in &mut self.0 {
            b.set(kind, freq, BUTTERWORTH_Q, 0.0, sr);
        }
    }

    #[inline]
    fn run(&mut self, x: f32) -> f32 {
        let [a, b] = &mut self.0;
        b.process_sample(a.process_sample(x))
    }

    fn reset(&mut self) {
        self.0.iter_mut().for_each(Biquad::reset);
    }
}

/// One channel's crossover. The low band also passes the upper crossover's allpass (its low-
/// and high-pass summed) so the three bands sum back in phase.
#[derive(Debug, Clone, Copy, Default)]
struct Split {
    lp1: Lr4,
    hp1: Lr4,
    lp2: Lr4,
    hp2: Lr4,
    ap_lp: Lr4,
    ap_hp: Lr4,
}

impl Split {
    fn set(&mut self, f1: f32, f2: f32, sr: f32) {
        self.lp1.set(FilterType::LowPass, f1, sr);
        self.hp1.set(FilterType::HighPass, f1, sr);
        for (s, kind) in [(&mut self.lp2, FilterType::LowPass), (&mut self.hp2, FilterType::HighPass)] {
            s.set(kind, f2, sr);
        }
        self.ap_lp.set(FilterType::LowPass, f2, sr);
        self.ap_hp.set(FilterType::HighPass, f2, sr);
    }

    #[inline]
    fn bands(&mut self, x: f32) -> [f32; 3] {
        let low = self.lp1.run(x);
        let rest = self.hp1.run(x);
        [self.ap_lp.run(low) + self.ap_hp.run(low), self.lp2.run(rest), self.hp2.run(rest)]
    }

    fn reset(&mut self) {
        for s in [&mut self.lp1, &mut self.hp1, &mut self.lp2, &mut self.hp2, &mut self.ap_lp, &mut self.ap_hp] {
            s.reset();
        }
    }
}

pub struct MultibandDynamics {
    p: Params,
    sr: f32,
    split: Vec<Split>,
    env: [f32; 3],
    att: f32,
    rel: f32,
    output: Smoother,
    gr_meter: f32,
}

impl Default for MultibandDynamics {
    fn default() -> Self {
        Self::new()
    }
}

impl MultibandDynamics {
    pub fn new() -> Self {
        let mut m = Self {
            p: Params::new(&MB_PARAMS),
            sr: 48_000.0,
            split: Vec::new(),
            env: [0.0; 3],
            att: 0.0,
            rel: 0.0,
            output: Smoother::new(1.0),
            gr_meter: 0.0,
        };
        m.update();
        m
    }

    fn update(&mut self) {
        let sr = self.sr;
        let f1 = self.p.v(0);
        let f2 = self.p.v(1).max(f1 * 1.5).min(sr * 0.45);
        for s in &mut self.split {
            s.set(f1, f2, sr);
        }
        self.att = time_coef(self.p.v(7), sr);
        self.rel = time_coef(self.p.v(8), sr);
        self.output.set(db_to_gain(self.p.v(12)));
    }

    /// The gain (dB) of a band whose detector reads `level_db`.
    #[inline]
    fn band_gain(&self, band: usize, level_db: f32) -> f32 {
        let depth = self.p.v(2) / 100.0;
        let down = compress_gr(level_db, self.p.v(3), self.p.v(4), 6.0);
        // Upward gain fades out between -70 and -80 dB, below any music, so silence stays silent.
        let floor = ((level_db + 80.0) / 10.0).clamp(0.0, 1.0);
        let up = ((self.p.v(5) - level_db).max(0.0) * (1.0 - 1.0 / self.p.v(6).max(1.0))).min(MAX_UP_DB) * floor;
        depth * (up - down) + self.p.v(9 + band)
    }
}

impl Plugin for MultibandDynamics {
    param_plumbing!(MB_INFO);

    fn prepare(&mut self, sample_rate: f32, _max_block: usize, channels: usize) {
        self.sr = sane_sr(sample_rate);
        self.split = vec![Split::default(); sane_channels(channels)];
        self.output.set_time(20.0, self.sr);
        self.update();
        self.reset();
    }

    fn reset(&mut self) {
        self.split.iter_mut().for_each(Split::reset);
        self.env = [0.0; 3];
        self.output.snap();
        self.gr_meter = 0.0;
    }

    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let ch = self.split.len().min(io.len());
        let frames = frames_in(io, frames, ch);
        let mut max_gr = 0.0f32;
        // Every channel's bands for one frame, on the stack.
        let mut bands = [[0.0f32; 3]; crate::util::MAX_CHANNELS];
        for n in 0..frames {
            let mut level = [0.0f32; 3];
            for (c, (s, b)) in self.split.iter_mut().zip(bands.iter_mut()).take(ch).enumerate() {
                let x = io.get(c).and_then(|v| v.get(n)).copied().filter(|v| v.is_finite()).unwrap_or(0.0);
                *b = s.bands(x);
                for (l, y) in level.iter_mut().zip(b.iter()) {
                    *l = l.max(y.abs());
                }
            }
            for (e, l) in self.env.iter_mut().zip(level) {
                let coef = if l > *e { self.att } else { self.rel };
                *e = l + (*e - l) * coef;
                if !e.is_finite() {
                    *e = 0.0;
                }
            }
            let mut gains = [1.0f32; 3];
            for (k, (g, e)) in gains.iter_mut().zip(self.env).enumerate() {
                let gdb = self.band_gain(k, gain_to_db(e));
                max_gr = max_gr.max(-gdb);
                *g = db_to_gain(gdb);
            }
            let out = self.output.next();
            for (c, b) in bands.iter().take(ch).enumerate() {
                if let Some(x) = io.get_mut(c).and_then(|v| v.get_mut(n)) {
                    *x = b.iter().zip(gains).map(|(y, g)| y * g).sum::<f32>() * out;
                }
            }
        }
        self.gr_meter = max_gr;
    }

    fn gain_reduction_db(&self) -> f32 {
        self.gr_meter
    }
}
