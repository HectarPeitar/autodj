//! Waveform summary conversion and cached `Shape` rendering for the overview strips
//! and deck mini-waveforms.

use std::sync::Arc;

use autodj_protocol::{PhraseFeatures, TrackWaveformResponse};
use rune::{Color, Shape};

const WAVE_PITCH: f32 = 4.0;
const PHRASE_STRIP: f32 = 4.0;

const CROSSOVER_LEAD_BARS: f64 = 8.0;
const CROSSOVER_DEFAULT_BEATS_PER_BAR: f64 = 4.0;
const CROSSOVER_DEFAULT_BPM: f64 = 120.0;
const CROSSOVER_OUTGOING_GHOST: f32 = 0.24;
const CROSSOVER_INCOMING_GHOST: f32 = 0.26;
const CROSSOVER_FADE: f64 = 0.72;
const CROSSOVER_PANEL_HEIGHT: f32 = 134.0;
const CROSSOVER_OUTGOING_CENTER: f32 = 34.0;
const CROSSOVER_INCOMING_CENTER: f32 = 104.0;
const CROSSOVER_BAR_HALF: f32 = 15.0;
const CROSSOVER_PHRASE_HEIGHT: f32 = 7.0;
const CROSSOVER_OUTGOING_PHRASE_TOP: f32 = 51.0;
const CROSSOVER_INCOMING_PHRASE_TOP: f32 = 121.0;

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

/// Shared zoomed timeline around a transition: outgoing at `u = seconds`, incoming
/// at `u = seconds + shift`, so outgoing Mix point lines up with incoming Mix in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CrossoverGeometry {
    pub u0: f64,
    pub u1: f64,
    pub mix_point: f64,
    pub mix_end: f64,
    pub shift: f64,
}

pub(crate) fn bar_seconds(bpm: f64, beats_per_bar: f64) -> f64 {
    let beats = if beats_per_bar.is_finite() && beats_per_bar > 0.0 {
        beats_per_bar
    } else {
        CROSSOVER_DEFAULT_BEATS_PER_BAR
    };
    let bpm = if bpm.is_finite() && bpm > 0.0 {
        bpm
    } else {
        CROSSOVER_DEFAULT_BPM
    };
    beats * 60.0 / bpm
}

impl CrossoverGeometry {
    pub(crate) fn from_transition(
        outgoing_bpm: f64,
        outgoing_beats_per_bar: f64,
        mix_point: f64,
        mix_end: f64,
        in_point: f64,
    ) -> Self {
        let bar = bar_seconds(outgoing_bpm, outgoing_beats_per_bar);
        let lead = CROSSOVER_LEAD_BARS * bar;
        let mix_point = if mix_point.is_finite() { mix_point } else { 0.0 };
        let mix_end = if mix_end.is_finite() {
            mix_end.max(mix_point + 1e-6)
        } else {
            mix_point + bar
        };
        let in_point = if in_point.is_finite() { in_point } else { 0.0 };
        Self {
            u0: mix_point - lead,
            u1: mix_end + lead,
            mix_point,
            mix_end,
            shift: mix_point - in_point,
        }
    }

    pub(crate) fn span(&self) -> f64 {
        (self.u1 - self.u0).max(1e-6)
    }

    pub(crate) fn x_frac(&self, u: f64) -> f32 {
        ((u - self.u0) / self.span()).clamp(0.0, 1.0) as f32
    }

    fn overlap_length(&self) -> f64 {
        (self.mix_end - self.mix_point).max(1e-6)
    }

    pub(crate) fn outgoing_opacity(&self, u: f64) -> f32 {
        if u < self.mix_point {
            1.0
        } else if u <= self.mix_end {
            (1.0 - CROSSOVER_FADE * ((u - self.mix_point) / self.overlap_length())) as f32
        } else {
            CROSSOVER_OUTGOING_GHOST
        }
    }

