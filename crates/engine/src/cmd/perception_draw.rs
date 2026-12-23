//! Pictures for agents that read images instead of hearing: piano rolls, spectrograms, chroma and
//! drum lanes, each with labelled axes and the beat and bar grid drawn over them. Text is a 5×7
//! pixel font drawn here, so the pictures need no font files.
use image::ImageEncoder;
use soundcraft_dsp::analysis::PITCH_CLASSES;
use soundcraft_dsp::analysis::lanes::{Lane, Lanes};
use soundcraft_dsp::analysis::pitchgram::{self, Pitchgram, note_name};

/// An RGB picture.
pub(crate) struct Canvas {
    pub w: usize,
    pub h: usize,
    px: Vec<u8>,
}

/// A rectangle in pixels.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Rect {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
}

const TEXT: [u8; 3] = [225, 228, 235];
const DIM: [u8; 3] = [150, 155, 170];

impl Canvas {
    pub fn new(w: usize, h: usize, bg: [u8; 3]) -> Self {
        let mut px = Vec::with_capacity(w * h * 3);
        for _ in 0..w * h {
            px.extend_from_slice(&bg);
        }
        Self { w, h, px }
    }

    pub fn set(&mut self, x: usize, y: usize, c: [u8; 3]) {
        if x < self.w && y < self.h {
            let i = (y * self.w + x) * 3;
            self.px[i..i + 3].copy_from_slice(&c);
        }
    }

    /// Mixes `c` over the pixel at `a` (0..1) opacity.
    pub fn blend(&mut self, x: usize, y: usize, c: [u8; 3], a: f32) {
        if x < self.w && y < self.h {
            let i = (y * self.w + x) * 3;
            for k in 0..3 {
                let old = f32::from(self.px[i + k]);
                self.px[i + k] = (old + (f32::from(c[k]) - old) * a).round() as u8;
            }
        }
    }

    pub fn fill(&mut self, r: Rect, c: [u8; 3]) {
        for y in r.y..(r.y + r.h).min(self.h) {
            for x in r.x..(r.x + r.w).min(self.w) {
                self.set(x, y, c);
            }
        }
    }

    pub fn vline(&mut self, x: usize, y0: usize, y1: usize, c: [u8; 3], a: f32) {
        for y in y0..y1 {
            self.blend(x, y, c, a);
        }
    }

    pub fn hline(&mut self, x0: usize, x1: usize, y: usize, c: [u8; 3], a: f32) {
        for x in x0..x1 {
            self.blend(x, y, c, a);
        }
    }

    /// Draws `s` with its top-left at (x, y), each font pixel `scale`² screen pixels. Returns the
    /// width drawn.
    pub fn text(&mut self, x: usize, y: usize, s: &str, c: [u8; 3], scale: usize) -> usize {
        let mut cx = x;
        for ch in s.chars() {
            if let Some(g) = glyph(ch) {
                for (row, bits) in g.iter().enumerate() {
                    for col in 0..5 {
                        if bits & (0x10 >> col) != 0 {
                            for dy in 0..scale {
                                for dx in 0..scale {
                                    self.set(cx + col * scale + dx, y + row * scale + dy, c);
                                }
                            }
                        }
                    }
                }
            }
            cx += 6 * scale;
        }
        cx - x
    }

    pub fn png(&self) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        image::codecs::png::PngEncoder::new(&mut out)
            .write_image(&self.px, self.w as u32, self.h as u32, image::ExtendedColorType::Rgb8)
            .map_err(|e| e.to_string())?;
        Ok(out)
    }
}

/// Width in pixels of `s` at `scale`.
pub(crate) fn text_width(s: &str, scale: usize) -> usize {
    s.chars().count() * 6 * scale
}

