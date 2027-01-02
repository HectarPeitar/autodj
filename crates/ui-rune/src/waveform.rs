//! Waveform summary conversion and cached `Shape` rendering for the overview strips
//! and deck mini-waveforms.

use std::sync::Arc;

use autodj_protocol::{ArmMode, BeatGridFeatures, PhraseFeatures, TrackWaveformResponse};
use rune::{Color, Shape};

const WAVE_PITCH: f32 = 2.0;
const PHRASE_STRIP: f32 = 4.0;
const WAVEFORM_BARS_PER_BEAT: usize = 4;
const DECK_BARS_PER_BEAT: usize = WAVEFORM_BARS_PER_BEAT / 2;

const CROSSOVER_LEAD_BARS: f64 = 8.0;
const CROSSOVER_DEFAULT_BEATS_PER_BAR: f64 = 4.0;
const CROSSOVER_DEFAULT_BPM: f64 = 120.0;
const MAX_BEAT_MATCH_TEMPO_DIFF: f64 = 0.08;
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

/// openDJ's 3-Band palette (`BAND_PALETTES[0]`): low, mid, high.
fn band_low() -> Color {
    Color::srgb(0x0050e0)
}

fn band_mid() -> Color {
    Color::srgb(0xf8a000)
}

fn band_high() -> Color {
    Color::srgb(0xf0e8d0)
}

/// openDJ's 3-Band shader weights (`waveform.wgsl`).
const BAND_LIFT: [f32; 3] = [1.0, 1.4, 2.0];
const HIGH_SHELF: f32 = 0.12;
const EDGE_SHADE: f32 = 0.62;

const BEAT_LINE: Color = Color {
    r: 1.0,
    g: 1.0,
    b: 1.0,
    a: 0.12,
};
const BAR_LINE: Color = Color {
    r: 0.91,
    g: 0.70,
    b: 0.23,
    a: 0.30,
};

/// Which rendering style a full-track waveform uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WaveformStyle {
    /// Overview and crossover strips: openDJ 3-Band stacking.
    ThreeBand,
    /// Deck mini-waveforms: 3-Band stacking at half bar resolution.
    ThreeBandHalf,
}

impl WaveformStyle {
    fn bars_per_beat(self) -> usize {
        match self {
            Self::ThreeBand => WAVEFORM_BARS_PER_BEAT,
            Self::ThreeBandHalf => DECK_BARS_PER_BEAT,
        }
    }

    fn column_pitch(self) -> f32 {
        match self {
            Self::ThreeBand => WAVE_PITCH,
            Self::ThreeBandHalf => WAVE_PITCH * 2.0,
        }
    }
}

/// One phrase interval already mapped to its palette colour.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct WaveformPhrase {
    pub start: f64,
    pub end: f64,
    pub kind: String,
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
            kind: phrase.kind.clone(),
            color: phrase_color(&phrase.kind),
        })
        .collect()
}

/// One stored summary slice, already converted to openDJ's `0..1` square-root levels:
/// peaks and RMS for low, mid, high and all.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct WaveformBin {
    pub(crate) peaks: [f32; 4],
    pub(crate) rms: [f32; 4],
}

const _: () = assert!(WAVEFORM_BARS_PER_BEAT > 0 && DECK_BARS_PER_BEAT > 0);

impl WaveformBin {
    fn from_bytes(bytes: [u8; 8]) -> Self {
        let scale = |byte: u8| f32::from(byte) / 255.0;
        Self {
            peaks: [
                scale(bytes[0]),
                scale(bytes[1]),
                scale(bytes[2]),
                scale(bytes[3]),
            ],
            rms: [
                scale(bytes[4]),
                scale(bytes[5]),
                scale(bytes[6]),
                scale(bytes[7]),
            ],
        }
    }

    fn band_peaks(self) -> [f32; 3] {
        [
            self.peaks[0] / BAND_LIFT[0],
            self.peaks[1] / BAND_LIFT[1],
            self.peaks[2] / BAND_LIFT[2],
        ]
    }

    /// openDJ's overview silhouette (`overview_peak`), 0..=1.
    fn overview_peak(self) -> f32 {
        let band = self.band_peaks();
        let sum = band[0] + band[1] + band[2];
        let shelf = if sum > 1e-5 {
            (band[0] + band[1] + HIGH_SHELF * band[2]) / sum
        } else {
            1.0
        };
        (self.peaks[3] * shelf * 0.95).clamp(0.0, 1.0)
    }

    /// Half-height fractions `[low, mid, high]` of the overview silhouette in
    /// openDJ's 3-Band stacking: low from the centre, then mid, highs outside.
    fn band_layers(self) -> [f32; 3] {
        let high = self.overview_peak();
        if high <= 1e-6 {
            return [0.0; 3];
        }
        let band = self.band_peaks();
        let low = band[0].max(0.0).sqrt();
        let mid = band[1].max(0.0).sqrt();
        let top = band[2].max(0.0).sqrt();
        let sum = (low + mid + top).max(1e-5);
        [high * low / sum, high * (low + mid) / sum, high]
    }
}

fn summary_bins(slices: &[[u8; 8]]) -> Vec<WaveformBin> {
    slices
        .iter()
        .map(|slice| WaveformBin::from_bytes(*slice))
        .collect()
}