    pub(crate) fn incoming_opacity(&self, u: f64) -> f32 {
        if u < self.mix_point {
            CROSSOVER_INCOMING_GHOST
        } else if u <= self.mix_end {
            (f64::from(CROSSOVER_INCOMING_GHOST)
                + (1.0 - f64::from(CROSSOVER_INCOMING_GHOST))
                    * ((u - self.mix_point) / self.overlap_length())) as f32
        } else {
            1.0
        }
    }

    pub(crate) fn overlap_bars(
        &self,
        outgoing_bpm: f64,
        outgoing_beats_per_bar: f64,
    ) -> u32 {
        let bars = (self.mix_end - self.mix_point)
            / bar_seconds(outgoing_bpm, outgoing_beats_per_bar);
        if bars.is_finite() {
            (bars.round() as u32).max(1)
        } else {
            1
        }
    }
}

fn tint(color: Color, opacity: f32) -> Color {
    Color {
        a: (color.a * opacity).clamp(0.0, 1.0),
        ..color
    }
}

/// Memo key covering both summaries, phrase bands, durations and shared timeline.
pub(crate) fn crossover_version(
    outgoing_summary: Option<&WaveformSummary>,
    outgoing_phrases: &[WaveformPhrase],
    outgoing_duration: f64,
    incoming_summary: Option<&WaveformSummary>,
    incoming_phrases: &[WaveformPhrase],
    incoming_duration: f64,
    outgoing_on_top: bool,
    geometry: CrossoverGeometry,
) -> u64 {
    let mut version = outgoing_summary.map_or(0, |summary| summary.version)
        ^ incoming_summary
            .map_or(0, |summary| summary.version)
            .rotate_left(17)
        ^ phrases_version(outgoing_phrases)
        ^ phrases_version(incoming_phrases).rotate_left(29)
        ^ outgoing_duration.to_bits()
        ^ incoming_duration.to_bits().rotate_left(7);
    for word in [
        geometry.u0.to_bits(),
        geometry.u1.to_bits(),
        geometry.mix_point.to_bits(),
        geometry.mix_end.to_bits(),
        geometry.shift.to_bits(),
        u64::from(outgoing_on_top),
    ] {
        version = version.rotate_left(11) ^ word;
    }
    version
}

/// Builds the aligned two-lane crossover preview at the laid-out size.
pub(crate) fn crossover_shape(
    outgoing_bands: &[[f32; 3]],
    outgoing_phrases: &[WaveformPhrase],
    outgoing_duration: f64,
    incoming_bands: &[[f32; 3]],
    incoming_phrases: &[WaveformPhrase],
    incoming_duration: f64,
    outgoing_on_top: bool,
    geometry: CrossoverGeometry,
    size: [f32; 2],
) -> Shape {
    let [w, h] = size;
    if !(w.is_finite() && h.is_finite())
        || w <= 2.0
        || h <= 6.0
        || (outgoing_bands.is_empty() && incoming_bands.is_empty())
    {
        return Shape::new();
    }
    let scale = h / CROSSOVER_PANEL_HEIGHT;
    let columns = ((w / WAVE_PITCH).ceil() as usize).clamp(8, 2048);
    let mut shape = Shape::with_capacity(columns * 6 + outgoing_phrases.len() + incoming_phrases.len() + 2);
    let push = |shape: Shape, outgoing: bool, top: bool| {
        let (bands, phrases, duration, shift) = if outgoing {
            (outgoing_bands, outgoing_phrases, outgoing_duration, 0.0)
        } else {
            (incoming_bands, incoming_phrases, incoming_duration, geometry.shift)
        };
        let (center_y, phrase_top) = if top {
            (CROSSOVER_OUTGOING_CENTER, CROSSOVER_OUTGOING_PHRASE_TOP)
        } else {
            (CROSSOVER_INCOMING_CENTER, CROSSOVER_INCOMING_PHRASE_TOP)
        };
        push_crossover_lane(
            shape,
            bands,
            phrases,
            duration,
            shift,
            geometry,
            !outgoing,
            w,
            columns,
            scale,
            center_y,
            phrase_top,
        )
    };
    shape = push(shape, outgoing_on_top, true);
    shape = push(shape, !outgoing_on_top, false);
    shape
}

