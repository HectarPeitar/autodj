//! Shared stdio JSON-lines client plumbing for the Engine and Brain links.

use std::collections::VecDeque;
use std::fmt;
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use autodj_protocol::{Event, Handshake, Message, RequestId};
use serde_json::Value;

pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug)]
pub enum ClientError {
    Io { context: String, source: io::Error },
    Protocol(String),
    Remote { code: String, message: String },
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { context, source } => write!(f, "{context}: {source}"),
            Self::Protocol(message) => f.write_str(message),
            Self::Remote { code, message } => write!(f, "remote error {code}: {message}"),
        }
    }
}

impl std::error::Error for ClientError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Protocol(_) | Self::Remote { .. } => None,
        }
    }
}

pub fn io_error(context: impl Into<String>, source: io::Error) -> ClientError {
    ClientError::Io {
        context: context.into(),
        source,
    }
}

pub struct Incoming {
    pub message: Message,
    pub line: String,
}

fn trim_line(line: &str) -> &str {
    line.trim_end_matches(['\r', '\n'])
}

pub fn spawn_piped_child(
    program: &Path,
    label: &str,
) -> Result<(Child, ChildStdin, BufReader<ChildStdout>), ClientError> {
    let mut child = Command::new(program)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|source| {
            io_error(
                format!("failed to spawn {label} at {}", program.display()),
                source,
            )
        })?;
    let stdin = child.stdin.take().expect("piped child stdin");
    let stdout = child.stdout.take().expect("piped child stdout");
    Ok((child, stdin, BufReader::new(stdout)))
}

pub fn spawn_reader(
    mut reader: BufReader<ChildStdout>,
    label: &'static str,
) -> Result<(Receiver<Result<Incoming, ClientError>>, JoinHandle<()>), ClientError> {
    let (tx, rx) = mpsc::channel();
    let thread = thread::Builder::new()
        .name(format!("{label}-reader"))
        .spawn(move || {
            loop {
                let mut line = String::new();
                match reader.read_line(&mut line) {
                    Ok(0) => break,
                    Ok(_) => {
                        let message = match Message::from_json_line(&line) {
                            Ok(message) => Ok(Incoming {
                                message,
                                line: trim_line(&line).to_string(),
                            }),
                            Err(error) => Err(ClientError::Protocol(format!(
                                "malformed message from {label}: {error}: offending line {:?}",
                                trim_line(&line)
                            ))),
                        };
                        if tx.send(message).is_err() {
                            break;
                        }
                    }
                    Err(source) => {
                        let _ = tx.send(Err(io_error(
                            format!("failed to read {label} output"),
                            source,
                        )));
                        break;
                    }
                }
            }
        })
        .map_err(|source| io_error(format!("failed to start {label} reader thread"), source))?;
    Ok((rx, thread))
}

pub fn receive_handshake(
    reader: &mut impl BufRead,
    writer: &mut impl Write,
    sender_name: &str,
    label: &'static str,
) -> Result<Handshake, ClientError> {
    Message::handshake(sender_name, env!("CARGO_PKG_VERSION"))
        .write_to(writer)
        .map_err(|source| io_error("failed to write client handshake", source))?;

    let line = read_line(reader, &format!("failed to read {label} handshake"), label)?;
    let message = Message::from_json_line(&line).map_err(|error| {
        ClientError::Protocol(format!(
            "malformed message from {label}: {error}: offending line {:?}",
            trim_line(&line)
        ))
    })?;
    let handshake = match message {
        Message::Handshake(handshake) => handshake,
        _ => {
            return Err(ClientError::Protocol(format!(
                "unexpected message before handshake: offending line {:?}",
                trim_line(&line)
            )));
        }
    };
    handshake
        .check_compatible()
        .map_err(ClientError::Protocol)?;
    Ok(handshake)
}

pub fn read_line(
    reader: &mut impl BufRead,
    context: &str,
    label: &str,
) -> Result<String, ClientError> {
    let mut line = String::new();
    let read = reader
        .read_line(&mut line)
        .map_err(|source| io_error(context, source))?;
    if read == 0 {
        return Err(ClientError::Protocol(format!(
            "{label} closed the link before sending a message"
        )));
    }
    Ok(line)
}

pub fn send_request(
    writer: &mut impl Write,
    id: RequestId,
    method: &str,
    params: Value,
) -> Result<(), ClientError> {
    Message::request(id, method, params)
        .write_to(writer)
        .map_err(|source| io_error("failed to write request", source))
}

pub fn wait_response(
    messages: &Receiver<Result<Incoming, ClientError>>,
    events: &mut VecDeque<Event>,
    id: RequestId,
    method: &str,
    label: &'static str,
) -> Result<Value, ClientError> {
    loop {
        match messages.recv_timeout(REQUEST_TIMEOUT) {
            Ok(Ok(Incoming { message, line })) => match message {
                Message::Response(response) if response.id == id => {
                    if let Some(error) = response.error {
                        return Err(ClientError::Remote {
                            code: error.code,
                            message: error.message,
                        });
                    }
                    return Ok(response.ok.unwrap_or(Value::Null));
                }
                Message::Response(response) => {
                    return Err(ClientError::Protocol(format!(
                        "response id mismatch: expected {id}, got {}: offending line {line:?}",
                        response.id
                    )));
                }
                Message::Event(event) => events.push_back(event),
                _ => {
                    return Err(ClientError::Protocol(format!(
                        "unexpected message while waiting for {method} response: offending line {line:?}"
                    )));
                }
            },
            Ok(Err(error)) => return Err(error),
            Err(RecvTimeoutError::Timeout) => {
                return Err(ClientError::Protocol(format!(
                    "timed out waiting for {method} response"
                )));
            }
            Err(RecvTimeoutError::Disconnected) => {
                return Err(ClientError::Protocol(format!(
                    "{label} closed the link before sending a response"
                )));
            }
        }
    }
}

pub fn next_client_event(
    messages: &Receiver<Result<Incoming, ClientError>>,
    events: &mut VecDeque<Event>,
    timeout: Duration,
    label: &'static str,
) -> Result<Option<Event>, ClientError> {
    if let Some(event) = events.pop_front() {
        return Ok(Some(event));
    }
    match messages.recv_timeout(timeout) {
        Ok(Ok(Incoming { message, line })) => match message {
            Message::Event(event) => Ok(Some(event)),
            Message::Response(response) => Err(ClientError::Protocol(format!(
                "unexpected response id {} while waiting for an event: offending line {line:?}",
                response.id
            ))),
            _ => Err(ClientError::Protocol(format!(
                "unexpected message while waiting for an event: offending line {line:?}"
            ))),
        },
        Ok(Err(error)) => Err(error),
        Err(RecvTimeoutError::Timeout) => Ok(None),
        Err(RecvTimeoutError::Disconnected) => {
            Err(ClientError::Protocol(format!("{label} closed the link")))
        }
    }
}

pub fn abort_child(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

pub fn close_child(
    mut child: Child,
    mut writer: BufWriter<ChildStdin>,
    events: VecDeque<Event>,
    reader_thread: Option<JoinHandle<()>>,
) {
    let _ = writer.flush();
    drop(writer);
    drop(events);
    let _ = child.wait();
    if let Some(thread) = reader_thread {
        let _ = thread.join();
    }
}
