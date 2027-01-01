use std::collections::VecDeque;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use autodj_protocol::TrackFeatures;
use opendj_engine::Track;
use opendj_engine::cover::{self, Cover};
use opendj_engine::track::{Marker, Source};

use crate::import::{self, ResolvedImport};
use autodj_engine_sidecar::pipeline;

/// One track to decode and analyse on the single analysis worker.
pub struct AnalyseTask {
    pub track: Box<Track>,
    pub fresh: bool,
}

struct ImportTask {
    request_id: u64,
    paths: Vec<String>,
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
        art: Option<Cover>,
        waveform: Vec<[u8; 4]>,
    },
    Failed {
        track_id: usize,
        code: String,
        message: String,
    },
}

/// The background threads: import path resolution on its own thread and one
/// analysis worker for all decoding and analysis.
pub struct Workers {
    imports: Sender<ImportTask>,
    analysis: Sender<Vec<AnalyseTask>>,
}

impl Workers {
    pub fn spawn() -> Result<(Self, Receiver<WorkerEvent>), String> {
        let (event_tx, event_rx) = mpsc::channel::<WorkerEvent>();
        let (import_tx, import_rx) = mpsc::channel::<ImportTask>();
        let (analysis_tx, analysis_rx) = mpsc::channel::<Vec<AnalyseTask>>();
        let import_events = event_tx.clone();
        thread::Builder::new()
            .name("import-resolver".into())
            .spawn(move || run_imports(import_rx, import_events))
            .map_err(|error| format!("failed to spawn import resolver: {error}"))?;
        thread::Builder::new()
            .name("analysis-worker".into())
            .spawn(move || run_analysis(analysis_rx, event_tx))
            .map_err(|error| format!("failed to spawn analysis worker: {error}"))?;
        Ok((
            Self {
                imports: import_tx,
                analysis: analysis_tx,
            },
            event_rx,
        ))
    }

    pub fn submit_import(&self, request_id: u64, paths: Vec<String>) -> Result<(), String> {
        self.imports
            .send(ImportTask { request_id, paths })
            .map_err(|_| "import resolver stopped".to_string())
    }

    pub fn submit_analysis(&self, tasks: Vec<AnalyseTask>) -> Result<(), String> {
        if tasks.is_empty() {
            return Ok(());
        }
        self.analysis
            .send(tasks)
            .map_err(|_| "analysis worker stopped".to_string())
    }
}

fn run_imports(tasks: Receiver<ImportTask>, events: Sender<WorkerEvent>) {
    for task in tasks {
        let resolved = import::resolve_paths(&task.paths);
        if events
            .send(WorkerEvent::ImportResolved {
                request_id: task.request_id,
                resolved,
            })
            .is_err()
        {
            break;
        }
    }
}

fn enqueue_front(pending: &mut VecDeque<AnalyseTask>, batch: Vec<AnalyseTask>) {
    for task in batch.into_iter().rev() {
        pending.push_front(task);
    }
}

fn run_analysis(batches: Receiver<Vec<AnalyseTask>>, events: Sender<WorkerEvent>) {
    // Newer requests jump older queued batches, so newly imported and
    // re-analysed tracks wait only for the analysis already running; order
    // within one request is kept.
    let mut pending: VecDeque<AnalyseTask> = VecDeque::new();
    loop {
        while let Ok(batch) = batches.try_recv() {
            enqueue_front(&mut pending, batch);
        }
        let task = match pending.pop_front() {
            Some(task) => task,
            None => match batches.recv() {
                Ok(batch) => {
                    enqueue_front(&mut pending, batch);
                    continue;
                }
                Err(_) => break,
            },
        };
        let track_id = task.track.id;
        let result = pipeline::analyse_track(&task.track, task.fresh, |progress| {
            let _ = events.send(WorkerEvent::Progress { track_id, progress });
        });
        let sent = match result {
            Ok(analysed) => {
                let art = match &analysed.track.source {
                    Source::File(path) => cover::find(path, &analysed.track.album),
                    _ => None,
                };
                events.send(WorkerEvent::Finished {
                    track_id,
                    track: Box::new(analysed.track),
                    phrase_markers: analysed.phrase_markers,
                    features: Box::new(analysed.features),
                    art,
                    waveform: analysed.waveform,
                })
            }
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
