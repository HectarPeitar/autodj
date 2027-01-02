//! Phrase-aware mix-plan query for a pair of analysed Library tracks.

use serde::{Deserialize, Serialize};

use crate::PhraseFeatures;

/// Request method that returns openDJ's phrase-aware mix plan for a pair of tracks.
pub const MIX_PLAN_METHOD: &str = "mix_plan";

/// Parameters of a [`MIX_PLAN_METHOD`] request: outgoing then incoming Library track ids.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MixPlanRequest {
    pub from_track_id: usize,
    pub to_track_id: usize,
}

/// Where the mix start came from, mirroring openDJ's `automix_phrases::Start`
/// plus Automix's length fallbacks when no phrase plan fits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MixPlanStart {
    Outro,
    Phrase,
    Imported,
    Paired,
    /// 16-bar fallback used when openDJ has no phrase plan for the pair.
    Bars,
    /// 15-second fallback used when no phrase plan fits and tempos cannot beat-match.
    Seconds,
}

/// A usable mix plan for a pair of tracks, in each track's own seconds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MixPlan {
    /// Outgoing track seconds where the incoming track starts mixing in.
    pub start: f64,
    /// Outgoing track seconds where the mix ends.
    pub end: f64,
    /// Outgoing track seconds of the bass swap on a phrase change, if any.
    pub swap: Option<f64>,
    /// What the mix start came from.
    pub from: MixPlanStart,
    /// Incoming track seconds where its playback starts.
    pub in_point: f64,
    /// Outgoing phrase at `start`.
    pub from_phrase: Option<PhraseFeatures>,
    /// Incoming phrase at `in_point`.
    pub to_phrase: Option<PhraseFeatures>,
}

/// Why no phrase plan is available for a pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MixPlanFallbackReason {
    /// One or both tracks have no stored analysis features.
    MissingFeatures,
    /// openDJ found no phrase or imported point that fits before the outgoing track ends.
    NoUsablePlan,
}

/// Payload of a [`MIX_PLAN_METHOD`] response: a plan or a clear fallback result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum MixPlanResponse {
    Planned {
        from_track_id: usize,
        to_track_id: usize,
        plan: MixPlan,
    },
    Fallback {
        from_track_id: usize,
        to_track_id: usize,
        reason: MixPlanFallbackReason,
        message: String,
    },
}
