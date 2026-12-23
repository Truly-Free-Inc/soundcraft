//! The built-in sample library: generated EDM one-shots and loops (`samples/`, made by
//! `tools/samples/gen.py`, CC0). Its index is compiled in; the audio is not. Native builds read a
//! sample's file from the first `samples/` folder found ([`folders`]); the web build fetches it from
//! the site's `samples/` folder before the command that needs it runs and hands it over with
//! [`provide`]. The `library.*` commands are in `cmd/library.rs`.

use serde::Deserialize;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

/// `samples/index.json`, written by the generator.
const INDEX: &str = include_str!("../../../samples/index.json");

/// Largest library file read or taken from the page.
const MAX_FILE_BYTES: usize = 8 << 20;

/// One sample in the index.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub category: String,
    /// Path under `samples/`, `/`-separated.
    pub file: String,
    pub duration_sec: f64,
    pub channels: u32,
    pub sample_rate: u32,
    pub tags: Vec<String>,
    /// MIDI note that plays the sample at its own pitch, for tonal samples.
    pub root_note: Option<u8>,
    pub bpm: Option<f64>,
    pub bars: Option<f64>,
    pub licence: String,
    pub author: String,
    pub source: String,
}

#[derive(Deserialize)]
struct Index {
    samples: Vec<Entry>,
}

/// Every sample, in index order; an error when the compiled-in index does not parse.
pub fn entries() -> Result<&'static [Entry], String> {
    static PARSED: OnceLock<Result<Vec<Entry>, String>> = OnceLock::new();
    PARSED
        .get_or_init(|| serde_json::from_str::<Index>(INDEX).map(|i| i.samples).map_err(|e| format!("the sample library index is damaged: {e}")))
        .as_deref()
        .map_err(Clone::clone)
}

/// The sample with this id.
pub fn find(id: &str) -> Option<&'static Entry> {
    entries().ok()?.iter().find(|e| e.id == id)
}

fn cache() -> &'static Mutex<HashMap<String, Arc<Vec<u8>>>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Arc<Vec<u8>>>>> = OnceLock::new();
    CACHE.get_or_init(Mutex::default)
}

/// Hands over the bytes of library file `file` (an [`Entry::file`]), fetched by the host. Bytes for
/// a file the index doesn't name, or over the size limit, are refused.
pub fn provide(file: &str, bytes: Vec<u8>) -> Result<(), String> {
    if !entries()?.iter().any(|e| e.file == file) {
        return Err(format!("`{file}` is not in the sample library"));
    }
    if bytes.len() > MAX_FILE_BYTES {
        return Err(format!("`{file}` is {} bytes, over the library's {MAX_FILE_BYTES}", bytes.len()));
    }
    if let Ok(mut c) = cache().lock() {
        c.insert(file.to_string(), Arc::new(bytes));
    }
    Ok(())
}

/// Whether [`provide`] already handed over `file`.
pub fn provided(file: &str) -> bool {
    cache().lock().is_ok_and(|c| c.contains_key(file))
}

/// Folders searched for the library on native builds, in order: `$SOUNDCRAFT_SAMPLES`, `samples/`
/// next to the executable or in its macOS bundle's `Resources/`, and the source tree's `samples/`.
pub fn folders() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(dir) = std::env::var_os("SOUNDCRAFT_SAMPLES") {
        out.push(PathBuf::from(dir));
    }
    if let Some(exe_dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(PathBuf::from)) {
        out.push(exe_dir.join("samples"));
        out.push(exe_dir.join("../Resources/samples"));
    }
    out.push(PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../samples")));
    out
}

/// The bytes of a library sample: handed over by the host, or read from a library folder.
pub fn read(entry: &Entry) -> Result<Arc<Vec<u8>>, String> {
    if let Some(b) = cache().lock().ok().and_then(|c| c.get(&entry.file).cloned()) {
        return Ok(b);
    }
    if cfg!(target_arch = "wasm32") {
        return Err(format!(
            "`{}` hasn't been downloaded: in the browser, run library commands through window.soundcraft.execute, which fetches the sample first",
            entry.id
        ));
    }
    let mut why = Vec::new();
    for dir in folders() {
        // Through the engine's checked reader: an automation session limited to read roots
        // reaches the library only when a root covers it.
        match crate::io::read_file(dir.join(&entry.file)) {
            Ok(bytes) if bytes.len() <= MAX_FILE_BYTES => return Ok(Arc::new(bytes)),
            Ok(_) => why.push(format!("{}: too large", dir.display())),
            Err(e) => why.push(e.to_string()),
        }
    }
    Err(format!("`{}`'s audio ({}) can't be read; set SOUNDCRAFT_SAMPLES to the library's samples folder ({})", entry.id, entry.file, why.join("; ")))
}
