use std::collections::VecDeque;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use autodj_protocol::{
    AUDIO_ERROR_EVENT, IMPORT_METHOD, ImportRequest, ImportResponse, Message, NEXT_METHOD,
    PAUSE_METHOD, PLAY_METHOD, PLAYBACK_POSITION_EVENT, PLAYBACK_STATE_EVENT, PRELOAD_METHOD,
    PlayRequest, PlayResponse, PlaybackPositionEvent, PlaybackStateEvent, PreloadResponse,
    RESUME_METHOD, Response, SEEK_METHOD, STOP_METHOD, SeekRequest, SeekResponse,
    TRACK_FINISHED_EVENT, TRANSITION_FINISHED_EVENT, TRANSITION_PROGRESS_EVENT,
    TransitionFinishedEvent, TransitionProgressEvent, TransportState,
};
use autodj_protocol::{ArmMode, ArmResponse};

const ENGINE_SENDER: &str = "autodj-engine-sidecar";

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "autodj-engine-playback-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn write_wav(path: &Path, seconds: f64) {
    let samples = vec![0i16; (44_100.0 * seconds) as usize];
    let data_len = (samples.len() * 2) as u32;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&44_100u32.to_le_bytes());
    bytes.extend_from_slice(&(44_100u32 * 2).to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    for sample in samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    fs::write(path, bytes).expect("write wav");
}

struct EngineProcess {
    child: Child,
    stdin: ChildStdin,
    messages: Receiver<Message>,
    events: VecDeque<Message>,
    stderr: Option<std::process::ChildStderr>,
}

struct EngineOutput {
    status: std::process::ExitStatus,
    stderr: String,
}