/// Aggregates the summary slices covering `from..to` fractions of the track:
/// peak by maximum, RMS by mean power (the same merge openDJ's levels use).
fn aggregate_range(bins: &[WaveformBin], from: f64, to: f64) -> WaveformBin {
    let Some(last) = bins.len().checked_sub(1) else {
        return WaveformBin::default();
    };
    let count = bins.len() as f64;
    let from = from.clamp(0.0, 1.0);
    let to = to.clamp(0.0, 1.0);
    let start = ((from * count).floor() as usize).min(last);
    let end = (((to * count).ceil() as usize).max(start + 1)).min(bins.len());
    let part = &bins[start..end];
    let mut out = WaveformBin::default();
    let mut power = [0.0f32; 4];
    for bin in part {
        for k in 0..4 {
            out.peaks[k] = out.peaks[k].max(bin.peaks[k]);
            let level = bin.rms[k];
            power[k] += level * level * level * level;
        }
    }
    let scale = 1.0 / part.len() as f32;
    for k in 0..4 {
        out.rms[k] = (power[k] * scale).sqrt().sqrt();
    }
    out
}

/// One cached track summary ready for `memo`-keyed rendering.
#[derive(Clone)]
pub(crate) struct WaveformSummary {
    pub(crate) bins: Arc<Vec<WaveformBin>>,
    pub(crate) version: u64,
}

impl WaveformSummary {
    pub(crate) fn from_response(response: &TrackWaveformResponse) -> Self {
        Self::from_slices(&response.slices)
    }

    pub(crate) fn from_slices(slices: &[[u8; 8]]) -> Self {
        let mut version: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in slices.iter().flatten() {
            version ^= u64::from(*byte);
            version = version.wrapping_mul(0x0000_0100_0000_01b3);
        }
        version ^= slices.len() as u64;
        Self {
            bins: Arc::new(summary_bins(slices)),
            version,
        }
    }

