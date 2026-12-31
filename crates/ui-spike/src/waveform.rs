//! Synthetic 3-band waveform summaries and cached `Shape` rendering for the spike.

use std::sync::Arc;

use rune::{Color, LineCap, Shape};

pub const WAVE_PITCH: f32 = 4.0;
const PLAYHEAD_BOX_W: f32 = 1000.0;
const PLAYHEAD_BOX_H: f32 = 100.0;
const PHRASE_STRIP: f32 = 5.0;

const BAND_LOW: Color = Color { r: 0.16, g: 0.61, b: 0.57, a: 1.0 };
const BAND_MID: Color = Color { r: 0.85, g: 0.65, b: 0.29, a: 1.0 };
const BAND_HIGH: Color = Color { r: 0.93, g: 0.48, b: 0.26, a: 1.0 };

#[derive(Clone, Debug)]
pub struct Phrase {
    pub start: f64,
    pub end: f64,
    pub color: Color,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mapping {
    Full {
        duration: f64,
    },
    Window {
        start: f64,
        end: f64,
        shift: f64,
        duration: f64,
    },
}

impl Mapping {
    fn sample(self, frac: f32) -> Option<f32> {
        match self {
            Self::Full { duration } => {
                let t = f64::from(frac) * duration;
                (0.0..=duration).contains(&t).then_some(frac)
            }
            Self::Window {
                start,
                end,
                shift,
                duration,
            } => {
                let u = start + f64::from(frac) * (end - start);
                let t = u - shift;
                (0.0..=duration).contains(&t).then_some((t / duration) as f32)
            }
        }
    }

