//! SFZ player: plays a multisampled instrument written in SFZ (regions mapped across keys and
//! velocities, round robins, release samples, keyswitches), 64 voices.
//!
//! The host compiles the instrument ([`parse`], [`compile::place`]) and gives the player two
//! things: the [`Program`] as the plugin's state ([`Plugin::load_state`]), and every sample the
//! regions use packed end to end into one buffer ([`Plugin::set_sample`]), at one rate. Regions
//! point into that buffer. Without both the player is silent.

pub mod compile;
pub mod parse;
pub mod program;
mod voice;

use std::sync::Arc;

use crate::params::{Params, lin, param_plumbing};
use crate::util::{frames_in, sane_channels, sane_sr};
use crate::{Category, ParamInfo, Plugin, PluginInfo, SampleSource, Unit, db_to_gain};
use program::{ModTarget, OffMode, Program, Trigger, curve};
use voice::{Adjust, FAST_RELEASE, Start, Voice};

const LEVEL: usize = 0;
const TRANSPOSE: usize = 1;
const TUNE: usize = 2;

static SFZ_PARAMS: [ParamInfo; 3] = [
    lin("level", "Level", -48.0, 12.0, 0.0, Unit::Db),
    lin("transpose", "Transpose", -48.0, 48.0, 0.0, Unit::Semitones),
    lin("tune", "Fine Tune", -100.0, 100.0, 0.0, Unit::Cents),
];

pub static SFZ_INFO: PluginInfo = PluginInfo {
    id: "sfz",
    name: "SFZ Player",
    short_name: "SFZ",
    category: Category::Instrument,
    params: &SFZ_PARAMS,
    is_instrument: true,
    audiosuite: false,
};

pub const VOICES: usize = 64;
const MAX_EVENTS: usize = 512;
/// Fastest playback step in packed frames per output frame (keeps hostile pitch bounded).
const MAX_STEP: f64 = 64.0;
const SUSTAIN_CC: usize = 64;

#[derive(Debug, Clone, Copy)]
enum Ev {
    On(u8, u8),
    Off(u8),
    Cc(u8, u8),
    Bend(f64),
    AllOff,
}

#[derive(Debug, Clone, Copy, Default)]
struct Key {
    down: bool,
    /// Let go while the sustain pedal was down: released when it comes up.
    sustained: bool,
    vel: u8,
    on_at: u64,
}

pub struct SfzPlayer {
    p: Params,
    sr: f32,
    ch: usize,
    program: Program,
    /// Each region's round-robin counter.
    seq: Vec<u32>,
    sample: Option<Arc<dyn SampleSource>>,
    sample_sr: f32,
    voices: Vec<Voice>,
    events: Vec<(usize, u32, Ev)>,
    keys: [Key; 128],
    cc: [f32; 128],
    last_sw: Option<u8>,
    bend: f64,
    clock: u64,
    ages: u64,
    rng: u32,
    gain: f32,
}

impl Default for SfzPlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl SfzPlayer {
    pub fn new() -> Self {
        Self {
            p: Params::new(&SFZ_PARAMS),
            sr: 48_000.0,
            ch: 2,
            program: Program::default(),
            seq: Vec::new(),
            sample: None,
            sample_sr: 48_000.0,
            voices: vec![Voice::IDLE; VOICES],
            events: Vec::with_capacity(MAX_EVENTS),
            keys: [Key::default(); 128],
            cc: [0.0; 128],
            last_sw: None,
            bend: 1.0,
            clock: 0,
            ages: 0,
            rng: 0x9E37_79B9,
            gain: 1.0,
        }
    }

    fn update(&mut self) {}

    /// The program the player holds.
    pub fn program(&self) -> &Program {
        &self.program
    }

    /// Voices sounding now.
    pub fn active_voices(&self) -> usize {
        self.voices.iter().filter(|v| v.active()).count()
    }