#[allow(clippy::too_many_arguments)]
fn push_crossover_lane(
    mut shape: Shape,
    bands: &[[f32; 3]],
    phrases: &[WaveformPhrase],
    duration: f64,
    shift: f64,
    geometry: CrossoverGeometry,
    incoming: bool,
    width: f32,
    columns: usize,
    scale: f32,
    center_y: f32,
    phrase_top: f32,
) -> Shape {
    if !(duration.is_finite() && duration > 0.0) {
        return shape;
    }
    let opacity = |u: f64| {
        if incoming {
            geometry.incoming_opacity(u)
        } else {
            geometry.outgoing_opacity(u)
        }
    };
    let strip_h = CROSSOVER_PHRASE_HEIGHT * scale;
    let band_y = phrase_top * scale;
    for phrase in phrases {
        let start = (phrase.start + shift).max(geometry.u0);
        let end = (phrase.end + shift).min(geometry.u1);
        if end <= start {
            continue;
        }
        let mut cuts = vec![start, end];
        for cut in [geometry.mix_point, geometry.mix_end] {
            if cut > start && cut < end {
                cuts.push(cut);
            }
        }
        cuts.sort_by(f64::total_cmp);
        for pair in cuts.windows(2) {
            let [a, b] = [pair[0], pair[1]];
            if b <= a {
                continue;
            }
            let x1 = geometry.x_frac(a) * width;
            let x2 = geometry.x_frac(b) * width;
            if x2 - x1 < 0.5 {
                continue;
            }
            let color = phrase.color.alpha(0.85 * opacity((a + b) * 0.5));
            shape = shape.rect([x1, band_y, (x2 - x1).max(0.5), strip_h], color);
        }
    }
    if bands.is_empty() {
        return shape;
    }
    let max_half = CROSSOVER_BAR_HALF * scale;
    let cy = center_y * scale;
    let pitch = width / columns as f32;
    let bar_w = (pitch - 0.55).max(0.55);
    let last = (bands.len() - 1) as f32;
    for i in 0..columns {
        let frac = (i as f32 + 0.5) / columns as f32;
        let u = geometry.u0 + f64::from(frac) * geometry.span();
        let seconds = u - shift;
        if seconds < 0.0 || seconds > duration {
            continue;
        }
        let idx = (((seconds / duration) as f32).clamp(0.0, 1.0) * last).round() as usize;
        let [low, mid_band, high] = bands[idx];
        let sum = low + mid_band + high;
        if sum <= 0.0001 {
            continue;
        }
        let total = sum.clamp(0.04, 1.0);
        let bar_h = (total * 2.0 * max_half).max(0.55);
        let y0 = cy - bar_h * 0.5;
        let alpha = opacity(u);
        let x = i as f32 * pitch;
        shape = push_three_band_bar(
            shape,
            x,
            y0,
            bar_w,
            bar_h,
            [low, mid_band, high],
            alpha,
        );
    }
    shape
}

