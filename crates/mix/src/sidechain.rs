//! Sidechain keys: a Compressor insert whose [`SIDECHAIN_SOURCE`] parameter names another track
//! detects on that track's audio instead of its own input.
//!
//! The key is the source track's audio after its inserts and before its fader and mute, so a
//! muted "ghost" kick still keys. Keyed strips are processed after every other strip of the same
//! phase, reading the keys this block left. A key from a track that is itself keyed by another
//! track, from a missing or inactive track, or from the keyed track itself is not available: the
//! compressor then detects on its own input. Busses are not key sources.
//!
//! Keys are moved (never copied or allocated) out of the strips into the engine's store for the
//! block and moved back at its end, so the parallel strip pass only shares plain buffers.

use crate::strip::{PluginSlot, Strip};
use soundcraft_dsp::SIDECHAIN_SOURCE;
use soundcraft_model::{Insert, Session, Track, TrackId};

/// The keys of one block, as track id and planar audio.
pub(crate) type KeyStore = Vec<(TrackId, Vec<Vec<f32>>)>;

/// What a strip does with keys this block.
#[derive(Clone, Copy)]
pub(crate) struct Keys<'a> {
    /// Record this strip's audio as a key for the strips processed after it.
    pub(crate) capture: bool,
    store: &'a [(TrackId, Vec<Vec<f32>>)],
}

impl<'a> Keys<'a> {
    #[cfg(test)]
    pub(crate) const NONE: Keys<'static> = Keys { capture: false, store: &[] };

    pub(crate) fn new(capture: bool, store: &'a [(TrackId, Vec<Vec<f32>>)]) -> Self {
        Keys { capture, store }
    }

    fn get(&self, id: TrackId) -> Option<&'a [Vec<f32>]> {
        self.store.iter().find(|(t, _)| *t == id).map(|(_, k)| k.as_slice())
    }
}

/// The track an insert is keyed from, if any.
pub(crate) fn source(ins: &Insert) -> Option<TrackId> {
    let v = ins.params.get(SIDECHAIN_SOURCE).copied().filter(|v| v.is_finite() && *v >= 1.0)?;
    Some(TrackId(v.round() as u64))
}

/// The track has an active insert keyed from another track.
pub(crate) fn keyed(t: &Track) -> bool {
    t.mixer.inserts.iter().flatten().any(|i| i.active && !i.bypass && source(i).is_some_and(|s| s != t.id))
}

/// Any track in the session is keyed: only then are keys recorded.
pub(crate) fn any(s: &Session) -> bool {
    s.tracks.iter().any(keyed)
}

/// Hands the insert's key, when there is one this block, to its plugin before it processes.
pub(crate) fn feed(slot: &mut PluginSlot, ins: &Insert, t: &Track, keys: &Keys<'_>, frames: usize) {
    if let Some(key) = source(ins).filter(|s| *s != t.id).and_then(|s| keys.get(s)) {
        slot.plugin.sidechain(key, frames);
    }
}

/// Records the strip's audio (after its inserts, before its fader) as its key. Its buffers are
/// reserved in `sync`, so this does not allocate.
pub(crate) fn capture(strip: &mut Strip, frames: usize) {
    if strip.key.len() != strip.buf.len() {
        strip.key.resize_with(strip.buf.len(), Vec::new);
    }
    for (k, b) in strip.key.iter_mut().zip(strip.buf.iter()) {
        k.clear();
        k.extend_from_slice(b.get(..frames).unwrap_or(b));
    }
}

/// Moves a processed strip's key into the block's store.
pub(crate) fn store(store: &mut KeyStore, id: TrackId, strip: &mut Strip) {
    store.push((id, std::mem::take(&mut strip.key)));
}