    fn random(&mut self) -> f32 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = x;
        (x >> 8) as f32 / (1u32 << 24) as f32
    }

    fn cc_value(&self, cc: u8) -> f32 {
        self.cc.get(usize::from(cc)).copied().unwrap_or(0.0)
    }

    /// The region's keyswitch and controller conditions hold.
    fn switched_on(&self, i: usize) -> bool {
        let Some(r) = self.program.regions.get(i) else { return false };
        r.sw_last.is_none_or(|sw| self.last_sw == Some(sw)) && r.conditions.iter().all(|c| c.contains(self.cc_value(c.cc)))
    }

    /// Advances the region's round-robin counter; true when this is its turn.
    fn seq_turn(&mut self, i: usize) -> bool {
        let Some(r) = self.program.regions.get(i) else { return false };
        let (len, pos) = (u32::from(r.seq_length.max(1)), u32::from(r.seq_position.max(1)));
        let Some(c) = self.seq.get_mut(i) else { return false };
        let turn = *c % len + 1 == pos;
        *c = c.wrapping_add(1);
        turn
    }

    fn in_rand(&self, i: usize, r: f32) -> bool {
        self.program.regions.get(i).is_some_and(|g| g.lorand <= r && (r < g.hirand || g.hirand >= 1.0))
    }

    /// Regions (of `trigger` kinds) that a note of `note` at `vel` starts, in order, through
    /// keyswitches, controller conditions, round robins and the random range.
    fn each_triggered(&mut self, note: u8, vel: u8, release: bool, mut start: impl FnMut(&mut Self, usize)) {
        let r = self.random();
        for i in 0..self.program.regions.len() {
            let ok = self.program.regions.get(i).is_some_and(|g| (g.trigger == Trigger::Release) == release && g.matches(note, vel));
            if ok && self.switched_on(i) && self.seq_turn(i) && self.in_rand(i, r) {
                start(self, i);
            }
        }
    }

    fn key_down(&mut self, note: u8, vel: u8) {
        if vel == 0 {
            return self.key_up(note);
        }
        if self.program.sw_range.is_some_and(|(lo, hi)| (lo..=hi).contains(&note)) {
            self.last_sw = Some(note);
        }
        let others = self.keys.iter().enumerate().any(|(k, s)| s.down && k != usize::from(note));
        if let Some(k) = self.keys.get_mut(usize::from(note)) {
            *k = Key { down: true, sustained: false, vel, on_at: self.clock };
        }
        self.each_triggered(note, vel, false, |p, i| {
            let t = p.program.regions.get(i).map_or(Trigger::Attack, |g| g.trigger);
            let skip = (t == Trigger::First && others) || (t == Trigger::Legato && !others);
            if !skip {
                p.start_voice(i, note, vel, 1.0, true);
            }
        });
    }

    fn key_up(&mut self, note: u8) {
        let sustain = self.cc_value(SUSTAIN_CC as u8) >= 64.0;
        let Some(k) = self.keys.get_mut(usize::from(note)) else { return };
        if !k.down {
            return;
        }
        k.down = false;
        if sustain {
            k.sustained = true;
        } else {
            self.release_key(note);
        }
    }

    /// The key's voices release, and its release samples start.
    fn release_key(&mut self, note: u8) {
        let sr = self.sr;
        for v in &mut self.voices {
            if v.held() && v.from_key && v.note == note && !v.one_shot() {
                v.release(None, sr);
            }
        }
        let Some(k) = self.keys.get_mut(usize::from(note)) else { return };
        k.sustained = false;
        let (vel, held) = (k.vel, self.clock.saturating_sub(k.on_at) as f32 / self.sr);
        self.each_triggered(note, vel, true, |p, i| {
            let decay = p.program.regions.get(i).map_or(0.0, |g| g.rt_decay);
            p.start_voice(i, note, vel, db_to_gain(-decay * held), false);
        });
    }

    fn controller(&mut self, cc: u8, value: u8) {
        let idx = usize::from(cc.min(127));
        let old = self.cc_value(cc);
        let new = f32::from(value.min(127));
        if let Some(slot) = self.cc.get_mut(idx) {
            *slot = new;
        }
        match idx {
            SUSTAIN_CC if old >= 64.0 && new < 64.0 => {
                for n in 0..128u8 {
                    if self.keys.get(usize::from(n)).is_some_and(|k| k.sustained) {
                        self.release_key(n);
                    }
                }
            }
            120 => self.voices.iter_mut().for_each(Voice::stop),
            123 => self.all_off(),
            _ => {}
        }
        for i in 0..self.program.regions.len() {
            let Some(on) = self.program.regions.get(i).and_then(|g| g.on_cc).filter(|o| o.cc == cc) else { continue };
            if on.contains(new) && !on.contains(old) && self.switched_on(i) && self.seq_turn(i) {
                let r = self.random();
                if self.in_rand(i, r) {
                    let center = self.program.regions.get(i).map_or(60.0, |g| g.keycenter);
                    self.start_voice(i, center.round().clamp(0.0, 127.0) as u8, 127, 1.0, false);
                }
            }
        }
    }

    fn all_off(&mut self) {
        let sr = self.sr;
        for v in &mut self.voices {
            v.release(Some(FAST_RELEASE), sr);
        }
        for k in &mut self.keys {
            k.down = false;
            k.sustained = false;
        }
    }

    /// Chokes voices whose `off_by` is the new region's group, and keeps the group's polyphony.
    fn make_room(&mut self, i: usize, note: u8) {
        let Some(r) = self.program.regions.get(i) else { return };
        let (group, note_poly, poly) = (r.group, usize::from(r.note_polyphony), usize::from(r.polyphony));
        let sr = self.sr;
        let (off_mode, off_time) = (r.off_mode, r.off_time);
        if group != 0 {
            for v in self.voices.iter_mut().filter(|v| v.held() && v.off_by == group) {
                let t = match off_mode {
                    OffMode::Fast => Some(FAST_RELEASE),
                    OffMode::Normal => None,
                    OffMode::Time => Some(off_time),
                };
                v.release(t, sr);
            }
        }
        for (limit, same_note) in [(note_poly, true), (poly, false)] {
            if limit == 0 {
                continue;
            }
            loop {
                let mine = |v: &&mut Voice| v.held() && v.group == group && (!same_note || v.note == note);
                if self.voices.iter_mut().filter(mine).count() < limit {
                    break;
                }
                match self.voices.iter_mut().filter(mine).min_by_key(|v| v.age) {
                    Some(v) => v.release(Some(off_time.max(FAST_RELEASE)), sr),
                    None => break,
                }
            }
        }
    }

    /// What region `i`'s controller modulations come to now, and the cents they add.
    fn adjust(&self, i: usize) -> (Adjust, f32) {
        let mut a = Adjust::default();
        let mut cents = 0.0;
        let Some(r) = self.program.regions.get(i) else { return (a, cents) };
        for m in &r.mods {
            let cc = self.cc_value(m.cc);
            let table = self.program.curves.iter().find(|(i, _)| *i == m.curve).and_then(|(_, t)| t.get(cc.round().clamp(0.0, 127.0) as usize));
            let x = table.copied().unwrap_or_else(|| curve(m.curve, cc / 127.0)) * m.amount;
            match m.target {
                ModTarget::Amplitude => a.gain *= (x / 100.0).max(0.0),
                ModTarget::Volume => a.gain *= db_to_gain(x.clamp(-144.0, 48.0)),
                ModTarget::Pan => a.pan += x / 100.0,
                ModTarget::Veltrack => a.veltrack += x / 100.0,
                ModTarget::Delay => a.env.delay += x,
                ModTarget::Attack => a.env.attack += x,
                ModTarget::Hold => a.env.hold += x,
                ModTarget::Decay => a.env.decay += x,
                ModTarget::Sustain => a.env.sustain += x / 100.0,
                ModTarget::Release => a.env.release += x,
                ModTarget::Offset => a.offset += f64::from(x),
                ModTarget::Tune => cents += x,
            }
        }
        (a, cents)
    }

    fn start_voice(&mut self, i: usize, note: u8, vel: u8, gain: f32, from_key: bool) {
        self.make_room(i, note);
        let (adjust, cents) = self.adjust(i);
        let Some(r) = self.program.regions.get(i) else { return };
        let semis = (f32::from(note) - r.keycenter) * r.keytrack / 100.0
            + (r.tune + cents) / 100.0
            + self.p.v(TRANSPOSE)
            + self.p.v(TUNE) / 100.0;
        let step = (2f64.powf(f64::from(semis) / 12.0) * f64::from(self.sample_sr) / f64::from(self.sr)).clamp(0.0, MAX_STEP);
        let mono = self.sample.as_deref().is_none_or(|s| s.num_channels() < 2);
        self.ages += 1;
        let start = Start { note, vel, from_key, step, gain, sr: self.sr, age: self.ages, adjust };
        let v = Voice::begin(r, start, mono);
        let slot = match self.voices.iter().position(|v| !v.active()) {
            Some(s) => s,
            None => {
                let released = self.voices.iter().enumerate().filter(|(_, v)| !v.held()).min_by_key(|(_, v)| v.age);
                let oldest = released.or_else(|| self.voices.iter().enumerate().min_by_key(|(_, v)| v.age));
                oldest.map_or(0, |(s, _)| s)
            }
        };
        if let Some(dst) = self.voices.get_mut(slot) {
            *dst = v;
        }
    }

    fn apply(&mut self, e: Ev) {
        match e {
            Ev::On(n, v) => self.key_down(n.min(127), v.min(127)),
            Ev::Off(n) => self.key_up(n.min(127)),
            Ev::Cc(c, v) => self.controller(c, v),
            Ev::Bend(b) => self.bend = b,
            Ev::AllOff => self.all_off(),
        }
    }

    fn push(&mut self, offset: usize, e: Ev) {
        if self.events.len() < MAX_EVENTS {
            let seq = u32::try_from(self.events.len()).unwrap_or(u32::MAX);
            self.events.push((offset, seq, e));
        }
    }

    fn render(&mut self, io: &mut [Vec<f32>], from: usize, to: usize) {
        if to <= from {
            return;
        }
        let Some(sample) = self.sample.as_deref() else { return };
        let Some(ch0) = sample.channel(0) else { return };
        let ch1 = sample.channel(1);
        let (l, r) = match io {
            [l, r, ..] => (l, r),
            _ => return,
        };
        let (Some(l), Some(r)) = (l.get_mut(from..to), r.get_mut(from..to)) else { return };
        for v in self.voices.iter_mut().filter(|v| v.active()) {
            v.render(ch0, ch1, self.bend, l, r);
        }
    }
}

