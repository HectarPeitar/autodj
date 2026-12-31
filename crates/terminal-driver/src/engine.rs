use std::collections::{BTreeSet, VecDeque};
use std::io::BufWriter;
use std::path::Path;
use std::process::{Child, ChildStdin};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::Duration;

use autodj_protocol::{
    ADD_TO_CRATE_METHOD, ANALYSE_METHOD, ARM_METHOD, AnalyseRequest, AnalyseResponse, ArmRequest,
    ArmResponse, CREATE_CRATE_METHOD, Crate, CrateTracksRequest, CreateCrateRequest,
    DELETE_CRATE_METHOD, DISARM_METHOD, DeleteCrateRequest, Event, Handshake, IMPORT_METHOD,
    ImportRequest, ImportResponse, LIBRARY_LIST_METHOD, LibraryListResponse, MIX_PLAN_METHOD,
    Message, MixPlan, MixPlanRequest, MixPlanResponse, NEXT_METHOD, PAUSE_METHOD, PLAY_METHOD,
    PRELOAD_METHOD, PlayRequest, PlayResponse, PlaybackStateEvent, PreloadResponse,
    REANALYSE_METHOD, REMOVE_FROM_CRATE_METHOD, RENAME_CRATE_METHOD, RESUME_METHOD,
    ReanalyseRequest, RenameCrateRequest, RequestId, SEEK_METHOD, STOP_METHOD, SeekRequest,
    SeekResponse,
};
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::analysis::{AnalysisEvent, AnalysisRun};
pub use crate::client::ClientError as EngineError;
use crate::client::{
    Incoming, REQUEST_TIMEOUT, abort_child, close_child, io_error, next_client_event,
    receive_handshake, send_request, spawn_piped_child, spawn_reader, wait_response,
};

pub const ENGINE_BINARY_NAME: &str = "autodj-engine-sidecar";
const SENDER_NAME: &str = "autodj-terminal-driver";

type EngineMessages = Receiver<Result<Incoming, EngineError>>;

pub struct EngineClient {
    child: Child,
    writer: BufWriter<ChildStdin>,
    messages: EngineMessages,
    reader_thread: Option<JoinHandle<()>>,
    peer: Handshake,
    next_request_id: RequestId,
    events: VecDeque<Event>,
}

impl EngineClient {
    pub fn connect_sibling() -> Result<Self, EngineError> {
        let current_executable = std::env::current_exe().map_err(|source| {
            io_error("failed to locate the terminal driver executable", source)
        })?;
        let directory = current_executable.parent().ok_or_else(|| {
            EngineError::Protocol(format!(
                "terminal driver executable has no parent directory: {}",
                current_executable.display()
            ))
        })?;
        let engine_path = directory.join(format!(
            "{ENGINE_BINARY_NAME}{}",
            std::env::consts::EXE_SUFFIX
        ));
        Self::connect(engine_path)
    }

    pub fn connect(engine_path: impl AsRef<Path>) -> Result<Self, EngineError> {
        let engine_path = engine_path.as_ref();
        let (mut child, stdin, reader) = spawn_piped_child(engine_path, "engine")?;
        let mut writer = BufWriter::new(stdin);
        let mut reader = reader;
        let peer = match receive_handshake(&mut reader, &mut writer, SENDER_NAME, "engine") {
            Ok(peer) => peer,
            Err(error) => {
                abort_child(&mut child);
                return Err(error);
            }
        };
        let (messages, reader_thread) = match spawn_reader(reader, "engine") {
            Ok(spawned) => spawned,
            Err(error) => {
                abort_child(&mut child);
                return Err(error);
            }
        };
        Ok(Self {
            child,
            writer,
            messages,
            reader_thread: Some(reader_thread),
            peer,
            next_request_id: 1,
            events: VecDeque::new(),
        })
    }

    pub fn peer(&self) -> &Handshake {
        &self.peer
    }

