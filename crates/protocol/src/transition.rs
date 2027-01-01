//! Arm the preloaded next track with a transition plan or the Default fade.

use serde::{Deserialize, Serialize};

use crate::{MixPlan, MixPlanFallbackReason};

/// Request method that preloads the next track and arms its transition.
pub const ARM_METHOD: &str = "arm";
/// Request method that cancels the preloaded/armed transition without stopping playback.
pub const DISARM_METHOD: &str = "disarm";

/// Parameters of an [`ARM_METHOD`] request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArmRequest {
    /// Incoming Library track id to preload on the idle deck.
    pub track_id: usize,
    /// Phrase-aware plan from the mix-plan query, or `None` for the Default fade.
    #[serde(default)]
    pub plan: Option<MixPlan>,
}

/// Which transition the Engine armed for the preloaded track.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArmMode {
    PhrasePlan,
    DefaultFade,
}

/// Payload of a successful [`ARM_METHOD`] or `next` response: the chosen transition.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArmResponse {
    pub deck: usize,
    pub track_id: usize,
    pub mode: ArmMode,
    /// Outgoing track seconds where the mix starts.
    pub mix_point: f64,
    /// Outgoing track seconds where the mix ends.
    pub mix_end: f64,
    /// Incoming track seconds where the mix starts playing.
    pub in_point: f64,
    /// Incoming track seconds where the nominal overlap ends.
    pub in_end: f64,
    /// The effective phrase plan, absent when the Default fade is armed.
    pub plan: Option<MixPlan>,
    /// Why the armed plan fell back to the Default fade, if it did.
    pub warning: Option<String>,
    /// Structured fallback reason when the transition fell back to the Default fade.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_reason: Option<MixPlanFallbackReason>,
}
