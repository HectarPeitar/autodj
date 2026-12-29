use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use autodj_protocol::{
    ANALYSE_METHOD, ANALYSIS_FAILED_EVENT, ANALYSIS_FINISHED_EVENT, ANALYSIS_PROGRESS_EVENT,
    AnalyseRequest, AnalysisFailure, AnalysisProgress, IMPORT_METHOD, ImportRequest, Message,
    Request, TRACK_FEATURES_METHOD, TrackFeaturesRequest,
};
use opendj_engine::{Marker, Track};
use opendj_library::Library;

mod analysis;
mod features;
mod import;
mod worker;

use features::FeatureStore;
use worker::{AnalysisWorker, WorkerEvent, WorkerTask};

const SENDER_NAME: &str = "autodj-engine-sidecar";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{SENDER_NAME}: {error}");
            ExitCode::from(1)
        }
    }
}

fn run() -> Result<(), String> {
    let library_path = library_path()?;
    let library = Library::open(&library_path).map_err(|error| {
        format!(
            "failed to open Library at {}: {error}",
            library_path.display()
        )
    })?;
    let features = FeatureStore::open(&library_path)?;
    eprintln!("{SENDER_NAME}: Library at {}", library_path.display());

    let stdout = io::stdout();
    let mut writer = stdout.lock();
    Message::handshake(SENDER_NAME, env!("CARGO_PKG_VERSION"))
        .write_to(&mut writer)
        .map_err(|error| format!("failed to write handshake: {error}"))?;

    let (input_tx, input_rx) = mpsc::channel::<Result<String, String>>();
    thread::Builder::new()
        .name("stdin-reader".into())
        .spawn(move || {
            let stdin = io::stdin();
            let mut reader = BufReader::new(stdin.lock());
            loop {
                match read_line(&mut reader) {
                    Ok(Some(line)) => {
                        if input_tx.send(Ok(line)).is_err() {
                            break;
                        }
                    }
                    Ok(None) => break,
                    Err(error) => {
                        let _ = input_tx.send(Err(error));
                        break;
                    }
                }
            }
        })
        .map_err(|error| format!("failed to spawn stdin reader: {error}"))?;

    let line = match input_rx.recv() {
        Ok(Ok(line)) => line,
        Ok(Err(error)) => return Err(error),
        Err(_) => return Err("expected peer handshake, got end of input".to_string()),
    };
    let handshake = match parse_line(&line)? {
        Message::Handshake(handshake) => handshake,
        _ => {
            return Err(format!(
                "unexpected message before handshake: {}",
                offending(&line)
            ));
        }
    };
    handshake
        .check_compatible()
        .map_err(|error| format!("{error}: {}", offending(&line)))?;
    eprintln!(
        "{SENDER_NAME}: handshake with {} {} (protocol {})",
        handshake.sender.name, handshake.sender.version, handshake.protocol_version
    );

    let (worker, worker_events) = AnalysisWorker::spawn()?;

    let mut control = Control {
        library,
        features,
        worker,
        failed: HashMap::new(),
        writer,
    };
    control.run(input_rx, worker_events)
}

struct Control<W: Write> {
    library: Library,
    features: FeatureStore,
    worker: AnalysisWorker,
    failed: HashMap<usize, String>,
    writer: W,
}

