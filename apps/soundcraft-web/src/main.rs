//! SoundCraft in the browser.
//!
//! Runs the same [`soundcraft_ui_egui::SoundApp`] as the desktop app through eframe's web runner
//! (wgpu: WebGPU where available, WebGL2 otherwise), on the synthesised demo session, with
//! playback through WebAudio (cpal's `wasm-bindgen` backend). Build with `trunk build --release`
//! from this directory (output in `dist/web`).
//!
//! Differences from the desktop app:
//! - no TCP control channel (browsers can't listen on sockets); `window.soundcraft` (`api`) drives the
//!   same control channel from the page instead;
//! - no file system: File > Open Session…, Import > Audio…/MIDI… and files dropped on the page are
//!   read as bytes through the browser's file picker; a session is saved as ONE bundle file
//!   (`<name>.scraftz`: the `.scraft` and its `Audio Files/`), and every save or export arrives as a
//!   download (the demo session is still loaded on start);
//! - browsers only start audio after a user gesture, so the first click may be needed before
//!   playback is heard.
//!
//! Hosted (`?host=parent` in an `<iframe>`, or `data-host="page"` on the canvas), a page opens files
//! in the app, stores its saves and exports, and hears its unsaved-changes state (`host`).
//!
//! Hidden (a background tab, or a hidden or off-screen `<iframe>`), the browser stops drawing
//! frames; `pump` keeps answering `window.soundcraft` and running analysis jobs anyway.
//!
//! URL query flags: `?webgl` forces the WebGL2 backend instead of WebGPU; `?empty` starts with an
//! empty session instead of the demo, as does `?hub=<origin>`, the page The Hub's Studio opens.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

#[cfg(target_arch = "wasm32")]
mod api;
#[cfg(target_arch = "wasm32")]
mod host;
#[cfg(target_arch = "wasm32")]
mod pump;
#[cfg(target_arch = "wasm32")]
mod web;

#[cfg(target_arch = "wasm32")]
fn main() {
    web::start();
}

/// Whether the app starts on an empty session instead of the demo: asked for with `?empty`, or opened by
/// The Hub's Studio (`?hub=<origin>`), where a new tab is a new project.
#[cfg(any(target_arch = "wasm32", test))]
fn starts_empty(query: &str) -> bool {
    query.trim_start_matches('?').split('&').any(|pair| matches!(pair.split('=').next(), Some("empty" | "hub")))
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    eprintln!("soundcraft-web only runs in the browser: build it with `trunk build --release` in apps/soundcraft-web");
}

#[cfg(test)]
mod tests {
    use super::starts_empty;

    #[test]
    fn the_hub_and_empty_start_without_the_demo() {
        assert!(starts_empty("?hub=http%3A%2F%2F127.0.0.1%3A3773"));
        assert!(starts_empty("?hub=https%3A%2F%2Fapp.example&control"));
        assert!(starts_empty("?webgl&hub=x"));
        assert!(starts_empty("?empty"));
        assert!(starts_empty("?webgl&empty"));
        assert!(!starts_empty(""));
        assert!(!starts_empty("?webgl"));
        assert!(!starts_empty("?host=parent"));
        assert!(!starts_empty("?hubs=1&notempty"));
    }
}