impl Plugin for SfzPlayer {
    param_plumbing!(SFZ_INFO);

    fn prepare(&mut self, sample_rate: f32, _max_block: usize, channels: usize) {
        self.sr = sane_sr(sample_rate);
        self.ch = sane_channels(channels);
        self.reset();
    }

    fn reset(&mut self) {
        self.voices.iter_mut().for_each(Voice::stop);
        self.events.clear();
        self.keys = [Key::default(); 128];
        self.bend = 1.0;
        self.gain = db_to_gain(self.p.v(LEVEL));
    }

    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let ch = self.ch.min(io.len());
        let frames = frames_in(io, frames, ch);
        for b in io.iter_mut().take(ch) {
            b.iter_mut().take(frames).for_each(|x| *x = 0.0);
        }
        self.events.sort_unstable_by_key(|&(at, seq, _)| (at, seq));
        // A stereo pair is what the player writes; a host that gave it fewer channels hears nothing.
        let out = if ch >= 2 { frames } else { 0 };
        let mut at = 0;
        for k in 0..self.events.len() {
            let Some(&(offset, _, e)) = self.events.get(k) else { break };
            let to = offset.min(out);
            self.render(io, at, to);
            at = at.max(to);
            self.apply(e);
        }
        self.events.clear();
        self.render(io, at, out);
        let target = db_to_gain(self.p.v(LEVEL));
        let step = (target - self.gain) / frames.max(1) as f32;
        for n in 0..frames {
            let g = self.gain + step * (n + 1) as f32;
            for c in io.iter_mut().take(ch.min(2)) {
                if let Some(x) = c.get_mut(n) {
                    *x *= g;
                }
            }
        }
        self.gain = target;
        self.clock = self.clock.wrapping_add(frames as u64);
    }

    fn tail_samples(&self) -> usize {
        let release = |r: &program::Region| {
            let extra: f32 = r.mods.iter().filter(|m| m.target == ModTarget::Release).map(|m| m.amount.abs()).sum();
            r.env.release + extra
        };
        let longest = self.program.regions.iter().map(release).fold(0.0f32, f32::max);
        let t = (longest + 1.0) * self.sr;
        if t.is_finite() { t.min(1.0e9) as usize } else { 0 }
    }

    fn note_on(&mut self, offset: usize, note: u8, velocity: u8) {
        self.push(offset, Ev::On(note, velocity));
    }

    fn note_off(&mut self, offset: usize, note: u8) {
        self.push(offset, Ev::Off(note));
    }

    fn midi(&mut self, offset: usize, msg: [u8; 3]) {
        match msg[0] & 0xF0 {
            0xB0 => self.push(offset, Ev::Cc(msg[1] & 0x7F, msg[2] & 0x7F)),
            0xE0 => {
                let v = (i32::from(msg[2] & 0x7F) << 7 | i32::from(msg[1] & 0x7F)) - 8192;
                self.push(offset, Ev::Bend(2f64.powf(f64::from(v) / 8192.0 * 2.0 / 12.0)));
            }
            _ => {}
        }
    }

    fn all_notes_off(&mut self) {
        self.push(0, Ev::AllOff);
    }

    fn set_sample(&mut self, sample: Option<Arc<dyn SampleSource>>) -> bool {
        self.voices.iter_mut().for_each(Voice::stop);
        let rate = sample.as_deref().map_or(self.sr, |s| s.sample_rate());
        self.sample_sr = if rate.is_finite() && rate > 0.0 { rate.min(1_536_000.0) } else { self.sr };
        self.sample = sample;
        true
    }

    fn load_state(&mut self, data: &[u8]) -> bool {
        let Some(program) = Program::from_bytes(data) else { return false };
        self.voices.iter_mut().for_each(Voice::stop);
        self.seq = vec![0; program.regions.len()];
        self.last_sw = program.sw_default;
        for (dst, src) in self.cc.iter_mut().zip(&program.cc_init) {
            *dst = *src;
        }
        self.program = program;
        true
    }
}

#[cfg(test)]
mod tests;
