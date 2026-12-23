//! Ducker: a tempo-synced volume envelope. At the start of every period (a quarter note by
//! default) the gain drops by `depth` and recovers over `release`: the pumping of sidechain
//! compression from a kick on every beat, without routing a key.

use crate::params::{Params, choice, lin, log, param_plumbing};
use crate::util::{Smoother, frames_in, sane_channels, sane_sr};
use crate::{Category, ParamInfo, Plugin, PluginInfo, Transport, Unit, db_to_gain};

const RATES: &[&str] = &["1/1", "1/2", "1/4", "1/8", "1/16"];

/// Length of each rate's period in quarter notes.
const RATE_QUARTERS: [f64; 5] = [4.0, 2.0, 1.0, 0.5, 0.25];

static DUCKER_PARAMS: [ParamInfo; 5] = [
    choice("rate", "Rate", RATES, 2),
    lin("depth", "Depth", 0.0, 60.0, 9.0, Unit::Db),
    lin("attack", "Attack", 0.0, 50.0, 2.0, Unit::Ms),
    log("release", "Release", 10.0, 2000.0, 180.0, Unit::Ms),
    lin("curve", "Curve", 0.0, 100.0, 50.0, Unit::Percent),
];

pub static DUCKER_INFO: PluginInfo = PluginInfo {
    id: "ducker",
    name: "Ducker",
    short_name: "Ducker",
    category: Category::Dynamics,
    params: &DUCKER_PARAMS,
    is_instrument: false,
    audiosuite: false,
};

pub struct Ducker {
    p: Params,
    sr: f32,
    ch: usize,
    transport: Transport,
    depth: Smoother,
    gr_meter: f32,
}

impl Default for Ducker {
    fn default() -> Self {
        Self::new()
    }
}

impl Ducker {
    pub fn new() -> Self {
        let mut d =
            Self { p: Params::new(&DUCKER_PARAMS), sr: 48_000.0, ch: 0, transport: Transport::default(), depth: Smoother::new(9.0), gr_meter: 0.0 };
        d.update();
        d
    }

    fn update(&mut self) {
        self.depth.set(self.p.v(1));
    }

    /// Gain reduction in dB (≥ 0) `ms` milliseconds into a period: a ramp down over the attack,
    /// then a recovery over the release shaped by `curve` (0 = straight in dB, 1 = holds low
    /// longer and returns faster), and none after it.
    fn reduction(&self, ms: f32, depth: f32, curve: f32) -> f32 {
        let (attack, release) = (self.p.v(2), self.p.v(3).max(1.0));
        if ms < attack {
            return depth * ms / attack.max(1e-3);
        }
        let u = ((ms - attack) / release).clamp(0.0, 1.0);
        depth * (1.0 - u.powf(1.0 + 4.0 * curve))
    }
}

impl Plugin for Ducker {
    param_plumbing!(DUCKER_INFO);

    fn prepare(&mut self, sample_rate: f32, _max_block: usize, channels: usize) {
        self.sr = sane_sr(sample_rate);
        self.ch = sane_channels(channels);
        self.depth.set_time(20.0, self.sr);
        self.update();
        self.reset();
    }

    fn reset(&mut self) {
        self.depth.snap();
        self.gr_meter = 0.0;
    }

    fn set_transport(&mut self, transport: &Transport) {
        self.transport = *transport;
    }

    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let ch = self.ch.min(io.len());
        let frames = frames_in(io, frames, ch);
        let t = self.transport;
        // Stopped, or no tempo to follow: pass the audio through.
        if !t.playing || !t.tempo.is_finite() || t.tempo <= 0.0 {
            self.gr_meter = 0.0;
            return;
        }
        let period = RATE_QUARTERS.get(self.p.choice(0)).copied().unwrap_or(1.0);
        let quarters_per_sample = t.tempo / 60.0 / f64::from(self.sr);
        let ms_per_quarter = 60_000.0 / t.tempo;
        let curve = self.p.v(4) / 100.0;
        let mut max_gr = 0.0f32;
        for n in 0..frames {
            let q = t.quarters - t.bar_start + n as f64 * quarters_per_sample;
            let into = q.rem_euclid(period) * ms_per_quarter;
            let depth = self.depth.next();
            let gr = self.reduction(into as f32, depth, curve);
            max_gr = max_gr.max(gr);
            let g = db_to_gain(-gr);
            for b in io.iter_mut().take(ch) {
                if let Some(x) = b.get_mut(n) {
                    *x *= g;
                }
            }
        }
        self.gr_meter = max_gr;
    }

    fn gain_reduction_db(&self) -> f32 {
        self.gr_meter
    }
}