    fn phrase_x(self, t: f64, width: f32) -> f32 {
        let w = f64::from(width);
        match self {
            Self::Full { duration } => (t / duration * w) as f32,
            Self::Window {
                start,
                end,
                shift,
                ..
            } => (((t + shift - start) / (end - start)) * w) as f32,
        }
    }
}

fn hash01(n: u64) -> f32 {
    let mut x = n.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    x ^= x >> 29;
    x = x.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x ^= x >> 32;
    (x & 0x00ff_ffff) as f32 / 16_777_215.0
}

pub fn synth_summary(seed: usize, columns: usize) -> Arc<Vec<[f32; 3]>> {
    let mut out = Vec::with_capacity(columns);
    for i in 0..columns {
        let p = i as f32 / (columns.saturating_sub(1).max(1)) as f32;
        let envelope = match p {
            p if p < 0.08 => 0.28 + 0.3 * (p / 0.08),
            p if p < 0.25 => 0.5 + 0.16 * ((p - 0.08) / 0.17),
            p if p < 0.33 => 0.42 + 0.3 * ((p - 0.25) / 0.08),
            p if p < 0.5 => 0.86 + 0.1 * ((p - 0.33) / 0.17),
            p if p < 0.58 => 0.42 + 0.15 * ((p - 0.5) / 0.08),
            p if p < 0.75 => 0.62 + 0.2 * ((p - 0.58) / 0.17),
            p if p < 0.9 => 0.78 - 0.16 * ((p - 0.75) / 0.15),
            _ => 0.52 - 0.42 * ((p - 0.9) / 0.1),
        };
        let jitter = hash01((seed as u64) * 977 + (i as u64) * 13 + 7);
        let jitter2 = hash01((seed as u64) * 613 + (i as u64) * 29 + 19);
        let beat = ((i as f32 * 0.19 + seed as f32 * 1.7).sin() * 0.5 + 0.5).powf(3.0);
        let low = (envelope * (0.74 + 0.18 * jitter) + 0.08 * beat).clamp(0.06, 1.0);
        let mid = (envelope * (0.58 + 0.24 * jitter2) + 0.06 * beat).clamp(0.05, 1.0);
        let high = (envelope * 0.38 + 0.22 * beat + 0.12 * jitter).clamp(0.04, 1.0);
        out.push([low, mid, high]);
    }
    Arc::new(out)
}

pub fn synth_phrases(seed: usize, duration: f64) -> Arc<Vec<Phrase>> {
    let sections: [(&'static str, f32, f32, Color); 8] = [
        ("Intro", 0.0, 0.08, Color { r: 0.23, g: 0.44, b: 0.60, a: 1.0 }),
        ("Groove", 0.08, 0.25, Color { r: 0.20, g: 0.48, b: 0.40, a: 1.0 }),
        ("Buildup", 0.25, 0.33, Color { r: 0.58, g: 0.45, b: 0.20, a: 1.0 }),
        ("Drop", 0.33, 0.50, Color { r: 0.55, g: 0.25, b: 0.20, a: 1.0 }),
        ("Break", 0.50, 0.58, Color { r: 0.26, g: 0.31, b: 0.55, a: 1.0 }),
        ("Groove", 0.58, 0.75, Color { r: 0.20, g: 0.48, b: 0.40, a: 1.0 }),
        ("Verse", 0.75, 0.90, Color { r: 0.42, g: 0.32, b: 0.55, a: 1.0 }),
        ("Outro", 0.90, 1.0, Color { r: 0.25, g: 0.35, b: 0.48, a: 1.0 }),
    ];
    let shift = (seed % 3) as f32 * 0.01;
    Arc::new(
        sections
            .into_iter()
            .map(|(_kind, a, b, color)| Phrase {
                start: (a + shift).min(1.0) as f64 * duration,
                end: (b + shift).min(1.0) as f64 * duration,
                color,
            })
            .collect(),
    )
}

/// A normalized playhead line for a `view_box`-scaled live overlay.
pub fn playhead_shape(frac: f32) -> Shape {
    let x = frac.clamp(0.0, 1.0) * PLAYHEAD_BOX_W;
    Shape::new()
        .view_box(PLAYHEAD_BOX_W, PLAYHEAD_BOX_H)
        .line(
            [x, 0.0],
            [x, PLAYHEAD_BOX_H],
            1.5,
            LineCap::Butt,
            Color { r: 0.93, g: 0.93, b: 0.95, a: 0.9 },
        )
}

/// Builds one lane's phrase strip and 3-band bars at the laid-out size.
///
/// Three rects per display column, pitch 2 pt: about 1.9k rect ops per 1256 pt lane.
pub fn waveform_shape(
    summary: &[[f32; 3]],
    phrases: &[Phrase],
    size: [f32; 2],
    mapping: Mapping,
) -> Shape {
    let [w, h] = size;
    if !(w.is_finite() && h.is_finite()) || w <= 2.0 || h <= 10.0 || summary.is_empty() {
        return Shape::new();
    }
    let columns = ((w / WAVE_PITCH).ceil() as usize).clamp(8, 2048);
    let mut shape = Shape::with_capacity(columns * 3 + phrases.len() + 2);

    for phrase in phrases {
        let x1 = mapping.phrase_x(phrase.start, w).clamp(0.0, w);
        let x2 = mapping.phrase_x(phrase.end, w).clamp(0.0, w);
        if x2 - x1 >= 0.5 {
            shape = shape.rect(
                [x1, 0.0, (x2 - x1).max(0.5), PHRASE_STRIP],
                Color {
                    a: phrase.color.a * 0.85,
                    ..phrase.color
                },
            );
        }
    }

    let top = PHRASE_STRIP + 4.0;
    let bottom = h - 3.0;
    let mid = (top + bottom) * 0.5;
    let max_half = ((bottom - top) * 0.5).max(1.0);
    let pitch = w / columns as f32;
    let bar_w = (pitch - 0.55).max(0.55);
    let last = (summary.len() - 1) as f32;

    for i in 0..columns {
        let Some(frac) = mapping.sample((i as f32 + 0.5) / columns as f32) else {
            continue;
        };
        let idx = (frac.clamp(0.0, 1.0) * last).round() as usize;
        let [low, mid_band, high] = summary[idx];
        let sum = (low + mid_band + high).max(0.001);
        let total = (0.35 * low + 0.35 * mid_band + 0.30 * high).clamp(0.04, 1.0);
        let bar_h = total * max_half * 2.0;
        let y0 = mid - bar_h * 0.5;
        let high_h = (bar_h * high / sum).max(0.55);
        let mid_h = (bar_h * mid_band / sum).max(0.55);
        let low_h = (bar_h * low / sum).max(0.55);
        let x = i as f32 * pitch;
        shape = shape
            .rect([x, y0, bar_w, high_h], BAND_HIGH)
            .rect([x, y0 + high_h, bar_w, mid_h], BAND_MID)
            .rect([x, y0 + high_h + mid_h, bar_w, low_h], BAND_LOW);
    }
    shape
}
