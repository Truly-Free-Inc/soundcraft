//! One sounding region: its read position in the packed audio, envelope, filter and pan.

use super::program::{Envelope, FilterKind, LoopMode, Region, velocity_curve};
use crate::biquad::{Biquad, FilterType};

/// Level below which a releasing voice ends (-80 dB).
const SILENT: f32 = 1.0e-4;
/// Shortest attack and release, so notes never click on and off.
const MIN_EDGE: f32 = 0.002;
/// A choked voice's release (`off_mode=fast`).
pub(super) const FAST_RELEASE: f32 = 0.006;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Stage {
    Idle,
    Delay,
    Attack,
    Hold,
    Decay,
    Sustain,
    Release,
}

/// Delay, linear attack, hold, then exponential decay to the sustain level and exponential release.
#[derive(Debug, Clone, Copy)]
struct Env {
    stage: Stage,
    level: f32,
    left: u32,
    attack_step: f32,
    hold: u32,
    decay_coef: f32,
    sustain: f32,
    release_coef: f32,
}

/// Per-sample factor that takes a level down 60 dB in `seconds`.
fn coef(seconds: f32, sr: f32) -> f32 {
    let n = (seconds.max(MIN_EDGE) * sr).max(1.0);
    (1.0e-3f32.ln() / n).exp()
}

fn samples(seconds: f32, sr: f32) -> u32 {
    let n = seconds * sr;
    if n.is_finite() && n > 0.0 { n.min(u32::MAX as f32) as u32 } else { 0 }
}

impl Env {
    const IDLE: Env = Env { stage: Stage::Idle, level: 0.0, left: 0, attack_step: 1.0, hold: 0, decay_coef: 0.0, sustain: 1.0, release_coef: 0.0 };

    fn start(e: &Envelope, sr: f32) -> Env {
        let attack = samples(e.attack.max(MIN_EDGE / 2.0), sr).max(1);
        Env {
            stage: Stage::Delay,
            level: 0.0,
            left: samples(e.delay, sr),
            attack_step: 1.0 / attack as f32,
            hold: samples(e.hold, sr),
            decay_coef: if e.decay > 0.0 { coef(e.decay, sr) } else { 0.0 },
            sustain: e.sustain.clamp(0.0, 1.0),
            release_coef: coef(e.release, sr),
        }
    }

    fn release(&mut self, seconds: Option<f32>, sr: f32) {
        if self.stage == Stage::Idle {
            return;
        }
        if let Some(s) = seconds {
            self.release_coef = coef(s, sr);
        }
        if self.stage == Stage::Delay {
            self.stage = Stage::Idle;
        } else {
            self.stage = Stage::Release;
        }
    }

    #[inline]
    fn next(&mut self) -> f32 {
        match self.stage {
            Stage::Idle => {}
            Stage::Delay => {
                if self.left == 0 {
                    self.stage = Stage::Attack;
                } else {
                    self.left -= 1;
                }
            }
            Stage::Attack => {
                self.level += self.attack_step;
                if self.level >= 1.0 {
                    self.level = 1.0;
                    self.left = self.hold;
                    self.stage = Stage::Hold;
                }
            }
            Stage::Hold => {
                if self.left == 0 {
                    self.stage = Stage::Decay;
                } else {
                    self.left -= 1;
                }
            }
            Stage::Decay => {
                self.level = self.sustain + (self.level - self.sustain) * self.decay_coef;
                if self.level - self.sustain < SILENT {
                    self.level = self.sustain;
                    self.stage = if self.sustain < SILENT { Stage::Idle } else { Stage::Sustain };
                }
            }
            Stage::Sustain => self.level = self.sustain,
            Stage::Release => {
                self.level *= self.release_coef;
                if self.level < SILENT {
                    self.level = 0.0;
                    self.stage = Stage::Idle;
                }
            }
        }
        self.level
    }
}

/// Controller values a region's `_oncc` opcodes add when a note starts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Adjust {
    pub gain: f32,
    /// Pan and velocity tracking, -1..=1 scale.
    pub pan: f32,
    pub veltrack: f32,
    pub env: Envelope,
    pub offset: f64,
}

