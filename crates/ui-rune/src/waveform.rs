//! Waveform summary conversion and cached `Shape` rendering for the overview strips
//! and deck mini-waveforms.

use std::sync::Arc;

use autodj_protocol::{PhraseFeatures, TrackWaveformResponse};
use rune::{Color, Shape};

const WAVE_PITCH: f32 = 4.0;
const PHRASE_STRIP: f32 = 4.0;

const BAND_LOW: Color = Color {
    r: 0.16,
    g: 0.61,
    b: 0.57,
    a: 1.0,
};
const BAND_MID: Color = Color {
    r: 0.85,
    g: 0.65,
    b: 0.29,
    a: 1.0,
};
const BAND_HIGH: Color = Color {
    r: 0.93,
    g: 0.48,
    b: 0.26,
    a: 1.0,
};

/// Which colour scheme a full-track waveform uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WaveformStyle {
    /// Overview strips: openDJ 3-band colours.
    ThreeBand,
    /// Deck mini-waveforms: phrase-kind colours with a Trim fallback.
    Phrase,
}

/// One phrase interval already mapped to its palette colour.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct WaveformPhrase {
    pub start: f64,
    pub end: f64,
    pub color: Color,
}

/// Port of the mockup's `PHRASE_COLORS` palette; unknown kinds fall back to Trim.
pub(crate) fn phrase_color(kind: &str) -> Color {
    let hex = match kind {
        "Intro" => 0x4e6e8e,
        "Verse" => 0x3f7f9e,
        "Pre-Chorus" => 0x36a3a8,
        "Chorus" => 0xd8913c,
        "Post-Chorus" => 0xc77f3e,
        "Bridge" => 0x8d6bd8,
        "Instrumental" => 0x3d9180,
        "Interlude" => 0x5d6b7c,
        "Outro" => 0x5e6182,
        "Break" => 0x6b5e9e,
        "Breakdown" => 0x51609a,
        "Buildup" => 0xc55f8d,
        "Drop" => 0xe25a3a,
        "Groove" => 0x4a9b6b,
        "Trim" | _ => 0x33333a,
    };
    Color::srgb(hex)
}

pub(crate) fn phrases_from_features(features: &[PhraseFeatures]) -> Vec<WaveformPhrase> {
    features
        .iter()
        .filter(|phrase| {
            phrase.start.is_finite()
                && phrase.end.is_finite()
                && phrase.end > phrase.start
                && phrase.start >= 0.0
        })
        .map(|phrase| WaveformPhrase {
            start: phrase.start,
            end: phrase.end,
            color: phrase_color(&phrase.kind),
        })
        .collect()
}

impl WaveformPhrase {
    fn covers(self, seconds: f64) -> bool {
        seconds >= self.start && seconds < self.end
    }
}

/// One cached track summary ready for `memo`-keyed rendering.
#[derive(Clone)]
pub(crate) struct WaveformSummary {
    pub(crate) bands: Arc<Vec<[f32; 3]>>,
    pub(crate) version: u64,
}

impl WaveformSummary {
    pub(crate) fn from_response(response: &TrackWaveformResponse) -> Self {
        Self::from_slices(&response.slices)
    }

    pub(crate) fn from_slices(slices: &[[u8; 4]]) -> Self {
        let mut version: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in slices.iter().flatten() {
            version ^= u64::from(*byte);
            version = version.wrapping_mul(0x0000_0100_0000_01b3);
        }
        version ^= slices.len() as u64;
        Self {
            bands: Arc::new(summary_bands(slices)),
            version,
        }
    }

    /// Memo key covering the summary, phrase bands, mapping duration and colour scheme.
    pub(crate) fn version_for(
        &self,
        phrases: &[WaveformPhrase],
        duration: f64,
        style: WaveformStyle,
    ) -> u64 {
        let mut version = self.version ^ phrases_version(phrases) ^ duration.to_bits();
        version = version.rotate_left(13);
        version ^= match style {
            WaveformStyle::ThreeBand => 0x33,
            WaveformStyle::Phrase => 0x51,
        };
        version
    }
}

