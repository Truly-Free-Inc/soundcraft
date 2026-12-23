//! A compiled SFZ instrument: every region with its sample's place in the packed audio, and the
//! instrument-wide settings, as the SFZ player plays it. The host stores it as the instrument's
//! state ([`Program::to_bytes`]), so a session reopens with the same mapping.

/// How a region's sample plays past its end and when the key is let go.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LoopMode {
    /// Plays once; letting the key go starts the release.
    #[default]
    NoLoop,
    /// Plays to the end whatever the key does.
    OneShot,
    /// Loops between the loop points until the voice has released.
    Continuous,
    /// Loops while the key is held, then plays on to the end.
    Sustain,
}

/// What starts a region.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Trigger {
    #[default]
    Attack,
    /// When the key is let go (after the sustain pedal, if it is down).
    Release,
    /// Only when no other key is held.
    First,
    /// Only when another key is held.
    Legato,
}

/// The region's filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FilterKind {
    #[default]
    None,
    LowPass1,
    LowPass2,
    HighPass1,
    HighPass2,
    BandPass2,
    BandReject2,
}

/// How a voice stops when another region's group chokes it (`off_by`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OffMode {
    /// A few milliseconds.
    #[default]
    Fast,
    /// Its own release.
    Normal,
    /// `off_time` seconds.
    Time,
}

/// A MIDI controller range a region needs (`loccN`/`hiccN`) or is started by (`on_loccN`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CcRange {
    pub cc: u8,
    pub lo: u8,
    pub hi: u8,
}

impl CcRange {
    pub fn contains(&self, value: f32) -> bool {
        value >= f32::from(self.lo) && value <= f32::from(self.hi)
    }
}

/// What a controller changes when a note starts (`<target>_onccN`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModTarget {
    /// Multiplies the amplitude by curve × amount %.
    Amplitude,
    /// Adds dB.
    Volume,
    /// Adds pan %.
    Pan,
    /// Adds `amp_veltrack` %.
    Veltrack,
    /// Add seconds (sustain: %).
    Delay,
    Attack,
    Hold,
    Decay,
    Sustain,
    Release,
    /// Adds frames of the packed audio.
    Offset,
    /// Adds cents.
    Tune,
}

/// One `<target>_onccN=amount` with its `<target>_curveccN` (0..=6, SFZ's predefined curves).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CcMod {
    pub target: ModTarget,
    pub cc: u8,
    pub amount: f32,
    pub curve: u8,
}

/// SFZ's predefined curves 0..=6 at `x` (0..=1): linear, bipolar, inverted, bipolar inverted,
/// square, square root, inverted square root. Others are linear.
pub fn curve(index: u8, x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    match index {
        1 => 2.0 * x - 1.0,
        2 => 1.0 - x,
        3 => 1.0 - 2.0 * x,
        4 => x * x,
        5 => x.sqrt(),
        6 => (1.0 - x).sqrt(),
        _ => x,
    }
}

/// Gain from `amp_velcurve_N` points at velocity `vel`: straight lines between them, from 0 at
/// velocity 0 and to 1 at 127 unless those are given.
pub fn velocity_curve(points: &[(u8, f32)], vel: u8) -> f32 {
    let mut lo = (0u8, 0.0f32);
    for &(v, g) in points {
        if v == vel {
            return g;
        }
        if v > vel {
            let span = f32::from(v - lo.0).max(1.0);
            return lo.1 + (g - lo.1) * f32::from(vel - lo.0) / span;
        }
        lo = (v, g);
    }
    let span = f32::from(127 - lo.0.min(127)).max(1.0);
    lo.1 + (1.0 - lo.1) * f32::from(vel.saturating_sub(lo.0)) / span
}

/// A `<curve>` table from its `vNNN` points: straight lines between them, 0 at 0 and 1 at 127
/// unless those are given.
pub fn curve_table(points: &[(u8, f32)]) -> Vec<f32> {
    let mut pts: Vec<(u8, f32)> = points.to_vec();
    pts.sort_by_key(|p| p.0);
    if pts.first().is_none_or(|p| p.0 != 0) {
        pts.insert(0, (0, 0.0));
    }
    if pts.last().is_none_or(|p| p.0 != 127) {
        pts.push((127, 1.0));
    }
    (0..128u8)
        .map(|i| {
            let hi = pts.iter().position(|p| p.0 >= i).unwrap_or(pts.len() - 1);
            let (b, lo) = (pts.get(hi).copied().unwrap_or((127, 1.0)), pts.get(hi.saturating_sub(1)).copied().unwrap_or((0, 0.0)));
            if b.0 == i || b.0 <= lo.0 { b.1 } else { lo.1 + (b.1 - lo.1) * f32::from(i - lo.0) / f32::from(b.0 - lo.0) }
        })
        .collect()
}

