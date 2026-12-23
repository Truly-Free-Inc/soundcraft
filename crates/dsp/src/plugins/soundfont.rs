//! SoundFont player: plays the presets of a SoundFont 2 (`.sf2`) file through `rustysynth`
//! (MIT, https://github.com/sinshu/rustysynth, a pure-Rust SoundFont synthesizer).
//!
//! The font itself lives in [`store`], loaded once per process; an instance holds its key in the
//! `font` parameter and picks a preset with `bank` and `program`. Each instance runs its own
//! synthesizer on MIDI channel 1 (bank numbers, drum banks such as 128 included, are sent as they
//! are), with up to 128 voices, the font's own reverb and chorus fed by the `reverb` and `chorus`
//! sends, and `gain` after it. Without a font, or with a key the store doesn't have, it is silent.

pub mod check;
#[doc(hidden)]
pub mod fixture;
mod limits;
pub mod store;

use std::sync::Arc;

use rustysynth::{Synthesizer, SynthesizerSettings};

use crate::params::{Params, lin, param_plumbing};
use crate::util::{Smoother, frames_in, sane_channels, sane_sr, sort_events};
use crate::{Category, ParamInfo, Plugin, PluginInfo, Unit, db_to_gain};

const FONT: usize = 0;
const BANK: usize = 1;
const PROGRAM: usize = 2;
const GAIN: usize = 3;
const REVERB: usize = 4;
const CHORUS: usize = 5;

static SOUNDFONT_PARAMS: [ParamInfo; 6] = [
    lin("font", "SoundFont", 0.0, 16_777_215.0, 0.0, Unit::None),
    lin("bank", "Bank", 0.0, 16_383.0, 0.0, Unit::None),
    lin("program", "Program", 0.0, 127.0, 0.0, Unit::None),
    lin("gain", "Gain", -48.0, 12.0, 0.0, Unit::Db),
    lin("reverb", "Reverb Send", 0.0, 100.0, 0.0, Unit::Percent),
    lin("chorus", "Chorus Send", 0.0, 100.0, 0.0, Unit::Percent),
];

pub static SOUNDFONT_INFO: PluginInfo = PluginInfo {
    id: "soundfont",
    name: "SoundFont Player",
    short_name: "SF2",
    category: Category::Instrument,
    params: &SOUNDFONT_PARAMS,
    is_instrument: true,
    audiosuite: false,
};

/// Events one block can carry; a full queue drops new note-ons and controllers, never a release.
const MAX_EVENTS: usize = 512;
const MAX_VOICES: usize = 128;
/// Longest stretch rendered at once; longer blocks render in pieces.
const SCRATCH: usize = 1024;

pub struct SoundFontPlayer {
    p: Params,
    sr: f32,
    ch: usize,
    gain: Smoother,
    synth: Option<Synthesizer>,
    font: Option<Arc<store::Font>>,
    /// The `font` key the synthesizer was built for (0: none yet).
    built: u32,
    /// The bank and program the synthesizer plays, as the last messages set them.
    bank: i32,
    program: i32,
    offline: bool,
    /// Bank, program and sends need sending to the synthesizer.
    dirty: bool,
    events: Vec<(usize, [u8; 3])>,
    left: Vec<f32>,
    right: Vec<f32>,
}

impl SoundFontPlayer {
    pub fn new() -> Self {
        Self {
            p: Params::new(&SOUNDFONT_PARAMS),
            sr: 48_000.0,
            ch: 2,
            gain: Smoother::new(1.0),
            synth: None,
            font: None,
            built: 0,
            bank: 0,
            program: 0,
            offline: false,
            dirty: true,
            events: Vec::with_capacity(MAX_EVENTS),
            left: vec![0.0; SCRATCH],
            right: vec![0.0; SCRATCH],
        }
    }

    fn update(&mut self) {
        self.gain.set(db_to_gain(self.p.v(GAIN)));
        self.dirty = true;
    }

    fn key(&self) -> u32 {
        let v = self.p.v(FONT);
        if v.is_finite() && v >= 0.5 { v.round() as u32 } else { 0 }
    }

    /// Builds the synthesizer when the font changed. In realtime it never waits: while another
    /// thread holds the store, it tries again on the next block. Returns `false` while it waits.
    fn resolve(&mut self) -> bool {
        let key = self.key();
        if key == self.built {
            return true;
        }
        if key == 0 {
            self.synth = None;
            self.font = None;
            self.built = 0;
            return true;
        }
        let found = if self.offline {
            store::get(key)
        } else {
            let Some(found) = store::try_get(key) else { return false };
            found
        };
        self.built = key;
        self.synth = found.as_ref().and_then(|f| {
            let mut settings = SynthesizerSettings::new(self.sr.clamp(16_000.0, 192_000.0) as i32);
            settings.maximum_polyphony = MAX_VOICES;
            Synthesizer::new(&f.font, &settings).ok()
        });
        self.font = found;
        self.dirty = true;
        true
    }

    /// `false` for a note-on the font can't play at this rate without overrunning a sample loop.
    fn playable(&self, key: u8) -> bool {
        self.font.as_ref().is_none_or(|f| self.sr > f.limits.min_rate(self.bank, self.program, key))
    }

