//! The single control-loop thread: owns the Library, playback state and
//! protocol writer while a stdin reader feeds it lines over a channel.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{BufRead, Write};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use autodj_protocol::{
    ADD_TO_CRATE_METHOD, ANALYSE_METHOD, ANALYSIS_FAILED_EVENT, ANALYSIS_FINISHED_EVENT,
    ANALYSIS_PROGRESS_EVENT, ARM_METHOD, AUDIO_ERROR_EVENT, AnalyseResponse, AnalysisFailure,
    AnalysisProgress, AnalysisStatus, ArmRequest, CREATE_CRATE_METHOD, CoverArt,
    CrateTracksRequest, CreateCrateRequest, DELETE_CRATE_METHOD, DISARM_METHOD, DeleteCrateRequest,
    IMPORT_METHOD, ImportRequest, LIBRARY_LIST_METHOD, LibraryListResponse, MASTER_LEVELS_EVENT,
    MIX_PLAN_METHOD, MasterGainRequest, MasterGainResponse, Message, MixPlanFallbackReason,
    MixPlanRequest, MixPlanResponse, NEXT_METHOD, PAUSE_METHOD, PLAY_METHOD,
    PLAYBACK_POSITION_EVENT, PLAYBACK_STATE_EVENT, PRELOAD_METHOD, PlayRequest, PlayResponse,
    PlaybackStateEvent, PreloadResponse, REANALYSE_METHOD, REMOVE_FROM_CRATE_METHOD,
    RENAME_CRATE_METHOD, RESUME_METHOD, ReanalyseRequest, RenameCrateRequest, Request, RequestId,
    SEEK_METHOD, SET_MASTER_GAIN_METHOD, STOP_METHOD, SeekRequest, TRACK_ART_METHOD,
    TRACK_FEATURES_METHOD, TRACK_FINISHED_EVENT, TRACK_WAVEFORM_METHOD,
    TRANSITION_FINISHED_EVENT, TRANSITION_PROGRESS_EVENT, TrackArtRequest, TrackArtResponse,
    TrackFeatures, TrackFeaturesRequest, TrackWaveformRequest, TrackWaveformResponse,
    TransportState,
};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use opendj_engine::cover::Cover;
use opendj_engine::track::Source;
use opendj_engine::{Marker, Track};
use opendj_library::Library;
use serde_json::Value;

use crate::features::{FeatureStore, StoredArt};
use crate::import;
use crate::playback::{Completion, Playback, PlaybackEvent};
use crate::transition::{ArmContext, resolve_arm, resolve_next, unanalysed_message};
use crate::worker::{AnalyseTask, WorkerEvent, Workers};

const TICK: Duration = Duration::from_millis(10);