/// Rows of a 5×7 glyph, top first, bit 4 the leftmost pixel.
fn glyph(c: char) -> Option<[u8; 7]> {
    Some(match c {
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
        '3' => [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        'A' => [0x0E, 0x11, 0x11, 0x11, 0x1F, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1C, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1C],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x11, 0x19, 0x15, 0x13, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x15, 0x0A],
        'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x11, 0x0A, 0x04, 0x04, 0x04],
        'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        'b' => [0x10, 0x10, 0x16, 0x19, 0x11, 0x11, 0x1E],
        'k' => [0x10, 0x10, 0x12, 0x14, 0x18, 0x14, 0x12],
        'z' => [0x00, 0x00, 0x1F, 0x02, 0x04, 0x08, 0x1F],
        '#' => [0x0A, 0x0A, 0x1F, 0x0A, 0x1F, 0x0A, 0x0A],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        ':' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x00],
        '=' => [0x00, 0x00, 0x1F, 0x00, 0x1F, 0x00, 0x00],
        '/' => [0x00, 0x01, 0x02, 0x04, 0x08, 0x10, 0x00],
        _ => return None,
    })
}

/// Black → blue → red → yellow → white for 0..1.
pub(crate) fn heat(t: f32) -> [u8; 3] {
    let stops = [[0.0, 0.0, 0.0], [0.1, 0.1, 0.6], [0.8, 0.1, 0.2], [1.0, 0.8, 0.1], [1.0, 1.0, 1.0]];
    let x = t.clamp(0.0, 1.0) * (stops.len() - 1) as f32;
    let i = (x as usize).min(stops.len() - 2);
    let f = x - i as f32;
    let (a, b) = (stops[i], stops[i + 1]);
    [0, 1, 2].map(|c| ((a[c] + (b[c] - a[c]) * f) * 255.0).round() as u8)
}

/// A grid line at pixel column `x`.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Line {
    Bar(i64),
    Beat,
    Sixteenth,
}

/// Draws grid lines into `area`, and bar numbers just above it when `numbers`.
pub(crate) fn grid_lines(c: &mut Canvas, area: Rect, lines: &[(usize, Line)], numbers: bool) {
    let sixteenth_room = lines.iter().filter(|l| matches!(l.1, Line::Sixteenth)).count() * 6 < area.w;
    let bars: Vec<usize> = lines.iter().filter(|l| matches!(l.1, Line::Bar(_))).map(|l| l.0).collect();
    let spacing = bars.windows(2).map(|w| w[1] - w[0]).min().unwrap_or(area.w).max(1);
    let label_every = (40 / spacing + 1).max(1);
    for (i, (x, kind)) in lines.iter().enumerate() {
        let x = *x;
        if x < area.x || x >= area.x + area.w {
            continue;
        }
        match kind {
            Line::Bar(n) => {
                c.vline(x, area.y, area.y + area.h, [235, 240, 255], 0.75);
                let k = bars.iter().position(|b| *b == x).unwrap_or(i);
                if numbers && k % label_every == 0 && area.y >= 16 {
                    c.text(x + 2, area.y - 15, &n.to_string(), TEXT, 2);
                }
            }
            Line::Beat => c.vline(x, area.y, area.y + area.h, [150, 160, 200], 0.45),
            Line::Sixteenth if sixteenth_room => c.vline(x, area.y, area.y + area.h, [110, 110, 140], 0.25),
            Line::Sixteenth => {}
        }
    }
}

fn is_black(midi: u8) -> bool {
    matches!(midi % 12, 1 | 3 | 6 | 8 | 10)
}

/// Per pixel column, the strongest value of each pitch bin over that column's time span.
pub(crate) fn roll_columns(pg: &Pitchgram, spans: &[Option<(f64, f64)>]) -> Vec<Option<Vec<f32>>> {
    spans
        .iter()
        .map(|s| {
            let (a, b) = (*s)?;
            let i0 = pg.frame_at(a as f32).floor().max(0.0) as usize;
            let i1 = (pg.frame_at(b as f32).ceil().max(0.0) as usize).max(i0 + 1).min(pg.frames());
            if i0 >= pg.frames() {
                return Some(vec![0.0; pg.bins]);
            }
            let mut col = vec![0.0f32; pg.bins];
            for i in i0..i1 {
                for (c, v) in col.iter_mut().zip(pg.frame(i)) {
                    *c = c.max(*v);
                }
            }
            Some(col)
        })
        .collect()
}

/// The loudest value among `cols`, the reference for a dB scale.
pub(crate) fn loudest(cols: &[Option<Vec<f32>>]) -> f32 {
    cols.iter().flatten().flat_map(|c| c.iter().copied()).fold(1e-9, f32::max)
}

