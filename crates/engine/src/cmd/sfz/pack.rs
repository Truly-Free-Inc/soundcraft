//! An SFZ instrument made playable: its text parsed, the samples its regions use decoded,
//! converted to the session's rate and packed end to end into one buffer, and every region
//! pointed into it.

use std::collections::HashMap;
use std::path::Path;

use craft_audio::AudioBuffer;
use soundcraft_dsp::plugins::sfz::compile::{Placement, RegionSpec, place};
use soundcraft_dsp::plugins::sfz::parse::parse;
use soundcraft_dsp::plugins::sfz::program::{MAX_REGIONS, Program};

use super::archive::{MAX_FILE, Reader};
use crate::{EngineError, Result};

/// Most decoded sample values (frames × channels) one instrument may hold: 512 MiB of 32-bit
/// float audio. Everything is decoded when the instrument loads, since the audio thread may not
/// read files; `max_seconds` shortens long samples to fit.
pub(crate) const MAX_VALUES: usize = 128 << 20;
/// Silence between packed samples, so interpolation at one sample's edge never reads the next.
const GAP: usize = 8;
/// Fade at the end of a sample shortened by `max_seconds`.
const TRIM_FADE_SECS: f64 = 0.05;

/// A loaded instrument, ready for the session.
pub(crate) struct Packed {
    pub(crate) program: Program,
    pub(crate) audio: AudioBuffer,
    pub(crate) samples: usize,
    pub(crate) missing: Vec<String>,
    pub(crate) trimmed: usize,
}

/// One decoded sample's place in the packed audio.
type Placed = Option<Placement>;

struct Packer {
    rate: u32,
    channels: Vec<Vec<f32>>,
    max_seconds: Option<f64>,
    trimmed: usize,
}

/// The loop a WAV file's `smpl` chunk gives its first loop, end exclusive.
fn wav_loop(bytes: &[u8]) -> Option<(u64, u64)> {
    if bytes.get(..4)? != b"RIFF" || bytes.get(8..12)? != b"WAVE" {
        return None;
    }
    let mut at = 12usize;
    while let Some(head) = bytes.get(at..at + 8) {
        let size = u32::from_le_bytes(head.get(4..8)?.try_into().ok()?) as usize;
        let body = bytes.get(at + 8..(at + 8).saturating_add(size))?;
        if head.get(..4)? == b"smpl" {
            let loops = u32::from_le_bytes(body.get(28..32)?.try_into().ok()?);
            if loops == 0 {
                return None;
            }
            let start = u32::from_le_bytes(body.get(44..48)?.try_into().ok()?);
            let end = u32::from_le_bytes(body.get(48..52)?.try_into().ok()?);
            return (end > start).then_some((u64::from(start), u64::from(end) + 1));
        }
        at = at.saturating_add(8).saturating_add(size).saturating_add(size & 1);
    }
    None
}

impl Packer {
    fn values(&self) -> usize {
        self.channels.first().map_or(0, Vec::len) * self.channels.len().max(1)
    }

    fn widen_to_stereo(&mut self) {
        if self.channels.len() == 1
            && let Some(first) = self.channels.first().cloned()
        {
            self.channels.push(first);
        }
    }

    /// Shortens `buf` to `max_seconds`, fading out its end.
    fn trim(&mut self, buf: &mut AudioBuffer) {
        let Some(max) = self.max_seconds else { return };
        let keep = (max * f64::from(buf.sample_rate)) as usize;
        if buf.frames() <= keep {
            return;
        }
        let fade = ((TRIM_FADE_SECS * f64::from(buf.sample_rate)) as usize).min(keep).max(1);
        for c in &mut buf.channels {
            c.truncate(keep);
            let n = c.len();
            for (i, x) in c.iter_mut().skip(n.saturating_sub(fade)).enumerate() {
                *x *= 1.0 - (i + 1) as f32 / fade as f32;
            }
        }
        self.trimmed += 1;
    }