    /// Memo key covering the summary, phrase bands, beat grid, duration and colour scheme.
    pub(crate) fn version_for(
        &self,
        phrases: &[WaveformPhrase],
        grid: Option<&BeatGridFeatures>,
        duration: f64,
        style: WaveformStyle,
    ) -> u64 {
        let mut version = self.version
            ^ phrases_version(phrases)
            ^ beat_grid_version(grid)
            ^ duration.to_bits();
        version = version.rotate_left(13);
        version ^= match style {
            WaveformStyle::ThreeBand => 0x33,
            WaveformStyle::ThreeBandHalf => 0x52,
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
        for byte in phrase.kind.as_bytes() {
            version ^= u64::from(*byte);
            version = version.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    version ^= phrases.len() as u64;
    version
}

fn beat_grid_version(grid: Option<&BeatGridFeatures>) -> u64 {
    let Some(grid) = grid else {
        return 0;
    };
    let mut version: u64 = 0xcbf2_9ce4_8422_2325;
    version ^= grid.beats_per_bar.to_bits();
    version = version.wrapping_mul(0x0000_0100_0000_01b3);
    if let Some(start) = grid.start {
        version ^= start.to_bits();
        version = version.wrapping_mul(0x0000_0100_0000_01b3);
    }
    for marker in &grid.markers {
        version ^= marker.seconds.to_bits();
        version = version.wrapping_mul(0x0000_0100_0000_01b3);
        version ^= marker.bpm.to_bits();
        version = version.wrapping_mul(0x0000_0100_0000_01b3);
    }
    version ^= grid.markers.len() as u64;
    version
}

#[derive(Clone, Copy, Debug)]
struct GridSection {
    start: f64,
    end: f64,
    bpm: f64,
    beat_index: i64,
}

/// The beat-grid view used to place waveform bars, beat lines and bar lines.
struct WaveformGrid {
    sections: Vec<GridSection>,
    beats_per_bar: i64,
    pickup: Option<f64>,
}

impl WaveformGrid {
    fn from_features(grid: &BeatGridFeatures) -> Option<Self> {
        let mut markers: Vec<(f64, f64)> = grid
            .markers
            .iter()
            .filter(|marker| {
                marker.seconds.is_finite() && marker.bpm.is_finite() && marker.bpm > 1.0
            })
            .map(|marker| (marker.seconds, marker.bpm))
            .collect();
        markers.sort_by(|a, b| a.0.total_cmp(&b.0));
        if markers.is_empty() {
            return None;
        }
        let beats_per_bar = if grid.beats_per_bar.is_finite()
            && (1.0..=16.0).contains(&grid.beats_per_bar)
            && grid.beats_per_bar.fract().abs() < 1e-6
        {
            grid.beats_per_bar.round() as i64
        } else {
            CROSSOVER_DEFAULT_BEATS_PER_BAR as i64
        };
        let mut sections = Vec::with_capacity(markers.len());
        let mut beat_index = 0i64;
        for (index, &(start, bpm)) in markers.iter().enumerate() {
            if index > 0 {
                let (previous_start, previous_bpm) = markers[index - 1];
                beat_index += ((start - previous_start) * previous_bpm / 60.0)
                    .round()
                    .max(0.0) as i64;
            }
            let end = markers
                .get(index + 1)
                .map_or(f64::INFINITY, |next| next.0);
            sections.push(GridSection {
                start,
                end,
                bpm,
                beat_index,
            });
        }
        Some(Self {
            sections,
            beats_per_bar,
            pickup: grid.start.filter(|start| start.is_finite()),
        })
    }

    fn section_bounds(&self, index: usize, duration: f64) -> (f64, f64) {
        let section = self.sections[index];
        let from = if index == 0 {
            0.0
        } else {
            section.start
        };
        let to = if index + 1 == self.sections.len() {
            duration
        } else {
            section.end.min(duration)
        };
        (from.max(0.0), to.min(duration))
    }

    /// Every waveform bar as `(start, end)` seconds, a fixed count per beat.
    fn bars(&self, duration: f64, bars_per_beat: usize) -> Vec<(f64, f64)> {
        let bars_per_beat = bars_per_beat.max(1);
        let mut bars = Vec::new();
        if !(duration.is_finite() && duration > 0.0) {
            return bars;
        }
        for index in 0..self.sections.len() {
            let (from, to) = self.section_bounds(index, duration);
            if to <= from {
                continue;
            }
            let section = self.sections[index];
            let beat = 60.0 / section.bpm;
            let mut beat_number = ((from - section.start) / beat).floor() as i64;
            loop {
                let beat_start = section.start + beat_number as f64 * beat;
                if beat_start >= to - 1e-9 {
                    break;
                }
                let beat_end = beat_start + beat;
                if beat_end > from + 1e-9 {
                    for bar in 0..bars_per_beat {
                        let steps = bars_per_beat as f64;
                        let start = (beat_start + beat * bar as f64 / steps).max(from);
                        let end = (beat_start + beat * (bar + 1) as f64 / steps).min(to);
                        if end > start + 1e-9 {
                            bars.push((start, end));
                        }
                    }
                }
                beat_number += 1;
                if bars.len() > 500_000 {
                    break;
                }
            }
        }
        bars
    }

    /// Beat and bar lines visible at `pixels_per_second`, as `(seconds, is_bar)`.
    fn beat_lines(&self, duration: f64, pixels_per_second: f64) -> Vec<(f64, bool)> {
        let mut lines = Vec::new();
        if !(duration.is_finite() && duration > 0.0) || pixels_per_second <= 0.0 {
            return lines;
        }
        for index in 0..self.sections.len() {
            let (from, to) = self.section_bounds(index, duration);
            if to <= from {
                continue;
            }
            let section = self.sections[index];
            let beat = 60.0 / section.bpm;
            let beat_pixels = beat * pixels_per_second;
            let bar_pixels = beat_pixels * self.beats_per_bar as f64;
            let draw_beats = beat_pixels >= 2.5;
            let draw_bars = bar_pixels >= 2.0;
            if !draw_beats && !draw_bars {
                continue;
            }
            let mut beat_number = ((from - section.start) / beat).floor() as i64;
            loop {
                let seconds = section.start + beat_number as f64 * beat;
                if seconds >= to - 1e-9 {
                    break;
                }
                let visible = seconds >= -1e-9
                    && seconds <= duration + 1e-9
                    && !self
                        .pickup
                        .is_some_and(|pickup| seconds < pickup - 1e-6);
                if visible {
                    let beat_index = section.beat_index + beat_number;
                    let is_bar = beat_index.rem_euclid(self.beats_per_bar) == 0;
                    if (is_bar && draw_bars) || (!is_bar && draw_beats) {
                        lines.push((seconds, is_bar));
                    }
                }
                beat_number += 1;
            }
        }
        lines
    }

    fn push_lines(
        &self,
        mut shape: Shape,
        duration: f64,
        width: f32,
        top: f32,
        bottom: f32,
    ) -> Shape {
        if !(duration.is_finite() && duration > 0.0) || width <= 0.0 || bottom <= top {
            return shape;
        }
        let height = bottom - top;
        for (seconds, is_bar) in self.beat_lines(duration, f64::from(width) / duration) {
            let x = ((seconds / duration).clamp(0.0, 1.0) * f64::from(width)) as f32;
            let line_width = if is_bar { 0.9 } else { 0.6 };
            shape = shape.rect(
                [
                    (x - line_width * 0.5).clamp(0.0, width - line_width),
                    top,
                    line_width,
                    height,
                ],
                if is_bar { BAR_LINE } else { BEAT_LINE },
            );
        }
        shape
    }
}

/// Shared zoomed timeline around a transition: outgoing at `u = seconds`,
/// incoming at `u = incoming_scale * seconds + shift`, so outgoing Mix point
/// lines up with incoming Mix in. `incoming_scale` is the incoming track's
/// beatsync ratio in display time when the pair is beat-matched.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CrossoverGeometry {
    pub u0: f64,
    pub u1: f64,
    pub mix_point: f64,
    pub mix_end: f64,
    pub shift: f64,
    pub incoming_scale: f64,
}

pub(crate) fn beat_match_scale(outgoing_bpm: f64, incoming_bpm: f64, mode: ArmMode) -> f64 {
    if mode == ArmMode::PhrasePlan
        && outgoing_bpm.is_finite()
        && incoming_bpm.is_finite()
        && outgoing_bpm > 0.0
        && incoming_bpm > 0.0
        && (outgoing_bpm / incoming_bpm - 1.0).abs() <= MAX_BEAT_MATCH_TEMPO_DIFF
    {
        incoming_bpm / outgoing_bpm
    } else {
        1.0
    }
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
        incoming_bpm: f64,
        mode: ArmMode,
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
        let incoming_scale = beat_match_scale(outgoing_bpm, incoming_bpm, mode);
        Self {
            u0: mix_point - lead,
            u1: mix_end + lead,
            mix_point,
            mix_end,
            shift: mix_point - in_point * incoming_scale,
            incoming_scale,
        }
    }

    pub(crate) fn incoming_u(&self, seconds: f64) -> f64 {
        self.incoming_scale * seconds + self.shift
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

fn shade_color(color: Color, shade: f32) -> Color {
    Color {
        r: color.r * shade,
        g: color.g * shade,
        b: color.b * shade,
        a: color.a,
    }
}

fn edge_shade(t: f32) -> f32 {
    let curve = 0.5 + 0.5 * (std::f32::consts::PI * t.clamp(0.0, 1.0)).cos();
    EDGE_SHADE + (1.0 - EDGE_SHADE) * curve
}

/// Memo key covering both summaries, phrase bands, durations and shared timeline.
pub(crate) fn crossover_version(
    outgoing_summary: Option<&WaveformSummary>,
    outgoing_phrases: &[WaveformPhrase],
    outgoing_grid: Option<&BeatGridFeatures>,
    outgoing_duration: f64,
    incoming_summary: Option<&WaveformSummary>,
    incoming_phrases: &[WaveformPhrase],
    incoming_grid: Option<&BeatGridFeatures>,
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
        ^ beat_grid_version(outgoing_grid)
        ^ beat_grid_version(incoming_grid).rotate_left(23)
        ^ outgoing_duration.to_bits()
        ^ incoming_duration.to_bits().rotate_left(7);
    for word in [
        geometry.u0.to_bits(),
        geometry.u1.to_bits(),
        geometry.mix_point.to_bits(),
        geometry.mix_end.to_bits(),
        geometry.shift.to_bits(),
        geometry.incoming_scale.to_bits(),
        u64::from(outgoing_on_top),
    ] {
        version = version.rotate_left(11) ^ word;
    }
    version
}

/// Builds the aligned two-lane crossover preview at the laid-out size.
#[allow(clippy::too_many_arguments)]
pub(crate) fn crossover_shape(
    outgoing_bins: &[WaveformBin],
    outgoing_phrases: &[WaveformPhrase],
    outgoing_grid: Option<&BeatGridFeatures>,
    outgoing_duration: f64,
    incoming_bins: &[WaveformBin],
    incoming_phrases: &[WaveformPhrase],
    incoming_grid: Option<&BeatGridFeatures>,
    incoming_duration: f64,
    outgoing_on_top: bool,
    geometry: CrossoverGeometry,
    size: [f32; 2],
) -> Shape {
    let [w, h] = size;
    if !(w.is_finite() && h.is_finite())
        || w <= 2.0
        || h <= 6.0
        || (outgoing_bins.is_empty() && incoming_bins.is_empty())
    {
        return Shape::new();
    }
    let scale = h / CROSSOVER_PANEL_HEIGHT;
    let columns = ((w / WAVE_PITCH).ceil() as usize).clamp(8, 4096);
    let mut shape = Shape::with_capacity(
        columns * 6 + outgoing_phrases.len() + incoming_phrases.len() + 2,
    );
    let push = |shape: Shape, outgoing: bool, top: bool| {
        let (bins, phrases, grid, duration, shift, time_scale) = if outgoing {
            (
                outgoing_bins,
                outgoing_phrases,
                outgoing_grid,
                outgoing_duration,
                0.0,
                1.0,
            )
        } else {
            (
                incoming_bins,
                incoming_phrases,
                incoming_grid,
                incoming_duration,
                geometry.shift,
                geometry.incoming_scale,
            )
        };
        let (center_y, phrase_top) = if top {
            (CROSSOVER_OUTGOING_CENTER, CROSSOVER_OUTGOING_PHRASE_TOP)
        } else {
            (CROSSOVER_INCOMING_CENTER, CROSSOVER_INCOMING_PHRASE_TOP)
        };
        push_crossover_lane(
            shape,
            bins,
            phrases,
            grid,
            duration,
            shift,
            time_scale,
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
    bins: &[WaveformBin],
    phrases: &[WaveformPhrase],
    grid: Option<&BeatGridFeatures>,
    duration: f64,
    shift: f64,
    time_scale: f64,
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
    let time_scale = if time_scale.is_finite() && time_scale > 0.0 {
        time_scale
    } else {
        1.0
    };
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
        let start = (time_scale * phrase.start + shift).max(geometry.u0);
        let end = (time_scale * phrase.end + shift).min(geometry.u1);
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
    let max_half = CROSSOVER_BAR_HALF * scale;
    let cy = center_y * scale;
    if bins.is_empty() {
        return shape;
    }
    let pitch = width / columns as f32;
    let bar_w = (pitch - (pitch * 0.22).clamp(0.12, 0.5)).max(0.32);
    let step = geometry.span() / columns as f64 / time_scale;
    for i in 0..columns {
        let frac = (i as f32 + 0.5) / columns as f32;
        let u = geometry.u0 + f64::from(frac) * geometry.span();
        let seconds = (u - shift) / time_scale;
        if seconds < 0.0 || seconds > duration {
            continue;
        }
        let from = (seconds - step * 0.5) / duration;
        let to = (seconds + step * 0.5) / duration;
        let bin = aggregate_range(bins, from, to);
        let layers = bin.band_layers();
        if layers[2] <= 1e-6 {
            continue;
        }
        let alpha = opacity(u);
        let x = i as f32 * pitch;
        shape = push_three_band_bar(shape, x, bar_w, cy, max_half, layers, alpha);
    }
    if let Some(model) = grid.and_then(WaveformGrid::from_features) {
        let lane_top = (center_y - 17.0) * scale;
        let height = 34.0 * scale;
        let pixels_per_second = f64::from(width) / geometry.span() * time_scale;
        for (seconds, is_bar) in model.beat_lines(duration, pixels_per_second) {
            let u = time_scale * seconds + shift;
            if u < geometry.u0 || u > geometry.u1 {
                continue;
            }
            let x = geometry.x_frac(u) * width;
            let line_width = if is_bar { 0.9 } else { 0.6 };
            shape = shape.rect(
                [
                    (x - line_width * 0.5).clamp(0.0, width - line_width),
                    lane_top,
                    line_width,
                    height,
                ],
                if is_bar { BAR_LINE } else { BEAT_LINE },
            );
        }
    }
    shape
}

/// Draws one openDJ-style symmetric 3-band bar: low at the centre, mid around it,
/// high on the outside, shaded from the centre line towards the silhouette edge.
fn push_three_band_bar(
    mut shape: Shape,
    x: f32,
    width: f32,
    cy: f32,
    half_span: f32,
    [low, mid, high]: [f32; 3],
    opacity: f32,
) -> Shape {
    if !(high > 1e-6) || !(half_span > 0.0) {
        return shape;
    }
    let high_half = (high * half_span).max(0.4).min(half_span);
    let scale = high_half / high;
    let mid_half = (mid * scale).clamp(0.0, high_half);
    let low_half = (low * scale).clamp(0.0, mid_half);
    let high_shade = edge_shade((mid + high) * 0.5 / high);
    shape = shape.rect(
        [x, cy - high_half, width, (high_half * 2.0).max(0.6)],
        tint(shade_color(band_high(), high_shade), opacity),
    );
    if mid_half > 0.01 {
        let mid_shade = edge_shade((low + mid) * 0.5 / high);
        let height = (mid_half * 2.0).max(0.5).min(high_half * 2.0);
        shape = shape.rect(
            [x, cy - height * 0.5, width, height],
            tint(shade_color(band_mid(), mid_shade), opacity),
        );
    }
    if low_half > 0.01 {
        let low_shade = edge_shade(low * 0.5 / high);
        let height = (low_half * 2.0).max(0.5).min(high_half * 2.0);
        shape = shape.rect(
            [x, cy - height * 0.5, width, height],
            tint(shade_color(band_low(), low_shade), opacity),
        );
    }
    shape
}

/// Builds one full-track waveform at the laid-out size.
pub(crate) fn waveform_shape(
    bins: &[WaveformBin],
    phrases: &[WaveformPhrase],
    grid: Option<&BeatGridFeatures>,
    duration: f64,
    size: [f32; 2],
    style: WaveformStyle,
) -> Shape {
    let [w, h] = size;
    if !(w.is_finite() && h.is_finite()) || w <= 2.0 || h <= 6.0 || bins.is_empty() {
        return Shape::new();
    }
    let strip_h = if h > 18.0 { PHRASE_STRIP } else { 0.0 };
    let top = 3.0;
    let bottom = (h - strip_h - 3.0).max(top + 1.0);
    let mid = (top + bottom) * 0.5;
    let span = (bottom - top).max(1.0);
    let wave_half = (span * 0.5).max(0.5);
    let mut shape = Shape::with_capacity(4096 * 3);

    let grid_model = grid.and_then(WaveformGrid::from_features);
    if duration.is_finite()
        && duration > 0.0
        && let Some(model) = grid_model.as_ref()
    {
        for (start, end) in model.bars(duration, style.bars_per_beat()) {
            let x0 = (start / duration) * f64::from(w);
            let x1 = (end / duration) * f64::from(w);
            let pitch = (x1 - x0) as f32;
            if pitch <= 0.05 {
                continue;
            }
            let gap = (pitch * 0.22).clamp(0.12, 0.5);
            let bar_w = (pitch - gap).max(0.32);
            let bin = aggregate_range(bins, start / duration, end / duration);
            let layers = bin.band_layers();
            if layers[2] <= 1e-6 {
                continue;
            }
            shape = push_three_band_bar(
                shape,
                x0 as f32 + gap * 0.5,
                bar_w,
                mid,
                wave_half - 1.0,
                layers,
                1.0,
            );
        }
    } else {
        let columns = ((w / style.column_pitch()).ceil() as usize).clamp(8, 4096);
        let pitch = w / columns as f32;
        let gap = (pitch * 0.22).clamp(0.12, 0.5);
        let bar_w = (pitch - gap).max(0.32);
        for i in 0..columns {
            let from = i as f64 / columns as f64;
            let to = (i + 1) as f64 / columns as f64;
            let x = i as f32 * pitch + gap * 0.5;
            let bin = aggregate_range(bins, from, to);
            let layers = bin.band_layers();
            if layers[2] <= 1e-6 {
                continue;
            }
            shape = push_three_band_bar(
                shape,
                x,
                bar_w,
                mid,
                wave_half - 1.0,
                layers,
                1.0,
            );
        }
    }

    if let Some(model) = grid_model.as_ref() {
        shape = model.push_lines(shape, duration, w, top, bottom);
    }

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

    fn grid() -> BeatGridFeatures {
        BeatGridFeatures {
            markers: vec![autodj_protocol::BeatMarker {
                seconds: 0.0,
                bpm: 120.0,
            }],
            beats_per_bar: 4.0,
            start: None,
        }
    }

    fn has_shade_of(color: Color, base: Color) -> bool {
        let ratios = [
            (color.r, base.r),
            (color.g, base.g),
            (color.b, base.b),
        ];
        let mut ratio: Option<f32> = None;
        for (channel, base_channel) in ratios {
            if base_channel > 1e-4 {
                let current = channel / base_channel;
                if let Some(previous) = ratio {
                    if (current - previous).abs() > 1e-3 {
                        return false;
                    }
                } else {
                    ratio = Some(current);
                }
            }
        }
        ratio.is_some_and(|ratio| (0.25..=1.05).contains(&ratio))
    }

    #[test]
    fn band_palette_matches_opendj_three_band() {
        assert_eq!(band_low(), Color::srgb(0x0050e0));
        assert_eq!(band_mid(), Color::srgb(0xf8a000));
        assert_eq!(band_high(), Color::srgb(0xf0e8d0));
    }

    #[test]
    fn summary_bins_keep_band_levels_and_merge_by_time() {
        let bins = summary_bins(&[
            [200, 160, 120, 200, 150, 110, 80, 150],
            [0, 0, 0, 0, 0, 0, 0, 0],
        ]);
        assert_eq!(bins.len(), 2);
        assert!((bins[0].peaks[0] - 200.0 / 255.0).abs() < 1e-6);
        assert!((bins[0].rms[3] - 150.0 / 255.0).abs() < 1e-6);
        assert_eq!(bins[1], WaveformBin::default());

        let merged = aggregate_range(&bins, 0.0, 0.5);
        assert_eq!(merged, bins[0]);
        let whole = aggregate_range(&bins, 0.0, 1.0);
        assert_eq!(whole.peaks, bins[0].peaks);
        assert!((whole.rms[0] - 150.0 / 255.0 * (0.5f32).powf(0.25)).abs() < 1e-5);
    }

    #[test]
    fn band_stacking_puts_low_inside_mid_inside_high() {
        let bin = WaveformBin::from_bytes([200, 160, 120, 200, 150, 110, 80, 150]);
        let [low, mid, high] = bin.band_layers();
        assert!(low > 0.0);
        assert!(low < mid, "low layer inside mid");
        assert!(mid < high, "mid layer inside high silhouette");
        assert!(bin.overview_peak() > 0.0);
        let silent = WaveformBin::default();
        assert!(silent.band_layers()[2] <= 1e-6);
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
    fn overview_shape_draws_bands_beat_grid_and_phrase_bands() {
        let bins = summary_bins(&[[200, 160, 120, 200, 150, 110, 80, 150]; 32]);
        let phrases = phrases();
        let grid = grid();
        let shape = waveform_shape(
            &bins,
            &phrases,
            Some(&grid),
            100.0,
            [600.0, 32.0],
            WaveformStyle::ThreeBand,
        );
        assert!(!shape.ops.is_empty(), "audible bins should draw bars");
        let colors: Vec<Color> = shape
            .ops
            .iter()
            .filter_map(|op| match op {
                rune::shape::Op::Rect { color, .. } => Some(*color),
                _ => None,
            })
            .collect();
        assert!(colors.iter().any(|color| has_shade_of(*color, band_low())));
        assert!(colors.iter().any(|color| has_shade_of(*color, band_mid())));
        assert!(colors.iter().any(|color| has_shade_of(*color, band_high())));
        assert!(colors.contains(&BEAT_LINE), "beat grid beats draw");
        assert!(colors.contains(&BAR_LINE), "beat grid bars draw");
        assert!(colors.iter().any(|color| *color == phrase_color("Intro").alpha(0.85)));
        assert!(colors.iter().any(|color| *color == phrase_color("Drop").alpha(0.85)));

        assert!(
            waveform_shape(
                &summary_bins(&[[0; 8]; 4]),
                &[],
                None,
                100.0,
                [600.0, 34.0],
                WaveformStyle::ThreeBand
            )
            .ops
            .is_empty(),
            "silence draws no bars"
        );
        assert!(
            waveform_shape(
                &bins,
                &phrases,
                Some(&grid),
                100.0,
                [2.0, 2.0],
                WaveformStyle::ThreeBand
            )
            .ops
            .is_empty()
        );
    }

    #[test]
    fn waveform_bars_follow_the_beat_grid() {
        let grid = BeatGridFeatures {
            markers: vec![autodj_protocol::BeatMarker {
                seconds: 0.0,
                bpm: 120.0,
            }],
            beats_per_bar: 4.0,
            start: None,
        };
        let model = WaveformGrid::from_features(&grid).expect("grid model");
        let bars = model.bars(8.0, WAVEFORM_BARS_PER_BEAT);
        // 8 s at 120 BPM = 16 beats; 4 waveform bars per beat.
        assert_eq!(bars.len(), 16 * WAVEFORM_BARS_PER_BEAT);
        assert!((bars[0].0 - 0.0).abs() < 1e-9);
        assert!((bars[0].1 - 0.125).abs() < 1e-9);
        assert!((bars.last().unwrap().1 - 8.0).abs() < 1e-9);
        for pair in bars.windows(2) {
            assert!((pair[0].1 - pair[1].0).abs() < 1e-9);
        }
        let half = model.bars(8.0, DECK_BARS_PER_BEAT);
        assert_eq!(half.len(), 16 * DECK_BARS_PER_BEAT);
        assert!((half[0].1 - 0.25).abs() < 1e-9);
    }

    #[test]
    fn deck_shape_uses_half_resolution_three_band() {
        let bins = summary_bins(&[[200, 160, 120, 200, 150, 110, 80, 150]; 32]);
        let phrases = phrases();
        let grid = grid();
        let full = waveform_shape(
            &bins,
            &phrases,
            Some(&grid),
            100.0,
            [600.0, 34.0],
            WaveformStyle::ThreeBand,
        );
        let half = waveform_shape(
            &bins,
            &phrases,
            Some(&grid),
            100.0,
            [600.0, 34.0],
            WaveformStyle::ThreeBandHalf,
        );
        assert!(!half.ops.is_empty());
        let colors: Vec<Color> = half
            .ops
            .iter()
            .filter_map(|op| match op {
                rune::shape::Op::Rect { color, .. } => Some(*color),
                _ => None,
            })
            .collect();
        assert!(colors.iter().any(|color| has_shade_of(*color, band_low())));
        assert!(colors.iter().any(|color| has_shade_of(*color, band_mid())));
        assert!(colors.iter().any(|color| has_shade_of(*color, band_high())));
        assert!(colors.iter().any(|color| *color == phrase_color("Intro").alpha(0.85)));
        assert!(colors.iter().any(|color| *color == phrase_color("Drop").alpha(0.85)));
        assert!(
            half.ops.len() < full.ops.len(),
            "half resolution should draw fewer bars: {} vs {}",
            half.ops.len(),
            full.ops.len()
        );

        let full_fallback = waveform_shape(
            &bins,
            &phrases,
            None,
            100.0,
            [600.0, 34.0],
            WaveformStyle::ThreeBand,
        );
        let half_fallback = waveform_shape(
            &bins,
            &phrases,
            None,
            100.0,
            [600.0, 34.0],
            WaveformStyle::ThreeBandHalf,
        );
        assert!(half_fallback.ops.len() < full_fallback.ops.len());
        assert!(half_fallback.ops.iter().any(|op| matches!(
            op,
            rune::shape::Op::Rect { color, .. } if has_shade_of(*color, band_high())
        )));
    }

    #[test]
    fn summary_version_changes_with_slice_phrase_grid_and_style() {
        let first = WaveformSummary::from_slices(&[[200, 160, 120, 200, 150, 110, 80, 150]]);
        let same = WaveformSummary::from_slices(&[[200, 160, 120, 200, 150, 110, 80, 150]]);
        let changed = WaveformSummary::from_slices(&[[200, 161, 120, 200, 150, 110, 80, 150]]);
        assert_eq!(first.version, same.version);
        assert_ne!(first.version, changed.version);

        let phrases = phrases();
        let grid = grid();
        let v1 = first.version_for(&phrases, Some(&grid), 100.0, WaveformStyle::ThreeBandHalf);
        let v2 = first.version_for(&phrases, Some(&grid), 100.0, WaveformStyle::ThreeBand);
        assert_ne!(v1, v2);
        assert_ne!(
            v1,
            first.version_for(&phrases, Some(&grid), 120.0, WaveformStyle::ThreeBandHalf)
        );
        let mut moved_grid = grid.clone();
        moved_grid.markers[0].seconds = 0.5;
        assert_ne!(
            v1,
            first.version_for(&phrases, Some(&moved_grid), 100.0, WaveformStyle::ThreeBandHalf)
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
            first.version_for(&phrases, Some(&grid), 100.0, WaveformStyle::ThreeBandHalf),
            first.version_for(&other, Some(&grid), 100.0, WaveformStyle::ThreeBandHalf)
        );
    }

    fn transition_geometries() -> (CrossoverGeometry, CrossoverGeometry) {
        (
            CrossoverGeometry::from_transition(
                120.0,
                4.0,
                120.0,
                ArmMode::PhrasePlan,
                20.0,
                28.0,
                8.0,
            ),
            CrossoverGeometry::from_transition(
                126.0,
                0.0,
                126.0,
                ArmMode::PhrasePlan,
                30.0,
                32.0,
                0.0,
            ),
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
    fn crossover_geometry_scales_incoming_to_outgoing_tempo_when_matched() {
        let matched = CrossoverGeometry::from_transition(
            120.0,
            4.0,
            126.0,
            ArmMode::PhrasePlan,
            20.0,
            28.0,
            8.0,
        );
        assert!((matched.incoming_scale - 1.05).abs() < 1e-9);
        assert!((matched.incoming_u(8.0) - 20.0).abs() < 1e-9);
        let incoming_bar = 4.0 * 60.0 / 126.0;
        let outgoing_bar = 4.0 * 60.0 / 120.0;
        assert!(
            (matched.incoming_u(8.0 + incoming_bar) - (20.0 + outgoing_bar)).abs() < 1e-9,
            "incoming and outgoing bars must land on the same interval"
        );
        let incoming_end = 8.0 + (matched.mix_end - matched.mix_point) / matched.incoming_scale;
        assert!((matched.incoming_u(incoming_end) - 28.0).abs() < 1e-9);

        let too_far = CrossoverGeometry::from_transition(
            120.0,
            4.0,
            150.0,
            ArmMode::PhrasePlan,
            20.0,
            28.0,
            8.0,
        );
        assert_eq!(too_far.incoming_scale, 1.0);
        let fade = CrossoverGeometry::from_transition(
            120.0,
            4.0,
            126.0,
            ArmMode::DefaultFade,
            20.0,
            28.0,
            8.0,
        );
        assert_eq!(fade.incoming_scale, 1.0);
    }

    #[test]
    fn crossover_shape_aligns_beat_matched_incoming_bars_with_outgoing_bars() {
        let geometry = CrossoverGeometry::from_transition(
            120.0,
            4.0,
            126.0,
            ArmMode::PhrasePlan,
            20.0,
            28.0,
            8.0,
        );
        let bins = summary_bins(&[[200, 160, 120, 200, 150, 110, 80, 150]; 32]);
        let empty_phrases = Vec::new();
        let incoming_grid = BeatGridFeatures {
            markers: vec![autodj_protocol::BeatMarker {
                seconds: 8.0,
                bpm: 126.0,
            }],
            beats_per_bar: 4.0,
            start: None,
        };
        let shape = crossover_shape(
            &bins,
            &empty_phrases,
            Some(&grid()),
            40.0,
            &bins,
            &empty_phrases,
            Some(&incoming_grid),
            180.0,
            true,
            geometry,
            [800.0, 134.0],
        );
        let bars: Vec<[f32; 4]> = shape
            .ops
            .iter()
            .filter_map(|op| match op {
                rune::shape::Op::Rect { rect, color, .. } if *color == BAR_LINE => Some(*rect),
                _ => None,
            })
            .collect();
        let expected_x = geometry.x_frac(38.0) * 800.0;
        let has_bar_at = |top: bool| {
            bars.iter().any(|rect| {
                let center_x = rect[0] + rect[2] * 0.5;
                let center_y = rect[1] + rect[3] * 0.5;
                (center_x - expected_x).abs() < 0.5 && ((center_y < 67.0) == top)
            })
        };
        assert!(has_bar_at(true), "outgoing bar line at u=38");
        assert!(
            has_bar_at(false),
            "incoming beat-matched bar line must align with outgoing at u=38"
        );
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
        let outgoing_bins = summary_bins(&[[200, 160, 120, 200, 150, 110, 80, 150]; 32]);
        let incoming_bins = outgoing_bins.clone();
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
        let grid = grid();
        let shape = crossover_shape(
            &outgoing_bins,
            &outgoing_phrases,
            Some(&grid),
            40.0,
            &incoming_bins,
            &incoming_phrases,
            Some(&grid),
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
        let has_band = |base: Color, alpha: f32| {
            rects.iter().any(|(_, color)| {
                (color.a - alpha).abs() < 1e-3 && has_shade_of(*color, base)
            })
        };
        assert!(has_band(band_low(), 1.0), "outgoing pre-mix bars full opacity");
        assert!(has_band(band_low(), 0.24), "outgoing faded-out bars ghosted");
        assert!(has_band(band_low(), 0.26), "incoming pre-load bars ghosted");
        let has_color = |target: Color, alpha: f32| {
            rects.iter().any(|(_, color)| {
                (color.r - target.r).abs() < 1e-4
                    && (color.g - target.g).abs() < 1e-4
                    && (color.b - target.b).abs() < 1e-4
                    && (color.a - alpha).abs() < 1e-3
            })
        };
        assert!(has_color(phrase_color("Drop"), 0.85 * 0.64));
        assert!(has_color(phrase_color("Drop"), 0.85 * 0.24));
        assert!(has_color(phrase_color("Intro"), 0.85 * 0.26));
        assert!(has_color(phrase_color("Intro"), 0.85));

        let empty = crossover_shape(
            &[],
            &[],
            Some(&grid),
            40.0,
            &[],
            &[],
            Some(&grid),
            180.0,
            true,
            geometry,
            [600.0, 134.0],
        );
        assert!(empty.ops.is_empty(), "empty summaries draw no geometry");

        let swapped = crossover_shape(
            &outgoing_bins,
            &outgoing_phrases,
            Some(&grid),
            40.0,
            &incoming_bins,
            &incoming_phrases,
            Some(&grid),
            180.0,
            false,
            geometry,
            [600.0, 134.0],
        );
        let incoming_top = swapped.ops.iter().any(|op| match op {
            rune::shape::Op::Rect { rect, color, .. } => {
                (color.a - 0.26).abs() < 1e-3
                    && has_shade_of(*color, band_low())
                    && rect[1] + rect[3] * 0.5 < 67.0
            }
            _ => false,
        });
        assert!(incoming_top, "incoming ghost bars should draw in the top lane");
        let outgoing_bottom = swapped.ops.iter().any(|op| match op {
            rune::shape::Op::Rect { rect, color, .. } => {
                color.a > 0.99
                    && has_shade_of(*color, band_low())
                    && rect[1] + rect[3] * 0.5 > 67.0
            }
            _ => false,
        });
        assert!(outgoing_bottom, "outgoing bars should draw in the bottom lane");
    }

    #[test]
    fn crossover_version_changes_with_transition_geometry_and_summaries() {
        let (geometry, _) = transition_geometries();
        let out_summary =
            WaveformSummary::from_slices(&[[200, 160, 120, 200, 150, 110, 80, 150]]);
        let in_summary = WaveformSummary::from_slices(&[[180, 150, 110, 180, 140, 100, 70, 140]]);
        let out_phrases = phrases();
        let in_phrases = Vec::new();
        let grid = grid();
        let shifted = CrossoverGeometry::from_transition(
            120.0,
            4.0,
            120.0,
            ArmMode::PhrasePlan,
            22.0,
            28.0,
            8.0,
        );
        let version = crossover_version(
            Some(&out_summary),
            &out_phrases,
            Some(&grid),
            40.0,
            Some(&in_summary),
            &in_phrases,
            Some(&grid),
            180.0,
            true,
            geometry,
        );
        assert_ne!(
            version,
            crossover_version(
                Some(&out_summary),
                &out_phrases,
                Some(&grid),
                40.0,
                Some(&in_summary),
                &in_phrases,
                Some(&grid),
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
                Some(&grid),
                40.0,
                Some(&in_summary),
                &in_phrases,
                Some(&grid),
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
                Some(&grid),
                40.0,
                Some(&in_summary),
                &in_phrases,
                Some(&grid),
                180.0,
                true,
                geometry,
            )
        );
        let mut moved_grid = grid.clone();
        moved_grid.markers[0].seconds = 0.5;
        assert_ne!(
            version,
            crossover_version(
                Some(&out_summary),
                &out_phrases,
                Some(&moved_grid),
                40.0,
                Some(&in_summary),
                &in_phrases,
                Some(&grid),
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
                Some(&grid),
                40.0,
                Some(&in_summary),
                &in_phrases,
                Some(&grid),
                180.0,
                true,
                geometry,
            )
        );
    }
}