/// Note range and pixels per semitone of a piano roll panel.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Keys {
    pub lo: u8,
    pub hi: u8,
    pub pps: usize,
}

impl Keys {
    pub fn rows(&self) -> usize {
        usize::from(self.hi - self.lo + 1) * self.pps
    }

    /// Top pixel row (from the panel's top) of `midi`.
    pub fn y_of(&self, midi: u8) -> usize {
        usize::from(self.hi - midi) * self.pps
    }
}

/// Left margin of piano roll panels: note names and a keyboard strip.
pub(crate) const ROLL_LEFT: usize = 58;

/// 0..1 brightness of `v` on a `range_db` scale below `top`.
fn level(v: f32, top: f32, range_db: f32) -> f32 {
    if v <= 0.0 {
        return 0.0;
    }
    ((20.0 * (v / top).log10() + range_db) / range_db).clamp(0.0, 1.0)
}

/// Draws a piano roll of `cols` (from [`roll_columns`]) into `area`, its note labels and keyboard
/// to the left of it.
pub(crate) fn roll(c: &mut Canvas, area: Rect, keys: Keys, cols: &[Option<Vec<f32>>], top: f32, range_db: f32) {
    for m in keys.lo..=keys.hi {
        let y0 = area.y + keys.y_of(m);
        let bg = if is_black(m) { [14, 14, 20] } else { [30, 31, 40] };
        c.fill(Rect { x: area.x, y: y0, w: area.w, h: keys.pps }, bg);
        let key = if is_black(m) { [25, 25, 25] } else { [215, 215, 215] };
        c.fill(Rect { x: area.x - 12, y: y0, w: 10, h: keys.pps.max(1) }, key);
        if m % 12 == 0 {
            // A line under each C marks the octave.
            c.hline(area.x - 12, area.x + area.w, y0 + keys.pps - 1, [95, 100, 130], 0.9);
            c.text(area.x - 14 - text_width(&note_name(m), 2), (y0 + keys.pps / 2).saturating_sub(7), &note_name(m), TEXT, 2);
        } else if keys.pps >= 9 {
            let n = note_name(m);
            c.text(area.x - 14 - text_width(&n, 1), y0 + (keys.pps - 7) / 2, &n, DIM, 1);
        }
    }
    for (dx, col) in cols.iter().enumerate().take(area.w) {
        let Some(col) = col else { continue };
        for dy in 0..keys.rows().min(area.h) {
            let midi = f32::from(keys.hi) + 0.5 - (dy as f32 + 0.5) / keys.pps as f32;
            let b = Pitchgram::midi_bin(midi);
            let (k, f) = (b as usize, b.fract());
            let v = col.get(k).copied().unwrap_or(0.0) * (1.0 - f) + col.get(k + 1).copied().unwrap_or(0.0) * f;
            let t = level(v, top, range_db);
            if t > 0.02 {
                let (x, y) = (area.x + dx, area.y + dy);
                c.blend(x, y, heat(t), (t * 2.5).min(1.0));
            }
        }
    }
}

/// Draws where two piano rolls differ: white where both sound, red where only the reference
/// does, green where only the candidate does. Each is scaled to its own loudest value.
pub(crate) fn roll_diff(c: &mut Canvas, area: Rect, keys: Keys, a: &[Option<Vec<f32>>], b: &[Option<Vec<f32>>], range_db: f32) {
    let (ta, tb) = (loudest(a), loudest(b));
    for m in keys.lo..=keys.hi {
        let y0 = area.y + keys.y_of(m);
        c.fill(Rect { x: area.x, y: y0, w: area.w, h: keys.pps }, if is_black(m) { [8, 8, 10] } else { [18, 18, 22] });
        if m % 12 == 0 {
            c.hline(area.x - 12, area.x + area.w, y0 + keys.pps - 1, [95, 100, 130], 0.9);
            c.text(area.x - 14 - text_width(&note_name(m), 2), (y0 + keys.pps / 2).saturating_sub(7), &note_name(m), TEXT, 2);
        }
    }
    for (dx, (ca, cb)) in a.iter().zip(b).enumerate().take(area.w) {
        let (Some(ca), Some(cb)) = (ca, cb) else { continue };
        for dy in 0..keys.rows().min(area.h) {
            let midi = f32::from(keys.hi) + 0.5 - (dy as f32 + 0.5) / keys.pps as f32;
            let k = Pitchgram::midi_bin(midi).round() as usize;
            let ra = level(ca.get(k).copied().unwrap_or(0.0), ta, range_db);
            let rb = level(cb.get(k).copied().unwrap_or(0.0), tb, range_db);
            if ra.max(rb) > 0.05 {
                let both = ra.min(rb);
                let px = [(ra * 255.0) as u8, (rb * 255.0) as u8, (both * 255.0) as u8];
                c.set(area.x + dx, area.y + dy, px);
            }
        }
    }
}