    /// Decodes a sample file and appends it.
    fn add(&mut self, name: &str, bytes: &[u8]) -> std::result::Result<Placement, Failure> {
        let ext = Path::new(name).extension().and_then(std::ffi::OsStr::to_str).map(str::to_ascii_lowercase);
        let (_, mut buf) = craft_audio::decode(bytes, ext.as_deref()).map_err(|e| Failure::Bad(e.to_string()))?;
        if buf.frames() == 0 || buf.num_channels() == 0 {
            return Err(Failure::Bad("no audio".into()));
        }
        let file_rate = buf.sample_rate.max(1);
        let file_loop = wav_loop(bytes);
        self.trim(&mut buf);
        buf.channels.truncate(2);
        let width = if buf.num_channels() == 2 { 2 } else { self.channels.len().max(1) };
        let at_rate = buf.frames() as f64 * f64::from(self.rate) / f64::from(file_rate);
        let widened = if width == 2 && self.channels.len() == 1 { self.values() } else { 0 };
        if (at_rate + GAP as f64) * width as f64 + (self.values() + widened) as f64 > MAX_VALUES as f64 {
            return Err(Failure::Full);
        }
        let buf = crate::io::at_rate(buf, self.rate, usize::MAX).map_err(|r| Failure::Bad(r.message("too large")))?;
        if width == 2 {
            self.widen_to_stereo();
        }
        if self.channels.is_empty() {
            self.channels = vec![Vec::new(); width];
        }
        let start = self.channels.first().map_or(0, Vec::len);
        let frames = buf.frames();
        for (c, dst) in self.channels.iter_mut().enumerate() {
            let src = buf.channels.get(c).or_else(|| buf.channels.first()).map_or(&[][..], Vec::as_slice);
            dst.extend_from_slice(src.get(..frames).unwrap_or(src));
            dst.extend(std::iter::repeat_n(0.0, GAP + frames - src.len().min(frames)));
        }
        Ok(Placement { start: start as u64, frames: frames as u64, ratio: f64::from(self.rate) / f64::from(file_rate), file_loop })
    }
}

/// Why a sample was not packed.
enum Failure {
    /// The instrument's audio budget is spent: the load fails.
    Full,
    /// This sample is unusable: its regions are dropped.
    Bad(String),
}

fn too_large() -> EngineError {
    EngineError::Io(format!(
        "the instrument's samples come to more than {} MiB of audio at the session's rate, the most one SFZ instrument may load: pass max_seconds to shorten its samples",
        (MAX_VALUES * 4) >> 20
    ))
}

/// Reads instrument `sfz` from `files` and packs its samples at `rate`.
pub(crate) fn pack(files: &Reader, sfz: &str, rate: u32, max_seconds: Option<f64>) -> Result<Packed> {
    let parsed = parse(files, sfz).ok_or_else(|| EngineError::Io(format!("{sfz}: not found")))?;
    if parsed.regions.len() > MAX_REGIONS {
        return Err(EngineError::Io(format!("{sfz}: more than {MAX_REGIONS} regions")));
    }
    let mut packer = Packer { rate, channels: Vec::new(), max_seconds, trimmed: 0 };
    let mut placed: HashMap<String, Placed> = HashMap::new();
    let mut missing = Vec::new();
    let mut regions = Vec::new();
    let mut warnings = parsed.warnings.lines();
    for spec in &parsed.regions {
        let at = match placed.get(&spec.sample) {
            Some(at) => *at,
            None => {
                let at = load_one(files, spec, &mut packer, &mut missing, &mut warnings)?;
                placed.insert(spec.sample.clone(), at);
                at
            }
        };
        if let Some(at) = at {
            regions.push(place(spec, at));
        }
    }
    if regions.is_empty() {
        return Err(EngineError::Io(format!("{sfz}: no region has a sample that plays ({} missing)", missing.len())));
    }
    let samples = placed.values().filter(|p| p.is_some()).count();
    let name = Path::new(sfz).file_stem().and_then(std::ffi::OsStr::to_str).unwrap_or("SFZ").to_string();
    let program =
        Program { name, regions, sw_range: parsed.sw_range, sw_default: parsed.sw_default, cc_init: parsed.cc_init, warnings, curves: parsed.curves };
    let audio = AudioBuffer { sample_rate: rate, channels: packer.channels };
    Ok(Packed { program, audio, samples, missing, trimmed: packer.trimmed })
}

/// Decodes the sample of `spec`. A missing or broken sample drops its regions with a warning; only
/// running out of room fails the load.
fn load_one(files: &Reader, spec: &RegionSpec, packer: &mut Packer, missing: &mut Vec<String>, warnings: &mut Vec<String>) -> Result<Placed> {
    let bytes = match files.read(&spec.sample, MAX_FILE) {
        Ok(b) => b,
        Err(e) => {
            missing.push(spec.sample.clone());
            warnings.push(format!("sample {}: {e}", spec.sample));
            return Ok(None);
        }
    };
    match packer.add(&spec.sample, &bytes) {
        Ok(at) => Ok(Some(at)),
        Err(Failure::Full) => Err(too_large()),
        Err(Failure::Bad(why)) => {
            missing.push(spec.sample.clone());
            warnings.push(format!("sample {}: {why}", spec.sample));
            Ok(None)
        }
    }
}
