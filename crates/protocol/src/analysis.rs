//! Analysis requests, feature records and analysis events.

use serde::{Deserialize, Serialize};

/// Request method that queues track ids for analysis on the Engine's analysis worker.
pub const ANALYSE_METHOD: &str = "analyse";
/// Request method that returns the stored feature record for one track.
pub const TRACK_FEATURES_METHOD: &str = "track_features";
/// Event emitted while a track is being analysed; progress goes from 0 to 1.
pub const ANALYSIS_PROGRESS_EVENT: &str = "analysis_progress";
/// Event emitted when a track's feature record is stored.
pub const ANALYSIS_FINISHED_EVENT: &str = "analysis_finished";
/// Event emitted when one track could not be analysed.
pub const ANALYSIS_FAILED_EVENT: &str = "analysis_failed";

/// Parameters of an [`ANALYSE_METHOD`] request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalyseRequest {
    pub track_ids: Vec<usize>,
}

/// Payload of a successful [`ANALYSE_METHOD`] response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalyseResponse {
    pub queued: Vec<usize>,
}

/// Parameters of a [`TRACK_FEATURES_METHOD`] request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackFeaturesRequest {
    pub track_id: usize,
}

/// Payload of an [`ANALYSIS_PROGRESS_EVENT`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnalysisProgress {
    pub track_id: usize,
    pub progress: f64,
}

/// Payload of an [`ANALYSIS_FAILED_EVENT`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisFailure {
    pub track_id: usize,
    pub code: String,
    pub message: String,
}

/// Everything the Engine knows about an analysed track.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrackFeatures {
    pub track_id: usize,
    #[serde(default)]
    pub title: Option<String>,
    pub bpm: f64,
    pub key: String,
    #[serde(default)]
    pub artist: Option<String>,
    #[serde(default)]
    pub album: Option<String>,
    pub energy_rating: Option<u8>,
    pub energy_score: Option<f64>,
    #[serde(default)]
    pub energy_curve: Vec<u8>,
    pub duration: f64,
    pub sound_start: f64,
    pub sound_end: f64,
    pub beat_grid: BeatGridFeatures,
    #[serde(default)]
    pub phrases: Vec<PhraseFeatures>,
    #[serde(default)]
    pub markers: Vec<MarkerFeatures>,
    pub mix_in: f64,
    #[serde(default)]
    pub mix_points: Vec<MixPoint>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BeatGridFeatures {
    #[serde(default)]
    pub markers: Vec<BeatMarker>,
    #[serde(default = "default_beats_per_bar")]
    pub beats_per_bar: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<f64>,
}

impl Default for BeatGridFeatures {
    fn default() -> Self {
        Self {
            markers: Vec::new(),
            beats_per_bar: default_beats_per_bar(),
            start: None,
        }
    }
}

fn default_beats_per_bar() -> f64 {
    4.0
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BeatMarker {
    pub seconds: f64,
    pub bpm: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PhraseFeatures {
    pub start: f64,
    pub end: f64,
    pub kind: String,
    pub energy: u8,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MarkerFeatures {
    pub kind: String,
    pub seconds: f64,
    pub end: Option<f64>,
    pub name: String,
    pub color: Option<u32>,
    pub detected: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MixPoint {
    pub name: String,
    pub seconds: f64,
}
