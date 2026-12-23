//! Opcodes to a [`Region`]: the opcodes the player supports, with SFZ's units and defaults.
//! Anything else goes on the warning list.

use super::parse::Parsed;
use super::program::{CcMod, CcRange, FilterKind, LoopMode, MAX_CONDITIONS, MAX_MODS, ModTarget, OffMode, Region, Trigger};

/// `<control>` settings that apply to the regions after them.
#[derive(Debug, Default, Clone)]
pub struct Control {
    pub default_path: String,
    note_offset: i32,
}

impl Control {
    pub(crate) fn set(&mut self, name: &str, value: &str, p: &mut Parsed) {
        let cc = |prefix: &str| name.strip_prefix(prefix).and_then(|n| n.parse::<usize>().ok()).filter(|n| *n < 128);
        if name == "default_path" {
            self.default_path = value.replace('\\', "/");
        } else if name == "note_offset" {
            self.note_offset = num(value).map_or(0, |v| v.round().clamp(-127.0, 127.0) as i32);
        } else if name == "octave_offset" {
            self.note_offset = num(value).map_or(0, |v| (v.round().clamp(-10.0, 10.0) as i32) * 12);
        } else if let Some(n) = cc("set_cc") {
            if let (Some(slot), Some(v)) = (p.cc_init.get_mut(n), num(value)) {
                *slot = v.clamp(0.0, 127.0) as f32;
            }
        } else if let Some(n) = cc("set_hdcc") {
            if let (Some(slot), Some(v)) = (p.cc_init.get_mut(n), num(value)) {
                *slot = (v.clamp(0.0, 1.0) * 127.0) as f32;
            }
        } else if !name.starts_with("label_cc") && !name.starts_with("label_key") {
            p.warnings.ignore(name);
        }
    }
}

/// A region as written: its sample path (relative to the `.sfz` file's folder until [`parse`]
/// makes it relative to the archive root), and frame values (offset, loop, end) at
/// the sample file's own rate, before the sample is found and packed.
#[derive(Debug, Clone)]
pub struct RegionSpec {
    pub sample: String,
    pub region: Region,
    pub end: Option<u64>,
    pub loop_mode: Option<LoopMode>,
    pub loop_start: Option<u64>,
    pub loop_end: Option<u64>,
}

fn num(v: &str) -> Option<f64> {
    v.trim().parse::<f64>().ok().filter(|x| x.is_finite())
}

/// A MIDI key: a number or a note name (`c4` is 60, `c#4`/`db4` 61, `c-1` 0). -1 is "none".
pub fn key(v: &str) -> Option<i32> {
    let v = v.trim();
    if let Some(n) = num(v) {
        return Some(n.round().clamp(-1.0, 127.0) as i32);
    }
    let mut chars = v.chars();
    let pc = match chars.next()?.to_ascii_lowercase() {
        'c' => 0,
        'd' => 2,
        'e' => 4,
        'f' => 5,
        'g' => 7,
        'a' => 9,
        'b' => 11,
        _ => return None,
    };
    let rest = chars.as_str();
    let (shift, octave) = match rest.chars().next() {
        Some('#') => (1, rest.get(1..)?),
        Some('b') if rest.len() > 1 => (-1, rest.get(1..)?),
        _ => (0, rest),
    };
    let octave: i32 = octave.parse().ok()?;
    Some(((octave + 1) * 12 + pc + shift).clamp(-1, 127))
}

fn frames(v: &str) -> Option<u64> {
    num(v).map(|x| x.clamp(0.0, 1e15) as u64)
}

fn f(v: &str, lo: f64, hi: f64) -> Option<f32> {
    num(v).map(|x| x.clamp(lo, hi) as f32)
}

fn u7(v: i32) -> u8 {
    u8::try_from(v.clamp(0, 127)).unwrap_or(0)
}

/// Builds a region while its opcodes are read.
struct Build {
    r: Region,
    spec_sample: Option<String>,
    end: Option<u64>,
    loop_mode: Option<LoopMode>,
    loop_start: Option<u64>,
    loop_end: Option<u64>,
    volume_db: f32,
    amplitude: f32,
    transpose: f32,
    tune: f32,
    lokey: i32,
    hikey: i32,
    center: Option<f32>,
    /// `<target>_curveccN` values, matched to their modulation at the end.
    curves: Vec<(ModTarget, u8, u8)>,
    /// Controller conditions or modulations past what a region keeps.
    dropped: bool,
}