/// Draws a log-frequency spectrogram: `cols` hold, per pixel column, magnitudes of FFT bins
/// spaced `hz_per_bin` apart.
pub(crate) fn spectrogram(c: &mut Canvas, area: Rect, cols: &[Option<Vec<f32>>], hz_per_bin: f32, f_min: f32, f_max: f32, range_db: f32) {
    let top = loudest(cols);
    let f = |row: f32| f_min * (f_max / f_min).powf(row / area.h as f32);
    for (dx, col) in cols.iter().enumerate().take(area.w) {
        let Some(col) = col else { continue };
        for row in 0..area.h {
            let (lo, hi) = (f(row as f32), f(row as f32 + 1.0));
            let (b0, b1) = ((lo / hz_per_bin) as usize, ((hi / hz_per_bin) as usize).max((lo / hz_per_bin) as usize + 1));
            let v = col.get(b0..b1.min(col.len())).unwrap_or_default().iter().copied().fold(0.0f32, f32::max);
            c.set(area.x + dx, area.y + area.h - 1 - row, heat(level(v, top, range_db)));
        }
    }
    for hz in [30.0f32, 50.0, 100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0, 10_000.0] {
        if hz < f_min || hz > f_max {
            continue;
        }
        let row = (area.h as f32 * (hz / f_min).ln() / (f_max / f_min).ln()) as usize;
        let y = area.y + area.h - 1 - row.min(area.h - 1);
        c.hline(area.x, area.x + area.w, y, [200, 200, 220], 0.3);
        let label = if hz >= 1000.0 { format!("{}k", hz / 1000.0) } else { format!("{hz}") };
        c.text(area.x - 6 - text_width(&label, 1), y.saturating_sub(3), &label, TEXT, 1);
    }
}

/// Draws 12 pitch-class rows (C at the bottom) from `cols` of 12 values each.
pub(crate) fn chroma(c: &mut Canvas, area: Rect, cols: &[Option<[f32; 12]>]) {
    let row_h = area.h / 12;
    let top = cols.iter().flatten().map(|c| c.iter().sum::<f32>()).fold(1e-9, f32::max);
    for (pc, name) in PITCH_CLASSES.iter().enumerate() {
        let y0 = area.y + area.h - (pc + 1) * row_h;
        c.fill(Rect { x: area.x, y: y0, w: area.w, h: row_h }, if is_black(pc as u8) { [14, 14, 20] } else { [30, 31, 40] });
        c.text(area.x - 6 - text_width(name, 2), y0 + row_h / 2 - 7, name, TEXT, 2);
    }
    for (dx, col) in cols.iter().enumerate().take(area.w) {
        let Some(col) = col else { continue };
        let peak = col.iter().copied().fold(1e-9, f32::max);
        let weight = (col.iter().sum::<f32>() / top).sqrt();
        for (pc, v) in col.iter().enumerate() {
            let t = (v / peak) * weight;
            let y0 = area.y + area.h - (pc + 1) * row_h;
            for y in y0..y0 + row_h.saturating_sub(1) {
                c.blend(area.x + dx, y, heat(t), (t * 2.0).min(1.0));
            }
        }
    }
}

/// Lane colours: kick, snare, hats.
const LANE_COLOURS: [[u8; 3]; 3] = [[255, 140, 50], [80, 200, 255], [255, 230, 80]];

/// Height of the sixteenth cells under each drum lane.
pub(crate) const CELL_H: usize = 12;