impl Default for Adjust {
    fn default() -> Self {
        Self { gain: 1.0, pan: 0.0, veltrack: 0.0, env: Envelope { sustain: 0.0, ..Envelope::default() }, offset: 0.0 }
    }
}

/// What starts a voice, worked out by the player.
#[derive(Debug, Clone, Copy)]
pub(super) struct Start {
    pub note: u8,
    pub vel: u8,
    /// Ends when its key is let go (attack-triggered regions).
    pub from_key: bool,
    /// Packed frames per output frame before pitch bend.
    pub step: f64,
    pub gain: f32,
    pub sr: f32,
    pub age: u64,
    pub adjust: Adjust,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Voice {
    pub note: u8,
    pub group: i64,
    pub off_by: i64,
    pub from_key: bool,
    pub age: u64,
    mode: LoopMode,
    start: usize,
    len: usize,
    loop_start: f64,
    loop_end: f64,
    pos: f64,
    step: f64,
    gl: f32,
    gr: f32,
    width: f32,
    env: Env,
    filter: Option<[Biquad; 2]>,
}

/// One channel's frame `i` of a region (`base`, `len`); silence outside it.
#[inline]
fn at(x: &[f32], base: usize, len: usize, i: isize) -> f32 {
    match usize::try_from(i) {
        Ok(i) if i < len => x.get(base + i).copied().unwrap_or(0.0),
        _ => 0.0,
    }
}

/// 4-point cubic (Catmull-Rom) read of a region at fractional frame `pos`.
#[inline]
fn cubic(x: &[f32], base: usize, len: usize, pos: f64) -> f32 {
    let i = pos.floor();
    let t = (pos - i) as f32;
    let i = i as isize;
    let (y0, y1, y2, y3) = (at(x, base, len, i - 1), at(x, base, len, i), at(x, base, len, i + 1), at(x, base, len, i + 2));
    let a = -0.5 * y0 + 1.5 * y1 - 1.5 * y2 + 0.5 * y3;
    let b = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
    let c = -0.5 * y0 + 0.5 * y2;
    ((a * t + b) * t + c) * t + y1
}

fn filter_type(k: FilterKind) -> Option<FilterType> {
    Some(match k {
        FilterKind::None => return None,
        FilterKind::LowPass1 => FilterType::LowPass1,
        FilterKind::LowPass2 => FilterType::LowPass,
        FilterKind::HighPass1 => FilterType::HighPass1,
        FilterKind::HighPass2 => FilterType::HighPass,
        FilterKind::BandPass2 => FilterType::BandPass,
        FilterKind::BandReject2 => FilterType::Notch,
    })
}

/// Velocity's gain: `amp_veltrack` 100 % follows velocity squared, 0 % ignores it, below 0 inverts it.
pub(super) fn velocity_gain(veltrack: f32, vel: u8) -> f32 {
    let v = f32::from(vel.min(127)) / 127.0;
    let t = veltrack.clamp(-1.0, 1.0);
    let curve = if t >= 0.0 { v * v } else { (1.0 - v) * (1.0 - v) };
    (1.0 - t.abs()) + t.abs() * curve
}

impl Voice {
    pub(super) const IDLE: Voice = Voice {
        note: 0,
        group: 0,
        off_by: 0,
        from_key: false,
        age: 0,
        mode: LoopMode::NoLoop,
        start: 0,
        len: 0,
        loop_start: 0.0,
        loop_end: 0.0,
        pos: 0.0,
        step: 1.0,
        gl: 0.0,
        gr: 0.0,
        width: 1.0,
        env: Env::IDLE,
        filter: None,
    };

    pub(super) fn active(&self) -> bool {
        self.env.stage != Stage::Idle
    }

    /// Still before its release.
    pub(super) fn held(&self) -> bool {
        self.active() && self.env.stage != Stage::Release
    }

    pub(super) fn one_shot(&self) -> bool {
        self.mode == LoopMode::OneShot
    }