impl<W: Write> Control<W> {
    fn run(
        &mut self,
        input_rx: Receiver<Result<String, String>>,
        worker_events: Receiver<WorkerEvent>,
    ) -> Result<(), String> {
        loop {
            while let Ok(event) = worker_events.try_recv() {
                self.handle_worker_event(event)?;
            }
            match input_rx.recv_timeout(Duration::from_millis(10)) {
                Ok(Ok(line)) => match parse_line(&line)? {
                    Message::Request(request) => self.handle_request(&request)?,
                    Message::Handshake(_) | Message::Response(_) | Message::Event(_) => {
                        return Err(format!("unexpected message: {}", offending(&line)));
                    }
                },
                Ok(Err(error)) => return Err(error),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    eprintln!("{SENDER_NAME}: link closed");
                    return Ok(());
                }
            }
        }
    }

    fn send_message(&mut self, message: &Message) -> Result<(), String> {
        message
            .write_to(&mut self.writer)
            .map_err(|error| format!("failed to write message: {error}"))
    }

    fn handle_request(&mut self, request: &Request) -> Result<(), String> {
        match request.method.as_str() {
            IMPORT_METHOD => self.handle_import(request),
            ANALYSE_METHOD => self.handle_analyse(request),
            TRACK_FEATURES_METHOD => self.handle_track_features(request),
            _ => self.send_message(&Message::response_error(
                request.id,
                "unknown_method",
                format!("unknown method: {}", request.method),
            )),
        }
    }

    fn handle_import(&mut self, request: &Request) -> Result<(), String> {
        let params = match serde_json::from_value::<ImportRequest>(request.params.clone()) {
            Ok(params) => params,
            Err(error) => {
                return self.send_message(&Message::response_error(
                    request.id,
                    "invalid_request",
                    format!("invalid import params: {error}"),
                ));
            }
        };
        if let Err(message) = self.worker.submit(WorkerTask::Import {
            request_id: request.id,
            paths: params.paths,
        }) {
            return self.send_message(&Message::response_error(
                request.id,
                "import_failed",
                message,
            ));
        }
        Ok(())
    }

    fn handle_analyse(&mut self, request: &Request) -> Result<(), String> {
        let params = match serde_json::from_value::<AnalyseRequest>(request.params.clone()) {
            Ok(params) => params,
            Err(error) => {
                return self.send_message(&Message::response_error(
                    request.id,
                    "invalid_request",
                    format!("invalid analyse params: {error}"),
                ));
            }
        };
        let tracks = match self.library.all_tracks(|_| true) {
            Ok(tracks) => tracks,
            Err(error) => {
                return self.send_message(&Message::response_error(
                    request.id,
                    "library_failed",
                    format!("failed to read Library: {error}"),
                ));
            }
        };
        let by_id: HashMap<usize, Track> =
            tracks.into_iter().map(|track| (track.id, track)).collect();
        let mut queue = Vec::with_capacity(params.track_ids.len());
        for &track_id in &params.track_ids {
            let Some(track) = by_id.get(&track_id).cloned() else {
                return self.send_message(&Message::response_error(
                    request.id,
                    "track_not_found",
                    format!("track {track_id} not found in Library"),
                ));
            };
            queue.push((track_id, track));
        }
        for (track_id, track) in queue {
            self.failed.remove(&track_id);
            if let Err(message) = self.worker.submit(WorkerTask::Analyse {
                track: Box::new(track),
            }) {
                return self.send_message(&Message::response_error(
                    request.id,
                    "analysis_failed",
                    message,
                ));
            }
        }
        let payload = autodj_protocol::AnalyseResponse {
            queued: params.track_ids,
        };
        self.send_message(&Message::response_ok(
            request.id,
            serde_json::to_value(payload).expect("analyse response serializes"),
        ))
    }

    fn handle_track_features(&mut self, request: &Request) -> Result<(), String> {
        let params = match serde_json::from_value::<TrackFeaturesRequest>(request.params.clone()) {
            Ok(params) => params,
            Err(error) => {
                return self.send_message(&Message::response_error(
                    request.id,
                    "invalid_request",
                    format!("invalid track_features params: {error}"),
                ));
            }
        };
        let track_id = params.track_id;
        if let Some(message) = self.failed.get(&track_id) {
            return self.send_message(&Message::response_error(
                request.id,
                "analysis_failed",
                message.clone(),
            ));
        }
        match self.features.load(track_id) {
            Ok(Some(features)) => self.send_message(&Message::response_ok(
                request.id,
                serde_json::to_value(features).expect("features serialize"),
            )),
            Ok(None) => {
                let exists = match self.library.all_tracks(|_| true) {
                    Ok(tracks) => tracks.iter().any(|track| track.id == track_id),
                    Err(error) => {
                        return self.send_message(&Message::response_error(
                            request.id,
                            "library_failed",
                            format!("failed to read Library: {error}"),
                        ));
                    }
                };
                if exists {
                    self.send_message(&Message::response_error(
                        request.id,
                        "not_analysed",
                        format!("track {track_id} has not been analysed"),
                    ))
                } else {
                    self.send_message(&Message::response_error(
                        request.id,
                        "track_not_found",
                        format!("track {track_id} not found in Library"),
                    ))
                }
            }
            Err(message) => self.send_message(&Message::response_error(
                request.id,
                "library_failed",
                message,
            )),
        }
    }

    fn handle_worker_event(&mut self, event: WorkerEvent) -> Result<(), String> {
        match event {
            WorkerEvent::ImportResolved {
                request_id,
                resolved,
            } => {
                let response = match import::apply_import(&mut self.library, resolved) {
                    Ok(payload) => Message::response_ok(
                        request_id,
                        serde_json::to_value(payload).expect("import response serializes"),
                    ),
                    Err(message) => Message::response_error(request_id, "import_failed", message),
                };
                self.send_message(&response)
            }
            WorkerEvent::Progress { track_id, progress } => {
                let data = serde_json::to_value(AnalysisProgress { track_id, progress })
                    .expect("progress serializes");
                self.send_message(&Message::event(ANALYSIS_PROGRESS_EVENT, data))
            }
            WorkerEvent::Finished {
                track_id,
                track,
                phrase_markers,
                features,
            } => match self.persist_analysis(&track, &phrase_markers, &features) {
                Ok(()) => {
                    self.failed.remove(&track_id);
                    let data = serde_json::to_value(features.as_ref()).expect("features serialize");
                    self.send_message(&Message::event(ANALYSIS_FINISHED_EVENT, data))
                }
                Err(message) => self.emit_analysis_failure(track_id, "analysis_failed", message),
            },
            WorkerEvent::Failed {
                track_id,
                code,
                message,
            } => self.emit_analysis_failure(track_id, &code, message),
        }
    }

    fn persist_analysis(
        &mut self,
        track: &Track,
        phrase_markers: &[Marker],
        features: &autodj_protocol::TrackFeatures,
    ) -> Result<(), String> {
        self.library
            .save_analysis(track.id, track)
            .map_err(|error| format!("failed to save analysis for track {}: {error}", track.id))?;
        self.library
            .save_phrases(track.id, phrase_markers)
            .map_err(|error| format!("failed to save phrases for track {}: {error}", track.id))?;
        self.features.save(features)
    }

    fn emit_analysis_failure(
        &mut self,
        track_id: usize,
        code: &str,
        message: String,
    ) -> Result<(), String> {
        self.failed.insert(track_id, message.clone());
        let data = serde_json::to_value(AnalysisFailure {
            track_id,
            code: code.to_string(),
            message,
        })
        .expect("failure serializes");
        self.send_message(&Message::event(ANALYSIS_FAILED_EVENT, data))
    }
}

fn library_path() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os("AUTODJ_LIBRARY_PATH").filter(|value| !value.is_empty()) {
        return Ok(PathBuf::from(path));
    }
    let base = opendj_engine::paths::config_base().ok_or_else(|| {
        "cannot determine the user config folder; set AUTODJ_LIBRARY_PATH".to_string()
    })?;
    Ok(opendj_library::default_path(&base.join("autodj")))
}

fn read_line(reader: &mut impl BufRead) -> Result<Option<String>, String> {
    let mut line = String::new();
    let read = reader
        .read_line(&mut line)
        .map_err(|error| format!("failed to read stdin: {error}"))?;
    if read == 0 { Ok(None) } else { Ok(Some(line)) }
}

fn parse_line(line: &str) -> Result<Message, String> {
    Message::from_json_line(line)
        .map_err(|error| format!("malformed message: {error}: {}", offending(line)))
}

fn offending(line: &str) -> String {
    format!("offending line {:?}", line.trim_end_matches(['\r', '\n']))
}
