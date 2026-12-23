//! One note of the wavetable synth: two table oscillators (each a unison stack), sub, noise,
//! drive, a 12/24 dB state-variable filter and three envelopes. Pitch, table position, mip
//! level, filter coefficients and modulation are worked out once per control block; per sample
//! each unison copy is a phase add and an interpolated table read.

use super::table::{LEVEL_LEN, LEVEL_OFFSET, LEVELS, PACKED_FRAME, TableRef, level_harmonics};
use crate::plugins::synth::{Adsr, AdsrRates, Stage};
use crate::util::Rng;

/// Most copies of each oscillator a note plays.
pub(crate) const MAX_UNISON: usize = 16;
/// Longest control block, samples.
pub(crate) const CTRL: usize = 32;

/// Per-copy pitch ratios and stereo gains of a unison stack.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Stack {
    pub(crate) n: usize,
    ratio: [f32; MAX_UNISON],
    left: [f32; MAX_UNISON],
    right: [f32; MAX_UNISON],
    /// Highest ratio, for picking a mip level that cannot alias.
    max_ratio: f32,
    /// Left and right are the same for every copy (one filter does).
    pub(crate) mono: bool,
}

impl Stack {
    /// `voices` copies 1..=16, the outermost `detune` cents away, panned across `spread` 0..1 of
    /// the field; `blend` 0..1 moves level from the centre copies to the outer ones. One copy is a
    /// single centred oscillator at the note's pitch.
    pub(crate) fn new(voices: f32, detune: f32, spread: f32, blend: f32) -> Self {
        let n = if voices.is_finite() { (voices.round() as usize).clamp(1, MAX_UNISON) } else { 1 };
        let mut s = Stack { n, ratio: [1.0; MAX_UNISON], left: [1.0; MAX_UNISON], right: [1.0; MAX_UNISON], max_ratio: 1.0, mono: true };
        if n == 1 {
            return s;
        }
        let (detune, spread, blend) = (detune.clamp(0.0, 100.0), spread.clamp(0.0, 1.0), blend.clamp(0.0, 1.0));
        let mid = (n - 1) as f32 / 2.0;
        let inner = (2.0 * (1.0 - blend)).min(1.0);
        let outer = (2.0 * blend).min(1.0);
        let weight = |k: usize| if n > 2 && (k as f32 - mid).abs() <= 0.5 { inner } else { outer };
        let norm = 1.0 / (0..n).map(|k| weight(k).powi(2)).sum::<f32>().sqrt().max(1e-6);
        for k in 0..n {
            let x = (k as f32 - mid) / mid;
            // Copies bunch toward the pitch and fan out at the edges.
            let cents = detune * x * (0.4 + 0.6 * x.abs());
            let angle = (1.0 + x * spread) * std::f32::consts::FRAC_PI_4;
            let g = weight(k) * norm * std::f32::consts::SQRT_2;
            let ratio = 2f32.powf(cents / 1200.0);
            if let (Some(r), Some(l), Some(rt)) = (s.ratio.get_mut(k), s.left.get_mut(k), s.right.get_mut(k)) {
                *r = ratio;
                *l = g * angle.cos();
                *rt = g * angle.sin();
            }
            s.max_ratio = s.max_ratio.max(ratio);
        }
        s.mono = spread <= 0.0;
        s
    }
}

/// Topology-preserving state-variable filter: low-, band- and high-pass at once.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Svf {
    ic1: f32,
    ic2: f32,
}

/// Coefficients of one SVF stage.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Coef {
    a1: f32,
    a2: f32,
    a3: f32,
    k: f32,
}

impl Coef {
    fn new(g: f32, k: f32) -> Self {
        let a1 = 1.0 / (1.0 + g * (g + k));
        Self { a1, a2: g * a1, a3: g * g * a1, k }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Low,
    High,
    Band,
}

impl Svf {
    #[inline]
    fn tick(&mut self, x: f32, c: &Coef, mode: Mode) -> f32 {
        let v3 = x - self.ic2;
        let v1 = c.a1 * self.ic1 + c.a2 * v3;
        let v2 = self.ic2 + c.a2 * self.ic1 + c.a3 * v3;
        self.ic1 = crate::util::flush(2.0 * v1 - self.ic1);
        self.ic2 = crate::util::flush(2.0 * v2 - self.ic2);
        match mode {
            Mode::Low => v2,
            Mode::Band => v1,
            Mode::High => x - c.k * v1 - v2,
        }
    }
}

/// A filter of one or two stages for one channel.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Filter {
    s: [Svf; 2],
}

