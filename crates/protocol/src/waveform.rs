//! Downsampled 3-band waveform summary protocol shared by UI, Brain and Engine.

use serde::{Deserialize, Serialize};

/// Request method the Brain uses to read a stored waveform summary from the Engine.
pub const TRACK_WAVEFORM_METHOD: &str = "track_waveform";

/// Parameters of a [`TRACK_WAVEFORM_METHOD`] request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackWaveformRequest {
    pub track_id: usize,
}

/// One downsampled slice matching openDJ's `OverviewSlice`: `[peak, rms, mid_share, high_share]`,
/// each `0..=255`; the low share is `255 - mid_share - high_share`.
pub type WaveformSlice = [u8; 4];

/// Payload of a successful [`TRACK_WAVEFORM_METHOD`] response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackWaveformResponse {
    pub track_id: usize,
    /// 256 slices in practice (`opendj_engine::cache::OVERVIEW_SLICES`).
    pub slices: Vec<WaveformSlice>,
}
