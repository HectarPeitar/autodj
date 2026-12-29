//! The single control-loop thread: owns the Library, playback state and
//! protocol writer while a stdin reader feeds it lines over a channel.

use std::collections::VecDeque;
use std::io::{BufRead, Write};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use autodj_protocol::{
    AUDIO_ERROR_EVENT, IMPORT_METHOD, ImportRequest, Message, NEXT_METHOD, PAUSE_METHOD,
    PLAY_METHOD, PLAYBACK_POSITION_EVENT, PLAYBACK_STATE_EVENT, PRELOAD_METHOD, PlayRequest,
    PlayResponse, PlaybackStateEvent, PreloadResponse, RESUME_METHOD, Request, RequestId,
    SEEK_METHOD, STOP_METHOD, SeekRequest, TRACK_FINISHED_EVENT, TRANSITION_FINISHED_EVENT,
    TRANSITION_PROGRESS_EVENT, TransportState,
};
use opendj_library::Library;
use serde_json::Value;

use crate::import;
use crate::playback::{Completion, Playback, PlaybackEvent};

const TICK: Duration = Duration::from_millis(10);

pub enum InputEvent {
    Line(String),
    Eof(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PendingKind {
    Play,
    Preload,
    Pause,
    Resume,
    Stop,
}

struct PendingRequest {
    id: RequestId,
    kind: PendingKind,
}

enum RequestResult {
    Respond(Message),
    RespondAndExit(Message),
    Pending(RequestId, PendingKind),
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
    playback: Option<Playback>,
    pending: Option<PendingRequest>,
    queued: VecDeque<Request>,
    link_lost: Option<String>,
    exit: bool,
}

pub fn run<W: Write>(rx: Receiver<InputEvent>, writer: W, library: Library) -> Result<(), String> {
    let mut server = Server {
        writer,
        library,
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
            RequestResult::RespondAndExit(response) => {
                self.send_response(response);
                self.exit = true;
            }
            RequestResult::Pending(id, kind) => {
                self.pending = Some(PendingRequest { id, kind });
            }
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
            (
                PendingKind::Play | PendingKind::Preload,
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
        if request.kind == PendingKind::Stop {
            self.exit = true;
        }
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

    fn handle_request(&mut self, request: Request) -> RequestResult {
        let id = request.id;
        match request.method.as_str() {
            IMPORT_METHOD => {
                let response = match serde_json::from_value::<ImportRequest>(request.params) {
                    Ok(params) => match import::import_paths(&mut self.library, &params.paths) {
                        Ok(payload) => response_ok(id, payload),
                        Err(message) => Message::response_error(id, "import_failed", message),
                    },
                    Err(error) => Message::response_error(
                        id,
                        "invalid_request",
                        format!("invalid import params: {error}"),
                    ),
                };
                RequestResult::Respond(response)
            }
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
                Ok(()) => match self.playback.as_mut() {
                    Some(playback) => match playback.next() {
                        Ok(snapshot) => RequestResult::Respond(response_ok(id, snapshot)),
                        Err(error) => RequestResult::Respond(playback_error(id, error)),
                    },
                    None => RequestResult::Respond(Message::response_error(
                        id,
                        "nothing_preloaded",
                        "no track is preloaded",
                    )),
                },
                Err(message) => {
                    RequestResult::Respond(Message::response_error(id, "invalid_request", message))
                }
            },
            STOP_METHOD => match expect_no_params(&request.params) {
                Ok(()) => match self.playback.as_mut() {
                    Some(playback) => match playback.stop() {
                        Ok(()) => RequestResult::Pending(id, PendingKind::Stop),
                        Err(error) => RequestResult::Respond(playback_error(id, error)),
                    },
                    None => RequestResult::RespondAndExit(response_ok(id, stopped_snapshot())),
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