/// Most `amp_velcurve_N` points and `<curve>` tables kept.
pub const MAX_CURVE_POINTS: usize = 128;
pub const MAX_CURVES: usize = 256;

/// Most controller modulations a region keeps.
pub const MAX_MODS: usize = 16;

/// Amplitude envelope, in seconds (sustain 0..=1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Envelope {
    pub delay: f32,
    pub attack: f32,
    pub hold: f32,
    pub decay: f32,
    pub sustain: f32,
    pub release: f32,
}

impl Default for Envelope {
    fn default() -> Self {
        Self { delay: 0.0, attack: 0.0, hold: 0.0, decay: 0.0, sustain: 1.0, release: 0.0 }
    }
}

/// Most controller conditions a region keeps.
pub const MAX_CONDITIONS: usize = 8;

/// One region. Frame values count frames of the packed audio, at its rate.
#[derive(Debug, Clone, PartialEq)]
pub struct Region {
    /// First frame of the region's sample in the packed audio, and its length (after `end`).
    pub start: u64,
    pub len: u64,
    pub lokey: u8,
    pub hikey: u8,
    /// False for regions only a controller starts (`lokey=-1`).
    pub key_trigger: bool,
    pub lovel: u8,
    pub hivel: u8,
    pub keycenter: f32,
    /// Cents per key.
    pub keytrack: f32,
    /// Cents, with `transpose` folded in.
    pub tune: f32,
    /// Linear gain from `volume` and `amplitude`.
    pub gain: f32,
    /// -1..=1 (`amp_veltrack` / 100).
    pub veltrack: f32,
    /// -1..=1.
    pub pan: f32,
    /// Stereo width of a stereo sample, -1..=1 (1 as recorded, 0 mono, -1 swapped).
    pub width: f32,
    pub env: Envelope,
    pub loop_mode: LoopMode,
    /// Loop points relative to `start`; `loop_end` is exclusive.
    pub loop_start: u64,
    pub loop_end: u64,
    pub offset: u64,
    pub trigger: Trigger,
    pub group: i64,
    pub off_by: i64,
    pub off_mode: OffMode,
    pub off_time: f32,
    pub seq_length: u8,
    pub seq_position: u8,
    pub lorand: f32,
    pub hirand: f32,
    pub filter: FilterKind,
    pub cutoff: f32,
    /// dB.
    pub resonance: f32,
    pub fil_keytrack: f32,
    pub fil_keycenter: f32,
    pub fil_veltrack: f32,
    /// dB per second the key was held, taken off a release-triggered region.
    pub rt_decay: f32,
    /// The keyswitch the region needs (`sw_last`), if any.
    pub sw_last: Option<u8>,
    pub conditions: Vec<CcRange>,
    pub on_cc: Option<CcRange>,
    /// Controller values applied when a note starts.
    pub mods: Vec<CcMod>,
    /// `amp_velcurve_N` points (velocity, gain), sorted; empty: `veltrack` decides.
    pub vel_curve: Vec<(u8, f32)>,
    /// Most voices of this region's group on one key (0: no limit).
    pub note_polyphony: u8,
    /// Most voices of this region's group (0: no limit).
    pub polyphony: u8,
}

impl Default for Region {
    fn default() -> Self {
        Self {
            start: 0,
            len: 0,
            lokey: 0,
            hikey: 127,
            key_trigger: true,
            lovel: 0,
            hivel: 127,
            keycenter: 60.0,
            keytrack: 100.0,
            tune: 0.0,
            gain: 1.0,
            veltrack: 1.0,
            pan: 0.0,
            width: 1.0,
            env: Envelope::default(),
            loop_mode: LoopMode::NoLoop,
            loop_start: 0,
            loop_end: 0,
            offset: 0,
            trigger: Trigger::Attack,
            group: 0,
            off_by: 0,
            off_mode: OffMode::Fast,
            off_time: 0.006,
            seq_length: 1,
            seq_position: 1,
            lorand: 0.0,
            hirand: 1.0,
            filter: FilterKind::None,
            cutoff: 0.0,
            resonance: 0.0,
            fil_keytrack: 0.0,
            fil_keycenter: 60.0,
            fil_veltrack: 0.0,
            rt_decay: 0.0,
            sw_last: None,
            conditions: Vec::new(),
            on_cc: None,
            mods: Vec::new(),
            vel_curve: Vec::new(),
            note_polyphony: 0,
            polyphony: 0,
        }
    }
}