    pub(super) fn begin(r: &Region, s: Start, mono_source: bool) -> Voice {
        let a = s.adjust;
        let pan = (r.pan + a.pan).clamp(-1.0, 1.0);
        let p = (pan + 1.0) * std::f32::consts::FRAC_PI_4;
        let (gl, gr) = if mono_source {
            (p.cos() * std::f32::consts::SQRT_2, p.sin() * std::f32::consts::SQRT_2)
        } else {
            ((1.0 - pan).min(1.0), (1.0 + pan).min(1.0))
        };
        let env = Envelope {
            delay: (r.env.delay + a.env.delay).max(0.0),
            attack: (r.env.attack + a.env.attack).max(0.0),
            hold: (r.env.hold + a.env.hold).max(0.0),
            decay: (r.env.decay + a.env.decay).max(0.0),
            sustain: (r.env.sustain + a.env.sustain).clamp(0.0, 1.0),
            release: (r.env.release + a.env.release).max(0.0),
        };
        let filter = filter_type(r.filter).filter(|_| r.cutoff > 0.0).map(|kind| {
            let cents = r.fil_keytrack * (f32::from(s.note) - r.fil_keycenter) + r.fil_veltrack * f32::from(s.vel) / 127.0;
            let fc = (r.cutoff * 2f32.powf(cents / 1200.0)).clamp(10.0, s.sr * 0.45);
            let q = std::f32::consts::FRAC_1_SQRT_2 * 10f32.powf(r.resonance / 20.0);
            let b = Biquad::design(kind, fc, q, 0.0, s.sr);
            [b, b]
        });
        let vel = if r.vel_curve.is_empty() { velocity_gain(r.veltrack + a.veltrack, s.vel) } else { velocity_curve(&r.vel_curve, s.vel) };
        let gain = r.gain * vel * s.gain * a.gain;
        Voice {
            note: s.note,
            group: r.group,
            off_by: r.off_by,
            from_key: s.from_key,
            age: s.age,
            mode: r.loop_mode,
            start: usize::try_from(r.start).unwrap_or(usize::MAX),
            len: usize::try_from(r.len).unwrap_or(0),
            loop_start: r.loop_start as f64,
            loop_end: r.loop_end as f64,
            pos: (r.offset as f64 + a.offset).clamp(0.0, r.len as f64),
            step: s.step,
            gl: gl * gain,
            gr: gr * gain,
            width: r.width.clamp(-1.0, 1.0),
            env: Env::start(&env, s.sr),
            filter,
        }
    }

    /// Lets the voice go: its own release, or `seconds` when given.
    pub(super) fn release(&mut self, seconds: Option<f32>, sr: f32) {
        self.env.release(seconds, sr);
    }

    pub(super) fn stop(&mut self) {
        *self = Voice::IDLE;
    }

    fn looping(&self) -> bool {
        match self.mode {
            LoopMode::Continuous => true,
            LoopMode::Sustain => self.env.stage != Stage::Release,
            LoopMode::NoLoop | LoopMode::OneShot => false,
        }
    }

    /// Adds the voice into `l` and `r` from `ch0` (and `ch1` for a stereo source).
    pub(super) fn render(&mut self, ch0: &[f32], ch1: Option<&[f32]>, bend: f64, l: &mut [f32], r: &mut [f32]) {
        let step = self.step * bend;
        let end = self.len as f64;
        for (ol, or) in l.iter_mut().zip(r.iter_mut()) {
            let e = self.env.next();
            if self.env.stage == Stage::Idle {
                self.stop();
                return;
            }
            let a = cubic(ch0, self.start, self.len, self.pos);
            let b = ch1.map_or(a, |x| cubic(x, self.start, self.len, self.pos));
            let (a, b) = if self.width == 1.0 {
                (a, b)
            } else {
                let (mid, side) = ((a + b) * 0.5, (a - b) * 0.5 * self.width);
                (mid + side, mid - side)
            };
            let (a, b) = match self.filter.as_mut() {
                Some([fl, fr]) => (fl.process_sample(a), fr.process_sample(b)),
                None => (a, b),
            };
            *ol += a * self.gl * e;
            *or += b * self.gr * e;
            self.pos += step;
            if self.looping() && self.pos >= self.loop_end {
                let span = (self.loop_end - self.loop_start).max(1.0);
                self.pos = self.loop_start + (self.pos - self.loop_end) % span;
            } else if self.pos >= end {
                self.stop();
                return;
            }
        }
    }
}
