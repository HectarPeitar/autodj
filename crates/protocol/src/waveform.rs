//! Downsampled 3-band waveform summary protocol shared by UI, Brain and Engine.

use serde::{Deserialize, Serialize};

/// Request method the Brain uses to read a stored waveform summary from the Engine.
pub const TRACK_WAVEFORM_METHOD: &str = "track_waveform";

/// Parameters of a [`TRACK_WAVEFORM_METHOD`] request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackWaveformRequest {
    pub track_id: usize,
}

/// One downsampled openDJ `WaveformBin`: `[low_peak, mid_peak, high_peak, all_peak,
/// low_rms, mid_rms, high_rms, all_rms]`, each `0..=255` as the square root of the
/// band's level relative to the track's loudest peak.
pub type WaveformSlice = [u8; 8];

/// Payload of a successful [`TRACK_WAVEFORM_METHOD`] response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackWaveformResponse {
    pub track_id: usize,
    /// Uniform over the track: 32 slices per second in practice.
    pub slices: Vec<WaveformSlice>,
}