fn mod_target(name: &str) -> Option<ModTarget> {
    Some(match name {
        "amplitude" => ModTarget::Amplitude,
        "volume" | "gain" => ModTarget::Volume,
        "pan" => ModTarget::Pan,
        "amp_veltrack" => ModTarget::Veltrack,
        "ampeg_delay" => ModTarget::Delay,
        "ampeg_attack" => ModTarget::Attack,
        "ampeg_hold" => ModTarget::Hold,
        "ampeg_decay" => ModTarget::Decay,
        "ampeg_sustain" => ModTarget::Sustain,
        "ampeg_release" => ModTarget::Release,
        "offset" => ModTarget::Offset,
        "tune" | "pitch" => ModTarget::Tune,
        _ => return None,
    })
}

/// `<target>_onccN` (or SFZ 1's `ampeg_attackccN`, `offset_ccN`) as (target, cc, is a curve).
fn mod_opcode_name(name: &str) -> Option<(ModTarget, u8, bool)> {
    let digits = name.len() - name.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    let (base, n) = name.split_at(name.len() - digits);
    let cc = n.parse::<u8>().ok().filter(|c| *c < 128)?;
    if let Some(t) = base.strip_suffix("_curvecc") {
        return Some((mod_target(t)?, cc, true));
    }
    let target =
        base.strip_suffix("_oncc").or_else(|| base.strip_suffix("_cc")).or_else(|| base.strip_prefix("ampeg_").and(base.strip_suffix("cc")))?;
    Some((mod_target(target)?, cc, false))
}

impl Build {
    fn key_opcode(&mut self, name: &str, value: &str, offset: i32) -> bool {
        let Some(k) = key(value) else { return matches!(name, "lokey" | "hikey" | "key" | "pitch_keycenter") };
        let shifted = if k < 0 { k } else { (k + offset).clamp(0, 127) };
        match name {
            "lokey" => self.lokey = shifted,
            "hikey" => self.hikey = shifted,
            "key" => {
                self.lokey = shifted;
                self.hikey = shifted;
                self.center = Some(shifted as f32);
            }
            "pitch_keycenter" => self.center = Some(shifted.max(0) as f32),
            "sw_last" => self.r.sw_last = (k >= 0).then(|| u7(k)),
            "fil_keycenter" => self.r.fil_keycenter = k.max(0) as f32,
            _ => return false,
        }
        true
    }

    fn amp_opcode(&mut self, name: &str, value: &str) -> bool {
        let e = &mut self.r.env;
        match name {
            "volume" => self.volume_db = f(value, -144.0, 48.0).unwrap_or(0.0),
            "amplitude" => self.amplitude = f(value, 0.0, 100.0).unwrap_or(100.0),
            "amp_veltrack" => self.r.veltrack = f(value, -100.0, 100.0).unwrap_or(100.0) / 100.0,
            "pan" => self.r.pan = f(value, -100.0, 100.0).unwrap_or(0.0) / 100.0,
            "width" => self.r.width = f(value, -100.0, 100.0).unwrap_or(100.0) / 100.0,
            "ampeg_delay" => e.delay = f(value, 0.0, 100.0).unwrap_or(0.0),
            "ampeg_attack" => e.attack = f(value, 0.0, 100.0).unwrap_or(0.0),
            "ampeg_hold" => e.hold = f(value, 0.0, 100.0).unwrap_or(0.0),
            "ampeg_decay" => e.decay = f(value, 0.0, 100.0).unwrap_or(0.0),
            "ampeg_sustain" => e.sustain = f(value, 0.0, 100.0).unwrap_or(100.0) / 100.0,
            "ampeg_release" => e.release = f(value, 0.0, 100.0).unwrap_or(0.0),
            "rt_decay" => self.r.rt_decay = f(value, 0.0, 200.0).unwrap_or(0.0),
            _ => return false,
        }
        true
    }

