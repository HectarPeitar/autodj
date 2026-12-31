//! Persistent Library track list request and Library snapshot records.

use serde::{Deserialize, Serialize};

/// Request method that returns every Library track with its analysis status.
pub const LIBRARY_LIST_METHOD: &str = "library_list";
/// Request method that forces fresh analysis of tracks, ignoring stored features.
pub const REANALYSE_METHOD: &str = "reanalyse";

/// Analysis status of one Library track, as shown in the Library list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum AnalysisStatus {
    Unanalysed,
    Analysing { progress: f64 },
    Analysed,
    Failed { message: String },
}

/// One persistent Library track with the metadata and analysis status the UI shows.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LibraryTrack {
    pub track_id: usize,
    pub title: String,
    #[serde(default)]
    pub artist: Option<String>,
    #[serde(default)]
    pub album: Option<String>,
    pub duration: f64,
    pub bpm: f64,
    pub key: String,
    pub energy_rating: Option<u8>,
    pub analysis_status: AnalysisStatus,
}

/// Library snapshot sent to the UI on startup and after Library changes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct LibrarySnapshot {
    #[serde(default)]
    pub tracks: Vec<LibraryTrack>,
}

/// Payload of a [`LIBRARY_LIST_METHOD`] response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct LibraryListResponse {
    #[serde(default)]
    pub tracks: Vec<LibraryTrack>,
}

impl From<LibraryListResponse> for LibrarySnapshot {
    fn from(response: LibraryListResponse) -> Self {
        Self {
            tracks: response.tracks,
        }
    }
}

/// Parameters of a [`REANALYSE_METHOD`] request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReanalyseRequest {
    pub track_ids: Vec<usize>,
}