impl Region {
    /// Whether a note of `key` at `vel` falls in the region's ranges.
    pub fn matches(&self, key: u8, vel: u8) -> bool {
        self.key_trigger && (self.lokey..=self.hikey).contains(&key) && (self.lovel..=self.hivel).contains(&vel)
    }
}

/// A whole instrument.
#[derive(Debug, Clone, PartialEq)]
pub struct Program {
    pub name: String,
    pub regions: Vec<Region>,
    /// Keys that are keyswitches (`sw_lokey`..`sw_hikey` of every region).
    pub sw_range: Option<(u8, u8)>,
    pub sw_default: Option<u8>,
    /// Controller values before any arrive (`set_ccN`, `set_hdccN`), 0..=127.
    pub cc_init: Vec<f32>,
    /// What the instrument uses that the player ignores, for `sfz.info`.
    pub warnings: Vec<String>,
    /// `<curve>` tables by index, 128 values each.
    pub curves: Vec<(u8, Vec<f32>)>,
}

impl Default for Program {
    fn default() -> Self {
        Self {
            name: String::new(),
            regions: Vec::new(),
            sw_range: None,
            sw_default: None,
            cc_init: vec![0.0; 128],
            warnings: Vec::new(),
            curves: Vec::new(),
        }
    }
}

const MAGIC: &[u8; 8] = b"SCSFZ\0\x04\0";
/// Most regions a stored program may hold (the blob is hostile input).
pub const MAX_REGIONS: usize = 65_536;
const MAX_TEXT: usize = 1 << 16;
const MAX_WARNINGS: usize = 1024;

struct Writer(Vec<u8>);