fn push_three_band_bar(
    shape: Shape,
    x: f32,
    y0: f32,
    width: f32,
    height: f32,
    [low, mid_band, high]: [f32; 3],
    opacity: f32,
) -> Shape {
    let sum = low + mid_band + high;
    let high_h = (height * high / sum).max(0.55);
    let mid_h = (height * mid_band / sum).max(0.55);
    let low_h = (height * low / sum).max(0.55);
    shape
        .rect([x, y0, width, high_h], tint(BAND_HIGH, opacity))
        .rect([x, y0 + high_h, width, mid_h], tint(BAND_MID, opacity))
        .rect([x, y0 + high_h + mid_h, width, low_h], tint(BAND_LOW, opacity))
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
                shape = push_three_band_bar(
                    shape,
                    x,
                    y0,
                    bar_w,
                    bar_h,
                    [low, mid_band, high],
                    1.0,
                );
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

    fn transition_geometries() -> (CrossoverGeometry, CrossoverGeometry) {
        (
            CrossoverGeometry::from_transition(120.0, 4.0, 20.0, 28.0, 8.0),
            CrossoverGeometry::from_transition(126.0, 0.0, 30.0, 32.0, 0.0),
        )
    }

    #[test]
    fn crossover_geometry_uses_eight_outgoing_bars_and_aligns_incoming_mix_in() {
        let (phrase, fallback_bar) = transition_geometries();
        assert_eq!(bar_seconds(120.0, 4.0), 2.0);
        assert_eq!(phrase.u0, 4.0);
        assert_eq!(phrase.u1, 44.0);
        assert_eq!(phrase.shift, 12.0);
        let outgoing_mix_in = phrase.x_frac(phrase.mix_point);
        let incoming_mix_in = phrase.x_frac(8.0 + phrase.shift);
        assert!((outgoing_mix_in - 0.4).abs() < 1e-6);
        assert_eq!(outgoing_mix_in, incoming_mix_in);
        let outgoing_mix_end = phrase.x_frac(phrase.mix_end);
        let incoming_mix_end = phrase.x_frac(16.0 + phrase.shift);
        assert!((outgoing_mix_end - 0.6).abs() < 1e-6);
        assert_eq!(outgoing_mix_end, incoming_mix_end);

        // Missing beats_per_bar falls back to 4 beats per bar.
        assert_eq!(fallback_bar.u0, 30.0 - 8.0 * bar_seconds(126.0, 4.0));
        assert_eq!(fallback_bar.u1, 32.0 + 8.0 * bar_seconds(126.0, 4.0));
        assert!((fallback_bar.x_frac(31.0) - 0.5).abs() < 1e-6);
        assert_eq!(phrase.overlap_bars(120.0, 4.0), 4);
        assert_eq!(fallback_bar.overlap_bars(126.0, 0.0), 1);
    }

    #[test]
    fn crossover_geometry_fades_outgoing_and_ramps_incoming_over_the_overlap() {
        let (geometry, _) = transition_geometries();
        assert_eq!(geometry.outgoing_opacity(4.0), 1.0);
        assert_eq!(geometry.outgoing_opacity(20.0), 1.0);
        assert!((geometry.outgoing_opacity(24.0) - 0.64).abs() < 1e-5);
        assert!((geometry.outgoing_opacity(28.0) - 0.28).abs() < 1e-5);
        assert_eq!(geometry.outgoing_opacity(30.0), 0.24);

        assert_eq!(geometry.incoming_opacity(4.0), 0.26);
        assert_eq!(geometry.incoming_opacity(20.0), 0.26);
        assert!((geometry.incoming_opacity(24.0) - 0.63).abs() < 1e-5);
        assert_eq!(geometry.incoming_opacity(28.0), 1.0);
        assert_eq!(geometry.incoming_opacity(30.0), 1.0);
    }

    #[test]
    fn crossover_shape_draws_ghosted_bars_and_crossfaded_phrase_bands() {
        let (geometry, _) = transition_geometries();
        let outgoing_bands = summary_bands(&[[200, 190, 80, 64]; 8]);
        let incoming_bands = summary_bands(&[[200, 190, 80, 64]; 8]);
        let outgoing_phrases = phrases_from_features(&[
            PhraseFeatures {
                start: 0.0,
                end: 20.0,
                kind: "Intro".into(),
                energy: 3,
            },
            PhraseFeatures {
                start: 20.0,
                end: 40.0,
                kind: "Drop".into(),
                energy: 8,
            },
        ]);
        let incoming_phrases = phrases_from_features(&[PhraseFeatures {
            start: 0.0,
            end: 40.0,
            kind: "Intro".into(),
            energy: 3,
        }]);
        let shape = crossover_shape(
            &outgoing_bands,
            &outgoing_phrases,
            40.0,
            &incoming_bands,
            &incoming_phrases,
            180.0,
            true,
            geometry,
            [600.0, 134.0],
        );
        let rects: Vec<([f32; 4], Color)> = shape
            .ops
            .iter()
            .filter_map(|op| match op {
                rune::shape::Op::Rect { rect, color, .. } => Some((*rect, *color)),
                _ => None,
            })
            .collect();
        let has_color = |target: Color, alpha: f32| {
            rects.iter().any(|(_, color)| {
                (color.r - target.r).abs() < 1e-4
                    && (color.g - target.g).abs() < 1e-4
                    && (color.b - target.b).abs() < 1e-4
                    && (color.a - alpha).abs() < 1e-3
            })
        };
        assert!(has_color(BAND_LOW, 1.0), "outgoing pre-mix bars full opacity");
        assert!(has_color(BAND_LOW, 0.24), "outgoing faded-out bars ghosted");
        assert!(has_color(BAND_LOW, 0.26), "incoming pre-load bars ghosted");
        assert!(has_color(phrase_color("Drop"), 0.85 * 0.64));
        assert!(has_color(phrase_color("Drop"), 0.85 * 0.24));
        assert!(has_color(phrase_color("Intro"), 0.85 * 0.26));
        assert!(has_color(phrase_color("Intro"), 0.85));

        let empty = crossover_shape(
            &[],
            &[],
            40.0,
            &[],
            &[],
            180.0,
            true,
            geometry,
            [600.0, 134.0],
        );
        assert!(empty.ops.is_empty(), "empty summaries draw no geometry");

        let swapped = crossover_shape(
            &outgoing_bands,
            &outgoing_phrases,
            40.0,
            &incoming_bands,
            &incoming_phrases,
            180.0,
            false,
            geometry,
            [600.0, 134.0],
        );
        let incoming_top = swapped.ops.iter().any(|op| match op {
            rune::shape::Op::Rect { rect, color, .. } => {
                (color.a - 0.26).abs() < 1e-3 && rect[1] + rect[3] * 0.5 < 67.0
            }
            _ => false,
        });
        assert!(incoming_top, "incoming ghost bars should draw in the top lane");
        let outgoing_bottom = swapped.ops.iter().any(|op| match op {
            rune::shape::Op::Rect { rect, color, .. } => {
                color.a > 0.99 && rect[1] + rect[3] * 0.5 > 67.0
            }
            _ => false,
        });
        assert!(outgoing_bottom, "outgoing bars should draw in the bottom lane");
    }

    #[test]
    fn crossover_version_changes_with_transition_geometry_and_summaries() {
        let (geometry, _) = transition_geometries();
        let out_summary = WaveformSummary::from_slices(&[[200, 190, 80, 64]]);
        let in_summary = WaveformSummary::from_slices(&[[180, 170, 90, 50]]);
        let out_phrases = phrases();
        let in_phrases = Vec::new();
        let shifted = CrossoverGeometry::from_transition(120.0, 4.0, 22.0, 28.0, 8.0);
        let version = crossover_version(
            Some(&out_summary),
            &out_phrases,
            40.0,
            Some(&in_summary),
            &in_phrases,
            180.0,
            true,
            geometry,
        );
        assert_ne!(
            version,
            crossover_version(
                Some(&out_summary),
                &out_phrases,
                40.0,
                Some(&in_summary),
                &in_phrases,
                180.0,
                false,
                geometry,
            )
        );
        assert_ne!(
            version,
            crossover_version(
                Some(&out_summary),
                &out_phrases,
                40.0,
                Some(&in_summary),
                &in_phrases,
                180.0,
                true,
                shifted,
            )
        );
        assert_ne!(
            version,
            crossover_version(
                None,
                &out_phrases,
                40.0,
                Some(&in_summary),
                &in_phrases,
                180.0,
                true,
                geometry,
            )
        );
        assert_eq!(
            version,
            crossover_version(
                Some(&out_summary),
                &out_phrases,
                40.0,
                Some(&in_summary),
                &in_phrases,
                180.0,
                true,
                geometry,
            )
        );
    }
}