    pub fn import(&mut self, paths: &[String]) -> Result<ImportResponse, EngineError> {
        let params = serde_json::to_value(ImportRequest {
            paths: paths.to_vec(),
        })
        .map_err(|error| {
            EngineError::Protocol(format!("failed to encode import request: {error}"))
        })?;
        self.request_payload(IMPORT_METHOD, params)
    }

    pub fn mix_plan(
        &mut self,
        from_track_id: usize,
        to_track_id: usize,
    ) -> Result<MixPlanResponse, EngineError> {
        let params = serde_json::to_value(MixPlanRequest {
            from_track_id,
            to_track_id,
        })
        .map_err(|error| {
            EngineError::Protocol(format!("failed to encode mix_plan request: {error}"))
        })?;
        self.request_payload(MIX_PLAN_METHOD, params)
    }

    pub fn arm(
        &mut self,
        track_id: usize,
        plan: Option<MixPlan>,
    ) -> Result<ArmResponse, EngineError> {
        let params = serde_json::to_value(ArmRequest { track_id, plan }).map_err(|error| {
            EngineError::Protocol(format!("failed to encode arm request: {error}"))
        })?;
        self.request_payload(ARM_METHOD, params)
    }

    pub fn play(&mut self, track_id: usize) -> Result<PlayResponse, EngineError> {
        let params = serde_json::to_value(PlayRequest { track_id }).map_err(|error| {
            EngineError::Protocol(format!("failed to encode play request: {error}"))
        })?;
        self.request_payload(PLAY_METHOD, params)
    }

    pub fn preload(&mut self, track_id: usize) -> Result<PreloadResponse, EngineError> {
        let params = serde_json::to_value(PlayRequest { track_id }).map_err(|error| {
            EngineError::Protocol(format!("failed to encode preload request: {error}"))
        })?;
        self.request_payload(PRELOAD_METHOD, params)
    }

    pub fn pause(&mut self) -> Result<PlaybackStateEvent, EngineError> {
        self.request_payload(PAUSE_METHOD, no_params())
    }

    pub fn resume(&mut self) -> Result<PlaybackStateEvent, EngineError> {
        self.request_payload(RESUME_METHOD, no_params())
    }

    pub fn seek(&mut self, position: f64) -> Result<SeekResponse, EngineError> {
        let params = serde_json::to_value(SeekRequest { position }).map_err(|error| {
            EngineError::Protocol(format!("failed to encode seek request: {error}"))
        })?;
        self.request_payload(SEEK_METHOD, params)
    }

    pub fn next_track(&mut self) -> Result<ArmResponse, EngineError> {
        self.request_payload(NEXT_METHOD, no_params())
    }

    pub fn disarm(&mut self) -> Result<PlaybackStateEvent, EngineError> {
        self.request_payload(DISARM_METHOD, no_params())
    }

    pub fn stop(&mut self) -> Result<PlaybackStateEvent, EngineError> {
        self.request_payload(STOP_METHOD, no_params())
    }

    /// Returns the next Engine event, waiting up to `timeout`.
    pub fn next_event(&mut self, timeout: Duration) -> Result<Option<Event>, EngineError> {
        next_client_event(&self.messages, &mut self.events, timeout, "engine")
    }

    pub fn library_list(&mut self) -> Result<LibraryListResponse, EngineError> {
        self.request_payload(LIBRARY_LIST_METHOD, no_params())
    }

    pub fn create_crate(&mut self, name: &str, track_ids: &[usize]) -> Result<Crate, EngineError> {
        let params = serde_json::to_value(CreateCrateRequest {
            name: name.to_string(),
            track_ids: track_ids.to_vec(),
        })
        .map_err(|error| {
            EngineError::Protocol(format!("failed to encode create_crate request: {error}"))
        })?;
        self.request_payload(CREATE_CRATE_METHOD, params)
    }

    pub fn rename_crate(&mut self, crate_id: usize, name: &str) -> Result<Crate, EngineError> {
        let params = serde_json::to_value(RenameCrateRequest {
            crate_id,
            name: name.to_string(),
        })
        .map_err(|error| {
            EngineError::Protocol(format!("failed to encode rename_crate request: {error}"))
        })?;
        self.request_payload(RENAME_CRATE_METHOD, params)
    }

