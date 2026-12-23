//! SFZ text: `#define` and `#include` expanded in the order they appear (an included file may
//! redefine a variable between two includes of another), comments removed, then the headers and
//! opcodes walked into regions, each with every opcode of its `<global>`, `<master>` and
//! `<group>` before its own. Values may hold spaces and `#` (`sample=Piano D#1.wav`): a value runs
//! to the end of the line, the next header or the next `opcode=`.

use std::collections::BTreeMap;

use super::compile::{Control, RegionSpec, compile};

/// The files an instrument's text and includes come from: an archive or a folder.
pub trait SfzFiles {
    /// The text of the file at `path` (`/`-separated, relative to the archive root), if there is one.
    fn read_text(&self, path: &str) -> Option<String>;
}

/// Most bytes the text may expand to with its includes, and most nested includes.
const MAX_EXPANDED: usize = 16 << 20;
const MAX_DEPTH: usize = 16;

/// What the player ignores, counted, for the warning list.
#[derive(Debug, Default)]
pub struct Warnings {
    ignored: BTreeMap<String, u32>,
    notes: Vec<String>,
}

impl Warnings {
    pub(crate) fn ignore(&mut self, what: &str) {
        *self.ignored.entry(what.to_string()).or_insert(0) += 1;
    }

    pub(crate) fn note(&mut self, text: String) {
        if self.notes.len() < 200 && !self.notes.contains(&text) {
            self.notes.push(text);
        }
    }

    /// One line per problem: notes first, then each ignored opcode with how often it appeared.
    pub fn lines(&self) -> Vec<String> {
        let mut out = self.notes.clone();
        out.extend(self.ignored.iter().map(|(k, n)| format!("ignored `{k}` ({n}×)")));
        out
    }
}

/// An instrument's text, read: its regions (samples not yet found), and instrument-wide settings.
#[derive(Debug, Default)]
pub struct Parsed {
    pub regions: Vec<RegionSpec>,
    pub sw_range: Option<(u8, u8)>,
    pub sw_default: Option<u8>,
    pub cc_init: Vec<f32>,
    pub warnings: Warnings,
    /// `<curve>` tables by index.
    pub curves: Vec<(u8, Vec<f32>)>,
}

/// Normalises a path as SFZ files write them: `\` becomes `/`, `.` and empty parts go, `..`
/// climbs. `None` when it climbs out of the root.
pub fn normalize(path: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for p in path.split(['/', '\\']) {
        match p.trim() {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(p),
        }
    }
    Some(parts.join("/"))
}

/// The folder part of `path` (empty at the root).
pub fn dir_of(path: &str) -> &str {
    path.rfind('/').map_or("", |i| path.get(..i).unwrap_or(""))
}

/// `rel` under `dir`, normalised.
pub fn join(dir: &str, rel: &str) -> Option<String> {
    if dir.is_empty() { normalize(rel) } else { normalize(&format!("{dir}/{rel}")) }
}

fn strip_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find('/') {
        out.push_str(rest.get(..i).unwrap_or(""));
        let tail = rest.get(i..).unwrap_or("");
        if tail.starts_with("//") {
            rest = tail.find('\n').map_or("", |n| tail.get(n..).unwrap_or(""));
        } else if tail.starts_with("/*") {
            out.push(' ');
            rest = tail.find("*/").map_or("", |n| tail.get(n + 2..).unwrap_or(""));
        } else {
            out.push('/');
            rest = tail.get(1..).unwrap_or("");
        }
    }
    out.push_str(rest);
    out
}

struct Expander<'a> {
    files: &'a dyn SfzFiles,
    root_dir: String,
    defines: Vec<(String, String)>,
    out: String,
}