impl Filter {
    #[inline]
    fn run(&mut self, x: f32, f: &FilterCtl) -> f32 {
        let [a, b] = &mut self.s;
        let y = if f.two { b.tick(a.tick(x, &f.first, f.mode), &f.last, f.mode) } else { a.tick(x, &f.last, f.mode) };
        if y.is_finite() {
            y
        } else {
            *self = Filter::default();
            0.0
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct FilterCtl {
    first: Coef,
    last: Coef,
    two: bool,
    mode: Mode,
}

/// Everything a voice needs that does not change per note, refreshed per control block.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Global {
    pub(crate) sr: f32,
    pub(crate) bend: f32,
    /// Base position 0..1, pitch ratio and gain of each oscillator.
    pub(crate) osc: [(f32, f32, f32); 2],
    pub(crate) sub_gain: f32,
    pub(crate) sub_div: f32,
    pub(crate) noise_gain: f32,
    pub(crate) stack: Stack,
    pub(crate) mode: Mode,
    pub(crate) two_stage: bool,
    pub(crate) cutoff: f32,
    pub(crate) k: f32,
    pub(crate) key_track: f32,
    pub(crate) drive: f32,
    pub(crate) glide_coef: f32,
    /// Mod slots: source index, target index, amount -1..1.
    pub(crate) mods: [(usize, usize, f32); 4],
    pub(crate) lfo: [f32; 2],
}

/// Mod targets, in the order of the target choice.
pub(crate) const T_POSITION: usize = 0;
pub(crate) const T_POS1: usize = 1;
pub(crate) const T_POS2: usize = 2;
pub(crate) const T_PITCH: usize = 3;
pub(crate) const T_CUTOFF: usize = 4;
pub(crate) const T_LEVEL: usize = 5;

/// What one oscillator reads during a block.
#[derive(Debug, Clone, Copy, Default)]
struct OscCtl {
    on: bool,
    inc: [u32; MAX_UNISON],
    /// Starts of the two neighbouring frames at the chosen level.
    base: [usize; 2],
    len: usize,
    shift: u32,
    frac: f32,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Voice {
    pub(crate) note: u8,
    pub(crate) vel: f32,
    /// Raw velocity 0..1 as a mod source.
    pub(crate) vel_raw: f32,
    pub(crate) freq: f32,
    pub(crate) target: f32,
    pub(crate) env: [Adsr; 3],
    phase: [[u32; MAX_UNISON]; 2],
    sub_phase: u32,
    noise: Rng,
    filt: [Filter; 2],
    pub(crate) age: u64,
    pub(crate) held: bool,
    pub(crate) sustained: bool,
}

impl Voice {
    pub(crate) fn new(seed: u32) -> Self {
        Self {
            note: 0,
            vel: 0.0,
            vel_raw: 0.0,
            freq: 440.0,
            target: 440.0,
            env: [Adsr::new(); 3],
            phase: [[0; MAX_UNISON]; 2],
            sub_phase: 0,
            noise: Rng::new(seed),
            filt: [Filter::default(); 2],
            age: 0,
            held: false,
            sustained: false,
        }
    }

    pub(crate) fn active(&self) -> bool {
        self.env[0].stage != Stage::Idle
    }

    /// Fresh phases for a new note: one copy starts at zero, a stack at scattered phases so the
    /// copies do not start in step and thump.
    pub(crate) fn restart(&mut self, copies: usize) {
        for osc in &mut self.phase {
            for (k, ph) in osc.iter_mut().enumerate() {
                *ph = if copies > 1 && k < copies { self.noise.next_u32() } else { 0 };
            }
        }
        self.sub_phase = 0;
        self.filt = [Filter::default(); 2];
    }

    pub(crate) fn gate(&mut self, on: bool) {
        for e in &mut self.env {
            if on {
                e.gate_on();
            } else {
                e.gate_off();
            }
        }
    }
}

/// The phase increment of `hz` at rate `sr` (a full cycle is 2^32).
fn inc(hz: f32, sr: f32) -> u32 {
    let x = (hz / sr).clamp(0.0, 0.5) * 4_294_967_296.0;
    x as u32
}

/// The lowest mip level whose top harmonic at `hz` stays under Nyquist.
fn level_for(hz: f32, sr: f32) -> usize {
    let r = level_harmonics(0) as f32 * hz / (0.5 * sr);
    if r <= 1.0 { 0 } else { (r.log2().ceil() as usize).min(LEVELS - 1) }
}

struct Mods {
    pos: [f32; 2],
    pitch: f32,
    cutoff: f32,
    level: f32,
}

fn modulation(v: &Voice, g: &Global) -> Mods {
    let mut m = Mods { pos: [0.0; 2], pitch: 0.0, cutoff: 0.0, level: 0.0 };
    for &(src, tgt, amt) in &g.mods {
        let x = match src {
            1 => v.env[1].level,
            2 => v.env[2].level,
            3 => g.lfo[0],
            4 => g.lfo[1],
            5 => v.vel_raw,
            _ => continue,
        } * amt;
        match tgt {
            T_POSITION => m.pos.iter_mut().for_each(|p| *p += x),
            T_POS1 => m.pos[0] += x,
            T_POS2 => m.pos[1] += x,
            T_PITCH => m.pitch += x,
            T_CUTOFF => m.cutoff += x,
            T_LEVEL => m.level += x,
            _ => {}
        }
    }
    m
}

/// Sets up oscillator `o` of a voice at pitch `hz` reading `table`.
fn osc_ctl(table: Option<TableRef<'_>>, pos: f32, hz: f32, g: &Global) -> OscCtl {
    let mut c = OscCtl::default();
    let Some(t) = table else { return c };
    let top = hz * g.stack.max_ratio;
    if !(top.is_finite() && top > 0.0 && top < 0.5 * g.sr) {
        return c;
    }
    let k = level_for(top, g.sr);
    let (off, len) = (LEVEL_OFFSET.get(k).copied().unwrap_or(0), LEVEL_LEN.get(k).copied().unwrap_or(128));
    let x = pos.clamp(0.0, 1.0) * (t.frames - 1) as f32;
    let f0 = (x as usize).min(t.frames - 1);
    let f1 = (f0 + 1).min(t.frames - 1);
    c.on = true;
    c.base = [f0 * PACKED_FRAME + off, f1 * PACKED_FRAME + off];
    c.len = len;
    c.shift = 32 - len.trailing_zeros();
    c.frac = if f1 == f0 { 0.0 } else { x - f0 as f32 };
    for (i, r) in c.inc.iter_mut().zip(g.stack.ratio.iter()).take(g.stack.n) {
        *i = inc(hz * r, g.sr);
    }
    c
}

#[inline]
fn read(lv: &[f32], mask: usize, shift: u32, ph: u32) -> f32 {
    let i = (ph >> shift) as usize;
    let frac = ((ph << (32 - shift)) >> 8) as f32 * (1.0 / 16_777_216.0);
    let a = lv.get(i & mask).copied().unwrap_or(0.0);
    let b = lv.get((i + 1) & mask).copied().unwrap_or(0.0);
    a + (b - a) * frac
}

/// One oscillator's stack into `l`/`r` (only `l` when the stack is mono).
fn run_osc(phase: &mut [u32; MAX_UNISON], c: &OscCtl, data: &[f32], gain: f32, st: &Stack, l: &mut [f32], r: &mut [f32]) {
    let (Some(a), Some(b)) = (data.get(c.base[0]..c.base[0] + c.len), data.get(c.base[1]..c.base[1] + c.len)) else { return };
    let mask = c.len - 1;
    let morph = c.frac > 1e-4;
    for u in 0..st.n {
        let (Some(ph), Some(&step)) = (phase.get_mut(u), c.inc.get(u)) else { break };
        let gl = st.left.get(u).copied().unwrap_or(0.0) * gain;
        let gr = st.right.get(u).copied().unwrap_or(0.0) * gain;
        let mut p = *ph;
        if st.mono {
            for x in l.iter_mut() {
                let mut s = read(a, mask, c.shift, p);
                if morph {
                    s += (read(b, mask, c.shift, p) - s) * c.frac;
                }
                *x += s * gl;
                p = p.wrapping_add(step);
            }
        } else {
            for (x, y) in l.iter_mut().zip(r.iter_mut()) {
                let mut s = read(a, mask, c.shift, p);
                if morph {
                    s += (read(b, mask, c.shift, p) - s) * c.frac;
                }
                *x += s * gl;
                *y += s * gr;
                p = p.wrapping_add(step);
            }
        }
        *ph = p;
    }
}

#[inline]
fn soft(x: f32) -> f32 {
    let x = x.clamp(-3.0, 3.0);
    x * (27.0 + x * x) / (27.0 + 9.0 * x * x)
}

/// Renders one control block of voice `v` and adds it to `out_l`/`out_r`. `tables` are the two
/// oscillators' tables; `sine` is a band-limited sine cycle for the sub.
pub(crate) fn render(
    v: &mut Voice,
    g: &Global,
    rates: &[AdsrRates; 3],
    tables: [Option<TableRef<'_>>; 2],
    sine: &[f32],
    out: (&mut [f32], &mut [f32]),
) {
    let (out_l, out_r) = out;
    let len = out_l.len().min(out_r.len()).min(CTRL);
    if g.glide_coef > 0.0 {
        v.freq = v.target + (v.freq - v.target) * g.glide_coef.powi(len as i32);
    } else {
        v.freq = v.target;
    }
    let m = modulation(v, g);
    let hz = v.freq * g.bend * 2f32.powf(m.pitch);
    let ctl = [0usize, 1].map(|o| {
        let (pos, ratio, gain) = g.osc[o];
        if gain <= 0.0 { OscCtl::default() } else { osc_ctl(tables[o], pos + m.pos[o], hz * ratio, g) }
    });
    let fc = (g.cutoff * 2f32.powf(m.cutoff * 6.0 + g.key_track * (f32::from(v.note) - 60.0) / 12.0)).clamp(20.0, 0.45 * g.sr);
    let gg = (std::f32::consts::PI * fc / g.sr).tan();
    let fctl = FilterCtl { first: Coef::new(gg, std::f32::consts::SQRT_2), last: Coef::new(gg, g.k), two: g.two_stage, mode: g.mode };
    let level = (1.0 + m.level).max(0.0) * v.vel;

    let mut l = [0.0f32; CTRL];
    let mut r = [0.0f32; CTRL];
    let (l, r) = (&mut l[..len], &mut r[..len]);
    for (o, c) in ctl.iter().enumerate() {
        if let (true, Some(t)) = (c.on, tables[o]) {
            run_osc(&mut v.phase[o], c, t.data, g.osc[o].2, &g.stack, l, r);
        }
    }
    let mono = g.stack.mono;
    if g.sub_gain > 0.0 && sine.len() >= 2 {
        let step = inc(hz / g.sub_div, g.sr);
        let shift = 32 - sine.len().trailing_zeros();
        for (i, x) in l.iter_mut().enumerate() {
            let s = read(sine, sine.len() - 1, shift, v.sub_phase) * g.sub_gain;
            v.sub_phase = v.sub_phase.wrapping_add(step);
            *x += s;
            if let (false, Some(y)) = (mono, r.get_mut(i)) {
                *y += s;
            }
        }
    }
    if g.noise_gain > 0.0 {
        for (i, x) in l.iter_mut().enumerate() {
            let n = v.noise.bipolar() * g.noise_gain;
            *x += n;
            if let (false, Some(y)) = (mono, r.get_mut(i)) {
                *y += n;
            }
        }
    }
    let drive = g.drive;
    for i in 0..len {
        let a = v.env[0].next(&rates[0]);
        v.env[1].next(&rates[1]);
        v.env[2].next(&rates[2]);
        let gain = a * level;
        let (Some(x), Some(ol), Some(or)) = (l.get(i).copied(), out_l.get_mut(i), out_r.get_mut(i)) else { break };
        let x = if drive > 1.0 { soft(x * drive) } else { x };
        let yl = v.filt[0].run(x, &fctl) * gain;
        *ol += yl;
        if mono {
            *or += yl;
        } else if let Some(y) = r.get(i).copied() {
            let y = if drive > 1.0 { soft(y * drive) } else { y };
            *or += v.filt[1].run(y, &fctl) * gain;
        }
    }
}
