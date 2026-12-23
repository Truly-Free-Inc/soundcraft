//! The SoundFonts loaded in this process, shared by every session and every instance.
//!
//! A font is parsed once and kept here, keyed by a small number (1, 2, …) that a `soundfont`
//! instrument holds as its `font` parameter, so a session document (and every undo snapshot of
//! it) carries a number rather than megabytes. The original file bytes stay beside the parsed
//! font so a session can save them. Loading the same bytes again returns the same key.
//!
//! The store keeps every font for the life of the process: an instance never holds the last
//! reference, so a font is never freed on the audio thread.

use std::sync::{Arc, Mutex, MutexGuard, TryLockError};

use rustysynth::SoundFont;

/// Largest SoundFont accepted, in bytes. Memory in use is about twice this (the file kept for
/// saving plus its parsed samples).
pub const MAX_FONT_BYTES: usize = 512 << 20;

/// Most fonts the store holds; keys stay well inside the integers an `f32` parameter holds exactly.
const MAX_FONTS: usize = 4096;

/// One loaded SoundFont.
pub struct Font {
    /// The file name it was loaded from (`FluidR3_GM.sf2`).
    pub name: String,
    /// The original file, kept so a session that uses it can save it.
    pub bytes: Arc<[u8]>,
    pub(crate) font: Arc<SoundFont>,
    pub(crate) limits: super::limits::Limits,
    digest: u64,
}

/// A preset of a font: what bank and program select it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preset {
    pub bank: u16,
    pub program: u8,
    pub name: String,
}

impl Font {
    /// Every preset, by bank then program.
    pub fn presets(&self) -> Vec<Preset> {
        let mut out: Vec<Preset> = self
            .font
            .get_presets()
            .iter()
            .filter_map(|p| {
                let bank = u16::try_from(p.get_bank_number()).ok()?;
                let program = u8::try_from(p.get_patch_number()).ok().filter(|x| *x < 128)?;
                Some(Preset { bank, program, name: p.get_name().trim().to_string() })
            })
            .collect();
        out.sort_by_key(|p| (p.bank, p.program));
        out.dedup_by_key(|p| (p.bank, p.program));
        out
    }

    /// The name of the preset at `bank`/`program`, if the font has one.
    pub fn preset_name(&self, bank: u16, program: u8) -> Option<String> {
        self.font
            .get_presets()
            .iter()
            .find(|p| p.get_bank_number() == i32::from(bank) && p.get_patch_number() == i32::from(program))
            .map(|p| p.get_name().trim().to_string())
    }

    /// The name stored inside the file (`INAM`), which may differ from the file name.
    pub fn title(&self) -> String {
        self.font.get_info().get_bank_name().trim().to_string()
    }

    /// Keys the player leaves silent in the preset at `bank`/`program` at synthesizer rate
    /// `rate`: their highest pitch would step past a sample loop (see `limits`).
    pub fn silent_keys(&self, bank: u16, program: u8, rate: f32) -> Vec<u8> {
        (0..128u8).filter(|k| rate <= self.limits.min_rate(i32::from(bank), i32::from(program), *k)).collect()
    }

    /// Bytes of sample data the parsed font holds.
    pub fn sample_bytes(&self) -> usize {
        self.font.get_wave_data().len() * 2
    }
}

static STORE: Mutex<Vec<Arc<Font>>> = Mutex::new(Vec::new());

fn store() -> MutexGuard<'static, Vec<Arc<Font>>> {
    STORE.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// FNV-1a over the bytes: tells a font already loaded from a new one.
fn digest(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01b3))
}

/// Parses `bytes` (a `.sf2` file called `name`) and keeps it. Returns its key and the font; the
/// same bytes loaded before return the earlier key. Refuses what is not a SoundFont 2 file, a
/// compressed SoundFont 3, a file over [`MAX_FONT_BYTES`], or one whose tables point outside it.
pub fn add(name: &str, bytes: Vec<u8>) -> Result<(u32, Arc<Font>), String> {
    if bytes.len() > MAX_FONT_BYTES {
        return Err(format!("{name}: {} MiB is over the {} MiB a SoundFont may be", bytes.len() >> 20, MAX_FONT_BYTES >> 20));
    }
    let d = digest(&bytes);
    if let Some(found) = find(&store(), &bytes, d) {
        return Ok(found);
    }
    super::check::check(&bytes).map_err(|why| format!("{name}: not a usable SoundFont: {why}"))?;
    let font = SoundFont::new(&mut bytes.as_slice()).map_err(|err| format!("{name}: not a usable SoundFont: {err:?}"))?;
    if font.get_presets().is_empty() {
        return Err(format!("{name}: the SoundFont has no presets"));
    }
    let mut all = store();
    // Another thread may have added the same bytes while this one parsed.
    if let Some(found) = find(&all, &bytes, d) {
        return Ok(found);
    }
    if all.len() >= MAX_FONTS {
        return Err(format!("{name}: {MAX_FONTS} SoundFonts are loaded already"));
    }
    let limits = super::limits::Limits::new(&font);
    let font = Arc::new(Font { name: unique_name(&all, name), bytes: Arc::from(bytes), font: Arc::new(font), limits, digest: d });
    all.push(Arc::clone(&font));
    Ok((u32::try_from(all.len()).unwrap_or(u32::MAX), font))
}

/// `name`, or `name (2).sf2`… when another font already has it, so saved files never collide.
fn unique_name(all: &[Arc<Font>], name: &str) -> String {
    let taken = |n: &str| all.iter().any(|f| f.name.eq_ignore_ascii_case(n));
    if !taken(name) {
        return name.to_string();
    }
    let (stem, ext) = name.rsplit_once('.').unwrap_or((name, "sf2"));
    (2..).map(|i| format!("{stem} ({i}).{ext}")).find(|n| !taken(n)).unwrap_or_else(|| name.to_string())
}

fn find(all: &[Arc<Font>], bytes: &[u8], d: u64) -> Option<(u32, Arc<Font>)> {
    let i = all.iter().position(|f| f.digest == d && *f.bytes == *bytes)?;
    Some((u32::try_from(i + 1).ok()?, Arc::clone(all.get(i)?)))
}

/// The font with key `key`.
pub fn get(key: u32) -> Option<Arc<Font>> {
    let i = usize::try_from(key).ok()?.checked_sub(1)?;
    store().get(i).cloned()
}

/// [`get`] without waiting, for the audio thread: `None` while another thread holds the store.
pub(crate) fn try_get(key: u32) -> Option<Option<Arc<Font>>> {
    let all = match STORE.try_lock() {
        Ok(all) => all,
        Err(TryLockError::Poisoned(p)) => p.into_inner(),
        Err(TryLockError::WouldBlock) => return None,
    };
    let i = usize::try_from(key).ok().and_then(|k| k.checked_sub(1));
    Some(i.and_then(|i| all.get(i).cloned()))
}

/// Every loaded font with its key.
pub fn all() -> Vec<(u32, Arc<Font>)> {
    store().iter().enumerate().map(|(i, f)| (u32::try_from(i + 1).unwrap_or(u32::MAX), Arc::clone(f))).collect()
}