impl Writer {
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn i64(&mut self, v: i64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn f32(&mut self, v: f32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn opt(&mut self, v: Option<u8>) {
        self.u8(u8::from(v.is_some()));
        self.u8(v.unwrap_or(0));
    }
    fn text(&mut self, s: &str) {
        let s = s.get(..s.len().min(MAX_TEXT)).unwrap_or("");
        self.u64(s.len() as u64);
        self.0.extend_from_slice(s.as_bytes());
    }
    fn cc(&mut self, c: CcRange) {
        self.u8(c.cc);
        self.u8(c.lo);
        self.u8(c.hi);
    }
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn take(&mut self, n: usize) -> Option<&[u8]> {
        let (head, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(head)
    }
    fn u8(&mut self) -> Option<u8> {
        self.take(1)?.first().copied()
    }
    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
    fn i64(&mut self) -> Option<i64> {
        Some(i64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
    fn f32(&mut self) -> Option<f32> {
        let v = f32::from_le_bytes(self.take(4)?.try_into().ok()?);
        v.is_finite().then_some(v)
    }
    fn opt(&mut self) -> Option<Option<u8>> {
        let some = self.u8()?;
        let v = self.u8()?;
        Some((some != 0).then_some(v))
    }
    fn count(&mut self, max: usize) -> Option<usize> {
        usize::try_from(self.u64()?).ok().filter(|n| *n <= max)
    }
    fn text(&mut self) -> Option<String> {
        let n = self.count(MAX_TEXT)?;
        Some(String::from_utf8_lossy(self.take(n)?).into_owned())
    }
    fn cc(&mut self) -> Option<CcRange> {
        Some(CcRange { cc: self.u8()?.min(127), lo: self.u8()?, hi: self.u8()? })
    }
    fn enum_of<T: Copy>(&mut self, all: &[T]) -> Option<T> {
        all.get(usize::from(self.u8()?)).copied()
    }
}

const LOOPS: [LoopMode; 4] = [LoopMode::NoLoop, LoopMode::OneShot, LoopMode::Continuous, LoopMode::Sustain];
const TRIGGERS: [Trigger; 4] = [Trigger::Attack, Trigger::Release, Trigger::First, Trigger::Legato];
const FILTERS: [FilterKind; 7] = [
    FilterKind::None,
    FilterKind::LowPass1,
    FilterKind::LowPass2,
    FilterKind::HighPass1,
    FilterKind::HighPass2,
    FilterKind::BandPass2,
    FilterKind::BandReject2,
];
const OFF_MODES: [OffMode; 3] = [OffMode::Fast, OffMode::Normal, OffMode::Time];
const TARGETS: [ModTarget; 12] = [
    ModTarget::Amplitude,
    ModTarget::Volume,
    ModTarget::Pan,
    ModTarget::Veltrack,
    ModTarget::Delay,
    ModTarget::Attack,
    ModTarget::Hold,
    ModTarget::Decay,
    ModTarget::Sustain,
    ModTarget::Release,
    ModTarget::Offset,
    ModTarget::Tune,
];

fn index_of<T: PartialEq>(all: &[T], v: &T) -> u8 {
    all.iter().position(|x| x == v).and_then(|i| u8::try_from(i).ok()).unwrap_or(0)
}

fn write_region(w: &mut Writer, r: &Region) {
    w.u64(r.start);
    w.u64(r.len);
    for v in [r.lokey, r.hikey, u8::from(r.key_trigger), r.lovel, r.hivel] {
        w.u8(v);
    }
    for v in [r.keycenter, r.keytrack, r.tune, r.gain, r.veltrack, r.pan, r.width] {
        w.f32(v);
    }
    let e = r.env;
    for v in [e.delay, e.attack, e.hold, e.decay, e.sustain, e.release] {
        w.f32(v);
    }
    w.u8(index_of(&LOOPS, &r.loop_mode));
    for v in [r.loop_start, r.loop_end, r.offset] {
        w.u64(v);
    }
    w.u8(index_of(&TRIGGERS, &r.trigger));
    w.i64(r.group);
    w.i64(r.off_by);
    w.u8(index_of(&OFF_MODES, &r.off_mode));
    w.f32(r.off_time);
    w.u8(r.seq_length);
    w.u8(r.seq_position);
    w.f32(r.lorand);
    w.f32(r.hirand);
    w.u8(index_of(&FILTERS, &r.filter));
    for v in [r.cutoff, r.resonance, r.fil_keytrack, r.fil_keycenter, r.fil_veltrack, r.rt_decay] {
        w.f32(v);
    }
    w.opt(r.sw_last);
    w.u8(u8::try_from(r.conditions.len().min(MAX_CONDITIONS)).unwrap_or(0));
    for c in r.conditions.iter().take(MAX_CONDITIONS) {
        w.cc(*c);
    }
    w.u8(u8::from(r.on_cc.is_some()));
    w.cc(r.on_cc.unwrap_or(CcRange { cc: 0, lo: 0, hi: 0 }));
    w.u8(r.note_polyphony);
    w.u8(r.polyphony);
    w.u8(u8::try_from(r.mods.len().min(MAX_MODS)).unwrap_or(0));
    for m in r.mods.iter().take(MAX_MODS) {
        w.u8(index_of(&TARGETS, &m.target));
        w.u8(m.cc);
        w.f32(m.amount);
        w.u8(m.curve);
    }
    w.u8(u8::try_from(r.vel_curve.len().min(MAX_CURVE_POINTS)).unwrap_or(0));
    for &(v, g) in r.vel_curve.iter().take(MAX_CURVE_POINTS) {
        w.u8(v);
        w.f32(g);
    }
}

fn read_region(rd: &mut Reader) -> Option<Region> {
    let mut r = Region { start: rd.u64()?, len: rd.u64()?, ..Region::default() };
    r.lokey = rd.u8()?;
    r.hikey = rd.u8()?;
    r.key_trigger = rd.u8()? != 0;
    r.lovel = rd.u8()?;
    r.hivel = rd.u8()?;
    for v in [&mut r.keycenter, &mut r.keytrack, &mut r.tune, &mut r.gain, &mut r.veltrack, &mut r.pan, &mut r.width] {
        *v = rd.f32()?;
    }
    let e = &mut r.env;
    for v in [&mut e.delay, &mut e.attack, &mut e.hold, &mut e.decay, &mut e.sustain, &mut e.release] {
        *v = rd.f32()?;
    }
    r.loop_mode = rd.enum_of(&LOOPS)?;
    r.loop_start = rd.u64()?;
    r.loop_end = rd.u64()?;
    r.offset = rd.u64()?;
    r.trigger = rd.enum_of(&TRIGGERS)?;
    r.group = rd.i64()?;
    r.off_by = rd.i64()?;
    r.off_mode = rd.enum_of(&OFF_MODES)?;
    r.off_time = rd.f32()?;
    r.seq_length = rd.u8()?.max(1);
    r.seq_position = rd.u8()?.max(1);
    r.lorand = rd.f32()?;
    r.hirand = rd.f32()?;
    r.filter = rd.enum_of(&FILTERS)?;
    for v in [&mut r.cutoff, &mut r.resonance, &mut r.fil_keytrack, &mut r.fil_keycenter, &mut r.fil_veltrack, &mut r.rt_decay] {
        *v = rd.f32()?;
    }
    r.sw_last = rd.opt()?;
    let n = usize::from(rd.u8()?);
    if n > MAX_CONDITIONS {
        return None;
    }
    for _ in 0..n {
        r.conditions.push(rd.cc()?);
    }
    let has_on = rd.u8()? != 0;
    let on = rd.cc()?;
    r.on_cc = has_on.then_some(on);
    r.note_polyphony = rd.u8()?;
    r.polyphony = rd.u8()?;
    let n = usize::from(rd.u8()?);
    if n > MAX_MODS {
        return None;
    }
    for _ in 0..n {
        r.mods.push(CcMod { target: rd.enum_of(&TARGETS)?, cc: rd.u8()?.min(127), amount: rd.f32()?, curve: rd.u8()? });
    }
    let n = usize::from(rd.u8()?);
    if n > MAX_CURVE_POINTS {
        return None;
    }
    for _ in 0..n {
        r.vel_curve.push((rd.u8()?.min(127), rd.f32()?));
    }
    Some(r)
}

impl Program {
    /// The program as the instrument's stored state.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut w = Writer(MAGIC.to_vec());
        w.text(&self.name);
        let sw = self.sw_range.unwrap_or((0, 0));
        w.u8(u8::from(self.sw_range.is_some()));
        w.u8(sw.0);
        w.u8(sw.1);
        w.opt(self.sw_default);
        for c in 0..128 {
            w.f32(self.cc_init.get(c).copied().unwrap_or(0.0));
        }
        let warnings = self.warnings.iter().take(MAX_WARNINGS);
        w.u64(warnings.len() as u64);
        for x in warnings {
            w.text(x);
        }
        let curves = self.curves.iter().take(MAX_CURVES);
        w.u64(curves.len() as u64);
        for (i, table) in curves {
            w.u8(*i);
            for k in 0..128 {
                w.f32(table.get(k).copied().unwrap_or(0.0));
            }
        }
        let regions = self.regions.iter().take(MAX_REGIONS);
        w.u64(regions.len() as u64);
        for r in regions {
            write_region(&mut w, r);
        }
        w.0
    }

    /// Reads [`Program::to_bytes`]; `None` for anything else.
    pub fn from_bytes(data: &[u8]) -> Option<Program> {
        let rest = data.strip_prefix(MAGIC.as_slice())?;
        let mut rd = Reader(rest);
        let mut p = Program { name: rd.text()?, ..Program::default() };
        let has_sw = rd.u8()? != 0;
        let (lo, hi) = (rd.u8()?, rd.u8()?);
        p.sw_range = has_sw.then_some((lo.min(hi), lo.max(hi)));
        p.sw_default = rd.opt()?;
        for c in &mut p.cc_init {
            *c = rd.f32()?.clamp(0.0, 127.0);
        }
        let n = rd.count(MAX_WARNINGS)?;
        for _ in 0..n {
            p.warnings.push(rd.text()?);
        }
        let n = rd.count(MAX_CURVES)?;
        for _ in 0..n {
            let i = rd.u8()?;
            let mut table = Vec::with_capacity(128);
            for _ in 0..128 {
                table.push(rd.f32()?);
            }
            p.curves.push((i, table));
        }
        let n = rd.count(MAX_REGIONS)?;
        for _ in 0..n {
            p.regions.push(read_region(&mut rd)?);
        }
        rd.0.is_empty().then_some(p)
    }
}