    fn pitch_opcode(&mut self, name: &str, value: &str) -> bool {
        match name {
            "pitch_keytrack" => self.r.keytrack = f(value, -1200.0, 1200.0).unwrap_or(100.0),
            "tune" | "pitch" => self.tune = f(value, -9600.0, 9600.0).unwrap_or(0.0),
            "transpose" => self.transpose = f(value, -127.0, 127.0).unwrap_or(0.0),
            "lovel" => self.r.lovel = num(value).map_or(0, |v| u7(v.round() as i32)),
            "hivel" => self.r.hivel = num(value).map_or(127, |v| u7(v.round() as i32)),
            _ => return false,
        }
        true
    }

    fn play_opcode(&mut self, name: &str, value: &str) -> bool {
        match name {
            "loop_mode" | "loopmode" => {
                self.loop_mode = match value {
                    "no_loop" => Some(LoopMode::NoLoop),
                    "one_shot" => Some(LoopMode::OneShot),
                    "loop_continuous" => Some(LoopMode::Continuous),
                    "loop_sustain" => Some(LoopMode::Sustain),
                    _ => self.loop_mode,
                }
            }
            "loop_start" | "loopstart" => self.loop_start = frames(value),
            "loop_end" | "loopend" => self.loop_end = frames(value),
            "offset" => self.r.offset = frames(value).unwrap_or(0),
            "end" => self.end = num(value).map(|x| if x < 0.0 { 0 } else { x.min(1e15) as u64 + 1 }),
            "trigger" => {
                self.r.trigger = match value {
                    "release" | "release_key" => Trigger::Release,
                    "first" => Trigger::First,
                    "legato" => Trigger::Legato,
                    _ => Trigger::Attack,
                }
            }
            "group" => self.r.group = num(value).map_or(0, |v| v as i64),
            "off_by" | "offby" => self.r.off_by = num(value).map_or(0, |v| v as i64),
            "off_mode" => self.r.off_mode = if value == "normal" { OffMode::Normal } else { OffMode::Fast },
            "off_time" => {
                self.r.off_mode = OffMode::Time;
                self.r.off_time = f(value, 0.0, 100.0).unwrap_or(0.006);
            }
            "seq_length" => self.r.seq_length = num(value).map_or(1, |v| v.clamp(1.0, 100.0) as u8),
            "seq_position" => self.r.seq_position = num(value).map_or(1, |v| v.clamp(1.0, 100.0) as u8),
            "lorand" => self.r.lorand = f(value, 0.0, 1.0).unwrap_or(0.0),
            "hirand" => self.r.hirand = f(value, 0.0, 1.0).unwrap_or(1.0),
            "note_polyphony" => self.r.note_polyphony = num(value).map_or(0, |v| v.clamp(0.0, 255.0) as u8),
            "polyphony" => self.r.polyphony = num(value).map_or(0, |v| v.clamp(0.0, 255.0) as u8),
            _ => return false,
        }
        true
    }

    fn filter_opcode(&mut self, name: &str, value: &str, w: &mut Parsed) -> bool {
        match name {
            "fil_type" | "filtype" => {
                self.r.filter = match value {
                    "lpf_1p" => FilterKind::LowPass1,
                    "hpf_1p" => FilterKind::HighPass1,
                    "lpf_2p" => FilterKind::LowPass2,
                    "hpf_2p" => FilterKind::HighPass2,
                    "bpf_2p" => FilterKind::BandPass2,
                    "brf_2p" => FilterKind::BandReject2,
                    other => {
                        w.warnings.ignore(&format!("fil_type={other} (played as lpf_2p)"));
                        FilterKind::LowPass2
                    }
                }
            }
            "cutoff" => self.r.cutoff = f(value, 0.0, 100_000.0).unwrap_or(0.0),
            "resonance" => self.r.resonance = f(value, 0.0, 40.0).unwrap_or(0.0),
            "fil_keytrack" => self.r.fil_keytrack = f(value, -1200.0, 1200.0).unwrap_or(0.0),
            "fil_veltrack" => self.r.fil_veltrack = f(value, -9600.0, 9600.0).unwrap_or(0.0),
            _ => return false,
        }
        true
    }