impl EngineProcess {
    fn spawn(root: &Path) -> Self {
        let library = root.join("library.sqlite");
        let home = root.join("home");
        fs::create_dir_all(&home).expect("create home");
        let mut child = Command::new(env!("CARGO_BIN_EXE_autodj-engine-sidecar"))
            .env("AUTODJ_LIBRARY_PATH", &library)
            .env("OPENDJ_NO_AUDIO", "1")
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", root.join("config"))
            .env("XDG_CACHE_HOME", root.join("cache"))
            .env_remove("OPENDJ_CONFIG")
            .env_remove("OPENDJ_MUSIC")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn engine sidecar");
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = BufReader::new(child.stdout.take().expect("piped stdout"));
        let stderr = child.stderr.take();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut stdout = stdout;
            loop {
                let mut line = String::new();
                match stdout.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => match Message::from_json_line(&line) {
                        Ok(message) => {
                            if tx.send(message).is_err() {
                                break;
                            }
                        }
                        Err(error) => {
                            panic!("engine emitted invalid protocol line {line:?}: {error}")
                        }
                    },
                }
            }
        });
        let mut engine = Self {
            child,
            stdin,
            messages: rx,
            events: VecDeque::new(),
            stderr,
        };
        engine.complete_handshake();
        engine
    }

    fn complete_handshake(&mut self) {
        match self.receive_timeout(Duration::from_secs(5)) {
            Message::Handshake(handshake) => {
                assert_eq!(handshake.sender.name, ENGINE_SENDER);
            }
            other => panic!("expected engine handshake, got {other:?}"),
        }
        self.send(&Message::handshake("test-client", "0.1.0"));
    }

    fn send(&mut self, message: &Message) {
        self.stdin
            .write_all(message.to_json_line().as_bytes())
            .expect("write stdin");
        self.stdin.flush().expect("flush stdin");
    }

    fn receive_timeout(&mut self, timeout: Duration) -> Message {
        match self.messages.recv_timeout(timeout) {
            Ok(message) => message,
            Err(RecvTimeoutError::Timeout) => panic!("timed out waiting for engine message"),
            Err(RecvTimeoutError::Disconnected) => {
                panic!("engine closed stdout before sending a message")
            }
        }
    }

    fn next_event(&mut self, timeout: Duration) -> Option<Message> {
        if let Some(event) = self.events.pop_front() {
            return Some(event);
        }
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            match self.messages.recv_timeout(left) {
                Ok(message @ Message::Event(_)) => return Some(message),
                Ok(message) => {
                    self.events.push_back(message);
                }
                Err(RecvTimeoutError::Timeout) => return None,
                Err(RecvTimeoutError::Disconnected) => return None,
            }
        }
    }

    fn wait_for_event(
        &mut self,
        timeout: Duration,
        predicate: impl Fn(&Message) -> bool,
    ) -> Message {
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "timed out waiting for matching event");
            let message = self
                .next_event(left)
                .unwrap_or_else(|| panic!("timed out waiting for matching event"));
            if predicate(&message) {
                return message;
            }
        }
    }

    fn request(&mut self, id: u64, method: &str, params: serde_json::Value) -> Response {
        self.send(&Message::request(id, method, params));
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "timed out waiting for response {id}");
            let message = self
                .messages
                .recv_timeout(left)
                .unwrap_or_else(|error| panic!("waiting for response {id}: {error}"));
            match message {
                Message::Response(response) => {
                    assert_eq!(response.id, id, "response id mismatch");
                    return response;
                }
                event @ Message::Event(_) => self.events.push_back(event),
                other => panic!("unexpected message while waiting for response: {other:?}"),
            }
        }
    }

    fn import(&mut self, id: u64, paths: &[&Path]) -> ImportResponse {
        let params = serde_json::to_value(ImportRequest {
            paths: paths
                .iter()
                .map(|path| path.to_string_lossy().into_owned())
                .collect(),
        })
        .expect("encode import params");
        let response = self.request(id, IMPORT_METHOD, params);
        assert!(
            response.error.is_none(),
            "import error: {:?}",
            response.error
        );
        serde_json::from_value(response.ok.expect("ok payload")).expect("import response")
    }

    fn play(&mut self, id: u64, track_id: usize) -> Response {
        let params = serde_json::to_value(PlayRequest { track_id }).expect("encode play");
        self.request(id, PLAY_METHOD, params)
    }

    fn preload(&mut self, id: u64, track_id: usize) -> Response {
        let params = serde_json::to_value(PlayRequest { track_id }).expect("encode preload");
        self.request(id, PRELOAD_METHOD, params)
    }

    fn wait_for_state(
        &mut self,
        timeout: Duration,
        predicate: impl Fn(&PlaybackStateEvent) -> bool,
    ) -> PlaybackStateEvent {
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "timed out waiting for playback state");
            let message = self.next_event(left).expect("timed out waiting for state");
            if let Message::Event(event) = &message
                && event.event == PLAYBACK_STATE_EVENT
            {
                let state: PlaybackStateEvent =
                    serde_json::from_value(event.data.clone()).expect("state payload");
                if predicate(&state) {
                    return state;
                }
            }
        }
    }

    fn finish(mut self) -> EngineOutput {
        drop(self.stdin);
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match self.child.try_wait().expect("try wait") {
                Some(status) => {
                    let mut stderr = String::new();
                    if let Some(mut pipe) = self.stderr.take() {
                        use std::io::Read;
                        pipe.read_to_string(&mut stderr).expect("read stderr");
                    }
                    return EngineOutput { status, stderr };
                }
                None if Instant::now() >= deadline => {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    panic!("engine did not exit within 10 s");
                }
                None => thread::sleep(Duration::from_millis(10)),
            }
        }
    }
}

fn ok_payload<T: serde::de::DeserializeOwned>(response: Response) -> T {
    assert!(
        response.error.is_none(),
        "unexpected error: {:?}",
        response.error
    );
    serde_json::from_value(response.ok.expect("ok payload")).expect("response payload")
}

