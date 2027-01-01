//! Waveform summary conversion and cached `Shape` rendering for the deck mini-waveforms.

use std::sync::Arc;

use autodj_protocol::TrackWaveformResponse;
use rune::{Color, Shape};

const WAVE_PITCH: f32 = 4.0;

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

/// Builds one deck's 3-band mini waveform at the laid-out size.
pub(crate) fn waveform_shape(bands: &[[f32; 3]], size: [f32; 2]) -> Shape {
    let [w, h] = size;
    if !(w.is_finite() && h.is_finite()) || w <= 2.0 || h <= 6.0 || bands.is_empty() {
        return Shape::new();
    }
    let columns = ((w / WAVE_PITCH).ceil() as usize).clamp(8, 2048);
    let mut shape = Shape::with_capacity(columns * 3);
    let top = 3.0;
    let bottom = h - 3.0;
    let mid = (top + bottom) * 0.5;
    let span = (bottom - top).max(1.0);
    let pitch = w / columns as f32;
    let bar_w = (pitch - 0.55).max(0.55);
    let last = (bands.len() - 1) as f32;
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

#[cfg(test)]
mod tests {
    use super::*;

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
    fn mini_waveform_shape_draws_three_band_rects_and_skips_silence() {
        let bands = summary_bands(&[[200, 190, 80, 64], [0, 0, 85, 85]]);
        let shape = waveform_shape(&bands, [600.0, 34.0]);
        assert!(!shape.ops.is_empty(), "audible slices should draw bars");
        assert!(
            shape.ops.len() % 3 == 0,
            "every drawn column has low, mid and high rects: {}",
            shape.ops.len()
        );
        assert!(
            waveform_shape(&[[0.0, 0.0, 0.0]; 4], [600.0, 34.0])
                .ops
                .is_empty(),
            "silence draws no bars"
        );
        assert!(waveform_shape(&bands, [2.0, 2.0]).ops.is_empty());
    }

    #[test]
    fn summary_version_changes_with_slice_content() {
        let first = WaveformSummary::from_slices(&[[200, 190, 80, 64]]);
        let same = WaveformSummary::from_slices(&[[200, 190, 80, 64]]);
        let changed = WaveformSummary::from_slices(&[[200, 191, 80, 64]]);
        assert_eq!(first.version, same.version);
        assert_ne!(first.version, changed.version);
    }
}
