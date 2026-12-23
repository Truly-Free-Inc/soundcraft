//! SoundFonts saved with a session: `SoundFonts/<file name>` beside `Audio Files/`, in a session
//! folder or inside a bundle. The session names each track's font by file name (the instrument's
//! preset name); its `font` key only means something in the process that set it, so opening a
//! session always loads the files again and sets the keys this process gives them.
use super::{PLUGIN, current};

use crate::{EngineError, Result};
use soundcraft_dsp::plugins::soundfont::store::{self, Font};
use soundcraft_model::Session;
use std::collections::HashMap;
use std::io::Write as _;
use std::path::Path;
use std::sync::Arc;

const DIR: &str = "SoundFonts";

/// Where a font called `name` is saved, relative to the session folder.
fn rel_path(name: &str) -> String {
    let clean: String = name.chars().map(|c| if c.is_alphanumeric() || matches!(c, '-' | '_' | ' ' | '.' | '(' | ')') { c } else { '_' }).collect();
    let clean = clean.trim().trim_start_matches('.');
    let clean = if clean.is_empty() { "SoundFont.sf2" } else { clean };
    let clean: String = clean.chars().take(120).collect();
    if clean.to_ascii_lowercase().ends_with(".sf2") { format!("{DIR}/{clean}") } else { format!("{DIR}/{clean}.sf2") }
}

/// The fonts the session's tracks play, each once, with where it is saved.
fn used(s: &Session) -> Vec<(String, Arc<Font>)> {
    let mut out: Vec<(String, Arc<Font>)> = Vec::new();
    for ins in s.tracks.iter().filter_map(|t| t.instrument.as_ref()).filter(|i| i.plugin == PLUGIN) {
        if let Some(font) = store::get(current(ins).0)
            && !out.iter().any(|(_, f)| Arc::ptr_eq(f, &font))
        {
            out.push((rel_path(&font.name), font));
        }
    }
    out
}

/// Saving to a session folder `dir`: writes the fonts its tracks play. A file already there at
/// the font's size is taken to be the font and left alone, so saving again doesn't rewrite
/// hundreds of megabytes.
pub(crate) fn write_beside(s: &Session, dir: &Path) -> Result<()> {
    for (rel, font) in used(s) {
        let path = dir.join(&rel);
        if std::fs::metadata(&path).is_ok_and(|m| m.len() == font.bytes.len() as u64) {
            continue;
        }
        std::fs::create_dir_all(dir.join(DIR)).map_err(|err| EngineError::Io(format!("{}: {err}", dir.join(DIR).display())))?;
        crate::io::replace_file(&path.with_extension("sf2.tmp"), &path, &font.bytes)?;
    }
    Ok(())
}

/// A bundle (`.scraftz`) with the fonts the session's tracks play added under `SoundFonts/`.
pub(crate) fn add_to_bundle(bundle: Vec<u8>, s: &Session) -> Result<Vec<u8>> {
    let fonts = used(s);
    if fonts.is_empty() {
        return Ok(bundle);
    }
    let err = |e: &dyn std::fmt::Display| EngineError::Io(format!("saving SoundFonts into the bundle: {e}"));
    let mut zip = zip::ZipWriter::new_append(std::io::Cursor::new(bundle)).map_err(|e| err(&e))?;
    for (rel, font) in fonts {
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored)
            .large_file(font.bytes.len() >= u32::MAX as usize);
        zip.start_file(rel, opts).map_err(|e| err(&e))?;
        zip.write_all(&font.bytes).map_err(|e| err(&e))?;
    }
    Ok(zip.finish().map_err(|e| err(&e))?.into_inner())
}

/// Opening a session: loads each `soundfont` track's font from `read(path relative to the
/// session)` and sets its key. A font that can't be read or loaded leaves the track silent
/// (key 0, its file name kept) and is reported in `missing`.
pub(crate) fn relink(s: &mut Session, mut read: impl FnMut(&str) -> Option<Vec<u8>>, missing: &mut Vec<String>) {
    let mut done: HashMap<String, Option<(u32, String)>> = HashMap::new();
    for ins in s.tracks.iter_mut().filter_map(|t| t.instrument.as_mut()).filter(|i| i.plugin == PLUGIN) {
        let loaded = if ins.preset.is_empty() {
            None
        } else {
            let rel = rel_path(&ins.preset);
            done.entry(rel.clone())
                .or_insert_with(|| match read(&rel).map(|bytes| store::add(&ins.preset, bytes)) {
                    Some(Ok((key, font))) => Some((key, font.name.clone())),
                    Some(Err(why)) => {
                        missing.push(why);
                        None
                    }
                    None => {
                        missing.push(rel);
                        None
                    }
                })
                .clone()
        };
        let (key, name) = loaded.unwrap_or((0, ins.preset.clone()));
        ins.params.insert("font".into(), key as f32);
        ins.preset = name;
    }
}
