//! SFZ instruments waiting to be loaded: a ZIP holding `.sfz` files and their samples (what the
//! host imports), or a folder on disk. Kept by the engine, not the session: once an instrument
//! is loaded its samples and mapping are in the session, so the archive is no longer needed.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use soundcraft_dsp::plugins::sfz::parse::{SfzFiles, normalize};

use crate::{EngineError, Result};

/// Most entries an imported ZIP may declare, and most bytes one load may inflate.
const ZIP_LIMITS: craft_zip::Limits = craft_zip::Limits { max_entries: 100_000, max_total_bytes: 2 << 30 };
/// Largest single file read from an archive.
pub(crate) const MAX_FILE: u64 = 512 << 20;
/// Largest `.sfz` or included text.
const MAX_TEXT: u64 = 16 << 20;
/// Archives kept at once, and most bytes they may hold together: importing another forgets the
/// oldest until both hold (the newest is always kept).
const MAX_KEPT: usize = 8;
const MAX_KEPT_BYTES: u64 = 1 << 30;

enum Kind {
    Zip(craft_zip::Archive<'static>),
    Folder(PathBuf),
}

/// One imported archive or folder.
pub(crate) struct SfzArchive {
    pub(crate) id: u64,
    pub(crate) name: String,
    pub(crate) bytes: u64,
    kind: Kind,
    /// Every file, normalised (`/`-separated), with the name to read it by.
    files: Vec<(String, String)>,
}

/// The engine's imported archives.
#[derive(Default)]
pub struct Archives {
    next: u64,
    list: Vec<SfzArchive>,
}

impl std::fmt::Debug for Archives {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.list.iter().map(|a| (a.id, &a.name))).finish()
    }
}

impl Archives {
    pub(crate) fn add(&mut self, name: &str, bytes: u64, kind_files: (KindOf, Vec<(String, String)>)) -> u64 {
        self.next += 1;
        let (kind, files) = kind_files;
        self.list.push(SfzArchive { id: self.next, name: name.to_string(), bytes, kind: kind.0, files });
        while self.list.len() > 1 && (self.list.len() > MAX_KEPT || self.list.iter().map(|a| a.bytes).sum::<u64>() > MAX_KEPT_BYTES) {
            self.list.remove(0);
        }
        self.next
    }

    pub(crate) fn all(&self) -> &[SfzArchive] {
        &self.list
    }

    /// The archive with this id, or the newest with this name.
    pub(crate) fn find(&self, key: &serde_json::Value) -> Option<&SfzArchive> {
        match key {
            serde_json::Value::Number(n) => n.as_u64().and_then(|id| self.list.iter().find(|a| a.id == id)),
            serde_json::Value::String(s) => self.list.iter().rev().find(|a| a.name == *s || a.id.to_string() == *s),
            _ => None,
        }
    }
}

/// A [`Kind`] made outside this module.
pub(crate) struct KindOf(Kind);

/// Opens ZIP bytes: the archive and its file list. Refuses what is not a ZIP or holds no `.sfz`.
pub(crate) fn open_zip(bytes: Vec<u8>) -> Result<(KindOf, Vec<(String, String)>)> {
    let mut zip = craft_zip::Archive::open_owned(bytes, ZIP_LIMITS).map_err(|e| EngineError::Io(e.to_string()))?;
    let mut files = Vec::new();
    for i in 0..zip.len() {
        let Ok(Some(name)) = zip.entry_name(i) else { continue };
        if name.ends_with('/') || matches!(zip.entry_is_dir(i), Ok(Some(true))) {
            continue;
        }
        if let Some(n) = normalize(&name) {
            files.push((n, name));
        }
    }
    Ok((KindOf(Kind::Zip(zip)), files))
}

/// A folder's files, a few levels deep, for an instrument kept unzipped on disk.
pub(crate) fn open_folder(root: &Path) -> Result<(KindOf, Vec<(String, String)>)> {
    let root = std::fs::canonicalize(root).map_err(|e| EngineError::Io(format!("{}: {e}", root.display())))?;
    let mut files = Vec::new();
    let mut dirs = vec![(root.clone(), String::new(), 0)];
    while let Some((dir, rel, depth)) = dirs.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten().take(100_000) {
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
            match entry.file_type() {
                Ok(t) if t.is_dir() && depth < 6 => dirs.push((entry.path(), path, depth + 1)),
                Ok(t) if t.is_file() => files.push((path.clone(), path)),
                _ => {}
            }
            if files.len() >= 100_000 {
                break;
            }
        }
    }
    Ok((KindOf(Kind::Folder(root)), files))
}

impl SfzArchive {
    /// The `.sfz` files in it, sorted.
    pub(crate) fn instruments(&self) -> Vec<String> {
        let mut v: Vec<String> = self.files.iter().filter(|(n, _)| n.to_ascii_lowercase().ends_with(".sfz")).map(|(n, _)| n.clone()).collect();
        v.sort();
        v
    }

    /// The stored name of `path`: as written, else ignoring case (sets made on Windows).
    fn locate(&self, path: &str) -> Option<&str> {
        let exact = self.files.iter().find(|(n, _)| n == path);
        exact.or_else(|| self.files.iter().find(|(n, _)| n.eq_ignore_ascii_case(path))).map(|(_, orig)| orig.as_str())
    }

    /// The archive's files, read within one load's budget.
    pub(crate) fn reader(&self) -> Reader<'_> {
        let zip = match &self.kind {
            Kind::Zip(z) => Some(RefCell::new(z.clone())),
            Kind::Folder(_) => None,
        };
        Reader { archive: self, zip }
    }
}

/// Reads one archive's files; a ZIP's reads share one budget.
pub(crate) struct Reader<'a> {
    archive: &'a SfzArchive,
    zip: Option<RefCell<craft_zip::Archive<'static>>>,
}

impl Reader<'_> {
    /// The bytes of `path` (normalised, as the instrument names it), at most `max`.
    pub(crate) fn read(&self, path: &str, max: u64) -> Result<Vec<u8>> {
        let name = self.archive.locate(path).ok_or_else(|| EngineError::Io(format!("{path}: not in {}", self.archive.name)))?;
        match (&self.archive.kind, &self.zip) {
            (_, Some(zip)) => {
                let read = zip.borrow_mut().read(name, max);
                read.map_err(|e| EngineError::Io(e.to_string()))?.ok_or_else(|| EngineError::Io(format!("{path}: not in the archive")))
            }
            (Kind::Folder(root), None) => {
                let bytes = crate::io::read_file_inside(&root.join(name), root)?;
                if bytes.len() as u64 > max {
                    return Err(EngineError::Io(format!("{path} is larger than {max} bytes")));
                }
                Ok(bytes)
            }
            (Kind::Zip(_), None) => Err(EngineError::Io(format!("{path}: the archive is not open"))),
        }
    }
}

impl SfzFiles for Reader<'_> {
    fn read_text(&self, path: &str) -> Option<String> {
        self.read(path, MAX_TEXT).ok().map(|b| String::from_utf8_lossy(&b).into_owned())
    }
}