pub enum InputEvent {
    Line(String),
    Eof(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PendingKind {
    Play,
    Preload,
    Arm,
    Pause,
    Resume,
    Stop,
}

struct PendingRequest {
    id: RequestId,
    kind: PendingKind,
}

struct ArmMaterial {
    context: ArmContext,
    from_track: Track,
    to_track: Track,
    from_features: Option<TrackFeatures>,
    to_features: Option<TrackFeatures>,
}

enum RequestResult {
    Respond(Message),
    RespondAndEmit(Message, Vec<Message>),
    RespondAndExit(Message),
    Pending(RequestId, PendingKind),
    Deferred,
}

pub fn spawn_reader<R: BufRead + Send + 'static>(
    mut reader: R,
) -> Result<Receiver<InputEvent>, String> {
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("stdin-reader".into())
        .spawn(move || {
            loop {
                let mut line = String::new();
                match reader.read_line(&mut line) {
                    Ok(0) => {
                        let _ = tx.send(InputEvent::Eof("link closed: end of input".into()));
                        break;
                    }
                    Ok(_) => {
                        if tx.send(InputEvent::Line(line)).is_err() {
                            break;
                        }
                    }
                    Err(error) => {
                        let _ = tx.send(InputEvent::Eof(format!("failed to read stdin: {error}")));
                        break;
                    }
                }
            }
        })
        .map_err(|error| format!("failed to start stdin reader: {error}"))?;
    Ok(rx)
}

struct Server<W: Write> {
    writer: W,
    library: Library,
    features: FeatureStore,
    workers: Workers,
    worker_events: Receiver<WorkerEvent>,
    in_progress: HashMap<usize, f64>,
    failed: HashMap<usize, String>,
    playback: Option<Playback>,
    pending: Option<PendingRequest>,
    queued: VecDeque<Request>,
    link_lost: Option<String>,
    exit: bool,
}

pub fn run<W: Write>(
    rx: Receiver<InputEvent>,
    writer: W,
    library: Library,
    features: FeatureStore,
) -> Result<(), String> {
    let (workers, worker_events) = Workers::spawn()?;
    let failed = features.load_failures().unwrap_or_else(|error| {
        eprintln!("autodj-engine-sidecar: {error}");
        HashMap::new()
    });
    let mut server = Server {
        writer,
        library,
        features,
        workers,
        worker_events,
        in_progress: HashMap::new(),
        failed,
        playback: None,
        pending: None,
        queued: VecDeque::new(),
        link_lost: None,
        exit: false,
    };
    let mut last_tick = Instant::now();
    loop {
        match rx.recv_timeout(TICK) {
            Ok(InputEvent::Line(line)) if server.link_lost.is_none() => {
                server.handle_line(&line)?;
            }
            Ok(InputEvent::Line(_)) => {}
            Ok(InputEvent::Eof(reason)) => {
                if server.link_lost.is_none() && !server.exit {
                    server.begin_link_loss(reason);
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                if server.link_lost.is_none() && !server.exit {
                    server.begin_link_loss("link closed: input channel ended".into());
                }
            }
        }

        if server.link_lost.is_none() && !server.exit {
            server.handle_worker_events();
        }

        let now = Instant::now();
        let dt = now.duration_since(last_tick).as_secs_f64();
        last_tick = now;
        server.tick_and_drain(dt);

        while server.pending.is_none() && server.link_lost.is_none() && !server.exit {
            let Some(request) = server.queued.pop_front() else {
                break;
            };
            server.dispatch(request);
        }

        let link_faded = server.link_lost.is_some()
            && server
                .playback
                .as_ref()
                .is_none_or(Playback::link_loss_done);
        if link_faded || server.exit {
            let _ = server.writer.flush();
            if let Some(playback) = server.playback.as_mut() {
                playback.shutdown();
            }
            return Ok(());
        }
    }
}

impl<W: Write> Server<W> {
    fn handle_line(&mut self, line: &str) -> Result<(), String> {
        match Message::from_json_line(line) {
            Ok(Message::Request(request)) => {
                if self.pending.is_some() {
                    self.queued.push_back(request);
                } else {
                    self.dispatch(request);
                }
                Ok(())
            }
            Ok(_) => Err(format!("unexpected message: {}", crate::offending(line))),
            Err(error) => Err(format!(
                "malformed message: {error}: {}",
                crate::offending(line)
            )),
        }
    }

    fn dispatch(&mut self, request: Request) {
        match self.handle_request(request) {
            RequestResult::Respond(response) => self.send_response(response),
            RequestResult::RespondAndEmit(response, events) => {
                self.send_response(response);
                for event in events {
                    self.send_response(event);
                }
            }
            RequestResult::RespondAndExit(response) => {
                self.send_response(response);
                self.exit = true;
            }
            RequestResult::Pending(id, kind) => {
                self.pending = Some(PendingRequest { id, kind });
            }
            RequestResult::Deferred => {}
        }
    }

    fn send_response(&mut self, response: Message) {
        if let Err(reason) = response.write_to(&mut self.writer) {
            self.begin_link_loss(format!("failed to write to link: {reason}"));
        }
    }

    fn tick_and_drain(&mut self, dt: f64) {
        let events = match self.playback.as_mut() {
            Some(playback) => {
                playback.tick(dt);
                playback.take_events()
            }
            None => Vec::new(),
        };
        for event in events {
            if self.link_lost.is_some() {
                continue;
            }
            match event {
                PlaybackEvent::Completed(completion) => {
                    if let Some(request) = self.pending.take() {
                        self.handle_completion(request, completion);
                    }
                }
                other => {
                    if let Some(message) = event_message(&other)
                        && let Err(reason) = message.write_to(&mut self.writer)
                    {
                        self.begin_link_loss(format!("failed to write to link: {reason}"));
                        break;
                    }
                }
            }
        }
    }

    fn handle_completion(&mut self, request: PendingRequest, completion: Completion) {
        let message = match (request.kind, completion) {
            (PendingKind::Play, Completion::Play { deck, track_id }) => {
                response_ok(request.id, PlayResponse { deck, track_id })
            }
            (PendingKind::Preload, Completion::Preload { deck, track_id }) => {
                response_ok(request.id, PreloadResponse { deck, track_id })
            }
            (PendingKind::Arm, Completion::Arm(response)) => response_ok(request.id, response),
            (
                PendingKind::Play | PendingKind::Preload | PendingKind::Arm,
                Completion::LoadFailed { code, message },
            ) => Message::response_error(request.id, code, message),
            (PendingKind::Pause, Completion::Pause(snapshot)) => response_ok(request.id, snapshot),
            (PendingKind::Resume, Completion::Resume(snapshot)) => {
                response_ok(request.id, snapshot)
            }
            (PendingKind::Stop, Completion::Stop(snapshot)) => response_ok(request.id, snapshot),
            (kind, completion) => Message::response_error(
                request.id,
                "internal_error",
                format!("unexpected completion {completion:?} for pending {kind:?}"),
            ),
        };
        if let Err(reason) = message.write_to(&mut self.writer) {
            self.begin_link_loss(format!("failed to write to link: {reason}"));
            return;
        }
    }

    fn handle_worker_events(&mut self) {
        while let Ok(event) = self.worker_events.try_recv() {
            self.handle_worker_event(event);
        }
    }

    fn handle_worker_event(&mut self, event: WorkerEvent) {
        if self.link_lost.is_some() || self.exit {
            return;
        }
        match event {
            WorkerEvent::ImportResolved {
                request_id,
                resolved,
            } => {
                let response = match import::apply_import(&mut self.library, resolved) {
                    Ok(payload) => response_ok(request_id, payload),
                    Err(message) => Message::response_error(request_id, "import_failed", message),
                };
                self.send_response(response);
            }
            WorkerEvent::Progress { track_id, progress } => {
                self.in_progress.insert(track_id, progress);
                let data = serde_json::to_value(AnalysisProgress { track_id, progress })
                    .expect("progress serializes");
                self.send_response(Message::event(ANALYSIS_PROGRESS_EVENT, data));
            }
            WorkerEvent::Finished {
                track_id,
                track,
                phrase_markers,
                features,
                art,
                waveform,
            } => match self.persist_analysis(
                &track,
                &phrase_markers,
                &features,
                art.as_ref(),
                &waveform,
            ) {
                Ok(()) => {
                    self.in_progress.remove(&track_id);
                    self.failed.remove(&track_id);
                    let data = serde_json::to_value(features.as_ref()).expect("features serialize");
                    self.send_response(Message::event(ANALYSIS_FINISHED_EVENT, data));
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
        features: &TrackFeatures,
        art: Option<&Cover>,
        waveform: &[[u8; 4]],
    ) -> Result<(), String> {
        self.library
            .save_analysis(track.id, track)
            .map_err(|error| format!("failed to save analysis for track {}: {error}", track.id))?;
        self.library
            .save_phrases(track.id, phrase_markers)
            .map_err(|error| format!("failed to save phrases for track {}: {error}", track.id))?;
        self.features.save(features)?;
        match art {
            Some(cover) => {
                self.features
                    .save_art(features.track_id, cover.width, cover.height, &cover.rgba)?
            }
            None => self.features.clear_art(features.track_id)?,
        }
        self.features.save_waveform(features.track_id, waveform)?;
        self.features.clear_failure(features.track_id)
    }

    fn emit_analysis_failure(&mut self, track_id: usize, code: &str, message: String) {
        self.in_progress.remove(&track_id);
        if let Err(error) = self.features.save_failure(track_id, &message) {
            eprintln!("autodj-engine-sidecar: {error}");
        }
        self.failed.insert(track_id, message.clone());
        let data = serde_json::to_value(AnalysisFailure {
            track_id,
            code: code.to_string(),
            message,
        })
        .expect("failure serializes");
        self.send_response(Message::event(ANALYSIS_FAILED_EVENT, data));
    }

    fn begin_link_loss(&mut self, reason: String) {
        if self.link_lost.is_some() {
            return;
        }
        eprintln!("autodj-engine-sidecar: {reason}; fading quickly and exiting");
        self.pending = None;
        self.queued.clear();
        if let Some(playback) = self.playback.as_mut() {
            playback.start_link_loss_fade();
        }
        self.link_lost = Some(reason);
    }

    fn ensure_playback(&mut self) -> Result<&mut Playback, String> {
        if self.playback.is_none() {
            let playback = Playback::start()?;
            self.playback = Some(playback);
        }
        Ok(self.playback.as_mut().expect("playback started"))
    }

    fn mix_plan(
        &self,
        request: &MixPlanRequest,
    ) -> Result<MixPlanResponse, (&'static str, String)> {
        let tracks = self
            .library
            .all_tracks(|_| true)
            .map_err(|error| ("library_failed", format!("failed to read Library: {error}")))?;
        let find = |track_id: usize| -> Result<Track, (&'static str, String)> {
            tracks
                .iter()
                .find(|track| track.id == track_id)
                .cloned()
                .ok_or_else(|| {
                    (
                        "track_not_found",
                        format!("track {track_id} is not in the Library"),
                    )
                })
        };
        let from = find(request.from_track_id)?;
        let to = find(request.to_track_id)?;
        let from_features = self
            .features
            .load(request.from_track_id)
            .map_err(|message| ("library_failed", message))?;
        let to_features = self
            .features
            .load(request.to_track_id)
            .map_err(|message| ("library_failed", message))?;
        let mut missing = Vec::new();
        if from_features.is_none() {
            missing.push(request.from_track_id);
        }
        if to_features.is_none() && request.to_track_id != request.from_track_id {
            missing.push(request.to_track_id);
        }
        if !missing.is_empty() {
            let message = unanalysed_message(&missing).expect("missing is non-empty");
            return Ok(MixPlanResponse::Fallback {
                from_track_id: request.from_track_id,
                to_track_id: request.to_track_id,
                reason: MixPlanFallbackReason::MissingFeatures,
                message,
            });
        }
        let from_features = from_features.expect("checked above");
        let to_features = to_features.expect("checked above");
        match crate::mix_plan::compute(&from, &from_features, &to, &to_features) {
            Ok(plan) => Ok(MixPlanResponse::Planned {
                from_track_id: request.from_track_id,
                to_track_id: request.to_track_id,
                plan,
            }),
            Err(fallback) => Ok(MixPlanResponse::Fallback {
                from_track_id: request.from_track_id,
                to_track_id: request.to_track_id,
                reason: fallback.reason,
                message: fallback.message,
            }),
        }
    }

    fn load_arm_material(
        &self,
        outgoing_track_id: usize,
        outgoing_duration: f64,
        incoming_track_id: usize,
    ) -> Result<ArmMaterial, (&'static str, String)> {
        let from_track = find_track(&self.library, outgoing_track_id)
            .map_err(|message| ("track_not_found", message))?;
        let to_track = find_track(&self.library, incoming_track_id)
            .map_err(|message| ("track_not_found", message))?;
        let from_features = self
            .features
            .load(outgoing_track_id)
            .map_err(|message| ("library_failed", message))?;
        let to_features = self
            .features
            .load(incoming_track_id)
            .map_err(|message| ("library_failed", message))?;
        let context = ArmContext {
            outgoing_track_id,
            incoming_track_id,
            outgoing_duration,
            incoming_duration: to_track.duration,
            outgoing_bpm: from_features
                .as_ref()
                .map_or(from_track.bpm, |features| features.bpm),
            incoming_bpm: to_features
                .as_ref()
                .map_or(to_track.bpm, |features| features.bpm),
            outgoing_analysed: from_features.is_some(),
            incoming_analysed: to_features.is_some(),
        };
        Ok(ArmMaterial {
            context,
            from_track,
            to_track,
            from_features,
            to_features,
        })
    }

    fn handle_arm(&mut self, id: RequestId, params: ArmRequest) -> RequestResult {
        let Some((from_track_id, outgoing_duration)) =
            self.playback.as_ref().and_then(Playback::active_track)
        else {
            return RequestResult::Respond(Message::response_error(
                id,
                "not_playing",
                "no track is playing to transition from",
            ));
        };
        let material =
            match self.load_arm_material(from_track_id, outgoing_duration, params.track_id) {
                Ok(material) => material,
                Err((code, message)) => {
                    return RequestResult::Respond(Message::response_error(id, code, message));
                }
            };
        let resolved = resolve_arm(params.plan.as_ref(), &material.context);
        if let Some(warning) = &resolved.warning {
            eprintln!("autodj-engine-sidecar: transition warning: {warning}");
        }
        let result = match self.playback.as_mut() {
            Some(playback) => playback.arm(material.to_track, resolved),
            None => {
                return RequestResult::Respond(Message::response_error(
                    id,
                    "not_playing",
                    "no track is playing to transition from",
                ));
            }
        };
        match result {
            Ok(()) => RequestResult::Pending(id, PendingKind::Arm),
            Err(error) => RequestResult::Respond(playback_error(id, error)),
        }
    }

    fn handle_next(&mut self, id: RequestId) -> RequestResult {
        let target = match self.playback.as_ref() {
            Some(playback) => match playback.next_target() {
                Ok(target) => target,
                Err(error) => return RequestResult::Respond(playback_error(id, error)),
            },
            None => {
                return RequestResult::Respond(Message::response_error(
                    id,
                    "nothing_preloaded",
                    "no track is preloaded",
                ));
            }
        };
        let resolved = match target.outgoing {
            Some(outgoing) => {
                let material = match self.load_arm_material(
                    outgoing.track_id,
                    outgoing.duration,
                    target.track_id,
                ) {
                    Ok(material) => material,
                    Err((code, message)) => {
                        return RequestResult::Respond(Message::response_error(id, code, message));
                    }
                };
                let (pair_plan, plan_unavailable) = match (
                    material.from_features.as_ref(),
                    material.to_features.as_ref(),
                ) {
                    (Some(from_features), Some(to_features)) => {
                        match crate::mix_plan::compute(
                            &material.from_track,
                            from_features,
                            &material.to_track,
                            to_features,
                        ) {
                            Ok(plan) => (Some(plan), None),
                            Err(fallback) => (None, Some(fallback.message)),
                        }
                    }
                    _ => (None, None),
                };
                let resolved = resolve_next(
                    outgoing.position,
                    &material.context,
                    material.from_features.as_ref(),
                    pair_plan.as_ref(),
                    plan_unavailable.as_deref(),
                );
                if let Some(warning) = &resolved.warning {
                    eprintln!("autodj-engine-sidecar: transition warning: {warning}");
                }
                Some(resolved)
            }
            None => None,
        };
        let result = match self.playback.as_mut() {
            Some(playback) => playback.next(resolved),
            None => {
                return RequestResult::Respond(Message::response_error(
                    id,
                    "nothing_preloaded",
                    "no track is preloaded",
                ));
            }
        };
        match result {
            Ok(response) => RequestResult::Respond(response_ok(id, response)),
            Err(error) => RequestResult::Respond(playback_error(id, error)),
        }
    }

    fn track_art(&self, track_id: usize) -> Result<TrackArtResponse, (&'static str, String)> {
        let track = find_track(&self.library, track_id).map_err(|_| {
            (
                "track_not_found",
                format!("track {track_id} not found in Library"),
            )
        })?;
        let features = self
            .features
            .load(track_id)
            .map_err(|message| ("library_failed", message))?;
        if features.is_none() {
            return Err((
                "not_analysed",
                unanalysed_message(&[track_id]).expect("one unanalysed track"),
            ));
        }
        let stored = self
            .features
            .load_art(track_id)
            .map_err(|message| ("library_failed", message))?;
        let art = match stored {
            Some(stored) => Some(stored),
            None => match &track.source {
                Source::File(path) => match opendj_engine::cover::find(path, &track.album) {
                    Some(cover) => {
                        self.features
                            .save_art(track_id, cover.width, cover.height, &cover.rgba)
                            .map_err(|message| ("library_failed", message))?;
                        Some(StoredArt {
                            width: cover.width,
                            height: cover.height,
                            rgba: cover.rgba,
                        })
                    }
                    None => None,
                },
                _ => None,
            },
        };
        let art = art.map(|art| CoverArt {
            width: art.width,
            height: art.height,
            rgba_base64: BASE64_STANDARD.encode(&art.rgba),
        });
        Ok(TrackArtResponse { track_id, art })
    }

    fn library_list(&self) -> Result<LibraryListResponse, String> {
        let tracks = self
            .library
            .all_tracks(|_| true)
            .map_err(|error| format!("failed to read Library: {error}"))?;
        let mut out = Vec::with_capacity(tracks.len());
        for track in tracks {
            let features = self.features.load(track.id)?;
            let analysis_status = if let Some(progress) = self.in_progress.get(&track.id) {
                AnalysisStatus::Analysing {
                    progress: *progress,
                }
            } else if let Some(message) = self.failed.get(&track.id) {
                AnalysisStatus::Failed {
                    message: message.clone(),
                }
            } else if features.is_some() {
                AnalysisStatus::Analysed
            } else {
                AnalysisStatus::Unanalysed
            };
            out.push(crate::library::library_track(
                &track,
                features.as_ref(),
                analysis_status,
            ));
        }
        let crates = crate::crates::list(&self.library).map_err(|(_, message)| message)?;
        Ok(LibraryListResponse {
            tracks: out,
            crates,
        })
    }

    fn handle_request(&mut self, request: Request) -> RequestResult {
        let id = request.id;
        match request.method.as_str() {
            IMPORT_METHOD => match serde_json::from_value::<ImportRequest>(request.params) {
                Ok(params) => match self.workers.submit_import(id, params.paths) {
                    Ok(()) => RequestResult::Deferred,
                    Err(message) => RequestResult::Respond(Message::response_error(
                        id,
                        "import_failed",
                        message,
                    )),
                },
                Err(error) => RequestResult::Respond(Message::response_error(
                    id,
                    "invalid_request",
                    format!("invalid import params: {error}"),
                )),
            },
            ANALYSE_METHOD | REANALYSE_METHOD => {
                let reanalyse = request.method == REANALYSE_METHOD;
                match serde_json::from_value::<ReanalyseRequest>(request.params) {
                    Ok(params) => {
                        let tracks = match self.library.all_tracks(|_| true) {
                            Ok(tracks) => tracks,
                            Err(error) => {
                                return RequestResult::Respond(Message::response_error(
                                    id,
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
                                return RequestResult::Respond(Message::response_error(
                                    id,
                                    "track_not_found",
                                    format!("track {track_id} not found in Library"),
                                ));
                            };
                            queue.push((track_id, track));
                        }
                        let mut cached_events = Vec::new();
                        let mut submitted = HashSet::new();
                        let mut analysis_tasks = Vec::new();
                        for (track_id, track) in queue {
                            if !reanalyse && !self.failed.contains_key(&track_id) {
                                match self.features.load(track_id) {
                                    Ok(Some(features)) => {
                                        if submitted.insert(track_id) {
                                            cached_events.push(Message::event(
                                                ANALYSIS_FINISHED_EVENT,
                                                serde_json::to_value(features)
                                                    .expect("features serialize"),
                                            ));
                                        }
                                        continue;
                                    }
                                    Ok(None) => {}
                                    Err(message) => {
                                        return RequestResult::Respond(Message::response_error(
                                            id,
                                            "library_failed",
                                            message,
                                        ));
                                    }
                                }
                            }
                            if !submitted.insert(track_id) {
                                continue;
                            }
                            self.failed.remove(&track_id);
                            self.in_progress.insert(track_id, 0.0);
                            analysis_tasks.push(AnalyseTask {
                                track: Box::new(track),
                                fresh: reanalyse,
                            });
                        }
                        if !analysis_tasks.is_empty() {
                            let queued_ids: Vec<usize> =
                                analysis_tasks.iter().map(|task| task.track.id).collect();
                            if let Err(message) = self.workers.submit_analysis(analysis_tasks) {
                                for track_id in queued_ids {
                                    self.in_progress.remove(&track_id);
                                }
                                return RequestResult::Respond(Message::response_error(
                                    id,
                                    "analysis_failed",
                                    message,
                                ));
                            }
                        }
                        let response = response_ok(
                            id,
                            AnalyseResponse {
                                queued: params.track_ids,
                            },
                        );
                        if cached_events.is_empty() {
                            RequestResult::Respond(response)
                        } else {
                            RequestResult::RespondAndEmit(response, cached_events)
                        }
                    }
                    Err(error) => RequestResult::Respond(Message::response_error(
                        id,
                        "invalid_request",
                        format!("invalid analyse params: {error}"),
                    )),
                }
            }
            LIBRARY_LIST_METHOD => {
                if let Err(message) = expect_no_params(&request.params) {
                    return RequestResult::Respond(Message::response_error(
                        id,
                        "invalid_request",
                        message,
                    ));
                }
                match self.library_list() {
                    Ok(response) => RequestResult::Respond(response_ok(id, response)),
                    Err(message) => RequestResult::Respond(Message::response_error(
                        id,
                        "library_failed",
                        message,
                    )),
                }
            }
            TRACK_WAVEFORM_METHOD => {
                match serde_json::from_value::<TrackWaveformRequest>(request.params) {
                    Ok(params) => {
                        let track_id = params.track_id;
                        match self.features.load(track_id) {
                            Ok(Some(_)) => match self.features.load_waveform(track_id) {
                                Ok(Some(slices)) => RequestResult::Respond(response_ok(
                                    id,
                                    TrackWaveformResponse { track_id, slices },
                                )),
                                Ok(None) => {
                                    let track = match find_track(&self.library, track_id) {
                                        Ok(track) => track,
                                        Err(message) => {
                                            return RequestResult::Respond(Message::response_error(
                                                id,
                                                "library_failed",
                                                message,
                                            ));
                                        }
                                    };
                                    let overview = match &track.source {
                                        opendj_engine::track::Source::File(path) => {
                                            opendj_engine::cache::overview(path)
                                        }
                                        _ => None,
                                    };
                                    match overview {
                                        Some(slices) => {
                                            if let Err(message) =
                                                self.features.save_waveform(track_id, &slices)
                                            {
                                                return RequestResult::Respond(
                                                    Message::response_error(
                                                        id,
                                                        "library_failed",
                                                        message,
                                                    ),
                                                );
                                            }
                                            RequestResult::Respond(response_ok(
                                                id,
                                                TrackWaveformResponse { track_id, slices },
                                            ))
                                        }
                                        None => RequestResult::Respond(Message::response_error(
                                            id,
                                            "waveform_unavailable",
                                            format!(
                                                "waveform summary for track {track_id} is unavailable"
                                            ),
                                        )),
                                    }
                                }
                                Err(message) => RequestResult::Respond(Message::response_error(
                                    id,
                                    "library_failed",
                                    message,
                                )),
                            },
                            Ok(None) => {
                                let exists = match self.library.all_tracks(|_| true) {
                                    Ok(tracks) => {
                                        tracks.iter().any(|track| track.id == track_id)
                                    }
                                    Err(error) => {
                                        return RequestResult::Respond(Message::response_error(
                                            id,
                                            "library_failed",
                                            format!("failed to read Library: {error}"),
                                        ));
                                    }
                                };
                                if exists {
                                    RequestResult::Respond(Message::response_error(
                                        id,
                                        "not_analysed",
                                        unanalysed_message(&[track_id])
                                            .expect("one unanalysed track"),
                                    ))
                                } else {
                                    RequestResult::Respond(Message::response_error(
                                        id,
                                        "track_not_found",
                                        format!("track {track_id} not found in Library"),
                                    ))
                                }
                            }
                            Err(message) => RequestResult::Respond(Message::response_error(
                                id,
                                "library_failed",
                                message,
                            )),
                        }
                    }
                    Err(error) => RequestResult::Respond(Message::response_error(
                        id,
                        "invalid_request",
                        format!("invalid track_waveform params: {error}"),
                    )),
                }
            }
            TRACK_FEATURES_METHOD => {
                match serde_json::from_value::<TrackFeaturesRequest>(request.params) {
                    Ok(params) => {
                        let track_id = params.track_id;
                        if let Some(message) = self.failed.get(&track_id) {
                            return RequestResult::Respond(Message::response_error(
                                id,
                                "analysis_failed",
                                message.clone(),
                            ));
                        }
                        match self.features.load(track_id) {
                            Ok(Some(features)) => RequestResult::Respond(response_ok(id, features)),
                            Ok(None) => {
                                let exists = match self.library.all_tracks(|_| true) {
                                    Ok(tracks) => tracks.iter().any(|track| track.id == track_id),
                                    Err(error) => {
                                        return RequestResult::Respond(Message::response_error(
                                            id,
                                            "library_failed",
                                            format!("failed to read Library: {error}"),
                                        ));
                                    }
                                };
                                if exists {
                                    RequestResult::Respond(Message::response_error(
                                        id,
                                        "not_analysed",
                                        unanalysed_message(&[track_id])
                                            .expect("one unanalysed track"),
                                    ))
                                } else {
                                    RequestResult::Respond(Message::response_error(
                                        id,
                                        "track_not_found",
                                        format!("track {track_id} not found in Library"),
                                    ))
                                }
                            }
                            Err(message) => RequestResult::Respond(Message::response_error(
                                id,
                                "library_failed",
                                message,
                            )),
                        }
                    }
                    Err(error) => RequestResult::Respond(Message::response_error(
                        id,
                        "invalid_request",
                        format!("invalid track_features params: {error}"),
                    )),
                }
            }
            TRACK_ART_METHOD => match decode_params::<TrackArtRequest>(&request.params) {
                Ok(params) => match self.track_art(params.track_id) {
                    Ok(response) => RequestResult::Respond(response_ok(id, response)),
                    Err((code, message)) => {
                        RequestResult::Respond(Message::response_error(id, code, message))
                    }
                },
                Err(message) => RequestResult::Respond(Message::response_error(
                    id,
                    "invalid_request",
                    format!("invalid track_art params: {message}"),
                )),
            },
            CREATE_CRATE_METHOD => match decode_params::<CreateCrateRequest>(&request.params) {
                Ok(params) => match crate::crates::create(&mut self.library, &params) {
                    Ok(created) => RequestResult::Respond(response_ok(id, created)),
                    Err((code, message)) => {
                        RequestResult::Respond(Message::response_error(id, code, message))
                    }
                },
                Err(message) => RequestResult::Respond(Message::response_error(
                    id,
                    "invalid_request",
                    format!("invalid create_crate params: {message}"),
                )),
            },
            RENAME_CRATE_METHOD => match decode_params::<RenameCrateRequest>(&request.params) {
                Ok(params) => match crate::crates::rename(&mut self.library, &params) {
                    Ok(renamed) => RequestResult::Respond(response_ok(id, renamed)),
                    Err((code, message)) => {
                        RequestResult::Respond(Message::response_error(id, code, message))
                    }
                },
                Err(message) => RequestResult::Respond(Message::response_error(
                    id,
                    "invalid_request",
                    format!("invalid rename_crate params: {message}"),
                )),
            },
            DELETE_CRATE_METHOD => match decode_params::<DeleteCrateRequest>(&request.params) {
                Ok(params) => match crate::crates::delete(&mut self.library, params.crate_id) {
                    Ok(()) => RequestResult::Respond(response_ok(id, serde_json::json!({}))),
                    Err((code, message)) => {
                        RequestResult::Respond(Message::response_error(id, code, message))
                    }
                },
                Err(message) => RequestResult::Respond(Message::response_error(
                    id,
                    "invalid_request",
                    format!("invalid delete_crate params: {message}"),
                )),
            },
            ADD_TO_CRATE_METHOD => match decode_params::<CrateTracksRequest>(&request.params) {
                Ok(params) => match crate::crates::add_tracks(&mut self.library, &params) {
                    Ok(updated) => RequestResult::Respond(response_ok(id, updated)),
                    Err((code, message)) => {
                        RequestResult::Respond(Message::response_error(id, code, message))
                    }
                },
                Err(message) => RequestResult::Respond(Message::response_error(
                    id,
                    "invalid_request",
                    format!("invalid add_to_crate params: {message}"),
                )),
            },
            REMOVE_FROM_CRATE_METHOD => {
                match decode_params::<CrateTracksRequest>(&request.params) {
                    Ok(params) => match crate::crates::remove_tracks(&mut self.library, &params) {
                        Ok(updated) => RequestResult::Respond(response_ok(id, updated)),
                        Err((code, message)) => {
                            RequestResult::Respond(Message::response_error(id, code, message))
                        }
                    },
                    Err(message) => RequestResult::Respond(Message::response_error(
                        id,
                        "invalid_request",
                        format!("invalid remove_from_crate params: {message}"),
                    )),
                }
            }
            MIX_PLAN_METHOD => match decode_params::<MixPlanRequest>(&request.params) {
                Ok(params) => match self.mix_plan(&params) {
                    Ok(response) => RequestResult::Respond(response_ok(id, response)),
                    Err((code, message)) => {
                        RequestResult::Respond(Message::response_error(id, code, message))
                    }
                },
                Err(message) => {
                    RequestResult::Respond(Message::response_error(id, "invalid_request", message))
                }
            },
            PLAY_METHOD => match decode_params::<PlayRequest>(&request.params) {
                Ok(params) => match find_track(&self.library, params.track_id) {
                    Ok(track) => {
                        let result = match self.ensure_playback() {
                            Ok(playback) => playback.play(track),
                            Err(message) => {
                                return RequestResult::Respond(Message::response_error(
                                    id,
                                    "playback_failed",
                                    message,
                                ));
                            }
                        };
                        match result {
                            Ok(()) => RequestResult::Pending(id, PendingKind::Play),
                            Err(error) => RequestResult::Respond(playback_error(id, error)),
                        }
                    }
                    Err(message) => RequestResult::Respond(Message::response_error(
                        id,
                        "track_not_found",
                        message,
                    )),
                },
                Err(message) => {
                    RequestResult::Respond(Message::response_error(id, "invalid_request", message))
                }
            },
            ARM_METHOD => match decode_params::<ArmRequest>(&request.params) {
                Ok(params) => self.handle_arm(id, params),
                Err(message) => {
                    RequestResult::Respond(Message::response_error(id, "invalid_request", message))
                }
            },
            PRELOAD_METHOD => match decode_params::<PlayRequest>(&request.params) {
                Ok(params) => match find_track(&self.library, params.track_id) {
                    Ok(track) => {
                        let result = match self.ensure_playback() {
                            Ok(playback) => playback.preload(track),
                            Err(message) => {
                                return RequestResult::Respond(Message::response_error(
                                    id,
                                    "playback_failed",
                                    message,
                                ));
                            }
                        };
                        match result {
                            Ok(()) => RequestResult::Pending(id, PendingKind::Preload),
                            Err(error) => RequestResult::Respond(playback_error(id, error)),
                        }
                    }
                    Err(message) => RequestResult::Respond(Message::response_error(
                        id,
                        "track_not_found",
                        message,
                    )),
                },
                Err(message) => {
                    RequestResult::Respond(Message::response_error(id, "invalid_request", message))
                }
            },
            PAUSE_METHOD => match expect_no_params(&request.params) {
                Ok(()) => match self.playback.as_mut() {
                    Some(playback) => match playback.pause() {
                        Ok(()) => RequestResult::Pending(id, PendingKind::Pause),
                        Err(error) => RequestResult::Respond(playback_error(id, error)),
                    },
                    None => RequestResult::Respond(Message::response_error(
                        id,
                        "not_playing",
                        "nothing is playing",
                    )),
                },
                Err(message) => {
                    RequestResult::Respond(Message::response_error(id, "invalid_request", message))
                }
            },
            RESUME_METHOD => match expect_no_params(&request.params) {
                Ok(()) => match self.playback.as_mut() {
                    Some(playback) => match playback.resume() {
                        Ok(()) => RequestResult::Pending(id, PendingKind::Resume),
                        Err(error) => RequestResult::Respond(playback_error(id, error)),
                    },
                    None => RequestResult::Respond(Message::response_error(
                        id,
                        "not_paused",
                        "nothing is paused",
                    )),
                },
                Err(message) => {
                    RequestResult::Respond(Message::response_error(id, "invalid_request", message))
                }
            },
            SEEK_METHOD => match decode_params::<SeekRequest>(&request.params) {
                Ok(params) => match self.playback.as_mut() {
                    Some(playback) => match playback.seek(params.position) {
                        Ok(response) => RequestResult::Respond(response_ok(id, response)),
                        Err(error) => RequestResult::Respond(playback_error(id, error)),
                    },
                    None => RequestResult::Respond(Message::response_error(
                        id,
                        "no_track",
                        "no track is loaded for playback",
                    )),
                },
                Err(message) => {
                    RequestResult::Respond(Message::response_error(id, "invalid_request", message))
                }
            },
            NEXT_METHOD => match expect_no_params(&request.params) {
                Ok(()) => self.handle_next(id),
                Err(message) => {
                    RequestResult::Respond(Message::response_error(id, "invalid_request", message))
                }
            },
            DISARM_METHOD => match expect_no_params(&request.params) {
                Ok(()) => match self.playback.as_mut() {
                    Some(playback) => match playback.disarm() {
                        Ok(state) => RequestResult::Respond(response_ok(id, state)),
                        Err(error) => RequestResult::Respond(playback_error(id, error)),
                    },
                    None => RequestResult::Respond(response_ok(id, stopped_snapshot())),
                },
                Err(message) => {
                    RequestResult::Respond(Message::response_error(id, "invalid_request", message))
                }
            },
            SET_MASTER_GAIN_METHOD => match decode_params::<MasterGainRequest>(&request.params) {
                Ok(params) => {
                    let result = match self.ensure_playback() {
                        Ok(playback) => playback.set_master_gain(params.gain),
                        Err(message) => {
                            return RequestResult::Respond(Message::response_error(
                                id,
                                "playback_failed",
                                message,
                            ));
                        }
                    };
                    match result {
                        Ok(gain) => RequestResult::Respond(response_ok(
                            id,
                            MasterGainResponse { gain },
                        )),
                        Err(error) => RequestResult::Respond(playback_error(id, error)),
                    }
                }
                Err(message) => RequestResult::Respond(Message::response_error(
                    id,
                    "invalid_request",
                    message,
                )),
            },
            STOP_METHOD => match expect_no_params(&request.params) {
                Ok(()) => match self.playback.as_mut() {
                    Some(playback) => match playback.stop() {
                        Ok(()) => RequestResult::Pending(id, PendingKind::Stop),
                        Err(error) => RequestResult::Respond(playback_error(id, error)),
                    },
                    None => RequestResult::Respond(response_ok(id, stopped_snapshot())),
                },
                Err(message) => {
                    RequestResult::Respond(Message::response_error(id, "invalid_request", message))
                }
            },
            _ => RequestResult::Respond(Message::response_error(
                id,
                "unknown_method",
                format!("unknown method: {}", request.method),
            )),
        }
    }
}

fn find_track(library: &Library, track_id: usize) -> Result<opendj_engine::Track, String> {
    let tracks = library
        .all_tracks(|_| true)
        .map_err(|error| format!("failed to read Library: {error}"))?;
    tracks
        .into_iter()
        .find(|track| track.id == track_id)
        .ok_or_else(|| format!("track {track_id} is not in the Library"))
}

fn decode_params<T: serde::de::DeserializeOwned>(params: &Value) -> Result<T, String> {
    serde_json::from_value(params.clone()).map_err(|error| format!("invalid params: {error}"))
}

fn expect_no_params(params: &Value) -> Result<(), String> {
    match params {
        Value::Null => Ok(()),
        Value::Object(map) if map.is_empty() => Ok(()),
        _ => Err("this request takes no parameters".into()),
    }
}

fn response_ok(id: RequestId, payload: impl serde::Serialize) -> Message {
    Message::response_ok(
        id,
        serde_json::to_value(payload).expect("response payload serializes"),
    )
}

fn playback_error(id: RequestId, error: crate::playback::PlaybackError) -> Message {
    Message::response_error(id, error.code, error.message)
}

fn stopped_snapshot() -> PlaybackStateEvent {
    PlaybackStateEvent {
        state: TransportState::Stopped,
        deck: None,
        track_id: None,
        position: 0.0,
        duration: 0.0,
        preloaded_track_id: None,
    }
}

fn event_message(event: &PlaybackEvent) -> Option<Message> {
    let (name, value) = match event {
        PlaybackEvent::State(payload) => (
            PLAYBACK_STATE_EVENT,
            serde_json::to_value(payload).expect("state event serializes"),
        ),
        PlaybackEvent::Position(payload) => (
            PLAYBACK_POSITION_EVENT,
            serde_json::to_value(payload).expect("position event serializes"),
        ),
        PlaybackEvent::MasterLevels(payload) => (
            MASTER_LEVELS_EVENT,
            serde_json::to_value(payload).expect("master levels event serializes"),
        ),
        PlaybackEvent::TrackFinished(payload) => (
            TRACK_FINISHED_EVENT,
            serde_json::to_value(payload).expect("track finished event serializes"),
        ),
        PlaybackEvent::TransitionProgress(payload) => (
            TRANSITION_PROGRESS_EVENT,
            serde_json::to_value(payload).expect("transition progress serializes"),
        ),
        PlaybackEvent::TransitionFinished(payload) => (
            TRANSITION_FINISHED_EVENT,
            serde_json::to_value(payload).expect("transition finished serializes"),
        ),
        PlaybackEvent::AudioError(payload) => (
            AUDIO_ERROR_EVENT,
            serde_json::to_value(payload).expect("audio error serializes"),
        ),
        PlaybackEvent::Completed(_) => return None,
    };
    Some(Message::event(name, value))
}
