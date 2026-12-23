//! Small PNG pictures of an analysis, for agents that read images: a chromagram and a section map.
use image::ImageEncoder;
use soundcraft_dsp::analysis::{ANALYSIS_RATE, harmony::Chroma, structure::Section};

const WIDTH: usize = 512;
const HEIGHT: usize = 96;

fn png(pixels: &[u8], w: usize, h: usize, color: image::ExtendedColorType) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out).write_image(pixels, w as u32, h as u32, color).map_err(|e| e.to_string())?;
    Ok(out)
}

/// Grey levels: 12 rows of 8 pixels (C at the bottom), one column per chroma frame or per group
/// of frames, at most 512 wide.
pub fn chromagram(c: &Chroma) -> Result<Vec<u8>, String> {
    let n = c.frames.len().max(1);
    let w = n.min(WIDTH);
    let loudest = c.energy.iter().copied().fold(0.0f32, f32::max).max(1e-9);
    let mut px = vec![0u8; w * HEIGHT];
    for x in 0..w {
        let (a, b) = (x * n / w, ((x + 1) * n / w).max(x * n / w + 1));
        let mut col = [0.0f32; 12];
        for (frame, energy) in c.frames.iter().zip(&c.energy).take(b).skip(a) {
            let weight = (energy / loudest).sqrt();
            for (v, s) in col.iter_mut().zip(frame) {
                *v = v.max(s * weight);
            }
        }
        for (pc, v) in col.iter().enumerate() {
            let level = (v.clamp(0.0, 1.0) * 255.0) as u8;
            for dy in 0..8 {
                let y = HEIGHT - 1 - (pc * 8 + dy);
                px[y * w + x] = level;
            }
        }
    }
    png(&px, w, HEIGHT, image::ExtendedColorType::L8)
}

const COLOURS: [[u8; 3]; 6] = [[40, 70, 140], [140, 60, 50], [50, 120, 70], [130, 110, 40], [100, 60, 130], [40, 120, 130]];

/// Sections as coloured bands (alike sections share a colour) under the RMS level of `x`
/// (mono at the analysis rate, `len` seconds), -60..0 dBFS bottom to top.
pub fn sections(sections: &[Section], x: &[f32], len: f32) -> Result<Vec<u8>, String> {
    let mut px = vec![0u8; WIDTH * HEIGHT * 3];
    let mut labels: Vec<&str> = Vec::new();
    for xpix in 0..WIDTH {
        let t0 = len * xpix as f32 / WIDTH as f32;
        let t1 = len * (xpix + 1) as f32 / WIDTH as f32;
        let colour = sections.iter().find(|s| t0 >= s.start && t0 < s.end).map_or([20, 20, 20], |s| {
            let i = labels.iter().position(|l| *l == s.label).unwrap_or_else(|| {
                labels.push(&s.label);
                labels.len() - 1
            });
            COLOURS[i % COLOURS.len()]
        });
        let db = soundcraft_dsp::analysis::structure::rms_db(x, ANALYSIS_RATE as f32, t0, t1.max(t0 + 0.01));
        let height = (((db + 60.0) / 60.0).clamp(0.0, 1.0) * HEIGHT as f32) as usize;
        for y in 0..HEIGHT {
            let lit = HEIGHT - y <= height;
            let rgb = if lit { [230, 230, 230] } else { colour };
            let i = (y * WIDTH + xpix) * 3;
            px[i..i + 3].copy_from_slice(&rgb);
        }
    }
    png(&px, WIDTH, HEIGHT, image::ExtendedColorType::Rgb8)
}