    fn vel_curve_opcode(&mut self, name: &str, value: &str) -> bool {
        let Some(k) = name.strip_prefix("amp_velcurve_").and_then(|k| k.parse::<u8>().ok()).filter(|k| *k < 128) else { return false };
        if let Some(g) = f(value, 0.0, 1.0)
            && self.r.vel_curve.len() < super::program::MAX_CURVE_POINTS
        {
            self.r.vel_curve.retain(|p| p.0 != k);
            self.r.vel_curve.push((k, g));
        }
        true
    }

    fn mod_opcode(&mut self, name: &str, value: &str) -> bool {
        let Some((target, cc, is_curve)) = mod_opcode_name(name) else { return false };
        let Some(v) = num(value) else { return true };
        if is_curve {
            self.curves.retain(|(t, c, _)| (*t, *c) != (target, cc));
            self.curves.push((target, cc, v.clamp(0.0, 255.0) as u8));
            return true;
        }
        let amount = v.clamp(-1e6, 1e6) as f32;
        if let Some(m) = self.r.mods.iter_mut().find(|m| (m.target, m.cc) == (target, cc)) {
            m.amount = amount;
        } else if self.r.mods.len() < MAX_MODS {
            self.r.mods.push(CcMod { target, cc, amount, curve: 0 });
        } else {
            self.dropped = true;
        }
        true
    }

    fn cc_opcode(&mut self, name: &str, value: &str, p: &mut Parsed) -> bool {
        let n = |prefix: &str| name.strip_prefix(prefix).and_then(|n| n.parse::<u8>().ok()).filter(|n| *n < 128);
        let v = num(value).map_or(0, |v| u7(v.round() as i32));
        let mut set = |cc: u8, lo: Option<u8>, hi: Option<u8>| {
            let list = &mut self.r.conditions;
            if let Some(c) = list.iter_mut().find(|c| c.cc == cc) {
                c.lo = lo.unwrap_or(c.lo);
                c.hi = hi.unwrap_or(c.hi);
            } else if list.len() < MAX_CONDITIONS {
                list.push(CcRange { cc, lo: lo.unwrap_or(0), hi: hi.unwrap_or(127) });
            } else {
                self.dropped = true;
            }
        };
        if let Some(cc) = n("on_locc").or_else(|| n("on_hicc")) {
            let on = self.r.on_cc.get_or_insert(CcRange { cc, lo: 0, hi: 127 });
            on.cc = cc;
            if name.starts_with("on_lo") { on.lo = v } else { on.hi = v }
        } else if let Some(cc) = n("locc") {
            set(cc, Some(v), None);
        } else if let Some(cc) = n("hicc") {
            set(cc, None, Some(v));
        } else if name == "sw_lokey" || name == "sw_hikey" || name == "sw_default" {
            if let Some(k) = key(value).filter(|k| *k >= 0).map(u7) {
                match name {
                    "sw_default" => p.sw_default = Some(k),
                    _ => p.sw_range = Some(p.sw_range.map_or((k, k), |(lo, hi)| (lo.min(k), hi.max(k)))),
                }
            }
        } else {
            return false;
        }
        true
    }
}

/// Opcodes that only name things.
fn is_label(name: &str) -> bool {
    name.ends_with("_label") || name.starts_with("label_") || matches!(name, "name" | "image" | "ampeg_dynamic" | "count")
}

