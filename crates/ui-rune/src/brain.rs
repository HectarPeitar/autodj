//! Spawns the sibling Blood Brain and reads its JSON-lines event stream.

use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use autodj_protocol::{
    LIBRARY_SNAPSHOT_EVENT, LibrarySnapshot, Message, RequestId, ResponseError,
    SESSION_LIVE_EVENT, SESSION_SNAPSHOT_EVENT, SessionLiveEvent, SessionSnapshot,
};

pub const BRAIN_BINARY_NAME: &str = "autodj-brain";
pub const UI_SENDER_NAME: &str = "autodj-ui-rune";

#[derive(Debug)]
pub enum BrainEvent {
    Connected { version: String },
    Snapshot(SessionSnapshot),
    Live(SessionLiveEvent),
    LibrarySnapshot(LibrarySnapshot),
    Response {
        id: RequestId,
        result: Result<serde_json::Value, ResponseError>,
    },
    Failed {
        code: &'static str,
        message: String,
    },
}

pub type EventSink = Box<dyn Fn(BrainEvent) + Send + 'static>;

/// A spawned Brain process with its stdin writer and stdout reader thread.
pub struct BrainLink {
    child: Option<Child>,
    stdin: Option<BufWriter<ChildStdin>>,
    reader: Option<JoinHandle<()>>,
    shutting_down: Arc<AtomicBool>,
}

impl BrainLink {
    /// Spawns the Brain next to the current executable (or `AUTODJ_BRAIN_PATH`).
    pub fn spawn(sink: EventSink) -> Result<Self, String> {
        let path = brain_executable()?;
        Self::spawn_at(path, sink)
    }