    /// Sends bank, program and the effect sends.
    fn apply_settings(&mut self) {
        let Some(s) = self.synth.as_mut() else { return };
        let percent_to_cc = |v: f32| (v.clamp(0.0, 100.0) * 1.27).round() as i32;
        self.bank = self.p.v(BANK).round() as i32;
        self.program = self.p.v(PROGRAM).round() as i32;
        s.process_midi_message(0, 0xB0, 0x00, self.bank);
        s.process_midi_message(0, 0xC0, self.program, 0);
        s.process_midi_message(0, 0xB0, 0x5B, percent_to_cc(self.p.v(REVERB)));
        s.process_midi_message(0, 0xB0, 0x5D, percent_to_cc(self.p.v(CHORUS)));
        self.dirty = false;
    }

    fn push(&mut self, offset: usize, msg: [u8; 3]) {
        if self.events.len() < MAX_EVENTS {
            self.events.push((offset, msg));
            return;
        }
        let release = matches!(msg[0] & 0xF0, 0x80) || (msg[0] & 0xF0 == 0x90 && msg[2] == 0) || (msg[0] & 0xF0 == 0xB0 && msg[1] >= 120);
        if release && let Some(last) = self.events.last_mut() {
            *last = (offset, msg);
        }
    }

    /// Renders frames `from..to` of the block into `io`: left and right, or their mix on one channel.
    fn render(&mut self, io: &mut [Vec<f32>], from: usize, to: usize) {
        let Some(s) = self.synth.as_mut() else { return };
        let mut at = from;
        while at < to {
            let n = (to - at).min(SCRATCH);
            let (Some(l), Some(r)) = (self.left.get_mut(..n), self.right.get_mut(..n)) else { return };
            s.render(l, r);
            let (first, rest) = io.split_at_mut(1.min(io.len()));
            let x = first.first_mut().and_then(|c| c.get_mut(at..at + n));
            let y = rest.first_mut().and_then(|c| c.get_mut(at..at + n));
            match (x, y) {
                (Some(x), Some(y)) => {
                    for (((x, y), a), b) in x.iter_mut().zip(y.iter_mut()).zip(l.iter()).zip(r.iter()) {
                        let g = self.gain.next();
                        *x = a * g;
                        *y = b * g;
                    }
                }
                (Some(x), None) => {
                    for ((x, a), b) in x.iter_mut().zip(l.iter()).zip(r.iter()) {
                        *x = 0.5 * (a + b) * self.gain.next();
                    }
                }
                _ => return,
            }
            at += n;
        }
    }
}

impl Default for SoundFontPlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin for SoundFontPlayer {
    param_plumbing!(SOUNDFONT_INFO);

    fn prepare(&mut self, sample_rate: f32, _max_block: usize, channels: usize) {
        self.sr = sane_sr(sample_rate);
        self.ch = sane_channels(channels);
        self.gain.set_time(20.0, self.sr);
        self.update();
        // Rebuild for the new rate on the next block.
        self.built = 0;
        self.synth = None;
        self.events.clear();
    }

    fn set_offline(&mut self, offline: bool) {
        self.offline = offline;
    }

    fn reset(&mut self) {
        if let Some(s) = self.synth.as_mut() {
            s.reset();
        }
        self.events.clear();
        self.gain.snap();
        self.dirty = true;
    }

    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let ch = self.ch.min(io.len());
        let frames = frames_in(io, frames, ch);
        for b in io.iter_mut().take(ch) {
            b.iter_mut().take(frames).for_each(|x| *x = 0.0);
        }
        if !self.resolve() {
            // The font isn't to hand yet: its notes start with the next block.
            self.events.iter_mut().for_each(|e| e.0 = 0);
            return;
        }
        if self.dirty {
            self.apply_settings();
        }
        sort_events(&mut self.events, |e| e.0);
        let io = io.get_mut(..ch).unwrap_or_default();
        let mut pos = 0;
        for i in 0..self.events.len() {
            let Some(&(offset, [status, d1, d2])) = self.events.get(i) else { break };
            let at = offset.min(frames);
            if at > pos {
                self.render(io, pos, at);
                pos = at;
            }
            match (status & 0xF0, d1) {
                (0x90, key) if d2 > 0 && !self.playable(key) => continue,
                (0xB0, 0x00) => self.bank = i32::from(d2),
                (0xC0, program) => self.program = i32::from(program),
                _ => {}
            }
            if let Some(s) = self.synth.as_mut() {
                s.process_midi_message(0, i32::from(status & 0xF0), i32::from(d1), i32::from(d2));
            }
        }
        self.events.clear();
        self.render(io, pos, frames);
    }

    fn tail_samples(&self) -> usize {
        // Releases and the font's reverb: a few seconds covers ordinary fonts.
        (self.sr * 4.0) as usize
    }

    fn note_on(&mut self, offset: usize, note: u8, velocity: u8) {
        self.push(offset, [0x90, note.min(127), velocity.min(127)]);
    }

    fn note_off(&mut self, offset: usize, note: u8) {
        self.push(offset, [0x80, note.min(127), 0]);
    }

    /// Controllers, program changes and pitch bend from the track. A program change here lasts
    /// until `bank`, `program` or a send next changes. Data entry and (N)RPN selects are not
    /// passed on: they could widen the pitch bend range past what `limits` allows for.
    fn midi(&mut self, offset: usize, msg: [u8; 3]) {
        let data_entry = msg[0] & 0xF0 == 0xB0 && matches!(msg[1], 6 | 38 | 98..=101);
        if matches!(msg[0] & 0xF0, 0x80 | 0x90 | 0xB0 | 0xC0 | 0xE0) && !data_entry {
            self.push(offset, [msg[0] & 0xF0, msg[1] & 0x7F, msg[2] & 0x7F]);
        }
    }

    fn all_notes_off(&mut self) {
        self.push(0, [0xB0, 0x7B, 0]);
    }
}

#[cfg(test)]
mod tests;
