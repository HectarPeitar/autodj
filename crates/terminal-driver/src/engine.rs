use std::collections::{BTreeSet, VecDeque};
use std::fmt;
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use autodj_protocol::{
    ANALYSE_METHOD, ARM_METHOD, AnalyseRequest, AnalyseResponse, ArmRequest, ArmResponse, Event,
    Handshake, IMPORT_METHOD, ImportRequest, ImportResponse, MIX_PLAN_METHOD, Message, MixPlan,
    MixPlanRequest, MixPlanResponse, NEXT_METHOD, PAUSE_METHOD, PLAY_METHOD, PRELOAD_METHOD,
    PlayRequest, PlayResponse, PlaybackStateEvent, PreloadResponse, RESUME_METHOD, RequestId,
    SEEK_METHOD, STOP_METHOD, SeekRequest, SeekResponse,
};
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::analysis::{AnalysisEvent, AnalysisRun};

pub const ENGINE_BINARY_NAME: &str = "autodj-engine-sidecar";
const SENDER_NAME: &str = "autodj-terminal-driver";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

type EngineMessages = Receiver<Result<Message, EngineError>>;

#[derive(Debug)]
pub enum EngineError {
    Io { context: String, source: io::Error },
    Protocol(String),
    Remote { code: String, message: String },
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { context, source } => write!(f, "{context}: {source}"),
            Self::Protocol(message) => f.write_str(message),
            Self::Remote { code, message } => write!(f, "engine error {code}: {message}"),
        }
    }
}

impl std::error::Error for EngineError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Protocol(_) | Self::Remote { .. } => None,
        }
    }
}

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
        let mut child = Command::new(engine_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|source| {
                io_error(
                    format!("failed to spawn engine at {}", engine_path.display()),
                    source,
                )
            })?;
        let stdin = child.stdin.take().expect("piped engine stdin");
        let stdout = child.stdout.take().expect("piped engine stdout");
        let mut writer = BufWriter::new(stdin);
        let mut reader = BufReader::new(stdout);
        let peer = match receive_handshake(&mut reader, &mut writer, SENDER_NAME) {
            Ok(peer) => peer,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        };
        let (messages, reader_thread) = match spawn_reader(reader) {
            Ok(spawned) => spawned,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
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

    pub fn next_track(&mut self) -> Result<PlaybackStateEvent, EngineError> {
        self.request_payload(NEXT_METHOD, no_params())
    }

    pub fn stop(&mut self) -> Result<PlaybackStateEvent, EngineError> {
        self.request_payload(STOP_METHOD, no_params())
    }

    /// Returns the next Engine event, waiting up to `timeout`.
    pub fn next_event(&mut self, timeout: Duration) -> Result<Option<Event>, EngineError> {
        if let Some(event) = self.events.pop_front() {
            return Ok(Some(event));
        }
        match self.messages.recv_timeout(timeout) {
            Ok(Ok(Message::Event(event))) => Ok(Some(event)),
            Ok(Ok(Message::Response(response))) => Err(EngineError::Protocol(format!(
                "unexpected response id {} while waiting for an event",
                response.id
            ))),
            Ok(Ok(other)) => Err(EngineError::Protocol(format!(
                "unexpected message while waiting for an event: {other:?}"
            ))),
            Ok(Err(error)) => Err(error),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => {
                Err(EngineError::Protocol("engine closed the link".into()))
            }
        }
    }

    pub fn analyse(&mut self, track_ids: &[usize]) -> Result<AnalysisRun, EngineError> {
        let params = serde_json::to_value(AnalyseRequest {
            track_ids: track_ids.to_vec(),
        })
        .map_err(|error| {
            EngineError::Protocol(format!("failed to encode analyse request: {error}"))
        })?;
        let response: AnalyseResponse = self.request_payload(ANALYSE_METHOD, params)?;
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
                Ok(Ok(Message::Event(event))) => {
                    if let Some(parsed) = AnalysisEvent::parse(&event).map_err(|error| {
                        EngineError::Protocol(format!("malformed analysis event: {error}"))
                    })? {
                        if parsed.is_terminal() {
                            done.insert(parsed.track_id());
                        }
                        events.push(parsed);
                    }
                }
                Ok(Ok(Message::Response(response))) => {
                    return Err(EngineError::Protocol(format!(
                        "unexpected response id {} while waiting for analysis events",
                        response.id
                    )));
                }
                Ok(Ok(other)) => {
                    return Err(EngineError::Protocol(format!(
                        "unexpected message while waiting for analysis events: {other:?}"
                    )));
                }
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
        Ok(AnalysisRun { queued, events })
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
        Message::request(id, method, params)
            .write_to(&mut self.writer)
            .map_err(|source| io_error("failed to write request", source))?;
        loop {
            match self.messages.recv_timeout(REQUEST_TIMEOUT) {
                Ok(Ok(Message::Response(response))) if response.id == id => {
                    if let Some(error) = response.error {
                        return Err(EngineError::Remote {
                            code: error.code,
                            message: error.message,
                        });
                    }
                    return Ok(response.ok.unwrap_or(Value::Null));
                }
                Ok(Ok(Message::Response(response))) => {
                    return Err(EngineError::Protocol(format!(
                        "response id mismatch: expected {id}, got {}",
                        response.id
                    )));
                }
                Ok(Ok(Message::Event(event))) => self.events.push_back(event),
                Ok(Ok(other)) => {
                    return Err(EngineError::Protocol(format!(
                        "unexpected message while waiting for response: {other:?}"
                    )));
                }
                Ok(Err(error)) => return Err(error),
                Err(RecvTimeoutError::Timeout) => {
                    return Err(EngineError::Protocol(format!(
                        "timed out waiting for {method} response"
                    )));
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(EngineError::Protocol(
                        "engine closed the link before sending a response".into(),
                    ));
                }
            }
        }
    }

    pub fn close(mut self) {
        let _ = self.writer.flush();
        drop(self.writer);
        self.events.clear();
        let _ = self.child.wait();
        if let Some(thread) = self.reader_thread.take() {
            let _ = thread.join();
        }
    }
}

