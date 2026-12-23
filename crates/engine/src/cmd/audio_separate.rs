//! `audio.separate`: harmonic, percussive and bass parts of an audio clip or asset as new muted
//! tracks. Runs as a job (`crate::jobs`); the algorithm is in `soundcraft_dsp::analysis::separate`.
use super::audio_analysis::{Region, region};
use super::{CommandSpec, always, bad};

use crate::jobs::{Done, HpssRun, Work};
use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_dsp::analysis::separate;
use soundcraft_model::{ChannelFormat, Clip, FileFormat, TrackKind};

const MAX_SEPARATE_SECS: f64 = 60.0;
/// Working memory `audio.separate` may use per channel.
const MAX_SEPARATE_BYTES: u64 = 512 << 20;
const PARTS: [&str; 4] = ["percussive", "harmonic", "bass", "rest"];

pub fn specs() -> Vec<CommandSpec> {
    vec![cmd!(
        "audio.separate",
        "Separate Audio Parts",
        [],
        None,
        "{clip | asset, startSec?, endSec?, parts?: [percussive, harmonic, bass, rest] (all)} → {parts: [{part, track, clip, asset}], durationSec, atSec} — a rough split by median filtering, NOT neural stem separation: there is no vocals stem, and hits and tones bleed into each other. percussive + harmonic = the original; bass (the harmonic part below 200 Hz) + rest = harmonic. Each part becomes a new audio file and a clip on a new muted audio track, placed where the audio read sits on the timeline (the clip's position plus startSec; for an asset, startSec), so separations of consecutive regions line up; all in one undo step. At most 60 s per call (split longer audio with startSec/endSec); runs a slice at a time, so the app keeps answering other requests",
        always,
        |e, p| crate::jobs::run(e, "audio.separate", p)
    )]
}

pub(crate) fn start(e: &Engine, p: &Value) -> Result<Box<dyn Work>> {
    let id = "audio.separate";
    let wanted: Vec<&'static str> = match p.get("parts").filter(|v| !v.is_null()) {
        None => PARTS.to_vec(),
        Some(v) => {
            let arr = v.as_array().ok_or_else(|| bad(id, "`parts` must be an array"))?;
            let mut out = Vec::new();
            for x in arr {
                let name = x
                    .as_str()
                    .and_then(|n| PARTS.iter().find(|p| **p == n))
                    .ok_or_else(|| bad(id, format!("unknown part {x}: use percussive, harmonic, bass or rest")))?;
                if !out.contains(name) {
                    out.push(*name);
                }
            }
            out
        }
    };
    if wanted.is_empty() {
        return Err(bad(id, "`parts` names no part"));
    }
    let r = region(e, id, p, MAX_SEPARATE_SECS)?;
    if separate::working_bytes(r.to - r.from, r.sr as f32) > MAX_SEPARATE_BYTES {
        return Err(bad(id, "too much audio to separate at this sample rate: pass a shorter startSec/endSec"));
    }
    let channel = r.channels().first().map(|c| c.to_vec()).unwrap_or_default();
    Ok(Box::new(Separate { wanted, channel, index: 0, run: None, parts: vec![Vec::new(); PARTS.len()], region: r }))
}

struct Separate {
    wanted: Vec<&'static str>,
    region: Region,
    /// The channel being split, and its index.
    channel: Vec<f32>,
    index: usize,
    run: Option<HpssRun>,
    /// Per part (in `PARTS` order), the finished channels.
    parts: Vec<Vec<Vec<f32>>>,
}

impl Work for Separate {
    fn step(&mut self) -> Result<Option<Done>> {
        let sr = self.region.sr as f32;
        let count = self.region.channels().len();
        if self.index < count {
            let run = self.run.get_or_insert_with(|| HpssRun::new(self.channel.len(), sr));
            if run.step(&self.channel) {
                if let Some(done) = self.run.take() {
                    let hp = done.hpss.finish();
                    let bass = separate::low_pass(&hp.harmonic, separate::BASS_HZ, sr);
                    let rest: Vec<f32> = hp.harmonic.iter().zip(&bass).map(|(h, b)| h - b).collect();
                    for (slot, part) in self.parts.iter_mut().zip([hp.percussive, hp.harmonic, bass, rest]) {
                        slot.push(part);
                    }
                }
                self.index += 1;
                self.channel = self.region.channels().get(self.index).map(|c| c.to_vec()).unwrap_or_default();
            }
            return Ok(None);
        }
        let (r, wanted, parts) = (&self.region, self.wanted.clone(), std::mem::take(&mut self.parts));
        let (name, at, frames, rate, secs) = (r.name.clone(), r.at, (r.to - r.from) as i64, r.sr, r.secs());
        Ok(Some(Done::Apply(Box::new(move |e: &mut Engine| {
            let s = e.session_mut();
            let mut made = Vec::new();
            for (part, channels) in PARTS.iter().zip(parts) {
                if !wanted.contains(part) {
                    continue;
                }
                let label = format!("{name} {part}");
                let nch = channels.len();
                let src = crate::io::add_source(s, &label, craft_audio::AudioBuffer { sample_rate: rate, channels }, None, FileFormat::Wav);
                let t = s.add_track(TrackKind::Audio, ChannelFormat::for_channels(nch), Some(&label));
                if let Some(tr) = s.track_mut(t) {
                    tr.mixer.mute = true;
                }
                let cid = s.new_clip_id();
                crate::edit::place_clip(s, t, Clip::audio(cid, label, src, 0, at, frames));
                made.push(json!({"part": part, "track": t, "clip": cid, "asset": src}));
            }
            Ok(json!({"parts": made, "durationSec": secs, "atSec": at as f64 / f64::from(rate.max(1))}))
        }))))
    }
}