impl Expander<'_> {
    /// `text` with every `$name` defined so far replaced (the longest name wins).
    fn substitute(&self, text: &str) -> String {
        if !text.contains('$') {
            return text.to_string();
        }
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(i) = rest.find('$') {
            out.push_str(rest.get(..i).unwrap_or(""));
            let tail = rest.get(i..).unwrap_or("");
            let best = self.defines.iter().filter(|(k, _)| tail.starts_with(k.as_str())).max_by_key(|(k, _)| k.len());
            match best {
                Some((k, v)) => {
                    out.push_str(v);
                    rest = tail.get(k.len()..).unwrap_or("");
                }
                None => {
                    out.push('$');
                    rest = tail.get(1..).unwrap_or("");
                }
            }
        }
        out.push_str(rest);
        out
    }

    fn push(&mut self, text: &str, w: &mut Warnings) -> bool {
        if self.out.len() + text.len() > MAX_EXPANDED {
            w.note(format!("the instrument's text is over {} MiB with its includes: the rest is ignored", MAX_EXPANDED >> 20));
            return false;
        }
        let s = self.substitute(text);
        self.out.push_str(&s);
        true
    }

    /// Expands one file's text into `out`.
    fn expand(&mut self, text: &str, depth: usize, w: &mut Warnings) {
        let text = strip_comments(text);
        let mut rest = text.as_str();
        loop {
            let Some(at) = next_directive(rest) else {
                self.push(rest, w);
                return;
            };
            if !self.push(rest.get(..at).unwrap_or(""), w) {
                return;
            }
            let tail = rest.get(at..).unwrap_or("");
            rest = if let Some(def) = tail.strip_prefix("#define") {
                self.define(def)
            } else {
                let inc = tail.get("#include".len()..).unwrap_or("");
                self.include(inc, depth, w)
            };
        }
    }

    fn define<'t>(&mut self, def: &'t str) -> &'t str {
        let end = def.find('\n').unwrap_or(def.len());
        let line = def.get(..end).unwrap_or("").trim();
        let (name, value) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        if name.starts_with('$') && name.len() > 1 {
            let value = self.substitute(value.trim());
            self.defines.retain(|(k, _)| k != name);
            self.defines.push((name.to_string(), value));
        }
        def.get(end..).unwrap_or("")
    }

    fn include<'t>(&mut self, inc: &'t str, depth: usize, w: &mut Warnings) -> &'t str {
        let body = inc.trim_start();
        let Some(quoted) = body.strip_prefix('"') else { return inc };
        let Some(close) = quoted.find('"') else { return "" };
        let rest = quoted.get(close + 1..).unwrap_or("");
        let name = self.substitute(quoted.get(..close).unwrap_or(""));
        if depth >= MAX_DEPTH {
            w.note(format!("#include \"{name}\": nested more than {MAX_DEPTH} deep"));
            return rest;
        }
        let path = join(&self.root_dir, &name);
        match path.as_deref().and_then(|p| self.files.read_text(p)) {
            Some(text) => {
                self.out.push('\n');
                self.expand(&text, depth + 1, w);
                self.out.push('\n');
            }
            None => w.note(format!("#include \"{name}\": not found")),
        }
        rest
    }
}

/// Where the next `#define` or `#include` starts: at a word start, so `D#1` in a value is not one.
fn next_directive(text: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(i) = text.get(from..).and_then(|t| t.find('#')) {
        let at = from + i;
        let word_start = at == 0 || text.get(..at).and_then(|h| h.chars().next_back()).is_some_and(char::is_whitespace);
        let tail = text.get(at..).unwrap_or("");
        if word_start && (tail.starts_with("#define") || tail.starts_with("#include")) {
            return Some(at);
        }
        from = at + 1;
    }
    None
}

/// The SFZ file at `path` with its includes expanded and variables replaced.
pub fn expand(files: &dyn SfzFiles, path: &str, w: &mut Warnings) -> Option<String> {
    let text = files.read_text(path)?;
    let mut x = Expander { files, root_dir: dir_of(path).to_string(), defines: Vec::new(), out: String::new() };
    x.expand(&text, 0, w);
    Some(x.out)
}

/// One piece of SFZ text.
#[derive(Debug, PartialEq)]
pub enum Token<'a> {
    Header(&'a str),
    Opcode(&'a str, &'a str),
}

fn is_ident(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Whether `s` (just past whitespace) starts with `name=`.
fn opcode_ahead(s: &str) -> bool {
    let n = s.find(|c: char| !is_ident(c)).unwrap_or(s.len());
    n > 0 && s.get(n..).is_some_and(|t| t.starts_with('='))
}

/// Where a value starting at `s` ends.
fn value_end(s: &str) -> usize {
    for (i, c) in s.char_indices() {
        if c == '\n' || c == '\r' || c == '<' {
            return i;
        }
        if c.is_whitespace() {
            let after = s.get(i..).unwrap_or("").trim_start_matches([' ', '\t']);
            if opcode_ahead(after) {
                return i;
            }
        }
    }
    s.len()
}

/// The headers and opcodes of expanded text. Stray words are skipped.
pub fn tokens(text: &str) -> Vec<Token<'_>> {
    let mut out = Vec::new();
    let mut rest = text;
    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            return out;
        }
        if let Some(h) = rest.strip_prefix('<') {
            let end = h.find('>').unwrap_or(h.len());
            out.push(Token::Header(h.get(..end).unwrap_or("").trim()));
            rest = h.get(end + 1..).unwrap_or("");
            continue;
        }
        let word_end = rest.find(|c: char| c.is_whitespace() || c == '<').unwrap_or(rest.len());
        let word = rest.get(..word_end).unwrap_or("");
        match word.split_once('=') {
            Some((name, _)) if !name.is_empty() && name.chars().all(is_ident) => {
                let after = rest.get(name.len() + 1..).unwrap_or("");
                let end = value_end(after);
                out.push(Token::Opcode(name, after.get(..end).unwrap_or("").trim()));
                rest = after.get(end..).unwrap_or("");
            }
            _ => rest = rest.get(word_end.max(1)..).unwrap_or(""),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Level {
    None,
    Control,
    Global,
    Master,
    Group,
    Region,
    Curve,
    Ignored,
}

struct Walk<'a> {
    control: Control,
    global: Vec<(&'a str, &'a str)>,
    master: Vec<(&'a str, &'a str)>,
    group: Vec<(&'a str, &'a str)>,
    region: Option<Vec<(&'a str, &'a str)>>,
    /// The `<curve>` being read: its index and points.
    curve: Option<(Option<u8>, Vec<(u8, f32)>)>,
    level: Level,
    parsed: Parsed,
}

