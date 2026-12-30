//! Terminal client for the UI↔Brain link: spawns the Blood Brain process.

use std::collections::VecDeque;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin};
use std::sync::mpsc::Receiver;
use std::thread::JoinHandle;
use std::time::Duration;

use autodj_protocol::{Event, Handshake, RequestId, STOP_METHOD};
use serde_json::{Value, json};

use crate::client::{
    ClientError, Incoming, close_child, io_error, next_client_event, receive_handshake,
    send_request, spawn_piped_child, spawn_reader, wait_response,
};

pub const BRAIN_BINARY_NAME: &str = "autodj-brain";
const SENDER_NAME: &str = "autodj-terminal-driver";

type BrainMessages = Receiver<Result<Incoming, ClientError>>;

pub struct BrainClient {
    child: Child,
    writer: BufWriter<ChildStdin>,
    messages: BrainMessages,
    reader_thread: Option<JoinHandle<()>>,
    peer: Handshake,
    next_request_id: RequestId,
    events: VecDeque<Event>,
}

impl BrainClient {
    pub fn connect_sibling() -> Result<Self, ClientError> {
        let current_executable = std::env::current_exe().map_err(|source| {
            io_error("failed to locate the terminal driver executable", source)
        })?;
        let directory = current_executable.parent().ok_or_else(|| {
            ClientError::Protocol(format!(
                "terminal driver executable has no parent directory: {}",
                current_executable.display()
            ))
        })?;
        let brain_path = std::env::var_os("AUTODJ_BRAIN_PATH")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                directory.join(format!(
                    "{BRAIN_BINARY_NAME}{}",
                    std::env::consts::EXE_SUFFIX
                ))
            });
        Self::connect(brain_path)
    }

    pub fn connect(brain_path: impl AsRef<Path>) -> Result<Self, ClientError> {
        let brain_path = brain_path.as_ref();
        let (mut child, stdin, mut reader) = spawn_piped_child(brain_path, "brain")?;
        let mut writer = BufWriter::new(stdin);
        let peer = match receive_handshake(&mut reader, &mut writer, SENDER_NAME, "brain") {
            Ok(peer) => peer,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        };
        let (messages, reader_thread) = match spawn_reader(reader, "brain") {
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

    pub fn request(&mut self, method: &str, params: Value) -> Result<Value, ClientError> {
        let id = self.next_request_id;
        self.next_request_id += 1;
        send_request(&mut self.writer, id, method, params)?;
        wait_response(&self.messages, &mut self.events, id, method, "brain")
    }

    pub fn stop(&mut self) -> Result<Value, ClientError> {
        self.request(STOP_METHOD, json!({}))
    }

    pub fn next_event(&mut self, timeout: Duration) -> Result<Option<Event>, ClientError> {
        next_client_event(&self.messages, &mut self.events, timeout, "brain")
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
