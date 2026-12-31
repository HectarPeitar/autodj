use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use autodj_protocol::TrackFeatures;
use opendj_engine::Track;
use opendj_engine::track::Marker;

use crate::import::{self, ResolvedImport};
use autodj_engine_sidecar::pipeline;

pub enum WorkerTask {
    Import { request_id: u64, paths: Vec<String> },
    Analyse { track: Box<Track>, fresh: bool },
}

pub enum WorkerEvent {
    ImportResolved {
        request_id: u64,
        resolved: ResolvedImport,
    },
    Progress {
        track_id: usize,
        progress: f64,
    },
    Finished {
        track_id: usize,
        track: Box<Track>,
        phrase_markers: Vec<Marker>,
        features: Box<TrackFeatures>,
    },
    Failed {
        track_id: usize,
        code: String,
        message: String,
    },
}

/// One worker thread for all import path resolution, decoding and analysis.
pub struct AnalysisWorker {
    tasks: Sender<WorkerTask>,
}

impl AnalysisWorker {
    pub fn spawn() -> Result<(Self, Receiver<WorkerEvent>), String> {
        let (task_tx, task_rx) = mpsc::channel::<WorkerTask>();
        let (event_tx, event_rx) = mpsc::channel::<WorkerEvent>();
        thread::Builder::new()
            .name("analysis-worker".into())
            .spawn(move || run(task_rx, event_tx))
            .map_err(|error| format!("failed to spawn analysis worker: {error}"))?;
        Ok((Self { tasks: task_tx }, event_rx))
    }

    pub fn submit(&self, task: WorkerTask) -> Result<(), String> {
        self.tasks
            .send(task)
            .map_err(|_| "analysis worker stopped".to_string())
    }
}

fn run(tasks: Receiver<WorkerTask>, events: Sender<WorkerEvent>) {
    for task in tasks {
        match task {
            WorkerTask::Import { request_id, paths } => {
                let resolved = import::resolve_paths(&paths);
                if events
                    .send(WorkerEvent::ImportResolved {
                        request_id,
                        resolved,
                    })
                    .is_err()
                {
                    break;
                }
            }
            WorkerTask::Analyse { track, fresh } => {
                let track_id = track.id;
                let result = pipeline::analyse_track(&track, fresh, |progress| {
                    let _ = events.send(WorkerEvent::Progress { track_id, progress });
                });
                let sent = match result {
                    Ok(analysed) => events.send(WorkerEvent::Finished {
                        track_id,
                        track: Box::new(analysed.track),
                        phrase_markers: analysed.phrase_markers,
                        features: Box::new(analysed.features),
                    }),
                    Err(message) => events.send(WorkerEvent::Failed {
                        track_id,
                        code: "analysis_failed".into(),
                        message,
                    }),
                };
                if sent.is_err() {
                    break;
                }
            }
        }
    }
}