impl<'a> Walk<'a> {
    fn flush(&mut self) {
        if let Some((Some(index), points)) = self.curve.take()
            && self.parsed.curves.len() < super::program::MAX_CURVES
        {
            self.parsed.curves.retain(|(i, _)| *i != index);
            self.parsed.curves.push((index, super::program::curve_table(&points)));
        }
        let Some(own) = self.region.take() else { return };
        let ops: Vec<(&str, &str)> = self.global.iter().chain(&self.master).chain(&self.group).chain(&own).copied().collect();
        if let Some(spec) = compile(&ops, &self.control, &mut self.parsed) {
            self.parsed.regions.push(spec);
        }
    }

    fn header(&mut self, name: &str) {
        self.flush();
        self.level = match name.to_ascii_lowercase().as_str() {
            "control" => {
                self.control.default_path.clear();
                Level::Control
            }
            "global" => {
                self.global.clear();
                self.master.clear();
                self.group.clear();
                Level::Global
            }
            "master" => {
                self.master.clear();
                self.group.clear();
                Level::Master
            }
            "group" => {
                self.group.clear();
                Level::Group
            }
            "region" => {
                self.region = Some(Vec::new());
                Level::Region
            }
            "curve" => {
                self.curve = Some((None, Vec::new()));
                Level::Curve
            }
            "effect" => {
                self.parsed.warnings.note("<effect> sections (reverb, EQ…) are not applied".into());
                Level::Ignored
            }
            "midi" | "sample" => {
                self.parsed.warnings.note(format!("<{name}> sections are not read"));
                Level::Ignored
            }
            other => {
                self.parsed.warnings.note(format!("unknown header <{other}> and its opcodes ignored"));
                Level::Ignored
            }
        };
    }

    fn curve_point(&mut self, name: &str, value: &str) {
        let Some((index, points)) = self.curve.as_mut() else { return };
        let v = value.trim().parse::<f32>().ok().filter(|v| v.is_finite());
        if name == "curve_index" {
            *index = v.filter(|v| (0.0..=255.0).contains(v)).map(|v| v as u8);
        } else if let (Some(k), Some(v)) = (name.strip_prefix('v').and_then(|k| k.parse::<u8>().ok()).filter(|k| *k < 128), v) {
            points.retain(|p| p.0 != k);
            points.push((k, v));
        }
    }

    fn opcode(&mut self, name: &'a str, value: &'a str) {
        match self.level {
            Level::Control => self.control.set(name, value, &mut self.parsed),
            Level::Global | Level::None => self.global.push((name, value)),
            Level::Master => self.master.push((name, value)),
            Level::Group => self.group.push((name, value)),
            Level::Region => self.region.get_or_insert_with(Vec::new).push((name, value)),
            Level::Curve => self.curve_point(name, value),
            Level::Ignored => {}
        }
    }
}

/// Reads an expanded instrument's regions.
pub fn parse_text(text: &str, warnings: Warnings) -> Parsed {
    let parsed = Parsed { cc_init: vec![0.0; 128], warnings, ..Parsed::default() };
    let mut w = Walk {
        control: Control::default(),
        global: Vec::new(),
        master: Vec::new(),
        group: Vec::new(),
        region: None,
        curve: None,
        level: Level::None,
        parsed,
    };
    for t in tokens(text) {
        match t {
            Token::Header(h) => w.header(h),
            Token::Opcode(n, v) => w.opcode(n, v),
        }
    }
    w.flush();
    w.parsed
}

/// Reads the SFZ file at `path` from `files`: includes expanded, regions compiled, sample paths
/// made relative to the archive root (a region whose sample climbs out of it is dropped). `None`
/// when the file is not there.
pub fn parse(files: &dyn SfzFiles, path: &str) -> Option<Parsed> {
    let mut w = Warnings::default();
    let text = expand(files, path, &mut w)?;
    let mut parsed = parse_text(&text, w);
    let dir = dir_of(path);
    let mut outside = 0;
    parsed.regions.retain_mut(|r| match join(dir, &r.sample) {
        Some(p) => {
            r.sample = p;
            true
        }
        None => {
            outside += 1;
            false
        }
    });
    if outside > 0 {
        parsed.warnings.note(format!("{outside} regions name a sample outside the archive: left out"));
    }
    Some(parsed)
}