/// Draws one drum lane per band: onset strength per column as a bar, and under it one cell per
/// grid slot shaded by the slot's strongest onset.
pub(crate) fn onsets(c: &mut Canvas, area: Rect, lanes: &Lanes, spans: &[Option<(f64, f64)>], slots: &[(usize, usize, f64, f64)]) {
    let lane_h = area.h / 3;
    for (i, lane) in Lane::ALL.iter().enumerate() {
        let y0 = area.y + i * lane_h;
        let plot_h = lane_h.saturating_sub(CELL_H + 6);
        c.fill(Rect { x: area.x, y: y0, w: area.w, h: lane_h - 2 }, [20, 21, 28]);
        let name = lane.name().to_uppercase();
        c.text(area.x.saturating_sub(6 + text_width(&name, 2)), y0 + plot_h / 2, &name, LANE_COLOURS[i], 2);
        c.hline(area.x, area.x + area.w, y0 + plot_h.saturating_sub((plot_h as f32 * 0.3) as usize), [120, 120, 140], 0.5);
        for (dx, s) in spans.iter().enumerate().take(area.w) {
            let Some((a, b)) = s else { continue };
            let v = lanes.peak(*lane, *a as f32, *b as f32);
            let bar = (v * plot_h as f32).round() as usize;
            c.vline(area.x + dx, y0 + plot_h - bar.min(plot_h), y0 + plot_h, LANE_COLOURS[i], 0.9);
        }
        for (x0, x1, a, b) in slots {
            let v = lanes.peak(*lane, *a as f32, *b as f32);
            let shade = heat(v);
            let w = x1.saturating_sub(*x0).saturating_sub(1).max(1);
            c.fill(Rect { x: *x0 + 1, y: y0 + plot_h + 3, w, h: CELL_H }, shade);
        }
    }
}

/// The FFT magnitudes (2048-point at `sr`) centred on each column's span midpoint.
pub(crate) fn spectrum_columns(x: &[f32], sr: u32, spans: &[Option<(f64, f64)>]) -> Vec<Option<Vec<f32>>> {
    const N: usize = 2048;
    let mut stft = soundcraft_dsp::analysis::Stft::new(N, N / 4);
    spans
        .iter()
        .map(|s| {
            let (a, b) = (*s)?;
            let centre = ((a + b) / 2.0 * f64::from(sr)) as usize;
            Some(stft.magnitudes(x, centre.saturating_sub(N / 2)))
        })
        .collect()
}

/// Pitch class rows of each column from a piano roll.
pub(crate) fn chroma_columns(pg: &Pitchgram, spans: &[Option<(f64, f64)>]) -> Vec<Option<[f32; 12]>> {
    spans.iter().map(|s| s.map(|(a, b)| super::perception::chroma_of(&super::perception::notes_in(pg, a, b)))).collect()
}

/// The note rows of a piano roll panel, for the result's `axes`.
pub(crate) fn note_rows(keys: Keys, top: usize) -> Vec<serde_json::Value> {
    (keys.lo..=keys.hi)
        .rev()
        .map(|m| {
            let y = top + keys.y_of(m);
            serde_json::json!({"note": note_name(m), "midi": m, "y0": y, "y1": y + keys.pps - 1})
        })
        .collect()
}

/// Parses a note range: "C1-C5", "C1..C5" or ["C1", "C5"].
pub(crate) fn note_range(v: &serde_json::Value) -> Option<(u8, u8)> {
    let (a, b) = match v {
        serde_json::Value::String(s) => {
            let s = s.replace("..", "-").replace('–', "-");
            // A minus sign can start an octave (C-1), so split at the dash before the second letter.
            let at = s.char_indices().skip(1).find(|(i, ch)| *ch == '-' && s[i + 1..].starts_with(|c: char| c.is_ascii_alphabetic()))?.0;
            (pitchgram::parse_note(&s[..at])?, pitchgram::parse_note(&s[at + 1..])?)
        }
        serde_json::Value::Array(a) if a.len() == 2 => (pitchgram::parse_note(a[0].as_str()?)?, pitchgram::parse_note(a[1].as_str()?)?),
        _ => return None,
    };
    Some((a.min(b), a.max(b)))
}