    pub fn delete_crate(&mut self, crate_id: usize) -> Result<(), EngineError> {
        let params = serde_json::to_value(DeleteCrateRequest { crate_id }).map_err(|error| {
            EngineError::Protocol(format!("failed to encode delete_crate request: {error}"))
        })?;
        let _: Value = self.request_payload(DELETE_CRATE_METHOD, params)?;
        Ok(())
    }

    pub fn add_to_crate(
        &mut self,
        crate_id: usize,
        track_ids: &[usize],
    ) -> Result<Crate, EngineError> {
        let params = serde_json::to_value(CrateTracksRequest {
            crate_id,
            track_ids: track_ids.to_vec(),
        })
        .map_err(|error| {
            EngineError::Protocol(format!("failed to encode add_to_crate request: {error}"))
        })?;
        self.request_payload(ADD_TO_CRATE_METHOD, params)
    }

    pub fn remove_from_crate(
        &mut self,
        crate_id: usize,
        track_ids: &[usize],
    ) -> Result<Crate, EngineError> {
        let params = serde_json::to_value(CrateTracksRequest {
            crate_id,
            track_ids: track_ids.to_vec(),
        })
        .map_err(|error| {
            EngineError::Protocol(format!(
                "failed to encode remove_from_crate request: {error}"
            ))
        })?;
        self.request_payload(REMOVE_FROM_CRATE_METHOD, params)
    }

    pub fn reanalyse(&mut self, track_ids: &[usize]) -> Result<AnalysisRun, EngineError> {
        let params = serde_json::to_value(ReanalyseRequest {
            track_ids: track_ids.to_vec(),
        })
        .map_err(|error| {
            EngineError::Protocol(format!("failed to encode reanalyse request: {error}"))
        })?;
        self.analyse_run(REANALYSE_METHOD, params)
    }

    pub fn analyse(&mut self, track_ids: &[usize]) -> Result<AnalysisRun, EngineError> {
        let params = serde_json::to_value(AnalyseRequest {
            track_ids: track_ids.to_vec(),
        })
        .map_err(|error| {
            EngineError::Protocol(format!("failed to encode analyse request: {error}"))
        })?;
        self.analyse_run(ANALYSE_METHOD, params)
    }

    fn analyse_run(&mut self, method: &str, params: Value) -> Result<AnalysisRun, EngineError> {
        let response: AnalyseResponse = self.request_payload(method, params)?;
        let queued = response.queued;
        let mut events = Vec::new();
        let mut done = BTreeSet::new();
        while let Some(event) = self.events.pop_front() {
            if let Some(parsed) = AnalysisEvent::parse(&event).map_err(|error| {
                EngineError::Protocol(format!("malformed analysis event: {error}"))
            })? {
                if parsed.is_terminal() {
                    done.insert(parsed.track_id());
                }
                events.push(parsed);
            }
        }
        while !queued.iter().all(|track_id| done.contains(track_id)) {
            match self.messages.recv_timeout(REQUEST_TIMEOUT) {
                Ok(Ok(Incoming { message, line })) => match message {
                    Message::Event(event) => {
                        if let Some(parsed) = AnalysisEvent::parse(&event).map_err(|error| {
                            EngineError::Protocol(format!("malformed analysis event: {error}"))
                        })? {
                            if parsed.is_terminal() {
                                done.insert(parsed.track_id());
                            }
                            events.push(parsed);
                        }
                    }
                    Message::Response(response) => {
                        return Err(EngineError::Protocol(format!(
                            "unexpected response id {} while waiting for analysis events: offending line {line:?}",
                            response.id
                        )));
                    }
                    _ => {
                        return Err(EngineError::Protocol(format!(
                            "unexpected message while waiting for analysis events: offending line {line:?}"
                        )));
                    }
                },
                Ok(Err(error)) => return Err(error),
                Err(RecvTimeoutError::Timeout) => {
                    return Err(EngineError::Protocol(
                        "timed out waiting for analysis events".into(),
                    ));
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(EngineError::Protocol(
                        "engine closed the link before analysis finished".into(),
                    ));
                }
            }
        }
        Ok(AnalysisRun { events })
    }

