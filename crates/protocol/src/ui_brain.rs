//! UI↔Brain operator intents and full Session snapshots.

use serde::{Deserialize, Serialize};

use crate::{
    AnalysisProgress, ArmMode, ImportRequest, MixPlanFallbackReason, ReanalyseRequest,
    TrackFeatures, TransportState,
};

/// Request methods for UI operator intents.
pub const IMPORT_LIBRARY_METHOD: &str = "import_library";
pub const REANALYSE_TRACKS_METHOD: &str = "reanalyse_tracks";
pub const ADD_TO_QUEUE_METHOD: &str = "add_to_queue";
pub const QUEUE_CRATE_METHOD: &str = "queue_crate";
pub const MOVE_QUEUE_ENTRY_METHOD: &str = "move_queue_entry";
pub const REMOVE_QUEUE_ENTRY_METHOD: &str = "remove_queue_entry";
pub const ORDER_QUEUE_METHOD: &str = "order_queue";
pub const START_METHOD: &str = "start";
pub const SET_ORDER_MODE_METHOD: &str = "set_order_mode";
pub const SET_PLANNED_LENGTH_METHOD: &str = "set_planned_length";
pub const SET_QUEUE_END_BEHAVIOR_METHOD: &str = "set_queue_end_behavior";
pub const GET_TRACK_ART_METHOD: &str = "get_track_art";
pub const GET_TRACK_WAVEFORM_METHOD: &str = "get_track_waveform";

/// Event emitted after every Session change with the full current state.
pub const SESSION_SNAPSHOT_EVENT: &str = "session_snapshot";
/// Event emitted on startup and after every Library change.
pub const LIBRARY_SNAPSHOT_EVENT: &str = "library_snapshot";
/// Event emitted at about 10 Hz while playing with position, runout and levels.
pub const SESSION_LIVE_EVENT: &str = "session_live";

/// Initial linear master gain, matching openDJ's `[Master] gain` control.
pub const DEFAULT_MASTER_GAIN: f64 = 0.5;

fn default_master_gain() -> f64 {
    DEFAULT_MASTER_GAIN
}

/// Parameters of an [`IMPORT_LIBRARY_METHOD`] intent: folders, playlists or audio files.
pub type ImportLibraryRequest = ImportRequest;

/// Parameters of a [`REANALYSE_TRACKS_METHOD`] intent.
pub type ReanalyseTracksRequest = ReanalyseRequest;

/// Parameters of an [`ADD_TO_QUEUE_METHOD`] intent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddToQueueRequest {
    pub track_id: usize,
}

/// Parameters of a [`QUEUE_CRATE_METHOD`] intent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueCrateRequest {
    pub crate_id: usize,
}

/// Parameters of a [`MOVE_QUEUE_ENTRY_METHOD`] intent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoveQueueEntryRequest {
    pub from_position: usize,
    pub to_position: usize,
}

/// Parameters of a [`REMOVE_QUEUE_ENTRY_METHOD`] intent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoveQueueEntryRequest {
    pub position: usize,
}

/// Named rules that order the Pool into the Queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrderMode {
    EnergyAware,
    Shuffle,
    BpmLowToHigh,
    BpmHighToLow,
    HarmonicPath,
    SmoothFlow,
    Reverse,
}

/// Parameters of a [`SET_ORDER_MODE_METHOD`] intent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetOrderModeRequest {
    pub order_mode: OrderMode,
}

/// Parameters of a [`SET_PLANNED_LENGTH_METHOD`] intent; `None` clears the target length.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SetPlannedLengthRequest {
    pub planned_length_seconds: Option<f64>,
}

/// What happens when the Queue drains without a planned set length.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum QueueEndBehavior {
    #[default]
    Repeat,
    Stop,
}

/// Parameters of a [`SET_QUEUE_END_BEHAVIOR_METHOD`] intent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetQueueEndBehaviorRequest {
    pub queue_end_behavior: QueueEndBehavior,
}

/// One warning or error shown in a Session snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track_id: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

/// The Preload lock on the armed next track.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreloadLock {
    pub active: bool,
    pub track_id: Option<usize>,
}

/// Stage of the currently armed transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransitionState {
    Armed,
    InProgress,
}

/// The currently armed or running transition for the next pair of tracks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TransitionStatus {
    pub from_track_id: Option<usize>,
    pub to_track_id: usize,
    pub mode: ArmMode,
    pub state: TransitionState,
    pub mix_point: f64,
    pub mix_end: f64,
    pub in_point: f64,
    pub in_end: f64,
    pub progress: f64,
    #[serde(default)]
    pub fallback_reason: Option<MixPlanFallbackReason>,
    #[serde(default)]
    pub warning: Option<String>,
}

/// Import progress for the current Pool import, as completed and total paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportProgress {
    pub completed_paths: usize,
    pub total_paths: usize,
}

/// Full Session state sent to the UI after every change.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionSnapshot {
    #[serde(default)]
    pub pool: Vec<usize>,
    #[serde(default)]
    pub queue: Vec<usize>,
    /// Pinned Queue entry positions.
    #[serde(default)]
    pub pins: Vec<usize>,
    /// Whether the stopped Queue is ordered (an empty Queue is unordered).
    #[serde(default)]
    pub queue_ordered: bool,
    #[serde(default)]
    pub queue_end_behavior: QueueEndBehavior,
    #[serde(default)]
    pub track_features: Vec<TrackFeatures>,
    pub current_track_id: Option<usize>,
    pub next_track_id: Option<usize>,
    pub playback_state: TransportState,
    pub order_mode: OrderMode,
    pub planned_length_seconds: Option<f64>,
    #[serde(default = "default_master_gain")]
    pub master_gain: f64,
    #[serde(default)]
    pub pass_number: u64,
    #[serde(default)]
    pub fresh_pass_active: bool,
    pub preload_lock: PreloadLock,
    pub transition: Option<TransitionStatus>,
    pub import_progress: Option<ImportProgress>,
    #[serde(default)]
    pub analysis_progress: Vec<AnalysisProgress>,
    #[serde(default)]
    pub warnings: Vec<Diagnostic>,
    #[serde(default)]
    pub errors: Vec<Diagnostic>,
    /// Directory holding this Session's `brain.jsonl` and `engine.jsonl`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_directory: Option<String>,
    /// Engine build reported by the Engine handshake.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine_version: Option<String>,
}

/// Small live telemetry event emitted by the Brain while playing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionLiveEvent {
    pub position: f64,
    pub runout_seconds: f64,
    #[serde(default)]
    pub planned_remaining_seconds: Option<f64>,
    pub master_left: f64,
    pub master_right: f64,
}
