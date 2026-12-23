//! The long analysis commands (`audio.analyze`, `audio.transcribe`, `audio.separate`) as work done
//! a bounded slice at a time. [`Engine::execute`] runs a job to the end at once; an interactive
//! host instead calls [`Work::step`] once per frame (or until its frame budget is spent) so it keeps
//! drawing and answering other requests, then applies the result with [`Engine::execute_with`] and
//! [`finish`], which makes any change one undo step like an ordinary command.
use crate::cmd::audio_analysis::Region;
use crate::{Engine, EngineError, Result};
use serde_json::Value;
use soundcraft_dsp::analysis::{Downsampler, separate::Hpss};

/// What a finished job produced: a reply, or a change to apply to the session.
pub enum Done {
    Value(Value),
    Apply(Box<dyn FnOnce(&mut Engine) -> Result<Value>>),
}

/// A command's work, advanced a slice at a time.
pub trait Work {
    /// Does one bounded slice of the work; `Some` once it is finished.
    fn step(&mut self) -> Result<Option<Done>>;
}

/// Commands that run as jobs.
pub const COMMANDS: [&str; 3] = ["audio.analyze", "audio.transcribe", "audio.separate"];

pub fn is_job(id: &str) -> bool {
    COMMANDS.contains(&id)
}

/// Checks `params` and starts command `id`'s work; nothing in the session changes yet.
pub fn start(e: &Engine, id: &str, params: &Value) -> Result<Box<dyn Work>> {
    match id {
        "audio.analyze" => crate::cmd::audio_analysis::start(e, params),
        "audio.transcribe" => crate::cmd::audio_transcribe::start(e, params),
        "audio.separate" => crate::cmd::audio_separate::start(e, params),
        _ => Err(EngineError::UnknownCommand(id.to_string())),
    }
}

/// Applies a finished job's result (inside [`Engine::execute_with`], so a change is one undo step).
pub fn finish(e: &mut Engine, done: Done) -> Result<Value> {
    match done {
        Done::Value(v) => Ok(v),
        Done::Apply(f) => f(e),
    }
}

/// Runs command `id` to the end at once: what [`Engine::execute`] does for it.
pub(crate) fn run(e: &mut Engine, id: &str, params: &Value) -> Result<Value> {
    let mut work = start(e, id, params)?;
    loop {
        if let Some(done) = work.step()? {
            return finish(e, done);
        }
    }
}

pub(crate) fn lost(id: &str) -> EngineError {
    EngineError::Internal(id.to_string(), "a job stage ran out of order".into())
}

/// Walks `0..end` a piece at a time.
#[derive(Debug, Clone, Default)]
pub(crate) struct Cursor {
    pos: usize,
    end: usize,
}

impl Cursor {
    pub fn new(end: usize) -> Self {
        Self { pos: 0, end }
    }

    /// The next `n` positions (at least one), or None at the end.
    pub fn next(&mut self, n: usize) -> Option<std::ops::Range<usize>> {
        if self.pos >= self.end {
            return None;
        }
        let r = self.pos..(self.pos + n.max(1)).min(self.end);
        self.pos = r.end;
        Some(r)
    }
}

/// The first stage of every job: the region's mono mix at full rate and, when wanted, the
/// analysis signal (mono at the analysis rate).
pub(crate) struct Prep {
    pub region: Region,
    pub mono: Vec<f32>,
    pub x: Vec<f32>,
    down: Option<Downsampler>,
    cur: Cursor,
}

impl Prep {
    pub fn new(region: Region, analysis: bool) -> Self {
        let len = region.to - region.from;
        let down = analysis.then(|| Downsampler::new(region.sr));
        Self { mono: Vec::with_capacity(len), x: Vec::new(), down, cur: Cursor::new(len), region }
    }

    /// One slice: 5 s of audio. True when done.
    pub fn step(&mut self) -> bool {
        let chunk = self.region.sr as usize * 5;
        let Some(r) = self.cur.next(chunk) else {
            if let Some(d) = self.down.take() {
                self.x = d.finish();
            }
            return true;
        };
        let ch = self.region.channels();
        let k = ch.len().max(1) as f32;
        let start = self.mono.len();
        self.mono.extend(r.clone().map(|i| ch.iter().map(|c| c.get(i).copied().unwrap_or(0.0)).sum::<f32>() / k));
        if let Some(d) = &mut self.down {
            d.feed(&self.mono[start..]);
        }
        false
    }
}

/// Runs [`Hpss`] pass by pass, a bounded piece per step.
pub(crate) struct HpssRun {
    pub hpss: Hpss,
    pass: u8,
    cur: Cursor,
}

impl HpssRun {
    pub fn new(len: usize, sample_rate: f32) -> Self {
        let hpss = Hpss::new(len, sample_rate);
        let cur = Cursor::new(hpss.frames());
        Self { hpss, pass: 0, cur }
    }

    /// One slice of the current pass. True when all four are done.
    pub fn step(&mut self, x: &[f32]) -> bool {
        let (frames, bins) = (self.hpss.frames(), self.hpss.bins());
        let n = (bins - 1) * 2;
        // Pieces sized for a few milliseconds each.
        let size = match self.pass {
            0 => (1 << 20) / n,
            1 => 150_000 / frames.max(1),
            2 => 150_000 / bins,
            _ => (1 << 19) / n,
        };
        let Some(r) = self.cur.next(size) else {
            self.pass += 1;
            self.cur = Cursor::new(if self.pass == 1 { bins } else { frames });
            return self.pass > 3;
        };
        match self.pass {
            0 => self.hpss.analyse(x, r),
            1 => self.hpss.harmonic(r),
            2 => self.hpss.percussive(r),
            _ => self.hpss.synthesise(r),
        }
        false
    }
}