fn no_params() -> Value {
    serde_json::json!({})
}

fn spawn_reader(
    mut reader: BufReader<std::process::ChildStdout>,
) -> Result<(EngineMessages, JoinHandle<()>), EngineError> {
    let (tx, rx) = mpsc::channel();
    let thread = thread::Builder::new()
        .name("engine-reader".into())
        .spawn(move || {
            loop {
                let mut line = String::new();
                match reader.read_line(&mut line) {
                    Ok(0) => break,
                    Ok(_) => {
                        let message = Message::from_json_line(&line).map_err(|error| {
                            EngineError::Protocol(format!(
                                "malformed message from engine: {error}: offending line {:?}",
                                trim_line(&line)
                            ))
                        });
                        if tx.send(message).is_err() {
                            break;
                        }
                    }
                    Err(source) => {
                        let _ = tx.send(Err(io_error("failed to read engine output", source)));
                        break;
                    }
                }
            }
        })
        .map_err(|source| io_error("failed to start engine reader thread", source))?;
    Ok((rx, thread))
}

fn receive_handshake(
    reader: &mut impl BufRead,
    writer: &mut impl Write,
    sender_name: &str,
) -> Result<Handshake, EngineError> {
    Message::handshake(sender_name, env!("CARGO_PKG_VERSION"))
        .write_to(writer)
        .map_err(|source| io_error("failed to write client handshake", source))?;

    let line = read_line(reader, "failed to read engine handshake")?;
    let message = Message::from_json_line(&line).map_err(|error| {
        EngineError::Protocol(format!(
            "malformed message from engine: {error}: offending line {:?}",
            trim_line(&line)
        ))
    })?;
    let handshake = match message {
        Message::Handshake(handshake) => handshake,
        _ => {
            return Err(EngineError::Protocol(format!(
                "unexpected message before handshake: offending line {:?}",
                trim_line(&line)
            )));
        }
    };
    handshake
        .check_compatible()
        .map_err(EngineError::Protocol)?;
    Ok(handshake)
}

fn read_line(reader: &mut impl BufRead, context: &str) -> Result<String, EngineError> {
    let mut line = String::new();
    let read = reader
        .read_line(&mut line)
        .map_err(|source| io_error(context, source))?;
    if read == 0 {
        return Err(EngineError::Protocol(
            "engine closed the link before sending a message".into(),
        ));
    }
    Ok(line)
}

fn trim_line(line: &str) -> &str {
    line.trim_end_matches(['\r', '\n'])
}

fn io_error(context: impl Into<String>, source: io::Error) -> EngineError {
    EngineError::Io {
        context: context.into(),
        source,
    }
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
        let handshake =
            receive_handshake(&mut input, &mut output, "test-client").expect("handshake succeeds");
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
        let error = receive_handshake(&mut input, &mut output, "test-client")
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
        let error = receive_handshake(&mut input, &mut output, "test-client")
            .expect_err("malformed handshake must fail");
        let text = error.to_string();
        assert!(text.contains("malformed"), "error: {text}");
        assert!(text.contains("{not json"), "error: {text}");
    }

    #[test]
    fn receive_handshake_rejects_unexpected_message() {
        let mut input = Cursor::new(Message::response_ok(1, Default::default()).to_json_line());
        let mut output = Vec::new();
        let error = receive_handshake(&mut input, &mut output, "test-client")
            .expect_err("unexpected message must fail");
        let text = error.to_string();
        assert!(text.contains("unexpected message"), "error: {text}");
    }

    #[test]
    fn receive_handshake_rejects_closed_peer() {
        let mut input = Cursor::new(Vec::new());
        let mut output = Vec::new();
        let error = receive_handshake(&mut input, &mut output, "test-client")
            .expect_err("closed peer must fail");
        assert!(error.to_string().contains("closed"));
    }
}