    pub fn spawn_at(path: impl AsRef<Path>, sink: EventSink) -> Result<Self, String> {
        let path = path.as_ref();
        let mut child = spawn_child(path)
            .map_err(|error| format!("failed to spawn Brain at {}: {error}", path.display()))?;
        let stdin = child.stdin.take().expect("piped Brain stdin");
        let stdout = child.stdout.take().expect("piped Brain stdout");
        let mut writer = BufWriter::new(stdin);
        if let Err(error) =
            Message::handshake(UI_SENDER_NAME, env!("CARGO_PKG_VERSION")).write_to(&mut writer)
        {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("failed to write the UI handshake: {error}"));
        }
        let shutting_down = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&shutting_down);
        let thread = match thread::Builder::new()
            .name("brain-reader".into())
            .spawn(move || read_brain(stdout, sink, flag))
        {
            Ok(thread) => thread,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("failed to start the Brain reader thread: {error}"));
            }
        };
        Ok(Self {
            child: Some(child),
            stdin: Some(writer),
            reader: Some(thread),
            shutting_down,
        })
    }

    /// Writes one UI intent request to the Brain.
    pub fn send_request(
        &mut self,
        id: u64,
        method: &str,
        params: serde_json::Value,
    ) -> Result<(), String> {
        let Some(writer) = self.stdin.as_mut() else {
            return Err("the Brain link is closed".into());
        };
        Message::request(id, method, params)
            .write_to(writer)
            .and_then(|()| writer.flush())
            .map_err(|error| format!("failed to write to the Brain: {error}"))
    }

    /// Closes the Brain link and reaps the child, killing it if it does not exit promptly.
    pub fn shutdown(&mut self) {
        self.shutting_down.store(true, Ordering::SeqCst);
        if let Some(mut stdin) = self.stdin.take() {
            let _ = stdin.flush();
        }
        if let Some(mut child) = self.child.take() {
            let deadline = Instant::now() + Duration::from_secs(1);
            let mut exited = false;
            loop {
                match child.try_wait() {
                    Ok(Some(_)) => {
                        exited = true;
                        break;
                    }
                    Ok(None) => {}
                    Err(_) => break,
                }
                if Instant::now() >= deadline {
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
            if !exited {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
        if let Some(thread) = self.reader.take() {
            let _ = thread.join();
        }
    }

    /// Reaps the link off the UI thread after a link or protocol failure.
    pub fn shutdown_in_background(mut self) {
        let _ = thread::Builder::new()
            .name("brain-reaper".into())
            .spawn(move || self.shutdown());
    }
}

impl Drop for BrainLink {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn spawn_child(path: &Path) -> std::io::Result<Child> {
    let command = || {
        let mut command = Command::new(path);
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        command
    };
    #[cfg(test)]
    {
        let mut attempts = 0;
        loop {
            match command().spawn() {
                Ok(child) => return Ok(child),
                // A test process can fork while another thread still holds a freshly written helper
                // script open, briefly yielding ETXTBSY.
                Err(error) if is_executable_busy(&error) && attempts < 20 => {
                    attempts += 1;
                    thread::sleep(Duration::from_millis(10));
                }
                Err(error) => return Err(error),
            }
        }
    }
    #[cfg(not(test))]
    {
        command().spawn()
    }
}

#[cfg(test)]
fn is_executable_busy(error: &std::io::Error) -> bool {
    cfg!(unix) && error.raw_os_error() == Some(26)
}

fn brain_executable() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os("AUTODJ_BRAIN_PATH").filter(|value| !value.is_empty()) {
        return Ok(PathBuf::from(path));
    }
    let executable = std::env::current_exe()
        .map_err(|error| format!("failed to locate the UI executable: {error}"))?;
    let directory = executable.parent().ok_or_else(|| {
        format!(
            "UI executable has no parent directory: {}",
            executable.display()
        )
    })?;
    Ok(directory.join(format!(
        "{BRAIN_BINARY_NAME}{}",
        std::env::consts::EXE_SUFFIX
    )))
}

fn read_brain(stdout: std::process::ChildStdout, sink: EventSink, shutting_down: Arc<AtomicBool>) {
    let mut reader = BufReader::new(stdout);
    let mut handshake_pending = true;
    let mut failure: Option<(&'static str, String)> = None;

    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => {
                if !shutting_down.load(Ordering::SeqCst) {
                    let message = if handshake_pending {
                        "The Brain closed the link before completing the handshake.".to_string()
                    } else {
                        "The link to the Brain closed unexpectedly.".to_string()
                    };
                    failure = Some(("link_error", message));
                }
                break;
            }
            Ok(_) => {
                let trimmed = line.trim_end_matches(['\r', '\n']);
                let message = match Message::from_json_line(&line) {
                    Ok(message) => message,
                    Err(error) => {
                        failure = Some((
                            "protocol_error",
                            format!("Malformed message from the Brain: {error} (line {trimmed:?})"),
                        ));
                        break;
                    }
                };
                if handshake_pending {
                    match message {
                        Message::Handshake(handshake) => {
                            if let Err(message) = handshake.check_compatible() {
                                failure = Some(("protocol_error", message));
                                break;
                            }
                            handshake_pending = false;
                            sink(BrainEvent::Connected {
                                version: handshake.sender.version,
                            });
                        }
                        _ => {
                            failure = Some((
                                "protocol_error",
                                format!(
                                    "Unexpected message before handshake from the Brain: {trimmed:?}"
                                ),
                            ));
                            break;
                        }
                    }
                    continue;
                }
                match message {
                    Message::Event(event) if event.event == SESSION_SNAPSHOT_EVENT => {
                        match serde_json::from_value::<SessionSnapshot>(event.data) {
                            Ok(snapshot) => sink(BrainEvent::Snapshot(snapshot)),
                            Err(error) => {
                                failure = Some((
                                    "protocol_error",
                                    format!("Invalid Session snapshot from the Brain: {error}"),
                                ));
                                break;
                            }
                        }
                    }
                    Message::Event(event) if event.event == SESSION_LIVE_EVENT => {
                        match serde_json::from_value::<SessionLiveEvent>(event.data) {
                            Ok(live) => sink(BrainEvent::Live(live)),
                            Err(error) => {
                                failure = Some((
                                    "protocol_error",
                                    format!("Invalid session live event from the Brain: {error}"),
                                ));
                                break;
                            }
                        }
                    }
                    Message::Event(event) if event.event == LIBRARY_SNAPSHOT_EVENT => {
                        match serde_json::from_value::<LibrarySnapshot>(event.data) {
                            Ok(snapshot) => sink(BrainEvent::LibrarySnapshot(snapshot)),
                            Err(error) => {
                                failure = Some((
                                    "protocol_error",
                                    format!("Invalid Library snapshot from the Brain: {error}"),
                                ));
                                break;
                            }
                        }
                    }
                    Message::Event(event) => {
                        failure = Some((
                            "protocol_error",
                            format!("Unexpected event {:?} from the Brain", event.event),
                        ));
                        break;
                    }
                    Message::Response(response) => match (response.ok, response.error) {
                        (Some(ok), None) => sink(BrainEvent::Response {
                            id: response.id,
                            result: Ok(ok),
                        }),
                        (_, Some(error)) => sink(BrainEvent::Response {
                            id: response.id,
                            result: Err(error),
                        }),
                        _ => {
                            failure = Some((
                                "protocol_error",
                                format!("Response carries neither ok nor error: {trimmed:?}"),
                            ));
                            break;
                        }
                    },
                    _ => {
                        failure = Some((
                            "protocol_error",
                            format!(
                                "Unexpected message after handshake from the Brain: {trimmed:?}"
                            ),
                        ));
                        break;
                    }
                }
            }
            Err(error) => {
                if !shutting_down.load(Ordering::SeqCst) {
                    failure = Some((
                        "link_error",
                        format!("Failed to read from the Brain: {error}"),
                    ));
                }
                break;
            }
        }
    }

    if let Some((code, message)) = failure
        && !shutting_down.load(Ordering::SeqCst)
    {
        sink(BrainEvent::Failed { code, message });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::mpsc::{self, Receiver};
    use std::time::Instant;

    fn temp_dir(name: &str) -> PathBuf {
        let unique = format!(
            "autodj-ui-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock after epoch")
                .as_nanos()
        );
        let dir = std::env::temp_dir().join(unique);
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[cfg(unix)]
    fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write fake Brain");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod fake Brain");
        path
    }

    fn collect(rx: &Receiver<BrainEvent>) -> Vec<BrainEvent> {
        let mut events = Vec::new();
        while let Ok(event) = rx.recv_timeout(Duration::from_secs(2)) {
            events.push(event);
        }
        events
    }

    #[cfg(unix)]
    const SNAPSHOT: &str = r#"{"type":"event","event":"session_snapshot","data":{"pool":[],"queue":[],"pins":[],"queue_ordered":false,"track_features":[],"current_track_id":null,"next_track_id":null,"playback_state":"stopped","order_mode":"energy_aware","planned_length_seconds":null,"pass_number":0,"fresh_pass_active":false,"preload_lock":{"active":false,"track_id":null},"transition":null,"import_progress":null,"analysis_progress":[],"warnings":[],"errors":[]}}"#;

    #[cfg(unix)]
    #[test]
    fn spawns_sibling_protocol_and_shuts_down_cleanly() {
        let dir = temp_dir("flow");
        let handshake_file = dir.join("client_handshake");
        let exited_file = dir.join("exited");
        let brain = script(
            &dir,
            "brain",
            &format!(
                "printf '%s\\n' '{{\"type\":\"handshake\",\"protocol_version\":1,\"sender\":{{\"name\":\"autodj-brain\",\"version\":\"0.1.0\"}}}}'\n\
                 IFS= read -r line\n\
                 printf '%s\\n' \"$line\" > '{}'\n\
                 printf '%s\\n' '{}'\n\
                 IFS= read -r line\n\
                 printf 'exited\\n' > '{}'",
                handshake_file.display(),
                SNAPSHOT,
                exited_file.display()
            ),
        );
        let (tx, rx) = mpsc::channel();
        let mut link = BrainLink::spawn_at(
            &brain,
            Box::new(move |event| {
                let _ = tx.send(event);
            }),
        )
        .expect("spawn fake Brain");

        let events = {
            let mut got = Vec::new();
            while got.len() < 2 {
                got.push(
                    rx.recv_timeout(Duration::from_secs(2))
                        .expect("brain event"),
                );
            }
            got
        };
        assert!(matches!(events[0], BrainEvent::Connected { .. }));
        match &events[1] {
            BrainEvent::Snapshot(snapshot) => assert!(snapshot.pool.is_empty()),
            other => panic!("expected snapshot, got {other:?}"),
        }
        let handshake = fs::read_to_string(&handshake_file).expect("client handshake file");
        assert!(
            handshake.contains(UI_SENDER_NAME),
            "handshake: {handshake:?}"
        );
        let message = Message::from_json_line(&handshake).expect("valid handshake line");
        assert!(matches!(message, Message::Handshake(_)));

        link.shutdown();
        assert!(
            exited_file.exists(),
            "fake Brain should exit after stdin closes"
        );
        assert!(collect(&rx).is_empty(), "clean shutdown emits no failure");
    }

    #[cfg(unix)]
    #[test]
    fn malformed_message_reports_protocol_error_and_kills_child() {
        let dir = temp_dir("malformed");
        let pid_file = dir.join("pid");
        let brain = script(
            &dir,
            "brain",
            &format!(
                "echo $$ > '{}'\n\
                 printf '%s\\n' '{{\"type\":\"handshake\",\"protocol_version\":1,\"sender\":{{\"name\":\"autodj-brain\",\"version\":\"0.1.0\"}}}}'\n\
                 IFS= read -r line\n\
                 printf 'not-json\\n'\n\
                 sleep 30",
                pid_file.display()
            ),
        );
        let (tx, rx) = mpsc::channel();
        let mut link = BrainLink::spawn_at(
            &brain,
            Box::new(move |event| {
                let _ = tx.send(event);
            }),
        )
        .expect("spawn fake Brain");
        let events = collect(&rx);
        assert!(
            events.iter().any(|event| matches!(
                event,
                BrainEvent::Failed { code: "protocol_error", message } if message.contains("Malformed")
            )),
            "events: {events:?}"
        );
        let pid: i32 = fs::read_to_string(&pid_file)
            .expect("pid")
            .trim()
            .parse()
            .expect("numeric pid");
        link.shutdown();
        assert!(
            wait_pid_gone(pid),
            "fake Brain should be reaped after shutdown"
        );
    }

    #[cfg(unix)]
    fn wait_pid_gone(pid: i32) -> bool {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let alive = Command::new("kill")
                .args(["-0", &pid.to_string()])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|status| status.success());
            if !alive {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    #[cfg(unix)]
    #[test]
    fn handshake_version_mismatch_is_a_protocol_error() {
        let dir = temp_dir("version");
        let brain = script(
            &dir,
            "brain",
            "printf '%s\\n' '{\"type\":\"handshake\",\"protocol_version\":99,\"sender\":{\"name\":\"autodj-brain\",\"version\":\"0.1.0\"}}'\n\
             IFS= read -r line\n\
             sleep 0.05",
        );
        let (tx, rx) = mpsc::channel();
        let mut link = BrainLink::spawn_at(
            &brain,
            Box::new(move |event| {
                let _ = tx.send(event);
            }),
        )
        .expect("spawn fake Brain");
        let events = collect(&rx);
        assert!(
            events.iter().any(|event| matches!(
                event,
                BrainEvent::Failed { code: "protocol_error", message } if message.contains("protocol version mismatch")
            )),
            "events: {events:?}"
        );
        link.shutdown();
    }

    #[cfg(unix)]
    #[test]
    fn unexpected_event_is_a_protocol_error() {
        let dir = temp_dir("unexpected");
        let brain = script(
            &dir,
            "brain",
            "printf '%s\\n' '{\"type\":\"handshake\",\"protocol_version\":1,\"sender\":{\"name\":\"autodj-brain\",\"version\":\"0.1.0\"}}'\n\
             IFS= read -r line\n\
             printf '%s\\n' '{\"type\":\"event\",\"event\":\"unexpected\",\"data\":{}}'\n\
             sleep 0.05",
        );
        let (tx, rx) = mpsc::channel();
        let mut link = BrainLink::spawn_at(
            &brain,
            Box::new(move |event| {
                let _ = tx.send(event);
            }),
        )
        .expect("spawn fake Brain");
        let events = collect(&rx);
        assert!(
            events.iter().any(|event| matches!(
                event,
                BrainEvent::Failed { code: "protocol_error", message } if message.contains("Unexpected event")
            )),
            "events: {events:?}"
        );
        link.shutdown();
    }

    #[cfg(unix)]
    #[test]
    fn close_after_snapshot_is_a_link_error() {
        let dir = temp_dir("closed");
        let brain = script(
            &dir,
            "brain",
            &format!(
                "printf '%s\\n' '{{\"type\":\"handshake\",\"protocol_version\":1,\"sender\":{{\"name\":\"autodj-brain\",\"version\":\"0.1.0\"}}}}'\n\
                 IFS= read -r line\n\
                 printf '%s\\n' '{}'",
                SNAPSHOT
            ),
        );
        let (tx, rx) = mpsc::channel();
        let mut link = BrainLink::spawn_at(
            &brain,
            Box::new(move |event| {
                let _ = tx.send(event);
            }),
        )
        .expect("spawn fake Brain");
        let events = collect(&rx);
        assert!(
            events
                .iter()
                .any(|event| matches!(event, BrainEvent::Snapshot(_)))
        );
        assert!(
            events.iter().any(|event| matches!(
                event,
                BrainEvent::Failed { code: "link_error", message } if message.contains("closed unexpectedly")
            )),
            "events: {events:?}"
        );
        link.shutdown();
    }

    #[test]
    fn missing_binary_is_reported_before_a_link_exists() {
        let missing = temp_dir("missing").join("does-not-exist");
        let result = BrainLink::spawn_at(missing, Box::new(|_| {}));
        let error = match result {
            Ok(_) => panic!("missing binary must fail to spawn"),
            Err(error) => error,
        };
        assert!(error.contains("failed to spawn Brain"), "error: {error}");
    }
}