#[test]
fn play_pause_resume_seek_preload_next_and_stop_work_over_protocol() {
    let temp = TempDir::new("flow");
    let root = temp.path();
    let track_a = root.join("a.wav");
    let track_b = root.join("b.wav");
    write_wav(&track_a, 8.0);
    write_wav(&track_b, 8.0);
    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import(1, &[&track_a, &track_b]);
    assert_eq!(imported.tracks.len(), 2);
    let (a, b) = (imported.tracks[0].track_id, imported.tracks[1].track_id);

    let played: PlayResponse = ok_payload(engine.play(2, a));
    assert_eq!(played.track_id, a);
    assert_eq!(played.deck, 0);
    let state = engine.wait_for_state(Duration::from_secs(5), |s| {
        s.state == TransportState::Playing && s.track_id == Some(a)
    });
    assert_eq!(state.deck, Some(0));
    assert!(state.duration > 7.5, "duration: {}", state.duration);

    let position: PlaybackPositionEvent = engine
        .wait_for_event(Duration::from_secs(5), |message| {
            matches!(
                message,
                Message::Event(event) if event.event == PLAYBACK_POSITION_EVENT
            )
        })
        .pipe_payload(PLAYBACK_POSITION_EVENT);
    assert_eq!(position.deck, 0);
    assert_eq!(position.track_id, a);
    assert!(position.position < 2.0, "position: {}", position.position);

    let seek_params = serde_json::to_value(SeekRequest { position: 3.0 }).expect("seek params");
    let seek_response = engine.request(3, SEEK_METHOD, seek_params);
    let seek: SeekResponse = ok_payload(seek_response);
    assert_eq!(seek.track_id, a);
    assert!((seek.position - 3.0).abs() < 1e-6);
    let after_seek = engine.wait_for_event(Duration::from_secs(3), |message| {
        matches!(
            message,
            Message::Event(event) if event.event == PLAYBACK_POSITION_EVENT
                && serde_json::from_value::<PlaybackPositionEvent>(event.data.clone())
                    .is_ok_and(|p| p.track_id == a && p.position >= 3.0)
        )
    });
    let _ = after_seek;

    let pause_response = engine.request(4, PAUSE_METHOD, serde_json::json!({}));
    let paused: PlaybackStateEvent = ok_payload(pause_response);
    assert_eq!(paused.state, TransportState::Paused);
    assert_eq!(paused.track_id, Some(a));

    let resume_response = engine.request(5, RESUME_METHOD, serde_json::json!({}));
    let resumed: PlaybackStateEvent = ok_payload(resume_response);
    assert_eq!(resumed.state, TransportState::Playing);
    assert_eq!(resumed.track_id, Some(a));

    let preloaded: PreloadResponse = ok_payload(engine.preload(6, b));
    assert_eq!(preloaded.track_id, b);
    assert_eq!(preloaded.deck, 1);
    let preloaded_state =
        engine.wait_for_state(Duration::from_secs(3), |s| s.preloaded_track_id == Some(b));
    assert_eq!(preloaded_state.track_id, Some(a));
    assert_eq!(preloaded_state.state, TransportState::Playing);

    let next_response = engine.request(7, NEXT_METHOD, serde_json::json!({}));
    let next: ArmResponse = ok_payload(next_response);
    assert_eq!(next.mode, ArmMode::DefaultFade);
    assert_eq!(next.deck, 1);
    assert_eq!(next.track_id, b);
    assert_eq!(next.plan, None);
    assert!(next.mix_end > next.mix_point);
    let warning = next.warning.expect("missing analysis warning");
    assert!(warning.contains("not been analysed"), "warning: {warning}");
    assert!(warning.contains("Default fade"), "warning: {warning}");
    let progress: TransitionProgressEvent = engine
        .wait_for_event(Duration::from_secs(3), |message| {
            matches!(
                message,
                Message::Event(event) if event.event == TRANSITION_PROGRESS_EVENT
            )
        })
        .pipe_payload(TRANSITION_PROGRESS_EVENT);
    assert_eq!(progress.from_track_id, Some(a));
    assert_eq!(progress.to_track_id, b);
    let finished: TransitionFinishedEvent = engine
        .wait_for_event(Duration::from_secs(5), |message| {
            matches!(
                message,
                Message::Event(event) if event.event == TRANSITION_FINISHED_EVENT
            )
        })
        .pipe_payload(TRANSITION_FINISHED_EVENT);
    assert_eq!(finished.from_track_id, Some(a));
    assert_eq!(finished.to_track_id, b);
    let now_playing = engine.wait_for_state(Duration::from_secs(3), |s| {
        s.state == TransportState::Playing && s.track_id == Some(b)
    });
    assert_eq!(now_playing.deck, Some(1));

    let stop_response = engine.request(8, STOP_METHOD, serde_json::json!({}));
    let stopped: PlaybackStateEvent = ok_payload(stop_response);
    assert_eq!(stopped.state, TransportState::Stopped);
    assert_eq!(stopped.track_id, None);
    let output = engine.finish();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}

