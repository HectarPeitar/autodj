//! Persistent Library track list request and Library snapshot records.

use serde::{Deserialize, Serialize};

/// Request method that returns every Library track with its analysis status.
pub const LIBRARY_LIST_METHOD: &str = "library_list";
/// Request method that forces fresh analysis of tracks, ignoring stored features.
pub const REANALYSE_METHOD: &str = "reanalyse";
/// Request methods for persistent Crates in the Library.
pub const CREATE_CRATE_METHOD: &str = "create_crate";
pub const RENAME_CRATE_METHOD: &str = "rename_crate";
pub const DELETE_CRATE_METHOD: &str = "delete_crate";
pub const ADD_TO_CRATE_METHOD: &str = "add_to_crate";
pub const REMOVE_FROM_CRATE_METHOD: &str = "remove_from_crate";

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

/// One persistent, named, flat Crate in the Library.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Crate {
    pub crate_id: usize,
    pub name: String,
    #[serde(default)]
    pub track_ids: Vec<usize>,
}

/// Library snapshot sent to the UI on startup and after Library changes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct LibrarySnapshot {
    #[serde(default)]
    pub tracks: Vec<LibraryTrack>,
    #[serde(default)]
    pub crates: Vec<Crate>,
}

/// Payload of a [`LIBRARY_LIST_METHOD`] response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct LibraryListResponse {
    #[serde(default)]
    pub tracks: Vec<LibraryTrack>,
    #[serde(default)]
    pub crates: Vec<Crate>,
}

/// Parameters of a [`CREATE_CRATE_METHOD`] request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateCrateRequest {
    pub name: String,
    #[serde(default)]
    pub track_ids: Vec<usize>,
}

/// Parameters of a [`RENAME_CRATE_METHOD`] request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenameCrateRequest {
    pub crate_id: usize,
    pub name: String,
}

/// Parameters of a [`DELETE_CRATE_METHOD`] request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteCrateRequest {
    pub crate_id: usize,
}

/// Parameters of an [`ADD_TO_CRATE_METHOD`] or [`REMOVE_FROM_CRATE_METHOD`] request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrateTracksRequest {
    pub crate_id: usize,
    pub track_ids: Vec<usize>,
}

/// Parameters of a [`REANALYSE_METHOD`] request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReanalyseRequest {
    pub track_ids: Vec<usize>,
}