/// A region from its opcodes (global first, its own last). `None` without a `sample`.
pub(crate) fn compile(ops: &[(&str, &str)], control: &Control, p: &mut Parsed) -> Option<RegionSpec> {
    let mut b = Build {
        r: Region::default(),
        spec_sample: None,
        end: None,
        loop_mode: None,
        loop_start: None,
        loop_end: None,
        volume_db: 0.0,
        amplitude: 100.0,
        transpose: 0.0,
        tune: 0.0,
        lokey: 0,
        hikey: 127,
        center: None,
        curves: Vec::new(),
        dropped: false,
    };
    for &(name, value) in ops {
        if name == "sample" {
            b.spec_sample = Some(value.to_string());
            continue;
        }
        let known = b.key_opcode(name, value, control.note_offset)
            || b.amp_opcode(name, value)
            || b.pitch_opcode(name, value)
            || b.play_opcode(name, value)
            || b.filter_opcode(name, value, p)
            || b.cc_opcode(name, value, p)
            || b.mod_opcode(name, value)
            || b.vel_curve_opcode(name, value)
            || is_label(name);
        if !known {
            p.warnings.ignore(name);
        }
    }
    if b.dropped {
        p.warnings.ignore(&format!("controller conditions past {MAX_CONDITIONS} or modulations past {MAX_MODS} in one region"));
    }
    let sample = b.spec_sample?;
    if sample.starts_with('*') {
        p.warnings.ignore(&format!("sample={sample} (built-in generators are not played)"));
        return None;
    }
    let dir = control.default_path.replace('\\', "/");
    let path = if dir.is_empty() { sample.replace('\\', "/") } else { format!("{dir}/{}", sample.replace('\\', "/")) };
    let mut r = b.r;
    r.vel_curve.sort_by_key(|p| p.0);
    for (target, cc, curve) in b.curves {
        if let Some(m) = r.mods.iter_mut().find(|m| (m.target, m.cc) == (target, cc)) {
            m.curve = curve;
        }
    }
    r.key_trigger = b.lokey >= 0 && b.hikey >= 0;
    r.lokey = u7(b.lokey.min(b.hikey));
    r.hikey = u7(b.lokey.max(b.hikey));
    r.keycenter = b.center.unwrap_or(60.0);
    r.tune = b.tune + b.transpose * 100.0;
    r.gain = 10f32.powf(b.volume_db / 20.0) * b.amplitude / 100.0;
    let (lo, hi) = (r.lovel.min(r.hivel), r.lovel.max(r.hivel));
    (r.lovel, r.hivel) = (lo, hi);
    Some(RegionSpec { sample: path, region: r, end: b.end, loop_mode: b.loop_mode, loop_start: b.loop_start, loop_end: b.loop_end })
}

/// Where a region's sample landed in the packed audio, and how it was converted.
#[derive(Debug, Clone, Copy)]
pub struct Placement {
    /// First frame in the packed audio, and the sample's length there.
    pub start: u64,
    pub frames: u64,
    /// Packed rate / the file's rate.
    pub ratio: f64,
    /// The file's own loop (WAV `smpl`), in its frames, end exclusive.
    pub file_loop: Option<(u64, u64)>,
}

fn scaled(v: u64, ratio: f64) -> u64 {
    let x = v as f64 * ratio;
    if x.is_finite() && x > 0.0 { x.round().min(1e15) as u64 } else { 0 }
}

/// The finished region: frame values moved to the packed audio. A sample with a loop of its own
/// loops by default, as SFZ says.
pub fn place(spec: &RegionSpec, at: Placement) -> Region {
    let mut r = spec.region.clone();
    r.start = at.start;
    r.len = spec.end.map_or(at.frames, |e| scaled(e, at.ratio).min(at.frames));
    r.offset = scaled(r.offset, at.ratio).min(r.len);
    for m in r.mods.iter_mut().filter(|m| m.target == ModTarget::Offset) {
        m.amount *= at.ratio as f32;
    }
    let file = at.file_loop.map(|(s, e)| (scaled(s, at.ratio), scaled(e, at.ratio)));
    let start = spec.loop_start.map(|s| scaled(s, at.ratio)).or(file.map(|f| f.0)).unwrap_or(0);
    let end = spec.loop_end.map(|e| scaled(e.saturating_add(1), at.ratio)).or(file.map(|f| f.1)).unwrap_or(r.len);
    r.loop_end = end.min(r.len);
    r.loop_start = start.min(r.loop_end);
    r.loop_mode = spec.loop_mode.unwrap_or(if file.is_some() { LoopMode::Continuous } else { LoopMode::NoLoop });
    if matches!(r.loop_mode, LoopMode::Continuous | LoopMode::Sustain) && r.loop_end <= r.loop_start {
        r.loop_mode = LoopMode::NoLoop;
    }
    r
}