    fn request_payload<T: DeserializeOwned>(
        &mut self,
        method: &str,
        params: Value,
    ) -> Result<T, EngineError> {
        let payload = self.request(method, params)?;
        serde_json::from_value(payload)
            .map_err(|error| EngineError::Protocol(format!("malformed {method} response: {error}")))
    }

    fn request(&mut self, method: &str, params: Value) -> Result<Value, EngineError> {
        let id = self.next_request_id;
        self.next_request_id += 1;
        send_request(&mut self.writer, id, method, params)?;
        wait_response(&self.messages, &mut self.events, id, method, "engine")
    }

    pub fn close(self) {
        let Self {
            child,
            writer,
            events,
            reader_thread,
            ..
        } = self;
        close_child(child, writer, events, reader_thread);
    }
}

fn no_params() -> Value {
    serde_json::json!({})
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use autodj_protocol::{Handshake, Message, PROTOCOL_VERSION};

    use super::*;

    fn peer_handshake(version: u32) -> String {
        let mut handshake = Handshake::local("autodj-engine-sidecar", "0.1.0");
        handshake.protocol_version = version;
        Message::Handshake(handshake).to_json_line()
    }

    #[test]
    fn receive_handshake_accepts_compatible_peer() {
        let mut input = Cursor::new(peer_handshake(PROTOCOL_VERSION));
        let mut output = Vec::new();
        let handshake = receive_handshake(&mut input, &mut output, "test-client", "engine")
            .expect("handshake succeeds");
        assert_eq!(handshake.protocol_version, PROTOCOL_VERSION);
        assert_eq!(handshake.sender.name, "autodj-engine-sidecar");

        let sent = String::from_utf8(output).expect("utf8 handshake");
        match Message::from_json_line(&sent).expect("sent handshake is protocol JSON") {
            Message::Handshake(sent) => {
                assert_eq!(sent.protocol_version, PROTOCOL_VERSION);
                assert_eq!(sent.sender.name, "test-client");
                assert_eq!(sent.sender.version, env!("CARGO_PKG_VERSION"));
            }
            other => panic!("expected client handshake, got {other:?}"),
        }
    }

    #[test]
    fn receive_handshake_rejects_version_mismatch() {
        let mut input = Cursor::new(peer_handshake(PROTOCOL_VERSION + 1));
        let mut output = Vec::new();
        let error = receive_handshake(&mut input, &mut output, "test-client", "engine")
            .expect_err("version mismatch must fail");
        let text = error.to_string();
        assert!(text.contains("protocol version mismatch"), "error: {text}");
        assert!(
            text.contains(&(PROTOCOL_VERSION + 1).to_string()),
            "error: {text}"
        );
        assert!(
            text.contains(&PROTOCOL_VERSION.to_string()),
            "error: {text}"
        );
    }

    #[test]
    fn receive_handshake_rejects_malformed_line() {
        let mut input = Cursor::new("{not json\n");
        let mut output = Vec::new();
        let error = receive_handshake(&mut input, &mut output, "test-client", "engine")
            .expect_err("malformed handshake must fail");
        let text = error.to_string();
        assert!(text.contains("malformed"), "error: {text}");
        assert!(text.contains("{not json"), "error: {text}");
    }

    #[test]
    fn receive_handshake_rejects_unexpected_message() {
        let mut input = Cursor::new(Message::response_ok(1, Default::default()).to_json_line());
        let mut output = Vec::new();
        let error = receive_handshake(&mut input, &mut output, "test-client", "engine")
            .expect_err("unexpected message must fail");
        let text = error.to_string();
        assert!(text.contains("unexpected message"), "error: {text}");
    }

    #[test]
    fn receive_handshake_rejects_closed_peer() {
        let mut input = Cursor::new(Vec::new());
        let mut output = Vec::new();
        let error = receive_handshake(&mut input, &mut output, "test-client", "engine")
            .expect_err("closed peer must fail");
        assert!(error.to_string().contains("closed"));
    }
}