fn phrases_version(phrases: &[WaveformPhrase]) -> u64 {
    let mut version: u64 = 0xcbf2_9ce4_8422_2325;
    for phrase in phrases {
        for word in [
            phrase.start.to_bits(),
            phrase.end.to_bits(),
            u64::from(phrase.color.r.to_bits()),
            u64::from(phrase.color.g.to_bits()),
            u64::from(phrase.color.b.to_bits()),
        ] {
            version ^= word;
            version = version.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    version ^= phrases.len() as u64;
    version
}

/// Converts openDJ overview slices `[peak, rms, mid_share, high_share]` into per-band
/// amplitudes `[low, mid, high]` in `0..=1` whose sum is the slice's RMS level.
pub(crate) fn summary_bands(slices: &[[u8; 4]]) -> Vec<[f32; 3]> {
    slices
        .iter()
        .map(|[_, rms, mid, high]| {
            let low_share = 255u16.saturating_sub(u16::from(*mid) + u16::from(*high));
            let total = low_share + u16::from(*mid) + u16::from(*high);
            if total == 0 {
                return [0.0, 0.0, 0.0];
            }
            let scale = f32::from(*rms) / 255.0 / total as f32;
            [
                low_share as f32 * scale,
                f32::from(*mid) * scale,
                f32::from(*high) * scale,
            ]
        })
        .collect()
}

/// Builds one full-track waveform at the laid-out size.
pub(crate) fn waveform_shape(
    bands: &[[f32; 3]],
    phrases: &[WaveformPhrase],
    duration: f64,
    size: [f32; 2],
    style: WaveformStyle,
) -> Shape {
    let [w, h] = size;
    if !(w.is_finite() && h.is_finite()) || w <= 2.0 || h <= 6.0 || bands.is_empty() {
        return Shape::new();
    }
    let columns = ((w / WAVE_PITCH).ceil() as usize).clamp(8, 2048);
    let mut shape = Shape::with_capacity(columns * 3 + phrases.len() + 2);
    let strip_h = if h > 18.0 { PHRASE_STRIP } else { 0.0 };

    if duration.is_finite() && duration > 0.0 && strip_h > 0.0 {
        for phrase in phrases {
            let x1 = ((phrase.start / duration) * f64::from(w)).clamp(0.0, f64::from(w)) as f32;
            let x2 = ((phrase.end / duration) * f64::from(w)).clamp(0.0, f64::from(w)) as f32;
            if x2 - x1 >= 0.5 {
                shape = shape.rect(
                    [x1, h - strip_h, (x2 - x1).max(0.5), strip_h],
                    phrase.color.alpha(0.85),
                );
            }
        }
    }

    let top = 3.0;
    let bottom = (h - strip_h - 3.0).max(top + 1.0);
    let mid = (top + bottom) * 0.5;
    let span = (bottom - top).max(1.0);
    let pitch = w / columns as f32;
    let bar_w = (pitch - 0.55).max(0.55);
    let last = (bands.len() - 1) as f32;
    let fallback = phrase_color("Trim");
    for i in 0..columns {
        let frac = (i as f32 + 0.5) / columns as f32;
        let idx = (frac.clamp(0.0, 1.0) * last).round() as usize;
        let [low, mid_band, high] = bands[idx];
        let sum = low + mid_band + high;
        if sum <= 0.0001 {
            continue;
        }
        let total = sum.clamp(0.04, 1.0);
        let bar_h = total * span;
        let y0 = mid - bar_h * 0.5;
        let x = i as f32 * pitch;
        match style {
            WaveformStyle::ThreeBand => {
                let high_h = (bar_h * high / sum).max(0.55);
                let mid_h = (bar_h * mid_band / sum).max(0.55);
                let low_h = (bar_h * low / sum).max(0.55);
                shape = shape
                    .rect([x, y0, bar_w, high_h], BAND_HIGH)
                    .rect([x, y0 + high_h, bar_w, mid_h], BAND_MID)
                    .rect([x, y0 + high_h + mid_h, bar_w, low_h], BAND_LOW);
            }
            WaveformStyle::Phrase => {
                let seconds = if duration.is_finite() && duration > 0.0 {
                    f64::from(frac) * duration
                } else {
                    0.0
                };
                let color = phrases
                    .iter()
                    .find(|phrase| phrase.covers(seconds))
                    .map_or(fallback, |phrase| phrase.color);
                shape = shape.rect([x, y0, bar_w, bar_h.max(0.55)], color);
            }
        }
    }
    shape
}

#[cfg(test)]
mod tests {
    use super::*;

    fn phrases() -> Vec<WaveformPhrase> {
        phrases_from_features(&[
            PhraseFeatures {
                start: 0.0,
                end: 50.0,
                kind: "Intro".into(),
                energy: 3,
            },
            PhraseFeatures {
                start: 50.0,
                end: 100.0,
                kind: "Drop".into(),
                energy: 8,
            },
        ])
    }

    #[test]
    fn overview_slices_become_low_mid_high_band_amplitudes() {
        let bands = summary_bands(&[[200, 190, 80, 64], [0, 0, 85, 85]]);
        let expected_scale = 190.0 / 255.0 / 255.0;
        assert!((bands[0][0] - 111.0 * expected_scale).abs() < 1e-5);
        assert!((bands[0][1] - 80.0 * expected_scale).abs() < 1e-5);
        assert!((bands[0][2] - 64.0 * expected_scale).abs() < 1e-5);
        let sum: f32 = bands[0].iter().sum();
        assert!((sum - 190.0 / 255.0).abs() < 1e-5);
        assert_eq!(bands[1], [0.0, 0.0, 0.0]);

        let clamped = summary_bands(&[[255, 255, 200, 100]]);
        assert_eq!(clamped[0][0], 0.0);
        assert!((clamped[0][1] - 200.0 / 300.0).abs() < 1e-5);
        assert!((clamped[0][2] - 100.0 / 300.0).abs() < 1e-5);
    }

    #[test]
    fn phrase_palette_matches_the_mockup_and_falls_back_to_trim() {
        for (kind, hex) in [
            ("Intro", 0x4e6e8e),
            ("Verse", 0x3f7f9e),
            ("Pre-Chorus", 0x36a3a8),
            ("Chorus", 0xd8913c),
            ("Post-Chorus", 0xc77f3e),
            ("Bridge", 0x8d6bd8),
            ("Instrumental", 0x3d9180),
            ("Interlude", 0x5d6b7c),
            ("Outro", 0x5e6182),
            ("Break", 0x6b5e9e),
            ("Breakdown", 0x51609a),
            ("Buildup", 0xc55f8d),
            ("Drop", 0xe25a3a),
            ("Groove", 0x4a9b6b),
            ("Trim", 0x33333a),
        ] {
            assert_eq!(phrase_color(kind), Color::srgb(hex), "{kind}");
        }
        assert_eq!(phrase_color("Unknown"), Color::srgb(0x33333a));
    }

    #[test]
    fn overview_shape_draws_three_band_bars_and_phrase_bands() {
        let bands = summary_bands(&[[200, 190, 80, 64]; 8]);
        let phrases = phrases();
        let shape = waveform_shape(
            &bands,
            &phrases,
            100.0,
            [600.0, 32.0],
            WaveformStyle::ThreeBand,
        );
        assert!(!shape.ops.is_empty(), "audible slices should draw bars");
        let colors: Vec<Color> = shape
            .ops
            .iter()
            .filter_map(|op| match op {
                rune::shape::Op::Rect { color, .. } => Some(*color),
                _ => None,
            })
            .collect();
        assert!(colors.contains(&BAND_LOW));
        assert!(colors.contains(&BAND_MID));
        assert!(colors.contains(&BAND_HIGH));
        assert!(colors.iter().any(|color| *color == phrase_color("Intro").alpha(0.85)));
        assert!(colors.iter().any(|color| *color == phrase_color("Drop").alpha(0.85)));
        assert!(
            waveform_shape(
                &[[0.0, 0.0, 0.0]; 4],
                &[],
                100.0,
                [600.0, 34.0],
                WaveformStyle::ThreeBand
            )
            .ops
            .is_empty(),
            "silence draws no bars"
        );
        assert!(
            waveform_shape(&bands, &phrases, 100.0, [2.0, 2.0], WaveformStyle::ThreeBand)
                .ops
                .is_empty()
        );
    }

    #[test]
    fn mini_shape_uses_phrase_colours_with_trim_fallback() {
        let bands = summary_bands(&[[200, 190, 80, 64]; 8]);
        let shape = waveform_shape(
            &bands,
            &phrases(),
            100.0,
            [600.0, 34.0],
            WaveformStyle::Phrase,
        );
        let colors: Vec<Color> = shape
            .ops
            .iter()
            .filter_map(|op| match op {
                rune::shape::Op::Rect { color, .. } => Some(*color),
                _ => None,
            })
            .collect();
        assert!(colors.contains(&phrase_color("Intro")));
        assert!(colors.contains(&phrase_color("Drop")));
        assert!(!colors.contains(&BAND_LOW));

        let trim = waveform_shape(
            &bands,
            &[],
            100.0,
            [600.0, 34.0],
            WaveformStyle::Phrase,
        );
        let trim_colors: Vec<Color> = trim
            .ops
            .iter()
            .filter_map(|op| match op {
                rune::shape::Op::Rect { color, .. } => Some(*color),
                _ => None,
            })
            .collect();
        assert!(trim_colors.contains(&phrase_color("Trim")));
    }

    #[test]
    fn summary_version_changes_with_slice_and_phrase_content() {
        let first = WaveformSummary::from_slices(&[[200, 190, 80, 64]]);
        let same = WaveformSummary::from_slices(&[[200, 190, 80, 64]]);
        let changed = WaveformSummary::from_slices(&[[200, 191, 80, 64]]);
        assert_eq!(first.version, same.version);
        assert_ne!(first.version, changed.version);

        let phrases = phrases();
        let v1 = first.version_for(&phrases, 100.0, WaveformStyle::Phrase);
        let v2 = first.version_for(&phrases, 100.0, WaveformStyle::ThreeBand);
        assert_ne!(v1, v2);
        assert_ne!(
            v1,
            first.version_for(&phrases, 120.0, WaveformStyle::Phrase)
        );
        let other = phrases_from_features(&[
            PhraseFeatures {
                start: 0.0,
                end: 50.0,
                kind: "Verse".into(),
                energy: 3,
            },
            PhraseFeatures {
                start: 50.0,
                end: 100.0,
                kind: "Drop".into(),
                energy: 8,
            },
        ]);
        assert_ne!(
            first.version_for(&phrases, 100.0, WaveformStyle::Phrase),
            first.version_for(&other, 100.0, WaveformStyle::Phrase)
        );
    }
}