#[test]
fn preload_does_not_interrupt_current_playback() {
    let temp = TempDir::new("preload");
    let root = temp.path();
    let track_a = root.join("a.wav");
    let track_b = root.join("b.wav");
    write_wav(&track_a, 8.0);
    write_wav(&track_b, 8.0);
    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import(1, &[&track_a, &track_b]);
    let (a, b) = (imported.tracks[0].track_id, imported.tracks[1].track_id);
    let _: PlayResponse = ok_payload(engine.play(2, a));
    engine.wait_for_state(Duration::from_secs(5), |s| {
        s.state == TransportState::Playing && s.track_id == Some(a)
    });
    let before = engine
        .wait_for_event(Duration::from_secs(3), |message| {
            matches!(
                message,
                Message::Event(event) if event.event == PLAYBACK_POSITION_EVENT
            )
        })
        .pipe_payload::<PlaybackPositionEvent>(PLAYBACK_POSITION_EVENT);
    let preloaded: PreloadResponse = ok_payload(engine.preload(3, b));
    assert_eq!(preloaded.deck, 1);
    let after = engine
        .wait_for_event(Duration::from_secs(3), |message| {
            matches!(
                message,
                Message::Event(event) if event.event == PLAYBACK_POSITION_EVENT
                    && serde_json::from_value::<PlaybackPositionEvent>(event.data.clone())
                        .is_ok_and(|p| p.track_id == a && p.position > before.position)
            )
        })
        .pipe_payload::<PlaybackPositionEvent>(PLAYBACK_POSITION_EVENT);
    assert!(after.position > before.position);
    let stop_response = engine.request(4, STOP_METHOD, serde_json::json!({}));
    assert!(stop_response.error.is_none());
    let output = engine.finish();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}

#[test]
fn closing_stdin_fades_quickly_logs_reason_and_exits_cleanly() {
    let temp = TempDir::new("eof");
    let root = temp.path();
    let track_a = root.join("a.wav");
    write_wav(&track_a, 8.0);
    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import(1, &[&track_a]);
    let a = imported.tracks[0].track_id;
    let _: PlayResponse = ok_payload(engine.play(2, a));
    engine.wait_for_state(Duration::from_secs(5), |s| {
        s.state == TransportState::Playing && s.track_id == Some(a)
    });
    let started = Instant::now();
    let output = engine.finish();
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "engine should quick-fade and exit promptly on EOF, took {:?}",
        started.elapsed()
    );
    assert!(output.status.success(), "stderr: {}", output.stderr);
    assert!(
        output.stderr.contains("link closed") || output.stderr.contains("EOF"),
        "stderr should log the link reason: {}",
        output.stderr
    );
    // stdout only carries protocol lines (events are fine, garbage is not).
}

#[test]
fn play_of_missing_track_reports_invalid_track_id() {
    let temp = TempDir::new("missing-id");
    let root = temp.path();
    let mut engine = EngineProcess::spawn(root);
    let response = engine.play(1, 999_999);
    assert!(response.ok.is_none());
    let error = response.error.expect("error response");
    assert_eq!(error.code, "track_not_found");
    assert!(
        error.message.contains("999999"),
        "message: {}",
        error.message
    );
    let output = engine.finish();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}

#[test]
fn failed_track_load_returns_error_and_reports_audio_error() {
    let temp = TempDir::new("load-error");
    let root = temp.path();
    let track_a = root.join("a.wav");
    write_wav(&track_a, 8.0);
    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import(1, &[&track_a]);
    let a = imported.tracks[0].track_id;
    fs::remove_file(&track_a).expect("remove imported track");
    let response = engine.play(2, a);
    assert!(response.ok.is_none());
    let error = response.error.expect("error response");
    assert_eq!(error.code, "load_failed");
    let _audio_error = engine.wait_for_event(Duration::from_secs(3), |message| {
        matches!(
            message,
            Message::Event(event) if event.event == AUDIO_ERROR_EVENT
        )
    });
    let output = engine.finish();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}

#[test]
fn track_finished_event_marks_transport_stopped() {
    let temp = TempDir::new("finished");
    let root = temp.path();
    let track_a = root.join("short.wav");
    write_wav(&track_a, 0.8);
    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import(1, &[&track_a]);
    let a = imported.tracks[0].track_id;
    let _: PlayResponse = ok_payload(engine.play(2, a));
    let finished = engine.wait_for_event(Duration::from_secs(5), |message| {
        matches!(
            message,
            Message::Event(event) if event.event == TRACK_FINISHED_EVENT
        )
    });
    let _ = finished;
    let stopped = engine.wait_for_state(Duration::from_secs(3), |s| {
        s.state == TransportState::Stopped && s.track_id.is_none()
    });
    assert_eq!(stopped.state, TransportState::Stopped);
    let output = engine.finish();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}

