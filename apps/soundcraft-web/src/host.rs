//! Host modes: a page that runs SoundCraft (in an `<iframe>` with `?host=parent`, or in its own
//! document with `data-host="page"` on the canvas) opens files in it, stores what it saves instead of
//! the browser downloading them, and hears whether the session has unsaved changes. The messages and
//! both transports are `craft-web-host`'s (storytold/craft-libs#358), the contract every Craft app's
//! web build speaks, with the `soundcraft:` prefix; this module is SoundCraft's part of it.
//!
//! - `soundcraft:ready` once the app runs. SoundCraft reads bytes, so it says `file: false`.
//! - `soundcraft:open` opens the file as a dropped file would: a session (`.scraftz`, `.scraft`)
//!   opens (asking first when the open one has changes), MIDI and audio import into the session.
//!   One with no name, over [`MAX_OPEN_BYTES`], sent as a `File`, or unreadable is refused with
//!   `soundcraft:failed`.
//! - `soundcraft:save` carries every file SoundCraft would otherwise download. A session bundle is
//!   a Save when it keeps the name the session had when the frame began, else a Save As; anything
//!   else (bounces, exports) is an export, posted only to a host that answered `ready` with
//!   `export: true` and downloaded otherwise. Session saves carry an `id`.
//! - `soundcraft:dirty` whenever unsaved changes appear or go away. A session save counts as unsaved
//!   until the host answers `saved` for its `id`.

use std::cell::RefCell;

use craft_web_host::SaveKind;
use craft_web_host::web::{BytesRefused, FileData, Host, Message};
use soundcraft_engine::Engine;

/// The app id in the host messages (`soundcraft:ready`).
const APP: &str = "soundcraft";

/// The largest file taken from the host page, refused before it is copied into the app's memory.
const MAX_OPEN_BYTES: usize = 512 << 20;

/// A file the host sent: its name and bytes, waiting for the next frame.
pub type Opened = (String, Vec<u8>);

#[derive(Default)]
struct State {
    host: Option<Host>,
    ctx: Option<egui::Context>,
    opened: Vec<Opened>,
    /// The session's file name when the frame began: a bundle saved under it is a Save.
    document: Option<String>,
    next_id: u64,
    /// Session saves posted with an `id` that the host hasn't answered `saved` for yet.
    pending: Vec<String>,
}

// The engine's delivery hook is a plain `fn`, so what it needs lives here. The browser runs the app on one thread.
thread_local! {
    static STATE: RefCell<State> = RefCell::default();
}

/// The host, cloned so no borrow of [`STATE`] is held while it calls into the page: a page host may answer at once.
fn host() -> Option<Host> {
    STATE.with(|s| s.borrow().host.clone())
}

fn wake() {
    if let Some(ctx) = STATE.with(|s| s.borrow().ctx.clone()) {
        ctx.request_repaint();
    }
    // A hidden page draws no frames: open the file between them.
    crate::pump::kick();
}

/// Connect to the page hosting this canvas, if any ([`Host::connect`]); `false` when SoundCraft isn't hosted.
pub fn connect(canvas: &web_sys::HtmlCanvasElement) -> bool {
    let Some(host) = Host::connect(APP, canvas) else { return false };
    host.listen(|message| match message {
        Message::Open { name, data } => open(name.as_deref(), &data),
        Message::Saved { id } => {
            STATE.with(|s| s.borrow_mut().pending.retain(|p| *p != id));
            wake();
        }
        // SoundCraft takes no host fonts and hands nothing off; what the host supports is read through `Host`.
        _ => {}
    });
    STATE.with(|s| s.borrow_mut().host = Some(host));
    true
}

/// The context to wake when the host sends something.
pub fn set_context(ctx: egui::Context) {
    STATE.with(|s| s.borrow_mut().ctx = Some(ctx));
}

/// The app runs: the host can send a document.
pub fn post_ready() {
    if let Some(Err(e)) = host().map(|h| h.post_ready(env!("CARGO_PKG_VERSION"), false)) {
        log::error!("soundcraft-web: couldn't tell the host the app is ready: {e}");
    }
}

/// A file from the host that SoundCraft couldn't take: logged, and the host told. The text starts with fixed
/// text, never `fonts:`, which the contract keeps for refused font lists.
pub fn post_failed(why: &str) {
    log::warn!("soundcraft-web: {why}");
    if let Some(Err(e)) = host().map(|h| h.post_failed(why, None)) {
        log::error!("soundcraft-web: couldn't tell the host about {why}: {e}");
    }
}

fn open(name: Option<&str>, data: &FileData) {
    let Some(name) = name else {
        return post_failed("soundcraft:open needs the file's `name`: SoundCraft opens a file by its extension");
    };
    let bytes = match data.bytes(MAX_OPEN_BYTES) {
        Ok(bytes) => bytes,
        Err(refused) => {
            let why = match refused {
                BytesRefused::NotBytes => "SoundCraft opens a file sent as `bytes`, not as `file`".to_string(),
                BytesRefused::TooLarge { size } => format!("its {size} bytes are over the {} MiB a host can open", MAX_OPEN_BYTES >> 20),
                BytesRefused::NoMemory { size } => format!("SoundCraft hasn't the memory for its {size} bytes"),
                _ => "SoundCraft couldn't read its `bytes`".to_string(),
            };
            return post_failed(&format!("soundcraft:open {name}: {why}"));
        }
    };
    STATE.with(|s| s.borrow_mut().opened.push((name.to_string(), bytes)));
    wake();
}

/// Files the host sent since the last call.
pub fn take_opened() -> Vec<Opened> {
    STATE.with(|s| std::mem::take(&mut s.borrow_mut().opened))
}

/// Before the app runs a frame: remember the session's name, to tell a Save from a Save As.
pub fn begin_frame(engine: &Engine) {
    STATE.with(|s| s.borrow_mut().document.clone_from(&engine.path));
}

/// After the app ran a frame: tell the host whether there are unsaved changes, counting saves it hasn't stored.
pub fn end_frame(engine: &Engine) {
    let Some(host) = host() else { return };
    let unstored = STATE.with(|s| !s.borrow().pending.is_empty());
    host.post_dirty(engine.is_dirty() || unstored);
}

/// Hand a file SoundCraft would download to the host. `None` when the host doesn't take it (not hosted, or an
/// export to a host that never advertised `export`): the caller downloads it instead.
pub fn deliver(name: &str, bytes: &[u8]) -> Option<Result<(), String>> {
    let host = host()?;
    let bundle = name.rsplit_once('.').is_some_and(|(_, ext)| ext.eq_ignore_ascii_case(soundcraft_engine::io::BUNDLE_EXTENSION));
    if !bundle {
        if !host.supports_export() {
            return None;
        }
        return Some(host.post_save_kind(name, bytes, None, SaveKind::Export));
    }
    let (kind, id) = STATE.with(|s| {
        let mut s = s.borrow_mut();
        let kind = if s.document.as_deref() == Some(name) { SaveKind::Save } else { SaveKind::SaveAs };
        // A second save in the same frame saves to the name this one gave the session.
        s.document = Some(name.to_string());
        s.next_id += 1;
        let id = format!("soundcraft-save-{}", s.next_id);
        s.pending.push(id.clone());
        (kind, id)
    });
    let posted = host.post_save_kind(name, bytes, Some(&id), kind);
    if posted.is_err() {
        STATE.with(|s| s.borrow_mut().pending.retain(|p| *p != id));
    }
    Some(posted)
}
