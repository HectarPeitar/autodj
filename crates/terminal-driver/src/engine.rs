use std::collections::BTreeSet;
use std::fmt;
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use autodj_protocol::{
    ANALYSE_METHOD, AnalyseRequest, AnalyseResponse, Handshake, IMPORT_METHOD, ImportRequest,
    ImportResponse, Message, RequestId,
};
use serde_json::Value;

use crate::analysis::{AnalysisEvent, AnalysisRun};

pub const ENGINE_BINARY_NAME: &str = "autodj-engine-sidecar";
const SENDER_NAME: &str = "autodj-terminal-driver";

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
    reader: BufReader<ChildStdout>,
    peer: Handshake,
    next_request_id: RequestId,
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
        match receive_handshake(&mut reader, &mut writer, SENDER_NAME) {
            Ok(peer) => Ok(Self {
                child,
                writer,
                reader,
                peer,
                next_request_id: 1,
            }),
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                Err(error)
            }
        }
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
        let payload = self.request(IMPORT_METHOD, params)?;
        serde_json::from_value(payload)
            .map_err(|error| EngineError::Protocol(format!("malformed import response: {error}")))
    }

    pub fn analyse(&mut self, track_ids: &[usize]) -> Result<AnalysisRun, EngineError> {
        let params = serde_json::to_value(AnalyseRequest {
            track_ids: track_ids.to_vec(),
        })
        .map_err(|error| {
            EngineError::Protocol(format!("failed to encode analyse request: {error}"))
        })?;
        let id = self.next_request_id;
        self.next_request_id += 1;
        Message::request(id, ANALYSE_METHOD, params)
            .write_to(&mut self.writer)
            .map_err(|source| io_error("failed to write request", source))?;
        let mut events = Vec::new();
        let mut done = BTreeSet::new();
        let mut queued: Option<Vec<usize>> = None;
        loop {
            let line = read_line(&mut self.reader, "failed to read engine response")?;
            let message = Message::from_json_line(&line).map_err(|error| {
                EngineError::Protocol(format!(
                    "malformed message from engine: {error}: offending line {:?}",
                    trim_line(&line)
                ))
            })?;
            match message {
                Message::Response(response) if response.id == id => {
                    if let Some(error) = response.error {
                        return Err(EngineError::Remote {
                            code: error.code,
                            message: error.message,
                        });
                    }
                    let payload: AnalyseResponse = serde_json::from_value(
                        response.ok.unwrap_or(Value::Null),
                    )
                    .map_err(|error| {
                        EngineError::Protocol(format!("malformed analyse response: {error}"))
                    })?;
                    queued = Some(payload.queued);
                }
                Message::Response(response) => {
                    return Err(EngineError::Protocol(format!(
                        "response id mismatch: expected {id}, got {}",
                        response.id
                    )));
                }
                Message::Event(event) => {
                    let parsed = AnalysisEvent::parse(&event).map_err(|error| {
                        EngineError::Protocol(format!("malformed analysis event: {error}"))
                    })?;
                    if let Some(parsed) = parsed {
                        if parsed.is_terminal() {
                            done.insert(parsed.track_id());
                        }
                        events.push(parsed);
                    }
                }
                other => {
                    return Err(EngineError::Protocol(format!(
                        "unexpected message while waiting for analysis: {other:?}"
                    )));
                }
            }
            if let Some(queued) = &queued
                && queued.iter().all(|track_id| done.contains(track_id))
            {
                return Ok(AnalysisRun {
                    queued: queued.clone(),
                    events,
                });
            }
        }
    }

    fn request(&mut self, method: &str, params: Value) -> Result<Value, EngineError> {
        let id = self.next_request_id;
        self.next_request_id += 1;
        Message::request(id, method, params)
            .write_to(&mut self.writer)
            .map_err(|source| io_error("failed to write request", source))?;
        loop {
            let line = read_line(&mut self.reader, "failed to read engine response")?;
            let message = Message::from_json_line(&line).map_err(|error| {
                EngineError::Protocol(format!(
                    "malformed message from engine: {error}: offending line {:?}",
                    trim_line(&line)
                ))
            })?;
            match message {
                Message::Response(response) if response.id == id => {
                    if let Some(error) = response.error {
                        return Err(EngineError::Remote {
                            code: error.code,
                            message: error.message,
                        });
                    }
                    return Ok(response.ok.unwrap_or(Value::Null));
                }
                Message::Response(response) => {
                    return Err(EngineError::Protocol(format!(
                        "response id mismatch: expected {id}, got {}",
                        response.id
                    )));
                }
                Message::Event(_) => continue,
                other => {
                    return Err(EngineError::Protocol(format!(
                        "unexpected message while waiting for response: {other:?}"
                    )));
                }
            }
        }
    }

    pub fn close(mut self) {
        let _ = self.writer.flush();
        drop(self.writer);
        drop(self.reader);
        let _ = self.child.wait();
    }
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
