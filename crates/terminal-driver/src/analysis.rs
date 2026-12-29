use autodj_protocol::{
    ANALYSIS_FAILED_EVENT, ANALYSIS_FINISHED_EVENT, ANALYSIS_PROGRESS_EVENT, AnalysisFailure,
    AnalysisProgress, Event, TrackFeatures,
};

/// One analysis event forwarded by the Engine.
#[derive(Debug, Clone, PartialEq)]
pub enum AnalysisEvent {
    Progress(AnalysisProgress),
    Finished(TrackFeatures),
    Failed(AnalysisFailure),
}

impl AnalysisEvent {
    pub fn parse(event: &Event) -> Result<Option<Self>, serde_json::Error> {
        match event.event.as_str() {
            ANALYSIS_PROGRESS_EVENT => serde_json::from_value(event.data.clone())
                .map(|progress| Some(Self::Progress(progress))),
            ANALYSIS_FINISHED_EVENT => serde_json::from_value(event.data.clone())
                .map(|features| Some(Self::Finished(features))),
            ANALYSIS_FAILED_EVENT => serde_json::from_value(event.data.clone())
                .map(|failure| Some(Self::Failed(failure))),
            _ => Ok(None),
        }
    }

    pub fn track_id(&self) -> usize {
        match self {
            Self::Progress(progress) => progress.track_id,
            Self::Finished(features) => features.track_id,
            Self::Failed(failure) => failure.track_id,
        }
    }

    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Finished(_) | Self::Failed(_))
    }
}

/// The analysis request's response and every analysis event received until each queued track finished or failed.
#[derive(Debug, Clone, PartialEq)]
pub struct AnalysisRun {
    pub queued: Vec<usize>,
    pub events: Vec<AnalysisEvent>,
}