#[test]
fn failed_write_on_link_fades_quickly_and_exits_cleanly() {
    let temp = TempDir::new("write-fail");
    let root = temp.path();
    let track_a = root.join("a.wav");
    write_wav(&track_a, 8.0);
    let library = root.join("library.sqlite");
    let home = root.join("home");
    fs::create_dir_all(&home).expect("create home");
    let mut child = Command::new(env!("CARGO_BIN_EXE_autodj-engine-sidecar"))
        .env("AUTODJ_LIBRARY_PATH", &library)
        .env("OPENDJ_NO_AUDIO", "1")
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_CACHE_HOME", root.join("cache"))
        .env_remove("OPENDJ_CONFIG")
        .env_remove("OPENDJ_MUSIC")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn engine sidecar");
    let mut stdin = child.stdin.take().expect("piped stdin");
    let mut reader = BufReader::new(child.stdout.take().expect("piped stdout"));
    let mut stderr = child.stderr.take().expect("piped stderr");
    let send = |stdin: &mut ChildStdin, message: &Message| {
        stdin
            .write_all(message.to_json_line().as_bytes())
            .expect("write stdin");
        stdin.flush().expect("flush stdin");
    };
    let read = |reader: &mut BufReader<std::process::ChildStdout>| -> Message {
        let mut line = String::new();
        let read = reader.read_line(&mut line).expect("read stdout");
        assert!(read > 0, "engine closed stdout unexpectedly");
        Message::from_json_line(&line).expect("protocol line")
    };
    match read(&mut reader) {
        Message::Handshake(_) => {}
        other => panic!("expected handshake, got {other:?}"),
    }
    send(&mut stdin, &Message::handshake("test-client", "0.1.0"));
    let import_params = serde_json::to_value(ImportRequest {
        paths: vec![track_a.to_string_lossy().into_owned()],
    })
    .expect("import params");
    send(
        &mut stdin,
        &Message::request(1, IMPORT_METHOD, import_params),
    );
    let track_id = loop {
        match read(&mut reader) {
            Message::Response(response) if response.id == 1 => {
                let imported: ImportResponse =
                    serde_json::from_value(response.ok.expect("import ok")).expect("import");
                break imported.tracks[0].track_id;
            }
            Message::Event(_) => continue,
            other => panic!("unexpected message: {other:?}"),
        }
    };
    let play_params = serde_json::to_value(PlayRequest { track_id }).expect("play params");
    send(&mut stdin, &Message::request(2, PLAY_METHOD, play_params));
    loop {
        match read(&mut reader) {
            Message::Response(response) if response.id == 2 => {
                assert!(response.error.is_none());
                break;
            }
            Message::Event(_) => continue,
            other => panic!("unexpected message: {other:?}"),
        }
    }
    // Break the write side of the link by closing our read end of stdout.
    drop(reader);
    let seek_params = serde_json::to_value(SeekRequest { position: 1.0 }).expect("seek params");
    send(&mut stdin, &Message::request(3, SEEK_METHOD, seek_params));

    let started = Instant::now();
    let status = loop {
        match child.try_wait().expect("try wait") {
            Some(status) => break status,
            None if started.elapsed() > Duration::from_secs(2) => {
                let _ = child.kill();
                panic!("engine did not quick-fade and exit after a failed write");
            }
            None => thread::sleep(Duration::from_millis(10)),
        }
    };
    let mut stderr_text = String::new();
    {
        use std::io::Read;
        stderr
            .read_to_string(&mut stderr_text)
            .expect("read stderr");
    }
    assert!(status.success(), "stderr: {stderr_text}");
    assert!(
        stderr_text.contains("failed to write") || stderr_text.contains("link"),
        "stderr should log the failed write reason: {stderr_text}"
    );
}

trait MessagePipe {
    fn pipe_payload<T: serde::de::DeserializeOwned>(self, event_name: &str) -> T;
}

impl MessagePipe for Message {
    fn pipe_payload<T: serde::de::DeserializeOwned>(self, event_name: &str) -> T {
        match self {
            Message::Event(event) => {
                assert_eq!(event.event, event_name);
                serde_json::from_value(event.data).expect("event payload")
            }
            other => panic!("expected {event_name} event, got {other:?}"),
        }
    }
}
