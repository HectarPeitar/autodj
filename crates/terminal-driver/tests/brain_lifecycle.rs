mod common;

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{
    Child, ChildStderr, ChildStdin, ChildStdout, Command, ExitStatus, Output, Stdio,
};
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, Instant};

use autodj_protocol::{
    ADD_TO_CRATE_METHOD, ADD_TO_QUEUE_METHOD, ArmMode, CoverArt, CREATE_CRATE_METHOD, Crate,
    DELETE_CRATE_METHOD, GET_TRACK_ART_METHOD, GET_TRACK_WAVEFORM_METHOD, Handshake,
    IMPORT_LIBRARY_METHOD, ImportResponse, LIBRARY_SNAPSHOT_EVENT, LibrarySnapshot,
    MOVE_QUEUE_ENTRY_METHOD, MasterGainResponse, Message, MixPlanFallbackReason, NEXT_METHOD,
    ORDER_QUEUE_METHOD, PAUSE_METHOD, PROTOCOL_VERSION, QUEUE_CRATE_METHOD,
    REMOVE_FROM_CRATE_METHOD, REMOVE_QUEUE_ENTRY_METHOD, RENAME_CRATE_METHOD, RESUME_METHOD,
    SESSION_LIVE_EVENT, SESSION_SNAPSHOT_EVENT, SET_MASTER_GAIN_METHOD, SET_ORDER_MODE_METHOD,
    SET_PLANNED_LENGTH_METHOD, SET_QUEUE_END_BEHAVIOR_METHOD, START_METHOD, STOP_METHOD,
    QueueEndBehavior, SessionLiveEvent, SessionSnapshot, TrackArtResponse, TrackWaveformResponse,
    TransitionState, TransportState,
};

use common::{TempDir, driver_command, write_fixture_wav, write_wav};

fn brain_binary() -> &'static PathBuf {
    static BRAIN: OnceLock<PathBuf> = OnceLock::new();
    BRAIN.get_or_init(|| {
        if let Some(path) = std::env::var_os("AUTODJ_BRAIN_PATH").filter(|value| !value.is_empty())
        {
            return PathBuf::from(path);
        }
        let target_dir = Path::new(env!("CARGO_BIN_EXE_autodj-terminal-driver"))
            .parent()
            .expect("terminal driver target directory");
        let binary = target_dir.join(format!("autodj-brain{}", std::env::consts::EXE_SUFFIX));
        let brain_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../blood/brain");
        let status = Command::new("blood")
            .args(["build", "--dev", "-o"])
            .arg(&binary)
            .current_dir(&brain_dir)
            .status()
            .expect("run `blood build` for the Brain (Blood 0.0.30 must be installed)");
        assert!(status.success(), "Blood build failed");
        binary
    })
}

fn engine_binary() -> PathBuf {
    let path = Path::new(env!("CARGO_BIN_EXE_autodj-terminal-driver"))
        .parent()
        .expect("terminal driver target directory")
        .join(format!(
            "autodj-engine-sidecar{}",
            std::env::consts::EXE_SUFFIX
        ));
    assert!(
        path.exists(),
        "engine binary should be built next to the terminal driver: {}",
        path.display()
    );
    path
}

fn run_brain_client(
    root: &Path,
    library: &Path,
    script: &str,
    brain: &Path,
    engine_override: Option<&Path>,
) -> Output {
    let mut command = driver_command(root, library, &["brain"]);
    command
        .env("AUTODJ_BRAIN_PATH", brain)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(engine) = engine_override {
        command.env("AUTODJ_ENGINE_PATH", engine);
    } else {
        command.env_remove("AUTODJ_ENGINE_PATH");
    }
    let mut child = command.spawn().expect("spawn terminal brain client");
    child
        .stdin
        .take()
        .expect("brain client stdin")
        .write_all(script.as_bytes())
        .expect("write brain session script");
    child.wait_with_output().expect("wait brain client")
}

fn wait_child(child: &mut Child) -> ExitStatus {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(status) = child.try_wait().expect("try wait") {
            return status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("brain did not exit within 10 s");
        }
        thread::sleep(Duration::from_millis(10));
    }
}

struct BrainProcess {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    stderr: Option<ChildStderr>,
}

impl BrainProcess {
    fn spawn(root: &Path, library: &Path, engine_override: Option<&Path>) -> Self {
        let home = root.join("home");
        fs::create_dir_all(&home).expect("create home");
        let mut command = Command::new(brain_binary());
        command
            .env("AUTODJ_LIBRARY_PATH", library)
            .env("OPENDJ_NO_AUDIO", "1")
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", root.join("config"))
            .env("XDG_CACHE_HOME", root.join("cache"))
            .env("AUTODJ_LOG_DIR", root.join("logs"))
            .env_remove("AUTODJ_ENGINE_PATH")
            .env_remove("OPENDJ_CONFIG")
            .env_remove("OPENDJ_MUSIC")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(engine) = engine_override {
            command.env("AUTODJ_ENGINE_PATH", engine);
        }
        let mut child = command.spawn().expect("spawn brain");
        let stdin = child.stdin.take().expect("brain stdin");
        let stdout = BufReader::new(child.stdout.take().expect("brain stdout"));
        let stderr = child.stderr.take();
        Self {
            child,
            stdin: Some(stdin),
            stdout,
            stderr,
        }
    }

    fn send(&mut self, message: &Message) {
        self.write_raw(&message.to_json_line());
    }

    fn write_raw(&mut self, line: &str) {
        let stdin = self.stdin.as_mut().expect("brain stdin is open");
        stdin.write_all(line.as_bytes()).expect("write brain stdin");
        stdin.flush().expect("flush brain stdin");
    }

    fn read_line(&mut self) -> Option<String> {
        let mut line = String::new();
        let read = self.stdout.read_line(&mut line).expect("read brain stdout");
        if read == 0 { None } else { Some(line) }
    }

    fn read_message(&mut self) -> Message {
        let line = self.read_line().expect("brain closed stdout unexpectedly");
        Message::from_json_line(&line).expect("brain protocol line")
    }

    fn drop_stdin(&mut self) {
        self.stdin.take();
    }

    fn finish(mut self) -> (ExitStatus, String) {
        self.stdin.take();
        let status = wait_child(&mut self.child);
        let mut stderr = String::new();
        if let Some(mut pipe) = self.stderr.take() {
            pipe.read_to_string(&mut stderr).expect("read brain stderr");
        }
        (status, stderr)
    }
}

fn wait_for_response(
    brain: &mut BrainProcess,
    id: u64,
    snapshots: &mut Vec<SessionSnapshot>,
    libraries: &mut Vec<LibrarySnapshot>,
) -> autodj_protocol::Response {
    loop {
        match brain.read_message() {
            Message::Response(response) if response.id == id => return response,
            Message::Event(event) if event.event == SESSION_SNAPSHOT_EVENT => {
                snapshots
                    .push(serde_json::from_value(event.data).expect("session snapshot payload"));
            }
            Message::Event(event) if event.event == LIBRARY_SNAPSHOT_EVENT => {
                libraries
                    .push(serde_json::from_value(event.data).expect("library snapshot payload"));
            }
            Message::Event(_) => {}
            other => panic!("unexpected message while waiting for response {id}: {other:?}"),
        }
    }
}

fn wait_for_library_snapshot(
    brain: &mut BrainProcess,
    snapshots: &mut Vec<SessionSnapshot>,
) -> LibrarySnapshot {
    loop {
        match brain.read_message() {
            Message::Event(event) if event.event == LIBRARY_SNAPSHOT_EVENT => {
                return serde_json::from_value(event.data).expect("library snapshot payload");
            }
            Message::Event(event) if event.event == SESSION_SNAPSHOT_EVENT => {
                snapshots
                    .push(serde_json::from_value(event.data).expect("session snapshot payload"));
            }
            Message::Event(_) => {}
            other => panic!("unexpected message while waiting for library snapshot: {other:?}"),
        }
    }
}

fn stop_brain(brain: &mut BrainProcess, id: u64) {
    let mut snapshots = Vec::new();
    let mut libraries = Vec::new();
    brain.send(&Message::request(id, STOP_METHOD, serde_json::json!({})));
    let response = wait_for_response(brain, id, &mut snapshots, &mut libraries);
    assert!(response.error.is_none(), "stop error: {:?}", response.error);
}

fn assert_snapshot_event(message: &Message) -> SessionSnapshot {
    match message {
        Message::Event(event) if event.event == SESSION_SNAPSHOT_EVENT => {
            serde_json::from_value(event.data.clone()).expect("snapshot payload")
        }
        other => panic!("expected session snapshot, got {other:?}"),
    }
}

fn read_snapshot(brain: &mut BrainProcess) -> SessionSnapshot {
    loop {
        let message = brain.read_message();
        if let Message::Event(event) = &message
            && event.event == SESSION_LIVE_EVENT
        {
            continue;
        }
        return assert_snapshot_event(&message);
    }
}

fn handshake_and_snapshot(brain: &mut BrainProcess) -> Message {
    match brain.read_message() {
        Message::Handshake(handshake) => {
            assert_eq!(handshake.protocol_version, PROTOCOL_VERSION);
            assert_eq!(handshake.sender.name, "autodj-brain");
        }
        other => panic!("expected brain handshake, got {other:?}"),
    }
    brain.send(&Message::handshake("test-client", "0.1.0"));
    let snapshot = brain.read_message();
    match &snapshot {
        Message::Event(event) => assert_eq!(event.event, SESSION_SNAPSHOT_EVENT),
        other => panic!("expected initial session snapshot, got {other:?}"),
    }
    snapshot
}

fn queue_tracks_for_test(brain: &mut BrainProcess, track_ids: &[u64]) {
    for (offset, track_id) in track_ids.iter().enumerate() {
        let id = 9_000 + offset as u64;
        brain.send(&Message::request(
            id,
            ADD_TO_QUEUE_METHOD,
            serde_json::json!({"track_id": track_id}),
        ));
        let mut responded = false;
        let mut snapshotted = false;
        while !(responded && snapshotted) {
            match brain.read_message() {
                Message::Response(response) if response.id == id => {
                    assert!(response.error.is_none(), "add_to_queue error: {response:?}");
                    responded = true;
                }
                Message::Event(event) if event.event == SESSION_SNAPSHOT_EVENT => {
                    snapshotted = true;
                }
                Message::Event(_) => {}
                other => panic!("unexpected message while queueing track {track_id}: {other:?}"),
            }
        }
    }
    let id = 9_900u64;
    brain.send(&Message::request(
        id,
        ORDER_QUEUE_METHOD,
        serde_json::json!({}),
    ));
    let mut responded = false;
    let mut snapshotted = false;
    while !(responded && snapshotted) {
        match brain.read_message() {
            Message::Response(response) if response.id == id => {
                assert!(response.error.is_none(), "order_queue error: {response:?}");
                responded = true;
            }
            Message::Event(event) if event.event == SESSION_SNAPSHOT_EVENT => {
                snapshotted = true;
            }
            Message::Event(_) => {}
            other => panic!("unexpected message while ordering the Queue: {other:?}"),
        }
    }
}

fn read_jsonl(path: &Path) -> Vec<serde_json::Value> {
    let text =
        fs::read_to_string(path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    let mut values = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let value: serde_json::Value = serde_json::from_str(line).unwrap_or_else(|error| {
            panic!(
                "{}:{} invalid JSON ({error}): {line}",
                path.display(),
                index + 1
            )
        });
        assert!(
            value
                .get("session_id")
                .and_then(|value| value.as_str())
                .is_some(),
            "{}:{} missing session_id: {line}",
            path.display(),
            index + 1
        );
        assert!(
            value
                .get("event")
                .and_then(|value| value.as_str())
                .is_some(),
            "{}:{} missing event: {line}",
            path.display(),
            index + 1
        );
        values.push(value);
    }
    values
}

fn events_named<'a>(logs: &'a [serde_json::Value], name: &str) -> Vec<&'a serde_json::Value> {
    logs.iter().filter(|entry| entry["event"] == name).collect()
}

fn only_session_log_dir(root: &Path) -> PathBuf {
    let logs_root = root.join("logs");
    let dirs: Vec<PathBuf> = fs::read_dir(&logs_root)
        .unwrap_or_else(|error| panic!("read {}: {error}", logs_root.display()))
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    assert_eq!(
        dirs.len(),
        1,
        "expected one session log directory in {}",
        logs_root.display()
    );
    dirs.into_iter().next().expect("session log directory")
}

fn assert_session_log_files(log_dir: &Path) {
    assert!(
        log_dir.join("brain.jsonl").is_file(),
        "missing brain.jsonl in {}",
        log_dir.display()
    );
    assert!(
        log_dir.join("engine.jsonl").is_file(),
        "missing engine.jsonl in {}",
        log_dir.display()
    );
}

#[cfg(unix)]
fn fake_engine(root: &Path, name: &str, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;

    let path = root.join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write fake engine");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod fake engine");
    path
}

#[test]
fn terminal_brain_client_launches_brain_and_engine_prints_snapshot_and_stops() {
    let temp = TempDir::new("brain-flow");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let output = run_brain_client(root, &library, "stop\n", brain_binary(), None);

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "brain session failed\nstdout: {stdout}\nstderr: {stderr}"
    );
    assert!(
        stdout.contains("Brain session: autodj-brain"),
        "stdout: {stdout}"
    );
    assert!(
        stdout.contains("Event session_snapshot"),
        "stdout: {stdout}"
    );
    assert!(
        stdout.contains("\"playback_state\":\"stopped\""),
        "stdout: {stdout}"
    );
    assert!(
        stdout.contains("\"order_mode\":\"energy_aware\""),
        "stdout: {stdout}"
    );
    assert!(stdout.contains("Response stop ok"), "stdout: {stdout}");
    assert!(
        stderr.contains("handshake with engine autodj-engine-sidecar"),
        "stderr: {stderr}"
    );
    assert!(
        stderr.contains("handshake with autodj-brain"),
        "engine handshake log should reach stderr: {stderr}"
    );
    let log_line = stdout
        .lines()
        .find_map(|line| line.strip_prefix("Log directory: "))
        .unwrap_or_else(|| panic!("missing log directory line: {stdout}"));
    let log_dir = PathBuf::from(log_line.trim());
    assert!(
        log_dir.starts_with(root.join("logs")),
        "log directory {log_dir:?} should be under the temp root"
    );
    assert_session_log_files(&log_dir);
    let brain_logs = read_jsonl(&log_dir.join("brain.jsonl"));
    let engine_logs = read_jsonl(&log_dir.join("engine.jsonl"));
    assert!(!events_named(&brain_logs, "session_start").is_empty());
    assert!(!events_named(&brain_logs, "intent").is_empty());
    assert!(!events_named(&brain_logs, "response").is_empty());
    let ends = events_named(&brain_logs, "session_end");
    assert_eq!(
        ends.last().expect("session_end log")["data"]["reason"],
        "ui_link_eof"
    );
    assert!(!events_named(&engine_logs, "engine_request").is_empty());
    assert!(!events_named(&engine_logs, "engine_response").is_empty());
}

#[test]
fn terminal_brain_client_ends_cleanly_on_end_of_input() {
    let temp = TempDir::new("brain-eof-input");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let output = run_brain_client(root, &library, "", brain_binary(), None);

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "brain session failed\nstdout: {stdout}\nstderr: {stderr}"
    );
    assert!(
        stdout.contains("Event session_snapshot"),
        "stdout: {stdout}"
    );
    assert!(stdout.contains("Response stop ok"), "stdout: {stdout}");
}

#[test]
fn terminal_brain_client_sends_intents_and_prints_error_responses() {
    let temp = TempDir::new("brain-intents");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let output = run_brain_client(
        root,
        &library,
        "set_order_mode smooth_flow\nset_order_mode shuffle\nstart\nstop\n",
        brain_binary(),
        None,
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "brain session failed\nstdout: {stdout}\nstderr: {stderr}"
    );
    assert!(
        stdout.contains("Response set_order_mode ok {}"),
        "stdout: {stdout}"
    );
    assert!(
        stdout.contains("Response set_order_mode error not_implemented"),
        "stdout: {stdout}"
    );
    assert!(
        stdout.contains("Response start error not_enough_tracks"),
        "stdout: {stdout}"
    );
    assert!(
        stdout.contains("\"code\":\"not_enough_tracks\""),
        "stdout: {stdout}"
    );
    assert!(stdout.contains("Response stop ok"), "stdout: {stdout}");
}

#[test]
fn separately_built_brain_uses_engine_path_override() {
    let temp = TempDir::new("brain-override");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let separate_dir = root.join("separate-brain");
    fs::create_dir_all(&separate_dir).expect("create separate brain dir");
    let detached_brain = separate_dir.join(format!("autodj-brain{}", std::env::consts::EXE_SUFFIX));
    fs::copy(brain_binary(), &detached_brain).expect("copy brain binary");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&detached_brain, fs::Permissions::from_mode(0o755))
            .expect("chmod brain copy");
    }
    let engine = engine_binary();
    let output = run_brain_client(root, &library, "stop\n", &detached_brain, Some(&engine));

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "detached brain failed\nstdout: {stdout}\nstderr: {stderr}"
    );
    assert!(
        stdout.contains("Event session_snapshot"),
        "stdout: {stdout}"
    );
    assert!(stdout.contains("Response stop ok"), "stdout: {stdout}");
}

#[test]
fn brain_rejects_mismatched_ui_protocol_version_naming_both_versions() {
    let temp = TempDir::new("brain-ui-mismatch");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let mut brain = BrainProcess::spawn(root, &library, None);
    match brain.read_message() {
        Message::Handshake(handshake) => assert_eq!(handshake.protocol_version, PROTOCOL_VERSION),
        other => panic!("expected brain handshake, got {other:?}"),
    }
    let mut handshake = Handshake::local("test-client", "9.9.9");
    handshake.protocol_version = PROTOCOL_VERSION + 1;
    brain.send(&Message::Handshake(handshake));
    let (status, stderr) = brain.finish();

    assert!(!status.success());
    assert!(
        stderr.contains("protocol version mismatch"),
        "stderr: {stderr}"
    );
    assert!(stderr.contains("test-client 9.9.9"), "stderr: {stderr}");
    assert!(
        stderr.contains(&(PROTOCOL_VERSION + 1).to_string()),
        "stderr: {stderr}"
    );
    assert!(
        stderr.contains(&PROTOCOL_VERSION.to_string()),
        "stderr: {stderr}"
    );
    let log_dir = only_session_log_dir(root);
    let brain_logs = read_jsonl(&log_dir.join("brain.jsonl"));
    let handshakes = events_named(&brain_logs, "handshake");
    assert!(handshakes.iter().any(|entry| entry["data"]["ok"] == false));
    let ends = events_named(&brain_logs, "session_end");
    assert_eq!(
        ends.last().expect("session_end log")["data"]["reason"],
        "ui_handshake_failed"
    );
}

#[cfg(unix)]
#[test]
fn brain_rejects_mismatched_engine_protocol_version_naming_both_versions() {
    let temp = TempDir::new("brain-engine-mismatch");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let fake = fake_engine(
        root,
        "engine-mismatch",
        r#"read handshake
printf '%s\n' '{"type":"handshake","protocol_version":2,"sender":{"name":"autodj-engine-sidecar","version":"9.9.9"}}'"#,
    );
    let mut brain = BrainProcess::spawn(root, &library, Some(&fake));
    match brain.read_message() {
        Message::Handshake(handshake) => assert_eq!(handshake.protocol_version, PROTOCOL_VERSION),
        other => panic!("expected brain handshake, got {other:?}"),
    }
    brain.send(&Message::handshake("test-client", "0.1.0"));
    let (status, stderr) = brain.finish();

    assert!(!status.success());
    assert!(
        stderr.contains("protocol version mismatch"),
        "stderr: {stderr}"
    );
    assert!(
        stderr.contains("autodj-engine-sidecar 9.9.9"),
        "stderr: {stderr}"
    );
    assert!(stderr.contains("protocol 2"), "stderr: {stderr}");
    assert!(stderr.contains("expected 1"), "stderr: {stderr}");
    let log_dir = only_session_log_dir(root);
    let engine_logs = read_jsonl(&log_dir.join("engine.jsonl"));
    let handshakes = events_named(&engine_logs, "handshake");
    assert!(handshakes.iter().any(|entry| entry["data"]["ok"] == false));
    let brain_logs = read_jsonl(&log_dir.join("brain.jsonl"));
    let ends = events_named(&brain_logs, "session_end");
    assert_eq!(
        ends.last().expect("session_end log")["data"]["reason"],
        "engine_handshake_failed"
    );
}

#[test]
fn brain_treats_malformed_ui_message_as_fatal_and_logs_offending_line() {
    let temp = TempDir::new("brain-ui-malformed");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let mut brain = BrainProcess::spawn(root, &library, None);
    handshake_and_snapshot(&mut brain);
    brain.write_raw("{not json\n");
    let (status, stderr) = brain.finish();

    assert!(!status.success());
    assert!(
        stderr.contains("malformed message from UI"),
        "stderr: {stderr}"
    );
    assert!(stderr.contains("{not json"), "stderr: {stderr}");
    let log_dir = only_session_log_dir(root);
    let brain_logs = read_jsonl(&log_dir.join("brain.jsonl"));
    let malformed = events_named(&brain_logs, "malformed_message");
    assert!(malformed.iter().any(|entry| {
        entry["data"]["line"]
            .as_str()
            .is_some_and(|line| line.contains("{not json"))
    }));
    let ends = events_named(&brain_logs, "session_end");
    let end = ends.last().expect("session_end log");
    assert_eq!(end["data"]["reason"], "malformed_ui_message");
    assert_eq!(end["data"]["exit_code"], 1);
}

#[test]
fn brain_treats_unexpected_ui_message_as_fatal_and_logs_offending_line() {
    let temp = TempDir::new("brain-ui-unexpected");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let mut brain = BrainProcess::spawn(root, &library, None);
    handshake_and_snapshot(&mut brain);
    brain.send(&Message::event(
        "audio_error",
        serde_json::json!({ "message": "unexpected" }),
    ));
    let (status, stderr) = brain.finish();

    assert!(!status.success());
    assert!(
        stderr.contains("unexpected message from UI"),
        "stderr: {stderr}"
    );
    assert!(stderr.contains("audio_error"), "stderr: {stderr}");
}

#[cfg(unix)]
#[test]
fn brain_treats_malformed_engine_message_as_fatal_and_logs_offending_line() {
    let temp = TempDir::new("brain-engine-malformed");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let fake = fake_engine(
        root,
        "engine-malformed",
        r#"read handshake
printf '%s\n' '{"type":"handshake","protocol_version":1,"sender":{"name":"autodj-engine-sidecar","version":"0.1.0"}}'
printf '%s\n' '{not json'"#,
    );
    let mut brain = BrainProcess::spawn(root, &library, Some(&fake));
    handshake_and_snapshot(&mut brain);
    let (status, stderr) = brain.finish();

    assert!(!status.success());
    assert!(
        stderr.contains("malformed message from engine"),
        "stderr: {stderr}"
    );
    assert!(stderr.contains("{not json"), "stderr: {stderr}");
    let log_dir = only_session_log_dir(root);
    let engine_logs = read_jsonl(&log_dir.join("engine.jsonl"));
    let malformed = events_named(&engine_logs, "malformed_message");
    assert!(malformed.iter().any(|entry| {
        entry["data"]["line"]
            .as_str()
            .is_some_and(|line| line.contains("{not json"))
    }));
    let brain_logs = read_jsonl(&log_dir.join("brain.jsonl"));
    let ends = events_named(&brain_logs, "session_end");
    let end = ends.last().expect("session_end log");
    assert_eq!(end["data"]["reason"], "malformed_engine_message");
    assert_eq!(end["data"]["exit_code"], 1);
}

#[test]
fn closed_ui_link_ends_brain_and_engine_with_a_quick_fade() {
    let temp = TempDir::new("brain-ui-eof");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let mut brain = BrainProcess::spawn(root, &library, None);
    handshake_and_snapshot(&mut brain);
    brain.drop_stdin();
    let (status, stderr) = brain.finish();

    assert!(status.success(), "stderr: {stderr}");
    assert!(stderr.contains("UI link closed"), "stderr: {stderr}");
    assert!(
        stderr.contains("autodj-engine-sidecar: link closed"),
        "stderr: {stderr}"
    );
    assert!(stderr.contains("fading quickly"), "stderr: {stderr}");
    let log_dir = only_session_log_dir(root);
    let brain_logs = read_jsonl(&log_dir.join("brain.jsonl"));
    let failures = events_named(&brain_logs, "link_failure");
    assert!(
        failures
            .iter()
            .any(|entry| entry["data"]["link"] == "ui" && entry["data"]["kind"] == "eof")
    );
    let ends = events_named(&brain_logs, "session_end");
    assert_eq!(
        ends.last().expect("session_end log")["data"]["reason"],
        "ui_link_eof"
    );
}

#[cfg(unix)]
#[test]
fn closed_engine_link_ends_brain() {
    let temp = TempDir::new("brain-engine-eof");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let fake = fake_engine(
        root,
        "engine-eof",
        r#"read handshake
printf '%s\n' '{"type":"handshake","protocol_version":1,"sender":{"name":"autodj-engine-sidecar","version":"0.1.0"}}'"#,
    );
    let mut brain = BrainProcess::spawn(root, &library, Some(&fake));
    handshake_and_snapshot(&mut brain);
    let closed_stdout = brain.read_line().is_none();
    let (status, stderr) = brain.finish();

    assert!(status.success(), "stderr: {stderr}");
    assert!(stderr.contains("engine link closed"), "stderr: {stderr}");
    assert!(closed_stdout, "brain stdout should close");
    let log_dir = only_session_log_dir(root);
    let engine_logs = read_jsonl(&log_dir.join("engine.jsonl"));
    let failures = events_named(&engine_logs, "link_failure");
    assert!(
        failures
            .iter()
            .any(|entry| entry["data"]["link"] == "engine" && entry["data"]["kind"] == "eof")
    );
    let brain_logs = read_jsonl(&log_dir.join("brain.jsonl"));
    let ends = events_named(&brain_logs, "session_end");
    assert_eq!(
        ends.last().expect("session_end log")["data"]["reason"],
        "engine_link_eof"
    );
}

#[test]
fn terminal_brain_handshake_command_reports_brain_peer() {
    let temp = TempDir::new("brain-handshake");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let output = driver_command(root, &library, &["brain-handshake"])
        .env("AUTODJ_BRAIN_PATH", brain_binary())
        .env_remove("AUTODJ_ENGINE_PATH")
        .output()
        .expect("run brain-handshake");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "brain handshake failed\nstdout: {stdout}\nstderr: {stderr}"
    );
    assert!(stdout.contains("Brain handshake ok"), "stdout: {stdout}");
    assert!(stdout.contains("autodj-brain"), "stdout: {stdout}");
    assert!(stdout.contains("protocol 1"), "stdout: {stdout}");
}

#[cfg(unix)]
#[test]
fn terminal_brain_client_logs_malformed_brain_line_and_exits() {
    let temp = TempDir::new("brain-client-malformed");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let fake = fake_engine(
        root,
        "brain-malformed",
        r#"printf '%s\n' '{"type":"handshake","protocol_version":1,"sender":{"name":"autodj-brain","version":"0.1.0"}}'
read line
printf '%s\n' '{not json'"#,
    );
    let mut child = driver_command(root, &library, &["brain"])
        .env("AUTODJ_BRAIN_PATH", &fake)
        .env_remove("AUTODJ_ENGINE_PATH")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn terminal brain client");
    drop(child.stdin.take());
    let output = child
        .wait_with_output()
        .expect("wait terminal brain client");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success(),
        "malformed brain output must fail\nstdout: {stdout}\nstderr: {stderr}"
    );
    assert!(
        stderr.contains("malformed message from brain"),
        "stderr: {stderr}"
    );
    assert!(stderr.contains("{not json"), "stderr: {stderr}");
}

#[cfg(unix)]
#[test]
fn brain_handles_engine_events_before_matching_response() {
    let temp = TempDir::new("brain-engine-event");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let fake = fake_engine(
        root,
        "engine-event",
        r#"read handshake
printf '%s\n' '{"type":"handshake","protocol_version":1,"sender":{"name":"autodj-engine-sidecar","version":"0.1.0"}}'
while read line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"library_list"'*)
      printf '{"type":"response","id":%s,"ok":{"tracks":[]}}\n' "$id"
      ;;
    *'"method":"stop"'*)
      printf '%s\n' '{"type":"event","event":"audio_error","data":{"message":"interleaved"}}'
      printf '{"type":"response","id":%s,"ok":{"state":"stopped","deck":null,"track_id":null,"position":0.0,"duration":0.0,"preloaded_track_id":null}}\n' "$id"
      exit 0
      ;;
  esac
done"#,
    );
    let mut brain = BrainProcess::spawn(root, &library, Some(&fake));
    let initial = handshake_and_snapshot(&mut brain);
    let log_dir = PathBuf::from(
        assert_snapshot_event(&initial)
            .log_directory
            .expect("initial snapshot exposes log_directory"),
    );
    brain.send(&Message::request(42, STOP_METHOD, serde_json::json!({})));
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 42);
                assert!(response.error.is_none());
                break;
            }
            Message::Event(_) => {}
            other => panic!("expected matching response, got {other:?}"),
        }
    }
    let (status, stderr) = brain.finish();
    assert!(status.success(), "stderr: {stderr}");
    let engine_logs = read_jsonl(&log_dir.join("engine.jsonl"));
    let audio_event = events_named(&engine_logs, "engine_event")
        .into_iter()
        .find(|entry| entry["data"]["engine_event"] == "audio_error")
        .expect("engine audio_error event log");
    assert_eq!(audio_event["data"]["data"]["message"], "interleaved");
    let brain_logs = read_jsonl(&log_dir.join("brain.jsonl"));
    assert!(events_named(&brain_logs, "error").iter().any(|entry| {
        entry["data"]["code"] == "audio_error" && entry["data"]["message"] == "interleaved"
    }));
}

#[cfg(unix)]
#[test]
fn brain_imports_paths_analyses_tracks_and_updates_snapshots() {
    let temp = TempDir::new("brain-import-flow");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let fake = fake_engine(
        root,
        "engine-import-flow",
        r#"read handshake
printf '%s\n' '{"type":"handshake","protocol_version":1,"sender":{"name":"autodj-engine-sidecar","version":"0.1.0"}}'
while read line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"library_list"'*)
      printf '{"type":"response","id":%s,"ok":{"tracks":[{"track_id":100,"title":"Title 100","artist":null,"album":null,"duration":40.0,"bpm":120.0,"key":"8B","energy_rating":null,"analysis_status":{"status":"unanalysed"}},{"track_id":101,"title":"Title 101","artist":null,"album":null,"duration":40.0,"bpm":120.0,"key":"8B","energy_rating":null,"analysis_status":{"status":"unanalysed"}}]}}\n' "$id"
      ;;
    *'"method":"import"'*)
      printf 'received-import %s\n' "$line" >&2
      printf '{"type":"response","id":%s,"ok":{"tracks":[{"track_id":100},{"track_id":101}],"errors":[{"path":"/music/missing.wav","code":"not_found","message":"path does not exist"}]}}\n' "$id"
      ;;
    *'"method":"analyse"'*)
      printf '{"type":"response","id":%s,"ok":{"queued":[100,101]}}\n' "$id"
      printf '%s\n' '{"type":"event","event":"analysis_progress","data":{"track_id":100,"progress":0.5}}'
      printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":100,"title":"Title 100","bpm":120.0,"key":"8B","artist":"artist-z","album":"Album 100","energy_rating":6,"energy_score":0.55,"energy_curve":[],"duration":40.0,"sound_start":0.0,"sound_end":40.0,"beat_grid":{"markers":[],"beats_per_bar":4.0,"start":null},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
      printf '%s\n' '{"type":"event","event":"analysis_progress","data":{"track_id":101,"progress":0.25}}'
      printf '%s\n' '{"type":"event","event":"analysis_failed","data":{"track_id":101,"code":"analysis_failed","message":"could not decode audio"}}'
      ;;
    *'"method":"stop"'*)
      printf '{"type":"response","id":%s,"ok":{"state":"stopped","deck":null,"track_id":null,"position":0.0,"duration":0.0,"preloaded_track_id":null}}\n' "$id"
      exit 0
      ;;
  esac
done"#,
    );
    let mut brain = BrainProcess::spawn(root, &library, Some(&fake));
    let initial = handshake_and_snapshot(&mut brain);
    let log_dir = PathBuf::from(
        assert_snapshot_event(&initial)
            .log_directory
            .expect("initial snapshot exposes log_directory"),
    );
    brain.send(&Message::request(
        1,
        IMPORT_LIBRARY_METHOD,
        serde_json::json!({"paths": ["/music/set", "/music/list.m3u8", "/music/a.wav", "/music/missing.wav"]}),
    ));

    let mut saw_import_start = false;
    let mut saw_import_errors = false;
    let mut saw_library_progress = false;
    let mut saw_library_final = false;
    let mut saw_import_library_ok = false;
    let final_snapshot: SessionSnapshot = loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 1);
                assert!(
                    response.error.is_none(),
                    "import_library error: {response:?}"
                );
                let payload: autodj_protocol::ImportResponse =
                    serde_json::from_value(response.ok.clone().expect("import_library ok payload"))
                        .expect("import_library response is an ImportResponse");
                assert_eq!(
                    payload
                        .tracks
                        .iter()
                        .map(|track| track.track_id)
                        .collect::<Vec<_>>(),
                    vec![100, 101]
                );
                assert_eq!(payload.errors.len(), 1);
                assert_eq!(payload.errors[0].path, "/music/missing.wav");
                saw_import_library_ok = true;
            }
            Message::Event(event) if event.event == LIBRARY_SNAPSHOT_EVENT => {
                let library: LibrarySnapshot =
                    serde_json::from_value(event.data).expect("library snapshot payload");
                if library.tracks.iter().any(|track| {
                    track.track_id == 100
                        && track.analysis_status
                            == autodj_protocol::AnalysisStatus::Analysing { progress: 0.5 }
                }) {
                    saw_library_progress = true;
                }
                let analysed = library.tracks.iter().find(|track| track.track_id == 100);
                let failed = library.tracks.iter().find(|track| track.track_id == 101);
                if let (Some(analysed), Some(failed)) = (analysed, failed)
                    && analysed.analysis_status == autodj_protocol::AnalysisStatus::Analysed
                    && analysed.title == "Title 100"
                    && analysed.artist.as_deref() == Some("artist-z")
                    && analysed.album.as_deref() == Some("Album 100")
                    && failed.analysis_status
                        == (autodj_protocol::AnalysisStatus::Failed {
                            message: "could not decode audio".into(),
                        })
                {
                    saw_library_final = true;
                }
            }
            Message::Event(event) if event.event == SESSION_SNAPSHOT_EVENT => {
                let snapshot: SessionSnapshot =
                    serde_json::from_value(event.data).expect("snapshot payload");
                if let Some(progress) = snapshot.import_progress.as_ref()
                    && progress.completed_paths == 0
                    && progress.total_paths == 4
                {
                    saw_import_start = true;
                }
                if snapshot.errors.iter().any(|error| {
                    error.path.as_deref() == Some("/music/missing.wav") && error.code == "not_found"
                }) {
                    saw_import_errors = true;
                }
                if snapshot.pool.is_empty()
                    && snapshot.queue.is_empty()
                    && snapshot.track_features.is_empty()
                    && snapshot.analysis_progress.is_empty()
                    && snapshot.warnings.len() == 1
                {
                    assert_eq!(snapshot.warnings[0].code, "analysis_failed");
                    assert_eq!(snapshot.warnings[0].message, "could not decode audio");
                    assert_eq!(snapshot.warnings[0].track_id, Some(101));
                    if saw_library_final && saw_import_library_ok {
                        break snapshot;
                    }
                }
            }
            other => panic!("unexpected message: {other:?}"),
        }
    };
    brain.send(&Message::request(2, STOP_METHOD, serde_json::json!({})));
    loop {
        match brain.read_message() {
            Message::Response(response) if response.id == 2 => {
                assert!(response.error.is_none());
                break;
            }
            Message::Event(_) => {}
            other => panic!("expected stop response, got {other:?}"),
        }
    }
    let (status, stderr) = brain.finish();
    assert!(status.success(), "stderr: {stderr}");
    assert!(
        stderr.contains("/music/set")
            && stderr.contains("/music/list.m3u8")
            && stderr.contains("/music/a.wav")
            && stderr.contains("/music/missing.wav"),
        "Brain should forward all folder, playlist and file paths: {stderr}"
    );
    assert!(saw_import_start, "missing initial import progress snapshot");
    assert!(saw_import_errors, "missing per-path import error snapshot");
    assert!(
        saw_library_progress,
        "missing Library analysis progress snapshot"
    );
    assert!(saw_library_final, "missing final Library snapshot statuses");
    assert!(saw_import_library_ok, "missing import_library response");
    assert_eq!(
        final_snapshot.import_progress,
        Some(autodj_protocol::ImportProgress {
            completed_paths: 4,
            total_paths: 4,
        })
    );
    let brain_logs = read_jsonl(&log_dir.join("brain.jsonl"));
    assert!(
        events_named(&brain_logs, "intent").iter().any(|entry| {
            entry["data"]["method"] == "import_library" && entry["data"]["id"] == 1
        })
    );
    assert!(
        events_named(&brain_logs, "response")
            .iter()
            .any(|entry| { entry["data"]["id"] == 1 && entry["data"]["ok"] == true })
    );
    assert!(events_named(&brain_logs, "error").iter().any(|entry| {
        entry["data"]["code"] == "not_found" && entry["data"]["path"] == "/music/missing.wav"
    }));
    assert!(events_named(&brain_logs, "warning").iter().any(|entry| {
        entry["data"]["code"] == "analysis_failed"
            && entry["data"]["track_id"] == 101
            && entry["data"]["message"] == "could not decode audio"
    }));
    let engine_logs = read_jsonl(&log_dir.join("engine.jsonl"));
    let engine_events = events_named(&engine_logs, "engine_event");
    for event_name in ["analysis_progress", "analysis_finished", "analysis_failed"] {
        assert!(
            engine_events
                .iter()
                .any(|entry| entry["data"]["engine_event"] == event_name),
            "engine log should record {event_name}"
        );
    }
}

#[cfg(unix)]
#[test]
fn brain_surfaces_engine_import_and_analysis_request_errors_in_snapshots() {
    let temp = TempDir::new("brain-request-errors");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let fake = fake_engine(
        root,
        "engine-request-errors",
        r#"read handshake
printf '%s\n' '{"type":"handshake","protocol_version":1,"sender":{"name":"autodj-engine-sidecar","version":"0.1.0"}}'
imported=0
while read line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"library_list"'*)
      if [ "$imported" -eq 1 ]; then
        printf '{"type":"response","id":%s,"ok":{"tracks":[{"track_id":200,"title":"good","artist":null,"album":null,"duration":0.0,"bpm":0.0,"key":"","energy_rating":null,"analysis_status":{"status":"unanalysed"}}]}}\n' "$id"
      else
        printf '{"type":"response","id":%s,"ok":{"tracks":[]}}\n' "$id"
      fi
      ;;
    *'"method":"import"'*)
      if printf '%s' "$line" | grep -q 'fail-import'; then
        printf '{"type":"response","id":%s,"error":{"code":"import_failed","message":"failed to write Library"}}\n' "$id"
      else
        imported=1
        printf '{"type":"response","id":%s,"ok":{"tracks":[{"track_id":200}],"errors":[]}}\n' "$id"
      fi
      ;;
    *'"method":"analyse"'*)
      printf '{"type":"response","id":%s,"error":{"code":"library_failed","message":"failed to read Library"}}\n' "$id"
      ;;
    *'"method":"stop"'*)
      printf '{"type":"response","id":%s,"ok":{"state":"stopped","deck":null,"track_id":null,"position":0.0,"duration":0.0,"preloaded_track_id":null}}\n' "$id"
      exit 0
      ;;
  esac
done"#,
    );
    let mut brain = BrainProcess::spawn(root, &library, Some(&fake));
    handshake_and_snapshot(&mut brain);

    brain.send(&Message::request(
        1,
        IMPORT_LIBRARY_METHOD,
        serde_json::json!({"paths": ["/music/fail-import"]}),
    ));
    let mut import_failed_response = false;
    let mut import_error_snapshot = false;
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 1);
                let error = response.error.expect("import error response");
                assert_eq!(error.code, "import_failed");
                import_failed_response = true;
            }
            Message::Event(event) if event.event == LIBRARY_SNAPSHOT_EVENT => {}
            Message::Event(event) if event.event == SESSION_SNAPSHOT_EVENT => {
                let snapshot: SessionSnapshot =
                    serde_json::from_value(event.data).expect("snapshot payload");
                if snapshot.errors.iter().any(|error| {
                    error.code == "import_failed" && error.message == "failed to write Library"
                }) {
                    import_error_snapshot = true;
                }
            }
            other => panic!("unexpected message: {other:?}"),
        }
        if import_failed_response && import_error_snapshot {
            break;
        }
    }

    brain.send(&Message::request(
        2,
        IMPORT_LIBRARY_METHOD,
        serde_json::json!({"paths": ["/music/good.wav"]}),
    ));
    let mut import_library_ok_again = false;
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 2);
                assert!(response.error.is_none());
                import_library_ok_again = true;
            }
            Message::Event(event) if event.event == LIBRARY_SNAPSHOT_EVENT => {}
            Message::Event(event) if event.event == SESSION_SNAPSHOT_EVENT => {
                let snapshot: SessionSnapshot =
                    serde_json::from_value(event.data).expect("snapshot payload");
                if snapshot.errors.iter().any(|error| {
                    error.code == "library_failed" && error.message == "failed to read Library"
                }) {
                    break;
                }
            }
            other => panic!("unexpected message: {other:?}"),
        }
    }
    assert!(import_library_ok_again, "second import_library response");
    brain.send(&Message::request(3, STOP_METHOD, serde_json::json!({})));
    match brain.read_message() {
        Message::Response(response) => assert_eq!(response.id, 3),
        other => panic!("expected stop response, got {other:?}"),
    }
    let (status, stderr) = brain.finish();
    assert!(status.success(), "stderr: {stderr}");
}

#[test]
fn terminal_brain_client_imports_paths_and_shows_progress_features_and_errors() {
    let temp = TempDir::new("brain-client-import");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let wav = root.join("good.wav");
    write_fixture_wav(&wav, 2);
    let missing = root.join("missing.wav");
    let script = format!(
        "import_library {} {}\nwait 20000\nset_order_mode smooth_flow\nwait 200\nstop\n",
        wav.display(),
        missing.display()
    );
    let output = run_brain_client(root, &library, &script, brain_binary(), None);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "brain client failed\nstdout: {stdout}\nstderr: {stderr}"
    );
    assert!(
        stdout
            .lines()
            .any(|line| line.starts_with("Response import_library ok ")
                && line.contains("\"tracks\":")),
        "import_library response should expose imported track ids: {stdout}"
    );
    let libraries: Vec<serde_json::Value> = stdout
        .lines()
        .filter_map(|line| line.strip_prefix("Event library_snapshot "))
        .map(|json| serde_json::from_str(json).expect("library snapshot JSON"))
        .collect();
    assert!(
        libraries.iter().any(|library| {
            library["tracks"]
                .as_array()
                .unwrap()
                .iter()
                .any(|track| track["analysis_status"]["status"] == "analysing")
        }),
        "expected a Library snapshot with analysis progress: {stdout}"
    );
    assert!(
        libraries.iter().any(|library| {
            library["tracks"].as_array().unwrap().iter().any(|track| {
                track["analysis_status"]["status"] == "analysed"
                    && track["title"] == "good"
                    && track["bpm"].as_f64().is_some_and(|bpm| bpm > 0.0)
            })
        }),
        "expected the analysed Library track with metadata: {stdout}"
    );
    let snapshots: Vec<serde_json::Value> = stdout
        .lines()
        .filter_map(|line| line.strip_prefix("Event session_snapshot "))
        .map(|json| serde_json::from_str(json).expect("snapshot JSON"))
        .collect();
    assert!(
        snapshots.iter().all(|snapshot| {
            snapshot["pool"].as_array().unwrap().is_empty()
                && snapshot["queue"].as_array().unwrap().is_empty()
                && snapshot["track_features"].as_array().unwrap().is_empty()
        }),
        "Library imports must not join the Session Pool or Queue: {stdout}"
    );
    assert!(
        stdout.contains("Response set_order_mode ok {}"),
        "stdout: {stdout}"
    );
    let missing_text = missing.to_string_lossy().into_owned();
    assert!(
        snapshots.iter().any(
            |snapshot| snapshot["errors"]
                .as_array()
                .unwrap()
                .iter()
                .any(
                    |error| error["path"].as_str() == Some(missing_text.as_str())
                        && error["code"] == "not_found"
                )
        ),
        "expected the missing path error in a snapshot: {stdout}"
    );
    assert!(stdout.contains("Response stop ok"), "stdout: {stdout}");
}

#[test]
fn brain_crate_crud_updates_library_snapshots_and_persists_across_restarts() {
    let temp = TempDir::new("brain-crates");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let first = root.join("first.wav");
    let second = root.join("second.wav");
    write_wav(&first, 0.1);
    write_wav(&second, 0.1);

    let mut snapshots = Vec::new();
    let mut libraries = Vec::new();
    let mut brain = BrainProcess::spawn(root, &library, None);
    handshake_and_snapshot(&mut brain);
    brain.send(&Message::request(
        1,
        IMPORT_LIBRARY_METHOD,
        serde_json::json!({"paths": [first.to_string_lossy(), second.to_string_lossy()]}),
    ));
    let response = wait_for_response(&mut brain, 1, &mut snapshots, &mut libraries);
    let imported: ImportResponse =
        serde_json::from_value(response.ok.expect("import ok payload")).expect("import payload");
    assert_eq!(imported.tracks.len(), 2);
    let first_id = imported.tracks[0].track_id;
    let second_id = imported.tracks[1].track_id;

    brain.send(&Message::request(
        2,
        CREATE_CRATE_METHOD,
        serde_json::json!({"name": "Warm-up", "track_ids": [first_id]}),
    ));
    let response = wait_for_response(&mut brain, 2, &mut snapshots, &mut libraries);
    let warm: Crate =
        serde_json::from_value(response.ok.expect("create crate payload")).expect("crate payload");
    assert_eq!(warm.name, "Warm-up");
    assert_eq!(warm.track_ids, [first_id]);
    let warm_id = warm.crate_id;

    brain.send(&Message::request(
        3,
        ADD_TO_CRATE_METHOD,
        serde_json::json!({"crate_id": warm_id, "track_ids": [second_id, first_id]}),
    ));
    let response = wait_for_response(&mut brain, 3, &mut snapshots, &mut libraries);
    let warm: Crate =
        serde_json::from_value(response.ok.expect("add crate payload")).expect("crate payload");
    assert_eq!(warm.track_ids, [first_id, second_id]);

    brain.send(&Message::request(
        4,
        REMOVE_FROM_CRATE_METHOD,
        serde_json::json!({"crate_id": warm_id, "track_ids": [first_id]}),
    ));
    let response = wait_for_response(&mut brain, 4, &mut snapshots, &mut libraries);
    let warm: Crate =
        serde_json::from_value(response.ok.expect("remove crate payload")).expect("crate payload");
    assert_eq!(warm.track_ids, [second_id]);

    brain.send(&Message::request(
        5,
        RENAME_CRATE_METHOD,
        serde_json::json!({"crate_id": warm_id, "name": "Warm up"}),
    ));
    let response = wait_for_response(&mut brain, 5, &mut snapshots, &mut libraries);
    let warm: Crate =
        serde_json::from_value(response.ok.expect("rename crate payload")).expect("crate payload");
    assert_eq!(warm.name, "Warm up");
    assert_eq!(warm.track_ids, [second_id]);

    brain.send(&Message::request(
        6,
        CREATE_CRATE_METHOD,
        serde_json::json!({"name": "Empty", "track_ids": []}),
    ));
    let response = wait_for_response(&mut brain, 6, &mut snapshots, &mut libraries);
    let empty: Crate =
        serde_json::from_value(response.ok.expect("empty crate payload")).expect("crate payload");
    assert!(empty.track_ids.is_empty());

    let library_snapshot = wait_for_library_snapshot(&mut brain, &mut snapshots);
    assert_eq!(library_snapshot.crates.len(), 2);
    assert!(library_snapshot.crates.iter().any(
        |crate_record| crate_record.name == "Warm up" && crate_record.track_ids == [second_id]
    ));
    assert!(
        library_snapshot
            .crates
            .iter()
            .any(|crate_record| crate_record.name == "Empty" && crate_record.track_ids.is_empty())
    );
    assert!(
        snapshots.iter().all(|snapshot| {
            snapshot.queue.is_empty()
                && snapshot.pool.is_empty()
                && snapshot.track_features.is_empty()
        }),
        "crate edits must never change the Queue or Pool"
    );
    stop_brain(&mut brain, 7);
    let (status, stderr) = brain.finish();
    assert!(status.success(), "stderr: {stderr}");

    let mut snapshots = Vec::new();
    let mut brain = BrainProcess::spawn(root, &library, None);
    handshake_and_snapshot(&mut brain);
    let persisted = wait_for_library_snapshot(&mut brain, &mut snapshots);
    assert_eq!(persisted.crates.len(), 2);
    let persisted_warm = persisted
        .crates
        .iter()
        .find(|crate_record| crate_record.name == "Warm up")
        .expect("renamed crate persisted");
    assert_eq!(persisted_warm.crate_id, warm_id);
    assert_eq!(persisted_warm.track_ids, [second_id]);
    let persisted_empty = persisted
        .crates
        .iter()
        .find(|crate_record| crate_record.name == "Empty")
        .expect("empty crate persisted");
    brain.send(&Message::request(
        1,
        DELETE_CRATE_METHOD,
        serde_json::json!({"crate_id": persisted_empty.crate_id}),
    ));
    let response = wait_for_response(&mut brain, 1, &mut snapshots, &mut libraries);
    assert!(
        response.error.is_none(),
        "delete error: {:?}",
        response.error
    );
    assert_eq!(response.ok, Some(serde_json::json!({})));
    let after_delete = wait_for_library_snapshot(&mut brain, &mut snapshots);
    assert_eq!(after_delete.crates.len(), 1);
    assert_eq!(after_delete.crates[0].name, "Warm up");
    assert!(snapshots.iter().all(|snapshot| snapshot.queue.is_empty()));
    stop_brain(&mut brain, 2);
    let (status, stderr) = brain.finish();
    assert!(status.success(), "stderr: {stderr}");

    let mut snapshots = Vec::new();
    let mut brain = BrainProcess::spawn(root, &library, None);
    handshake_and_snapshot(&mut brain);
    let final_library = wait_for_library_snapshot(&mut brain, &mut snapshots);
    assert_eq!(final_library.crates.len(), 1);
    assert_eq!(final_library.crates[0].name, "Warm up");
    assert_eq!(final_library.crates[0].track_ids, [second_id]);
    stop_brain(&mut brain, 1);
    let (status, stderr) = brain.finish();
    assert!(status.success(), "stderr: {stderr}");
}

#[cfg(unix)]
#[test]
fn brain_queues_crate_analysed_tracks_reports_skips_and_removes_queue_rows() {
    let temp = TempDir::new("brain-queue-crate");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let fake = fake_engine(
        root,
        "engine-queue-crate",
        r#"read handshake
printf '%s\n' '{"type":"handshake","protocol_version":1,"sender":{"name":"autodj-engine-sidecar","version":"0.1.0"}}'
while read line; do
  printf 'request %s\n' "$line" >&2
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"library_list"'*)
      printf '{"type":"response","id":%s,"ok":{"tracks":[{"track_id":100,"title":"A","artist":null,"album":null,"duration":40.0,"bpm":120.0,"key":"8B","energy_rating":6,"analysis_status":{"status":"analysed"}},{"track_id":101,"title":"B","artist":null,"album":null,"duration":40.0,"bpm":120.0,"key":"8B","energy_rating":null,"analysis_status":{"status":"failed","message":"bad audio"}},{"track_id":102,"title":"C","artist":null,"album":null,"duration":40.0,"bpm":120.0,"key":"8B","energy_rating":null,"analysis_status":{"status":"unanalysed"}},{"track_id":103,"title":"D","artist":null,"album":null,"duration":40.0,"bpm":120.0,"key":"8B","energy_rating":6,"analysis_status":{"status":"analysed"}}],"crates":[{"crate_id":7,"name":"Warm-up","track_ids":[100,101,102,103,100]}]}}\n' "$id"
      ;;
    *'"method":"analyse"'*)
      printf '{"type":"response","id":%s,"ok":{"queued":[]}}\n' "$id"
      ;;
    *'"method":"track_features"'*)
      tid=$(printf '%s' "$line" | sed -n 's/.*"track_id":\([0-9]*\).*/\1/p')
      printf '{"type":"response","id":%s,"ok":{"track_id":%s,"title":"Track %s","bpm":120.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}\n' "$id" "$tid" "$tid"
      ;;
    *'"method":"mix_plan"'*)
      from=$(printf '%s' "$line" | sed -n 's/.*"from_track_id":\([0-9]*\).*/\1/p')
      to=$(printf '%s' "$line" | sed -n 's/.*"to_track_id":\([0-9]*\).*/\1/p')
      printf '{"type":"response","id":%s,"ok":{"status":"planned","from_track_id":%s,"to_track_id":%s,"plan":{"start":160.0,"end":192.0,"swap":null,"from":"outro","in_point":0.0,"from_phrase":null,"to_phrase":null}}}\n' "$id" "$from" "$to"
      ;;
    *'"method":"play"'*)
      tid=$(printf '%s' "$line" | sed -n 's/.*"track_id":\([0-9]*\).*/\1/p')
      printf '{"type":"event","event":"playback_state","data":{"state":"playing","deck":0,"track_id":%s,"position":0.0,"duration":180.0,"preloaded_track_id":null}}\n' "$tid"
      printf '{"type":"response","id":%s,"ok":{"deck":0,"track_id":%s}}\n' "$id" "$tid"
      ;;
    *'"method":"arm"'*)
      tid=$(printf '%s' "$line" | sed -n 's/.*"track_id":\([0-9]*\).*/\1/p')
      printf '{"type":"response","id":%s,"ok":{"deck":1,"track_id":%s,"mode":"phrase_plan","mix_point":160.0,"mix_end":192.0,"in_point":0.0,"in_end":32.0,"plan":{"start":160.0,"end":192.0,"swap":null,"from":"outro","in_point":0.0,"from_phrase":null,"to_phrase":null},"warning":null}}\n' "$id" "$tid"
      ;;
    *'"method":"disarm"'*)
      printf '{"type":"response","id":%s,"ok":{"state":"playing","deck":0,"track_id":100,"position":0.0,"duration":180.0,"preloaded_track_id":null}}\n' "$id"
      ;;
    *'"method":"add_to_crate"'*)
      printf '{"type":"response","id":%s,"ok":{"crate_id":7,"name":"Warm-up","track_ids":[103]}}\n' "$id"
      ;;
    *'"method":"delete_crate"'*)
      printf '{"type":"response","id":%s,"ok":{}}\n' "$id"
      ;;
    *'"method":"stop"'*)
      printf '{"type":"response","id":%s,"ok":{"state":"stopped","deck":null,"track_id":null,"position":0.0,"duration":0.0,"preloaded_track_id":null}}\n' "$id"
      exit 0
      ;;
  esac
done"#,
    );
    let mut brain = BrainProcess::spawn(root, &library, Some(&fake));
    handshake_and_snapshot(&mut brain);
    let mut snapshots = Vec::new();
    let mut libraries = Vec::new();
    let initial_library = wait_for_library_snapshot(&mut brain, &mut snapshots);
    assert_eq!(initial_library.crates.len(), 1);

    brain.send(&Message::request(
        1,
        QUEUE_CRATE_METHOD,
        serde_json::json!({"crate_id": 7}),
    ));
    let response = wait_for_response(&mut brain, 1, &mut snapshots, &mut libraries);
    assert!(response.error.is_none(), "queue_crate error: {response:?}");
    let crate_queued = loop {
        match brain.read_message() {
            Message::Event(event) if event.event == SESSION_SNAPSHOT_EVENT => {
                break serde_json::from_value::<SessionSnapshot>(event.data)
                    .expect("snapshot payload");
            }
            Message::Event(_) => {}
            other => panic!("unexpected message after queue_crate: {other:?}"),
        }
    };
    assert_eq!(crate_queued.queue, vec![100, 103]);
    assert_eq!(crate_queued.pool, vec![100, 103]);
    assert!(crate_queued.pins.is_empty());
    assert_eq!(crate_queued.track_features.len(), 2);
    assert!(
        crate_queued.warnings.iter().any(|warning| {
            warning.code == "queue_skipped"
                && warning.message
                    == "Skipped 3 tracks from crate Warm-up: 2 unanalysed, 1 duplicate"
        }),
        "skipped count warning missing: {:?}",
        crate_queued.warnings
    );
    assert!(!crate_queued.queue_ordered, "queue_crate leaves the Queue unordered");

    brain.send(&Message::request(2, START_METHOD, serde_json::json!({})));
    let response = wait_for_response(&mut brain, 2, &mut snapshots, &mut libraries);
    let error = response
        .error
        .as_ref()
        .expect("start on an unordered Queue must be refused");
    assert_eq!(error.code, "not_ordered", "response: {response:?}");
    let refused = loop {
        match brain.read_message() {
            Message::Event(event) if event.event == SESSION_SNAPSHOT_EVENT => {
                break serde_json::from_value::<SessionSnapshot>(event.data)
                    .expect("snapshot payload");
            }
            Message::Event(_) => {}
            other => panic!("unexpected message after refused start: {other:?}"),
        }
    };
    assert!(!refused.queue_ordered);
    assert!(
        refused.warnings.iter().any(|warning| warning.code == "not_ordered"),
        "refusal warning missing: {:?}",
        refused.warnings
    );

    brain.send(&Message::request(
        3,
        ORDER_QUEUE_METHOD,
        serde_json::json!({}),
    ));
    let response = wait_for_response(&mut brain, 3, &mut snapshots, &mut libraries);
    assert!(response.error.is_none(), "order_queue error: {response:?}");
    let ordered = loop {
        match brain.read_message() {
            Message::Event(event) if event.event == SESSION_SNAPSHOT_EVENT => {
                break serde_json::from_value::<SessionSnapshot>(event.data)
                    .expect("snapshot payload");
            }
            Message::Event(_) => {}
            other => panic!("unexpected message after order_queue: {other:?}"),
        }
    };
    assert!(ordered.queue_ordered);
    assert_eq!(ordered.queue, vec![100, 103]);

    brain.send(&Message::request(4, START_METHOD, serde_json::json!({})));
    let response = wait_for_response(&mut brain, 4, &mut snapshots, &mut libraries);
    assert!(response.error.is_none(), "start error: {response:?}");
    loop {
        match brain.read_message() {
            Message::Event(event) if event.event == SESSION_SNAPSHOT_EVENT => {
                let snapshot: SessionSnapshot =
                    serde_json::from_value(event.data).expect("snapshot payload");
                if snapshot.current_track_id == Some(100) && snapshot.next_track_id == Some(103) {
                    assert_eq!(snapshot.queue, vec![103]);
                    break;
                }
            }
            Message::Event(_) => {}
            Message::Response(_) => {}
            other => panic!("unexpected message after start: {other:?}"),
        }
    }

    brain.send(&Message::request(
        5,
        REMOVE_QUEUE_ENTRY_METHOD,
        serde_json::json!({"position": 0}),
    ));
    let response = wait_for_response(&mut brain, 5, &mut snapshots, &mut libraries);
    assert!(response.error.is_none(), "remove last error: {response:?}");
    let empty = loop {
        match brain.read_message() {
            Message::Event(event) if event.event == SESSION_SNAPSHOT_EVENT => {
                let snapshot: SessionSnapshot =
                    serde_json::from_value(event.data).expect("snapshot payload");
                if snapshot.queue.is_empty() {
                    assert!(snapshot.next_track_id.is_none());
                    break snapshot;
                }
            }
            Message::Event(_) => {}
            other => panic!("unexpected message after remove last: {other:?}"),
        }
    };
    assert_eq!(empty.pool, vec![100, 103]);

    brain.send(&Message::request(
        6,
        QUEUE_CRATE_METHOD,
        serde_json::json!({"crate_id": 7}),
    ));
    let response = wait_for_response(&mut brain, 6, &mut snapshots, &mut libraries);
    assert!(response.error.is_none(), "second queue_crate error: {response:?}");
    let requeued = loop {
        match brain.read_message() {
            Message::Event(event) if event.event == SESSION_SNAPSHOT_EVENT => {
                let snapshot: SessionSnapshot =
                    serde_json::from_value(event.data).expect("snapshot payload");
                if snapshot.queue == vec![100, 103] && snapshot.transition.is_some() {
                    break snapshot;
                }
            }
            Message::Event(_) => {}
            other => panic!("unexpected message after second queue_crate: {other:?}"),
        }
    };
    assert_eq!(requeued.next_track_id, Some(100));

    brain.send(&Message::request(
        7,
        ADD_TO_CRATE_METHOD,
        serde_json::json!({"crate_id": 7, "track_ids": [103]}),
    ));
    let response = wait_for_response(&mut brain, 7, &mut snapshots, &mut libraries);
    assert!(response.error.is_none(), "crate edit error: {response:?}");
    let updated_library = wait_for_library_snapshot(&mut brain, &mut snapshots);
    assert_eq!(updated_library.crates[0].track_ids, vec![103]);

    brain.send(&Message::request(
        8,
        REMOVE_QUEUE_ENTRY_METHOD,
        serde_json::json!({"position": 0}),
    ));
    let response = wait_for_response(&mut brain, 8, &mut snapshots, &mut libraries);
    assert!(response.error.is_none(), "remove after crate edit error: {response:?}");
    let after_edit = loop {
        match brain.read_message() {
            Message::Event(event) if event.event == SESSION_SNAPSHOT_EVENT => {
                let snapshot: SessionSnapshot =
                    serde_json::from_value(event.data).expect("snapshot payload");
                if snapshot.queue == vec![103] {
                    break snapshot;
                }
            }
            Message::Event(_) => {}
            other => panic!("unexpected message after crate edit remove: {other:?}"),
        }
    };
    assert_eq!(after_edit.pool, vec![100, 103]);

    brain.send(&Message::request(
        9,
        DELETE_CRATE_METHOD,
        serde_json::json!({"crate_id": 7}),
    ));
    let response = wait_for_response(&mut brain, 9, &mut snapshots, &mut libraries);
    assert!(response.error.is_none(), "delete crate error: {response:?}");
    stop_brain(&mut brain, 10);
    let (status, stderr) = brain.finish();
    assert!(status.success(), "stderr: {stderr}");
    assert!(
        stderr.contains(
            "\"method\":\"mix_plan\",\"params\":{\"from_track_id\":100,\"to_track_id\":100}"
        ) && stderr.matches("\"method\":\"arm\"").count() >= 2,
        "requeueing a crate must re-arm the new next track: {stderr}"
    );
    assert!(
        stderr.matches("\"method\":\"disarm\"").count() >= 2,
        "clearing and replacing next must disarm: {stderr}"
    );
}

#[cfg(unix)]
#[test]
fn brain_starts_arms_locks_pauses_resumes_and_stops_through_the_engine() {
    let temp = TempDir::new("brain-start-flow");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let fake = fake_engine(
        root,
        "engine-start-flow",
        r#"read handshake
printf '%s\n' '{"type":"handshake","protocol_version":1,"sender":{"name":"autodj-engine-sidecar","version":"0.1.0"}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":100,"bpm":120.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":101,"bpm":124.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
while read line; do
  printf 'request %s\n' "$line" >&2
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"mix_plan"'*)
      printf '{"type":"response","id":%s,"ok":{"status":"planned","from_track_id":100,"to_track_id":101,"plan":{"start":140.0,"end":160.0,"swap":null,"from":"outro","in_point":0.0,"from_phrase":null,"to_phrase":null}}}\n' "$id"
      ;;
    *'"method":"play"'*)
      printf '%s\n' '{"type":"event","event":"playback_state","data":{"state":"playing","deck":0,"track_id":100,"position":0.0,"duration":180.0,"preloaded_track_id":null}}'
      printf '{"type":"response","id":%s,"ok":{"deck":0,"track_id":100}}\n' "$id"
      ;;
    *'"method":"arm"'*)
      printf '{"type":"response","id":%s,"ok":{"deck":1,"track_id":101,"mode":"phrase_plan","mix_point":140.0,"mix_end":160.0,"in_point":0.0,"in_end":20.0,"plan":{"start":140.0,"end":160.0,"swap":null,"from":"outro","in_point":0.0,"from_phrase":null,"to_phrase":null},"warning":null}}\n' "$id"
      printf '%s\n' '{"type":"event","event":"playback_position","data":{"deck":0,"track_id":100,"position":80.0,"duration":180.0}}'
      ;;
    *'"method":"pause"'*)
      printf '{"type":"response","id":%s,"ok":{"state":"paused","deck":0,"track_id":100,"position":80.0,"duration":180.0,"preloaded_track_id":101}}\n' "$id"
      ;;
    *'"method":"resume"'*)
      printf '{"type":"response","id":%s,"ok":{"state":"playing","deck":0,"track_id":100,"position":80.0,"duration":180.0,"preloaded_track_id":101}}\n' "$id"
      ;;
    *'"method":"stop"'*)
      printf '{"type":"response","id":%s,"ok":{"state":"stopped","deck":null,"track_id":null,"position":0.0,"duration":0.0,"preloaded_track_id":null}}\n' "$id"
      ;;
  esac
done"#,
    );
    let mut brain = BrainProcess::spawn(root, &library, Some(&fake));
    let initial = handshake_and_snapshot(&mut brain);
    let log_dir = PathBuf::from(
        assert_snapshot_event(&initial)
            .log_directory
            .expect("initial snapshot exposes log_directory"),
    );
    let _ = read_snapshot(&mut brain);
    let _ = read_snapshot(&mut brain);
    queue_tracks_for_test(&mut brain, &[100, 101]);

    brain.send(&Message::request(1, START_METHOD, serde_json::json!({})));
    let mut start_ok = false;
    let mut armed_before_lock = false;
    let mut locked = false;
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 1);
                assert!(response.error.is_none(), "start error: {response:?}");
                start_ok = true;
            }
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {}
            message => {
                let snapshot = assert_snapshot_event(&message);
                if snapshot.current_track_id == Some(100)
                    && snapshot.next_track_id == Some(101)
                    && snapshot.queue == [101]
                    && snapshot.playback_state == autodj_protocol::TransportState::Playing
                {
                    if let Some(transition) = &snapshot.transition {
                        assert_eq!(transition.mode, autodj_protocol::ArmMode::PhrasePlan);
                        assert_eq!(transition.state, autodj_protocol::TransitionState::Armed);
                        assert_eq!((transition.mix_point, transition.mix_end), (140.0, 160.0));
                        assert!(transition.fallback_reason.is_none());
                        if !snapshot.preload_lock.active {
                            armed_before_lock = true;
                        }
                    }
                    if snapshot.preload_lock.active {
                        assert_eq!(snapshot.preload_lock.track_id, Some(101));
                        locked = true;
                    }
                }
            }
        }
        if start_ok && armed_before_lock && locked {
            break;
        }
    }

    brain.send(&Message::request(2, PAUSE_METHOD, serde_json::json!({})));
    let mut paused = false;
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 2);
                assert!(response.error.is_none());
            }
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {}
            message => {
                let snapshot = assert_snapshot_event(&message);
                if snapshot.playback_state == autodj_protocol::TransportState::Paused {
                    assert_eq!(snapshot.current_track_id, Some(100));
                    paused = true;
                }
            }
        }
        if paused {
            break;
        }
    }

    brain.send(&Message::request(3, RESUME_METHOD, serde_json::json!({})));
    let mut resumed = false;
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 3);
                assert!(response.error.is_none());
            }
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {}
            message => {
                let snapshot = assert_snapshot_event(&message);
                if snapshot.playback_state == autodj_protocol::TransportState::Playing {
                    assert_eq!(snapshot.current_track_id, Some(100));
                    resumed = true;
                }
            }
        }
        if resumed {
            break;
        }
    }

    brain.send(&Message::request(4, STOP_METHOD, serde_json::json!({})));
    let mut stop_ok = false;
    let mut stopped_snapshot = false;
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 4);
                assert!(response.error.is_none());
                stop_ok = true;
            }
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {}
            message => {
                let snapshot = assert_snapshot_event(&message);
                if snapshot.playback_state == autodj_protocol::TransportState::Stopped
                    && snapshot.current_track_id.is_none()
                    && snapshot.next_track_id.is_none()
                {
                    stopped_snapshot = true;
                }
            }
        }
        if stop_ok && stopped_snapshot {
            break;
        }
    }
    brain.send(&Message::request(5, STOP_METHOD, serde_json::json!({})));
    loop {
        match brain.read_message() {
            Message::Response(response) if response.id == 5 => {
                assert!(response.error.is_none(), "second stop error: {response:?}");
                break;
            }
            _ => {}
        }
    }
    let (status, stderr) = brain.finish();
    assert!(status.success(), "stderr: {stderr}");
    let mix_pos = stderr
        .find("\"method\":\"mix_plan\"")
        .unwrap_or_else(|| panic!("missing mix_plan request: {stderr}"));
    let play_pos = stderr
        .find("\"method\":\"play\"")
        .unwrap_or_else(|| panic!("missing play request: {stderr}"));
    let arm_pos = stderr
        .find("\"method\":\"arm\"")
        .unwrap_or_else(|| panic!("missing arm request: {stderr}"));
    assert!(mix_pos < play_pos && play_pos < arm_pos, "stderr: {stderr}");
    assert!(
        stderr.contains("\"plan\":{\"start\":140.0"),
        "arm should carry the phrase plan: {stderr}"
    );
    assert_session_log_files(&log_dir);
    let brain_logs = read_jsonl(&log_dir.join("brain.jsonl"));
    let engine_logs = read_jsonl(&log_dir.join("engine.jsonl"));
    assert!(!events_named(&brain_logs, "ordering_decision").is_empty());
    assert!(!events_named(&brain_logs, "next_track_decision").is_empty());
    assert!(!events_named(&brain_logs, "intent").is_empty());
    assert!(!events_named(&brain_logs, "response").is_empty());
    let transitions = events_named(&brain_logs, "transition");
    assert!(
        transitions.iter().any(|entry| {
            let data = &entry["data"];
            data["reason"] == "start_arm"
                && data["mode"] == "phrase_plan"
                && data["rule"] == "phrase_plan"
                && data["from_track_id"] == 100
                && data["to_track_id"] == 101
                && data["mix_point"] == 140.0
                && data["mix_end"] == 160.0
                && data["mix_length"] == 20.0
                && data["from_energy"] == 6
                && data["from_key"] == "8A"
                && data["from_bpm"] == 120.0
                && data["to_energy"] == 6
                && data["to_key"] == "8A"
                && data["to_bpm"] == 124.0
                && data["skipped"] == false
                && data["audio_error"].is_null()
                && data.get("in_point").is_some()
                && data.get("from_phrase").is_some()
                && data.get("to_phrase").is_some()
        }),
        "planned transition log must carry the PLAN fields: {transitions:?}"
    );
    let locks = events_named(&brain_logs, "preload_lock");
    assert!(locks.iter().any(|entry| entry["data"]["active"] == true));
    assert!(locks.iter().any(|entry| entry["data"]["active"] == false));
    let requests = events_named(&engine_logs, "engine_request");
    for method in ["mix_plan", "play", "arm", "pause", "resume", "stop"] {
        assert!(
            requests
                .iter()
                .any(|entry| entry["data"]["method"] == method),
            "engine log should record {method} request"
        );
    }
    assert!(!events_named(&engine_logs, "engine_response").is_empty());
    let engine_events = events_named(&engine_logs, "engine_event");
    assert!(
        engine_events
            .iter()
            .any(|entry| entry["data"]["engine_event"] == "playback_state")
    );
    assert!(
        engine_events
            .iter()
            .any(|entry| entry["data"]["engine_event"] == "playback_position")
    );
    let ends = events_named(&brain_logs, "session_end");
    assert_eq!(
        ends.last().expect("session_end log")["data"]["reason"],
        "ui_link_eof"
    );
}

#[cfg(unix)]
#[test]
fn brain_arms_default_fade_with_warning_when_the_phrase_plan_falls_back() {
    let temp = TempDir::new("brain-start-fallback");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let fake = fake_engine(
        root,
        "engine-start-fallback",
        r#"read handshake
printf '%s\n' '{"type":"handshake","protocol_version":1,"sender":{"name":"autodj-engine-sidecar","version":"0.1.0"}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":100,"bpm":120.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":101,"bpm":124.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
while read line; do
  printf 'request %s\n' "$line" >&2
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"mix_plan"'*)
      printf '{"type":"response","id":%s,"ok":{"status":"fallback","from_track_id":100,"to_track_id":101,"reason":"no_usable_plan","message":"no phrase mix fits"}}\n' "$id"
      ;;
    *'"method":"play"'*)
      printf '{"type":"response","id":%s,"ok":{"deck":0,"track_id":100}}\n' "$id"
      ;;
    *'"method":"arm"'*)
      printf '{"type":"response","id":%s,"ok":{"deck":1,"track_id":101,"mode":"default_fade","mix_point":178.0,"mix_end":180.0,"in_point":0.0,"in_end":2.0,"plan":null,"warning":null}}\n' "$id"
      ;;
    *'"method":"stop"'*)
      printf '{"type":"response","id":%s,"ok":{"state":"stopped","deck":null,"track_id":null,"position":0.0,"duration":0.0,"preloaded_track_id":null}}\n' "$id"
      exit 0
      ;;
  esac
done"#,
    );
    let mut brain = BrainProcess::spawn(root, &library, Some(&fake));
    let initial = handshake_and_snapshot(&mut brain);
    let log_dir = PathBuf::from(
        assert_snapshot_event(&initial)
            .log_directory
            .expect("initial snapshot exposes log_directory"),
    );
    let _ = read_snapshot(&mut brain);
    let _ = read_snapshot(&mut brain);
    queue_tracks_for_test(&mut brain, &[100, 101]);

    brain.send(&Message::request(1, START_METHOD, serde_json::json!({})));
    let mut start_ok = false;
    let mut fallback_seen = false;
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 1);
                assert!(response.error.is_none(), "start error: {response:?}");
                start_ok = true;
            }
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {}
            message => {
                let snapshot = assert_snapshot_event(&message);
                if let Some(transition) = &snapshot.transition {
                    assert_eq!(transition.mode, autodj_protocol::ArmMode::DefaultFade);
                    assert_eq!(
                        transition.fallback_reason,
                        Some(autodj_protocol::MixPlanFallbackReason::NoUsablePlan)
                    );
                    let warning = transition.warning.as_deref().expect("fallback warning");
                    assert!(warning.contains("no phrase mix fits"), "warning: {warning}");
                    assert!(warning.contains("Default fade"), "warning: {warning}");
                    assert!(snapshot.warnings.iter().any(|diagnostic| {
                        diagnostic.code == "transition_fallback"
                            && diagnostic.track_id == Some(101)
                            && diagnostic.message.contains("Default fade")
                    }));
                    fallback_seen = true;
                }
            }
        }
        if start_ok && fallback_seen {
            break;
        }
    }
    brain.send(&Message::request(2, STOP_METHOD, serde_json::json!({})));
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 2);
                assert!(response.error.is_none());
                break;
            }
            _ => {}
        }
    }
    let (status, stderr) = brain.finish();
    assert!(status.success(), "stderr: {stderr}");
    assert!(
        stderr.contains("\"method\":\"arm\"") && stderr.contains("\"plan\":null"),
        "arm should request the Default fade: {stderr}"
    );
    let brain_logs = read_jsonl(&log_dir.join("brain.jsonl"));
    let transition = events_named(&brain_logs, "transition")
        .into_iter()
        .find(|entry| entry["data"]["mode"] == "default_fade")
        .expect("default fade transition log");
    assert_eq!(transition["data"]["fallback_reason"], "no_usable_plan");
    assert_eq!(transition["data"]["rule"], "fallback:no_usable_plan");
    assert_eq!(transition["data"]["from_track_id"], 100);
    assert_eq!(transition["data"]["to_track_id"], 101);
    assert_eq!(transition["data"]["mix_point"], 178.0);
    assert_eq!(transition["data"]["mix_end"], 180.0);
    assert_eq!(transition["data"]["mix_length"], 2.0);
    assert_eq!(transition["data"]["from_energy"], 6);
    assert_eq!(transition["data"]["from_key"], "8A");
    assert_eq!(transition["data"]["from_bpm"], 120.0);
    assert_eq!(transition["data"]["to_energy"], 6);
    assert_eq!(transition["data"]["to_key"], "8A");
    assert_eq!(transition["data"]["to_bpm"], 124.0);
    assert_eq!(transition["data"]["skipped"], false);
    assert!(transition["data"]["audio_error"].is_null());
    assert!(transition["data"].get("from_phrase").is_some());
    assert!(transition["data"].get("to_phrase").is_some());
    assert!(
        transition["data"]["warning"]
            .as_str()
            .is_some_and(|warning| warning.contains("Default fade"))
    );
    let warnings = events_named(&brain_logs, "warning");
    assert!(warnings.iter().any(|entry| {
        entry["data"]["code"] == "transition_fallback"
            && entry["data"]["track_id"] == 101
            && entry["data"]["message"]
                .as_str()
                .is_some_and(|message| message.contains("no phrase mix fits"))
    }));
}

#[test]
fn terminal_brain_client_starts_pauses_resumes_and_stops_with_snapshot_fields() {
    let temp = TempDir::new("brain-client-start");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let track_a = root.join("a.wav");
    let track_b = root.join("b.wav");
    write_fixture_wav(&track_a, 20);
    write_fixture_wav(&track_b, 20);
    let imported = run_brain_client(
        root,
        &library,
        &format!(
            "import_library {} {}\nwait 20000\nstop\n",
            track_a.display(),
            track_b.display()
        ),
        brain_binary(),
        None,
    );
    let imported_stdout = String::from_utf8_lossy(&imported.stdout);
    assert!(
        imported.status.success(),
        "import run failed: {imported_stdout}\n{}",
        String::from_utf8_lossy(&imported.stderr)
    );
    let payload_line = imported_stdout
        .lines()
        .find(|line| line.starts_with("Response import_library ok "))
        .expect("import_library response");
    let payload: autodj_protocol::ImportResponse = serde_json::from_str(
        payload_line
            .strip_prefix("Response import_library ok ")
            .expect("response prefix"),
    )
    .expect("import payload");
    let ids: Vec<usize> = payload.tracks.iter().map(|track| track.track_id).collect();
    assert_eq!(ids.len(), 2);
    let script = format!(
        "wait 1000\nadd_to_queue {}\nadd_to_queue {}\norder_queue\nwait 500\nstart\nwait 1000\npause\nwait 500\nresume\nwait 500\nstop\n",
        ids[0], ids[1]
    );
    let output = run_brain_client(root, &library, &script, brain_binary(), None);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "brain client failed\nstdout: {stdout}\nstderr: {stderr}"
    );
    for expected in [
        "Response start ok {}",
        "Response pause ok {}",
        "Response resume ok {}",
        "Response stop ok",
    ] {
        assert!(
            stdout.contains(expected),
            "stdout should contain {expected:?}: {stdout}"
        );
    }
    let snapshots: Vec<serde_json::Value> = stdout
        .lines()
        .filter_map(|line| line.strip_prefix("Event session_snapshot "))
        .map(|json| serde_json::from_str(json).expect("snapshot JSON"))
        .collect();
    assert!(
        snapshots.iter().any(|snapshot| {
            snapshot["playback_state"] == "playing"
                && snapshot["current_track_id"].is_number()
                && snapshot["next_track_id"].is_number()
                && snapshot["transition"].is_object()
                && snapshot["preload_lock"]["active"] == true
                && snapshot["preload_lock"]["track_id"] == snapshot["next_track_id"]
        }),
        "expected an armed playing snapshot with current, next and the Preload lock: {stdout}"
    );
    assert!(
        snapshots
            .iter()
            .any(|snapshot| snapshot["playback_state"] == "paused"),
        "expected a paused snapshot: {stdout}"
    );
    assert!(
        snapshots.iter().any(|snapshot| {
            snapshot["playback_state"] == "playing" && snapshot["transition"].is_object()
        }),
        "expected a resumed snapshot: {stdout}"
    );
    assert!(
        snapshots
            .iter()
            .any(|snapshot| snapshot["playback_state"] == "stopped"),
        "expected a stopped snapshot: {stdout}"
    );
}

#[cfg(unix)]
fn next_flow_engine(root: &Path, name: &str) -> PathBuf {
    fake_engine(
        root,
        name,
        r#"read handshake
printf '%s\n' '{"type":"handshake","protocol_version":1,"sender":{"name":"autodj-engine-sidecar","version":"0.1.0"}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":100,"bpm":120.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":101,"bpm":121.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":102,"bpm":122.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
while read line; do
  printf 'request %s\n' "$line" >&2
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"mix_plan"'*)
      if printf '%s' "$line" | grep -q '"to_track_id":102'; then
        printf '{"type":"response","id":%s,"ok":{"status":"planned","from_track_id":101,"to_track_id":102,"plan":{"start":100.0,"end":120.0,"swap":null,"from":"outro","in_point":0.0,"from_phrase":null,"to_phrase":null}}}\n' "$id"
      else
        printf '{"type":"response","id":%s,"ok":{"status":"planned","from_track_id":100,"to_track_id":101,"plan":{"start":40.0,"end":48.0,"swap":null,"from":"outro","in_point":0.0,"from_phrase":null,"to_phrase":null}}}\n' "$id"
      fi
      ;;
    *'"method":"play"'*)
      printf '%s\n' '{"type":"event","event":"playback_state","data":{"state":"playing","deck":0,"track_id":100,"position":0.0,"duration":180.0,"preloaded_track_id":null}}'
      printf '{"type":"response","id":%s,"ok":{"deck":0,"track_id":100}}\n' "$id"
      ;;
    *'"method":"arm"'*)
      if printf '%s' "$line" | grep -q '"track_id":102'; then
        printf '{"type":"response","id":%s,"ok":{"deck":0,"track_id":102,"mode":"phrase_plan","mix_point":100.0,"mix_end":120.0,"in_point":0.0,"in_end":20.0,"plan":{"start":100.0,"end":120.0,"swap":null,"from":"outro","in_point":0.0,"from_phrase":null,"to_phrase":null},"warning":null}}\n' "$id"
      else
        printf '{"type":"response","id":%s,"ok":{"deck":1,"track_id":101,"mode":"phrase_plan","mix_point":40.0,"mix_end":48.0,"in_point":0.0,"in_end":8.0,"plan":{"start":40.0,"end":48.0,"swap":null,"from":"outro","in_point":0.0,"from_phrase":null,"to_phrase":null},"warning":null}}\n' "$id"
      fi
      ;;
    *'"method":"next"'*)
      printf '{"type":"response","id":%s,"ok":{"deck":1,"track_id":101,"mode":"phrase_plan","mix_point":120.0,"mix_end":140.0,"in_point":0.0,"in_end":20.0,"plan":{"start":120.0,"end":140.0,"swap":null,"from":"phrase","in_point":0.0,"from_phrase":null,"to_phrase":null},"warning":null}}\n' "$id"
      printf '%s\n' '{"type":"event","event":"transition_progress","data":{"from_track_id":100,"to_track_id":101,"progress":0.5}}'
      printf '%s\n' '{"type":"event","event":"transition_finished","data":{"from_track_id":100,"to_track_id":101}}'
      printf '%s\n' '{"type":"event","event":"playback_position","data":{"deck":1,"track_id":101,"position":45.0,"duration":180.0}}'
      ;;
    *'"method":"stop"'*)
      printf '{"type":"response","id":%s,"ok":{"state":"stopped","deck":null,"track_id":null,"position":0.0,"duration":0.0,"preloaded_track_id":null}}\n' "$id"
      exit 0
      ;;
  esac
done"#,
    )
}

#[cfg(unix)]
#[test]
fn brain_next_starts_a_transition_and_prearms_the_following_pair() {
    let temp = TempDir::new("brain-next-flow");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let fake = next_flow_engine(root, "engine-next-flow");
    let mut brain = BrainProcess::spawn(root, &library, Some(&fake));
    let initial = handshake_and_snapshot(&mut brain);
    let log_dir = PathBuf::from(
        assert_snapshot_event(&initial)
            .log_directory
            .expect("initial snapshot exposes log_directory"),
    );
    loop {
        let snapshot = read_snapshot(&mut brain);
        if snapshot.track_features.len() == 3 {
            break;
        }
    }
    queue_tracks_for_test(&mut brain, &[100, 101, 102]);

    brain.send(&Message::request(1, START_METHOD, serde_json::json!({})));
    let mut start_ok = false;
    let mut first_armed = false;
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 1);
                assert!(response.error.is_none(), "start error: {response:?}");
                start_ok = true;
            }
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {}
            message => {
                let snapshot = assert_snapshot_event(&message);
                if snapshot.current_track_id == Some(100)
                    && snapshot.next_track_id == Some(101)
                    && snapshot.preload_lock.active
                    && snapshot.preload_lock.track_id == Some(101)
                    && snapshot
                        .transition
                        .as_ref()
                        .is_some_and(|transition| transition.to_track_id == 101)
                {
                    first_armed = true;
                }
            }
        }
        if start_ok && first_armed {
            break;
        }
    }

    brain.send(&Message::request(2, NEXT_METHOD, serde_json::json!({})));
    let mut next_ok = false;
    let mut saw_progress = false;
    let mut saw_finish_advance = false;
    let mut saw_following_armed = false;
    let mut saw_following_locked = false;
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 2);
                assert!(response.error.is_none(), "next error: {response:?}");
                next_ok = true;
            }
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {}
            message => {
                let snapshot = assert_snapshot_event(&message);
                if let Some(transition) = &snapshot.transition {
                    if transition.to_track_id == 101
                        && transition.state == TransitionState::InProgress
                        && (transition.progress - 0.5).abs() < 1e-9
                    {
                        saw_progress = true;
                    }
                    if transition.to_track_id == 102
                        && transition.state == TransitionState::Armed
                        && transition.mode == ArmMode::PhrasePlan
                        && (transition.mix_point - 100.0).abs() < 1e-9
                    {
                        saw_following_armed = true;
                    }
                }
                if snapshot.current_track_id == Some(101)
                    && snapshot.next_track_id == Some(102)
                    && snapshot.queue == [102]
                    && snapshot.transition.is_none()
                {
                    saw_finish_advance = true;
                }
                if snapshot.next_track_id == Some(102)
                    && snapshot.preload_lock.active
                    && snapshot.preload_lock.track_id == Some(102)
                {
                    saw_following_locked = true;
                }
            }
        }
        if next_ok
            && saw_progress
            && saw_finish_advance
            && saw_following_armed
            && saw_following_locked
        {
            break;
        }
    }

    brain.send(&Message::request(3, STOP_METHOD, serde_json::json!({})));
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 3);
                assert!(response.error.is_none());
                break;
            }
            _ => {}
        }
    }
    let (status, stderr) = brain.finish();
    assert!(status.success(), "stderr: {stderr}");
    assert!(
        stderr.contains("\"method\":\"next\""),
        "next should reach the Engine: {stderr}"
    );
    assert!(
        stderr.contains("\"to_track_id\":102") && stderr.contains("\"method\":\"arm\""),
        "Brain should request a mix plan and arm the following pair: {stderr}"
    );
    let engine_logs = read_jsonl(&log_dir.join("engine.jsonl"));
    let engine_events = events_named(&engine_logs, "engine_event");
    assert!(
        engine_events
            .iter()
            .any(|entry| entry["data"]["engine_event"] == "transition_progress")
    );
    assert!(
        engine_events
            .iter()
            .any(|entry| entry["data"]["engine_event"] == "transition_finished")
    );
    let brain_logs = read_jsonl(&log_dir.join("brain.jsonl"));
    let transitions = events_named(&brain_logs, "transition");
    assert!(
        transitions.iter().any(|entry| {
            let data = &entry["data"];
            data["reason"] == "next"
                && data["skipped"] == true
                && data["rule"] == "phrase_plan"
                && data["from_track_id"] == 100
                && data["to_track_id"] == 101
                && data["mix_point"] == 120.0
                && data["mix_end"] == 140.0
                && data["mix_length"] == 20.0
                && data["from_energy"] == 6
                && data["from_key"] == "8A"
                && data["from_bpm"] == 120.0
                && data["to_energy"] == 6
                && data["to_key"] == "8A"
                && data["to_bpm"] == 121.0
                && data["audio_error"].is_null()
                && data.get("from_phrase").is_some()
                && data.get("to_phrase").is_some()
        }),
        "skip transition log must carry the PLAN fields: {transitions:?}"
    );
    let next_decisions = events_named(&brain_logs, "next_track_decision");
    assert!(
        next_decisions
            .iter()
            .any(|entry| entry["data"]["reason"] == "transition_finished")
    );
    let locks = events_named(&brain_logs, "preload_lock");
    assert!(
        locks
            .iter()
            .any(|entry| entry["data"]["active"] == true && entry["data"]["track_id"] == 102)
    );
    assert!(locks.iter().any(|entry| entry["data"]["active"] == false));
}

#[cfg(unix)]
#[test]
fn brain_next_fallback_records_warning_reason_and_transition() {
    let temp = TempDir::new("brain-next-fallback");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let fake = fake_engine(
        root,
        "engine-next-fallback",
        r#"read handshake
printf '%s\n' '{"type":"handshake","protocol_version":1,"sender":{"name":"autodj-engine-sidecar","version":"0.1.0"}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":100,"bpm":120.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":101,"bpm":121.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
while read line; do
  printf 'request %s\n' "$line" >&2
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"mix_plan"'*)
      printf '{"type":"response","id":%s,"ok":{"status":"planned","from_track_id":100,"to_track_id":101,"plan":{"start":140.0,"end":160.0,"swap":null,"from":"outro","in_point":0.0,"from_phrase":null,"to_phrase":null}}}\n' "$id"
      ;;
    *'"method":"play"'*)
      printf '%s\n' '{"type":"event","event":"playback_state","data":{"state":"playing","deck":0,"track_id":100,"position":0.0,"duration":180.0,"preloaded_track_id":null}}'
      printf '{"type":"response","id":%s,"ok":{"deck":0,"track_id":100}}\n' "$id"
      ;;
    *'"method":"arm"'*)
      printf '{"type":"response","id":%s,"ok":{"deck":1,"track_id":101,"mode":"phrase_plan","mix_point":140.0,"mix_end":160.0,"in_point":0.0,"in_end":20.0,"plan":{"start":140.0,"end":160.0,"swap":null,"from":"outro","in_point":0.0,"from_phrase":null,"to_phrase":null},"warning":null}}\n' "$id"
      ;;
    *'"method":"next"'*)
      printf '{"type":"response","id":%s,"ok":{"deck":1,"track_id":101,"mode":"default_fade","mix_point":120.0,"mix_end":122.0,"in_point":0.0,"in_end":2.0,"plan":null,"warning":"no usable phrase boundary at or after 120.00 s fits before the end of track 100; using Default fade","fallback_reason":"no_usable_plan"}}\n' "$id"
      ;;
    *'"method":"stop"'*)
      printf '{"type":"response","id":%s,"ok":{"state":"stopped","deck":null,"track_id":null,"position":0.0,"duration":0.0,"preloaded_track_id":null}}\n' "$id"
      exit 0
      ;;
  esac
done"#,
    );
    let mut brain = BrainProcess::spawn(root, &library, Some(&fake));
    handshake_and_snapshot(&mut brain);
    loop {
        let snapshot = read_snapshot(&mut brain);
        if snapshot.track_features.len() == 2 {
            break;
        }
    }
    queue_tracks_for_test(&mut brain, &[100, 101]);
    brain.send(&Message::request(1, START_METHOD, serde_json::json!({})));
    loop {
        match brain.read_message() {
            Message::Response(response) => assert_eq!(response.id, 1),
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {}
            message => {
                let snapshot = assert_snapshot_event(&message);
                if snapshot
                    .transition
                    .as_ref()
                    .is_some_and(|transition| transition.to_track_id == 101)
                {
                    break;
                }
            }
        }
    }

    brain.send(&Message::request(2, NEXT_METHOD, serde_json::json!({})));
    let mut next_ok = false;
    let mut fallback_seen = false;
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 2);
                assert!(response.error.is_none(), "next error: {response:?}");
                next_ok = true;
            }
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {}
            message => {
                let snapshot = assert_snapshot_event(&message);
                if let Some(transition) = &snapshot.transition {
                    if transition.mode == ArmMode::DefaultFade
                        && transition.to_track_id == 101
                        && transition.fallback_reason == Some(MixPlanFallbackReason::NoUsablePlan)
                    {
                        let warning = transition.warning.as_deref().expect("Next warning");
                        assert!(warning.contains("phrase boundary"), "warning: {warning}");
                        assert!(warning.contains("Default fade"), "warning: {warning}");
                        assert!(snapshot.warnings.iter().any(|diagnostic| {
                            diagnostic.code == "transition_fallback"
                                && diagnostic.track_id == Some(101)
                                && diagnostic.message.contains("Default fade")
                        }));
                        assert_eq!(snapshot.current_track_id, Some(100));
                        assert_eq!(snapshot.next_track_id, Some(101));
                        fallback_seen = true;
                    }
                }
            }
        }
        if next_ok && fallback_seen {
            break;
        }
    }
    brain.send(&Message::request(3, STOP_METHOD, serde_json::json!({})));
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 3);
                break;
            }
            _ => {}
        }
    }
    let (status, stderr) = brain.finish();
    assert!(status.success(), "stderr: {stderr}");
}

#[cfg(unix)]
#[test]
fn terminal_brain_client_triggers_next_and_observes_progress_and_following_preload() {
    let temp = TempDir::new("brain-client-next");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let fake = next_flow_engine(root, "client-next-engine");
    let script = "wait 1500\nadd_to_queue 100\nadd_to_queue 101\nadd_to_queue 102\norder_queue\nwait 400\nstart\nwait 1000\nnext\nwait 1500\nstop\n";
    let output = run_brain_client(root, &library, script, brain_binary(), Some(&fake));
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "brain client failed\nstdout: {stdout}\nstderr: {stderr}"
    );
    assert!(stdout.contains("Response next ok {}"), "stdout: {stdout}");
    let snapshots: Vec<serde_json::Value> = stdout
        .lines()
        .filter_map(|line| line.strip_prefix("Event session_snapshot "))
        .map(|json| serde_json::from_str(json).expect("snapshot JSON"))
        .collect();
    assert!(
        snapshots.iter().any(|snapshot| {
            snapshot["transition"]["to_track_id"] == 101
                && snapshot["transition"]["state"] == "in_progress"
                && snapshot["transition"]["progress"] == 0.5
        }),
        "expected transition progress toward 101: {stdout}"
    );
    assert!(
        snapshots.iter().any(|snapshot| {
            snapshot["current_track_id"] == 101
                && snapshot["next_track_id"] == 102
                && snapshot["queue"] == serde_json::json!([102])
                && snapshot["transition"]["to_track_id"] == 102
                && snapshot["transition"]["state"] == "armed"
                && snapshot["preload_lock"]["active"] == true
                && snapshot["preload_lock"]["track_id"] == 102
        }),
        "expected the following pair armed and preloaded: {stdout}"
    );
    assert!(
        snapshots
            .iter()
            .any(|snapshot| snapshot["playback_state"] == "stopped"),
        "expected a stopped snapshot: {stdout}"
    );
}

#[cfg(unix)]
#[test]
fn brain_persists_queue_end_behavior_across_relaunches() {
    let temp = TempDir::new("brain-queue-end-settings");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let fake = fake_engine(
        root,
        "engine-settings",
        r#"read handshake
printf '%s\n' '{"type":"handshake","protocol_version":1,"sender":{"name":"autodj-engine-sidecar","version":"0.1.0"}}'
while read line; do :; done"#,
    );
    let mut brain = BrainProcess::spawn(root, &library, Some(&fake));
    match handshake_and_snapshot(&mut brain) {
        Message::Event(event) => {
            let snapshot: SessionSnapshot =
                serde_json::from_value(event.data).expect("initial snapshot");
            assert_eq!(snapshot.queue_end_behavior, QueueEndBehavior::Repeat);
            assert_eq!(snapshot.engine_version.as_deref(), Some("0.1.0"));
        }
        other => panic!("expected initial snapshot, got {other:?}"),
    }
    brain.send(&Message::request(
        1,
        SET_QUEUE_END_BEHAVIOR_METHOD,
        serde_json::json!({"queue_end_behavior": "stop"}),
    ));
    let mut responded = false;
    let mut updated = false;
    while !(responded && updated) {
        match brain.read_message() {
            Message::Response(response) if response.id == 1 => {
                assert!(
                    response.error.is_none(),
                    "set_queue_end_behavior: {response:?}"
                );
                responded = true;
            }
            Message::Event(event) if event.event == SESSION_SNAPSHOT_EVENT => {
                let snapshot: SessionSnapshot =
                    serde_json::from_value(event.data).expect("snapshot");
                if snapshot.queue_end_behavior == QueueEndBehavior::Stop {
                    updated = true;
                }
            }
            Message::Event(_) => {}
            other => panic!("unexpected message after set_queue_end_behavior: {other:?}"),
        }
    }
    let settings_path = [
        root.join("config/autodj/settings.json"),
        root.join("home/.config/autodj/settings.json"),
        root.join("home/Library/Application Support/autodj/settings.json"),
    ]
    .into_iter()
    .find(|path| path.is_file())
    .expect("settings file");
    let saved = fs::read_to_string(&settings_path).expect("read settings file");
    assert!(
        saved.contains("\"queue_end_behavior\":\"stop\""),
        "settings: {saved}"
    );
    let (status, stderr) = brain.finish();
    assert!(status.success(), "stderr: {stderr}");

    let mut relaunched = BrainProcess::spawn(root, &library, Some(&fake));
    match handshake_and_snapshot(&mut relaunched) {
        Message::Event(event) => {
            let snapshot: SessionSnapshot =
                serde_json::from_value(event.data).expect("relaunched snapshot");
            assert_eq!(snapshot.queue_end_behavior, QueueEndBehavior::Stop);
            assert_eq!(snapshot.engine_version.as_deref(), Some("0.1.0"));
        }
        other => panic!("expected relaunched snapshot, got {other:?}"),
    }
    let (status, stderr) = relaunched.finish();
    assert!(status.success(), "stderr: {stderr}");
}

#[cfg(unix)]
#[test]
fn brain_queue_end_stop_ends_session_without_fresh_pass() {
    let temp = TempDir::new("brain-queue-end-stop");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let fake = fake_engine(
        root,
        "engine-queue-end-stop",
        r#"read handshake
printf '%s\n' '{"type":"handshake","protocol_version":1,"sender":{"name":"autodj-engine-sidecar","version":"0.1.0"}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":100,"bpm":120.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":101,"bpm":121.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
fired=0
while read line; do
  printf 'request %s\n' "$line" >&2
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"mix_plan"'*)
      from=$(printf '%s' "$line" | sed -n 's/.*"from_track_id":\([0-9]*\).*/\1/p')
      to=$(printf '%s' "$line" | sed -n 's/.*"to_track_id":\([0-9]*\).*/\1/p')
      printf '{"type":"response","id":%s,"ok":{"status":"planned","from_track_id":%s,"to_track_id":%s,"plan":{"start":160.0,"end":192.0,"swap":null,"from":"outro","in_point":0.0,"from_phrase":null,"to_phrase":null}}}\n' "$id" "$from" "$to"
      ;;
    *'"method":"play"'*)
      tid=$(printf '%s' "$line" | sed -n 's/.*"track_id":\([0-9]*\).*/\1/p')
      printf '{"type":"event","event":"playback_state","data":{"state":"playing","deck":0,"track_id":%s,"position":0.0,"duration":180.0,"preloaded_track_id":null}}\n' "$tid"
      printf '{"type":"response","id":%s,"ok":{"deck":0,"track_id":%s}}\n' "$id" "$tid"
      ;;
    *'"method":"arm"'*)
      tid=$(printf '%s' "$line" | sed -n 's/.*"track_id":\([0-9]*\).*/\1/p')
      printf '{"type":"response","id":%s,"ok":{"deck":1,"track_id":%s,"mode":"phrase_plan","mix_point":160.0,"mix_end":192.0,"in_point":0.0,"in_end":32.0,"plan":{"start":160.0,"end":192.0,"swap":null,"from":"outro","in_point":0.0,"from_phrase":null,"to_phrase":null},"warning":null}}\n' "$id" "$tid"
      ;;
    *'"method":"disarm"'*)
      printf '{"type":"response","id":%s,"ok":{"state":"playing","deck":0,"track_id":100,"position":0.0,"duration":180.0,"preloaded_track_id":null}}\n' "$id"
      if [ "$fired" -eq 0 ]; then
        fired=1
        printf '%s\n' '{"type":"event","event":"track_finished","data":{"deck":0,"track_id":100,"position":180.0,"duration":180.0}}'
        printf '%s\n' '{"type":"event","event":"playback_state","data":{"state":"stopped","deck":null,"track_id":null,"position":0.0,"duration":0.0,"preloaded_track_id":null}}'
      fi
      ;;
    *'"method":"stop"'*)
      printf '{"type":"response","id":%s,"ok":{"state":"stopped","deck":null,"track_id":null,"position":0.0,"duration":0.0,"preloaded_track_id":null}}\n' "$id"
      exit 0
      ;;
  esac
done"#,
    );
    let mut brain = BrainProcess::spawn(root, &library, Some(&fake));
    handshake_and_snapshot(&mut brain);
    loop {
        let snapshot = read_snapshot(&mut brain);
        if snapshot.track_features.len() == 2 {
            break;
        }
    }
    brain.send(&Message::request(
        1,
        SET_QUEUE_END_BEHAVIOR_METHOD,
        serde_json::json!({"queue_end_behavior": "stop"}),
    ));
    let mut responded = false;
    let mut updated = false;
    while !(responded && updated) {
        match brain.read_message() {
            Message::Response(response) if response.id == 1 => {
                assert!(response.error.is_none(), "set_queue_end_behavior: {response:?}");
                responded = true;
            }
            Message::Event(event) if event.event == SESSION_SNAPSHOT_EVENT => {
                let snapshot: SessionSnapshot =
                    serde_json::from_value(event.data).expect("snapshot");
                if snapshot.queue_end_behavior == QueueEndBehavior::Stop {
                    updated = true;
                }
            }
            Message::Event(_) => {}
            other => panic!("unexpected message after set_queue_end_behavior: {other:?}"),
        }
    }
    queue_tracks_for_test(&mut brain, &[100, 101]);
    brain.send(&Message::request(2, START_METHOD, serde_json::json!({})));
    let mut start_ok = false;
    let mut armed = false;
    while !(start_ok && armed) {
        match brain.read_message() {
            Message::Response(response) => {
                if response.id == 2 {
                    assert!(response.error.is_none(), "start error: {response:?}");
                    start_ok = true;
                }
            }
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {}
            message => {
                let snapshot = assert_snapshot_event(&message);
                if snapshot.current_track_id == Some(100)
                    && snapshot.next_track_id == Some(101)
                    && snapshot
                        .transition
                        .as_ref()
                        .is_some_and(|transition| transition.to_track_id == 101)
                {
                    armed = true;
                }
            }
        }
    }
    brain.send(&Message::request(
        3,
        REMOVE_QUEUE_ENTRY_METHOD,
        serde_json::json!({"position": 0}),
    ));
    let mut remove_ok = false;
    let mut stopped = false;
    while !(remove_ok && stopped) {
        match brain.read_message() {
            Message::Response(response) => {
                if response.id == 3 {
                    assert!(response.error.is_none(), "remove error: {response:?}");
                    remove_ok = true;
                }
            }
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {}
            message => {
                let snapshot = assert_snapshot_event(&message);
                assert!(!snapshot.fresh_pass_active, "Stop must not start a fresh pass");
                if snapshot.playback_state == TransportState::Stopped
                    && snapshot.current_track_id.is_none()
                    && snapshot.queue.is_empty()
                {
                    stopped = true;
                }
            }
        }
    }
    let (status, stderr) = brain.finish();
    assert!(status.success(), "stderr: {stderr}");
    assert_eq!(
        stderr.matches("\"method\":\"play\"").count(),
        1,
        "Stop must not start another play: {stderr}"
    );
    assert!(stderr.contains("\"method\":\"stop\""), "stderr: {stderr}");
    let log_dir = only_session_log_dir(root);
    let brain_log = read_jsonl(&log_dir.join("brain.jsonl"));
    assert!(
        brain_log.iter().any(|entry| entry["event"] == "next_track_decision"
            && entry["data"]["reason"] == "queue_end_stop"),
        "expected queue_end_stop log: {brain_log:?}"
    );
}

#[cfg(unix)]
#[test]
fn brain_planned_tail_lets_the_first_track_finish_without_a_fresh_pass() {
    let temp = TempDir::new("brain-planned-tail");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let fake = fake_engine(
        root,
        "engine-planned-tail",
        r#"read handshake
printf '%s\n' '{"type":"handshake","protocol_version":1,"sender":{"name":"autodj-engine-sidecar","version":"0.1.0"}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":100,"bpm":120.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":101,"bpm":121.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
while read line; do
  printf 'request %s\n' "$line" >&2
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"mix_plan"'*)
      printf '{"type":"response","id":%s,"ok":{"status":"planned","from_track_id":100,"to_track_id":101,"plan":{"start":40.0,"end":48.0,"swap":null,"from":"outro","in_point":0.0,"from_phrase":null,"to_phrase":null}}}\n' "$id"
      ;;
    *'"method":"play"'*)
      printf '%s\n' '{"type":"event","event":"playback_state","data":{"state":"playing","deck":0,"track_id":100,"position":0.0,"duration":180.0,"preloaded_track_id":null}}'
      printf '{"type":"response","id":%s,"ok":{"deck":0,"track_id":100}}\n' "$id"
      printf '%s\n' '{"type":"event","event":"track_finished","data":{"deck":0,"track_id":100,"position":180.0,"duration":180.0}}'
      ;;
    *'"method":"stop"'*)
      printf '{"type":"response","id":%s,"ok":{"state":"stopped","deck":null,"track_id":null,"position":0.0,"duration":0.0,"preloaded_track_id":null}}\n' "$id"
      exit 0
      ;;
  esac
done"#,
    );
    let mut brain = BrainProcess::spawn(root, &library, Some(&fake));
    handshake_and_snapshot(&mut brain);
    loop {
        let snapshot = read_snapshot(&mut brain);
        if snapshot.track_features.len() == 2 {
            break;
        }
    }
    queue_tracks_for_test(&mut brain, &[100, 101]);
    brain.send(&Message::request(
        1,
        SET_PLANNED_LENGTH_METHOD,
        serde_json::json!({"planned_length_seconds": 0.0}),
    ));
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 1);
                assert!(response.error.is_none(), "set_planned_length error: {response:?}");
            }
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {}
            message => {
                let snapshot = assert_snapshot_event(&message);
                if snapshot.planned_length_seconds == Some(0.0) {
                    break;
                }
            }
        }
    }
    brain.send(&Message::request(90, ORDER_QUEUE_METHOD, serde_json::json!({})));
    let mut ordered_responded = false;
    let mut ordered_seen = false;
    while !(ordered_responded && ordered_seen) {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 90);
                assert!(response.error.is_none(), "order_queue error: {response:?}");
                ordered_responded = true;
            }
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {}
            message => {
                let snapshot = assert_snapshot_event(&message);
                if snapshot.queue_ordered {
                    ordered_seen = true;
                }
            }
        }
    }
    brain.send(&Message::request(2, START_METHOD, serde_json::json!({})));
    let mut start_ok = false;
    let mut tail_chosen = false;
    let mut stopped = false;
    while let Some(line) = brain.read_line() {
        let message = Message::from_json_line(&line).expect("brain protocol line");
        match message {
            Message::Response(response) => {
                if response.id == 2 {
                    assert!(response.error.is_none(), "start error: {response:?}");
                    start_ok = true;
                }
            }
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {}
            message => {
                let snapshot = assert_snapshot_event(&message);
                if snapshot.planned_length_seconds != Some(0.0) {
                    continue;
                }
                assert!(!snapshot.fresh_pass_active);
                if snapshot.current_track_id == Some(100)
                    && snapshot.next_track_id.is_none()
                    && snapshot.queue.is_empty()
                    && snapshot.transition.is_none()
                    && !snapshot.preload_lock.active
                    && snapshot.playback_state == TransportState::Playing
                {
                    assert_eq!(snapshot.pass_number, 1);
                    tail_chosen = true;
                }
                if snapshot.playback_state == TransportState::Stopped
                    && snapshot.current_track_id.is_none()
                {
                    assert_eq!(snapshot.pass_number, 0);
                    stopped = true;
                }
            }
        }
    }
    assert!(start_ok, "start did not succeed");
    assert!(tail_chosen, "planned tail should clear the next track before finishing");
    assert!(stopped, "planned tail should stop after the final track finishes");
    let (status, stderr) = brain.finish();
    assert!(status.success(), "stderr: {stderr}");
    assert_eq!(stderr.matches("\"method\":\"mix_plan\"").count(), 1, "{stderr}");
    assert_eq!(stderr.matches("\"method\":\"arm\"").count(), 0, "planned tail must not arm a next pair: {stderr}");
    assert_eq!(stderr.matches("\"method\":\"play\"").count(), 1, "{stderr}");
    assert_eq!(stderr.matches("\"method\":\"stop\"").count(), 1, "{stderr}");
}

#[cfg(unix)]
fn queue_edit_engine(root: &Path, name: &str) -> PathBuf {
    fake_engine(
        root,
        name,
        r#"read handshake
printf '%s\n' '{"type":"handshake","protocol_version":1,"sender":{"name":"autodj-engine-sidecar","version":"0.1.0"}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":100,"bpm":120.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":101,"bpm":121.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":102,"bpm":122.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":103,"bpm":123.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
while read line; do
  printf 'request %s\n' "$line" >&2
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"mix_plan"'*)
      printf '{"type":"response","id":%s,"ok":{"status":"planned","from_track_id":100,"to_track_id":101,"plan":{"start":40.0,"end":48.0,"swap":null,"from":"outro","in_point":0.0,"from_phrase":null,"to_phrase":null}}}\n' "$id"
      ;;
    *'"method":"play"'*)
      printf '%s\n' '{"type":"event","event":"playback_state","data":{"state":"playing","deck":0,"track_id":100,"position":0.0,"duration":180.0,"preloaded_track_id":null}}'
      printf '{"type":"response","id":%s,"ok":{"deck":0,"track_id":100}}\n' "$id"
      ;;
    *'"method":"arm"'*)
      printf '{"type":"response","id":%s,"ok":{"deck":1,"track_id":101,"mode":"phrase_plan","mix_point":40.0,"mix_end":48.0,"in_point":0.0,"in_end":8.0,"plan":{"start":40.0,"end":48.0,"swap":null,"from":"outro","in_point":0.0,"from_phrase":null,"to_phrase":null},"warning":null}}\n' "$id"
      ;;
    *'"method":"track_features"'*)
      tid=$(printf '%s' "$line" | sed -n 's/.*"track_id":\([0-9]*\).*/\1/p')
      if printf '%s' "$line" | grep -qE '"track_id":(104|105)'; then
        printf '{"type":"response","id":%s,"ok":{"track_id":%s,"bpm":124.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}\n' "$id" "$tid"
      else
        printf '{"type":"response","id":%s,"error":{"code":"track_not_found","message":"track not found in Library"}}\n' "$id"
      fi
      ;;
    *'"method":"stop"'*)
      printf '{"type":"response","id":%s,"ok":{"state":"stopped","deck":null,"track_id":null,"position":0.0,"duration":0.0,"preloaded_track_id":null}}\n' "$id"
      exit 0
      ;;
  esac
done"#,
    )
}

#[cfg(unix)]
#[test]
fn brain_preload_lock_refuses_locked_queue_edits_while_other_entries_stay_editable() {
    let temp = TempDir::new("brain-queue-lock");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let fake = queue_edit_engine(root, "engine-queue-lock");
    let mut brain = BrainProcess::spawn(root, &library, Some(&fake));
    handshake_and_snapshot(&mut brain);
    loop {
        let snapshot = read_snapshot(&mut brain);
        if snapshot.track_features.len() == 4 {
            break;
        }
    }
    queue_tracks_for_test(&mut brain, &[100, 101, 102, 103]);
    brain.send(&Message::request(1, START_METHOD, serde_json::json!({})));
    let mut start_ok = false;
    let mut locked = false;
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 1);
                assert!(response.error.is_none(), "start error: {response:?}");
                start_ok = true;
            }
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {}
            message => {
                let snapshot = assert_snapshot_event(&message);
                if snapshot.current_track_id == Some(100)
                    && snapshot.next_track_id == Some(101)
                    && snapshot.queue == [101, 102, 103]
                    && snapshot.preload_lock.active
                    && snapshot.preload_lock.track_id == Some(101)
                    && snapshot.transition.is_some()
                {
                    locked = true;
                }
            }
        }
        if start_ok && locked {
            break;
        }
    }

    brain.send(&Message::request(
        2,
        MOVE_QUEUE_ENTRY_METHOD,
        serde_json::json!({"from_position": 0, "to_position": 1}),
    ));
    let mut move_rejected = false;
    let mut lock_warning_snapshot = false;
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 2);
                let error = response.error.expect("move head should be refused");
                assert_eq!(error.code, "preload_lock");
                assert_eq!(error.message, "next track is locked by the Preload lock");
                move_rejected = true;
            }
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {}
            message => {
                let snapshot = assert_snapshot_event(&message);
                if snapshot.warnings.iter().any(|diagnostic| {
                    diagnostic.code == "preload_lock"
                        && diagnostic.message == "next track is locked by the Preload lock"
                        && diagnostic.track_id == Some(101)
                }) {
                    assert_eq!(snapshot.queue, vec![101, 102, 103]);
                    assert_eq!(snapshot.next_track_id, Some(101));
                    assert!(snapshot.preload_lock.active);
                    assert!(snapshot.transition.is_some());
                    lock_warning_snapshot = true;
                }
            }
        }
        if move_rejected && lock_warning_snapshot {
            break;
        }
    }

    brain.send(&Message::request(
        3,
        REMOVE_QUEUE_ENTRY_METHOD,
        serde_json::json!({"position": 0}),
    ));
    let mut remove_rejected = false;
    let mut remove_snapshot = false;
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 3);
                let error = response
                    .error
                    .expect("remove locked next should be refused");
                assert_eq!(error.code, "preload_lock");
                remove_rejected = true;
            }
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {}
            message => {
                let snapshot = assert_snapshot_event(&message);
                if snapshot.queue == [101, 102, 103] && snapshot.preload_lock.active {
                    assert!(snapshot.warnings.iter().any(|diagnostic| {
                        diagnostic.code == "preload_lock" && diagnostic.track_id == Some(101)
                    }));
                    remove_snapshot = true;
                }
            }
        }
        if remove_rejected && remove_snapshot {
            break;
        }
    }

    brain.send(&Message::request(
        8,
        SET_ORDER_MODE_METHOD,
        serde_json::json!({"order_mode": "smooth_flow"}),
    ));
    let mut mode_ok = false;
    let mut mode_snapshot = false;
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 8);
                assert!(
                    response.error.is_none(),
                    "order mode replan should succeed: {response:?}"
                );
                assert_eq!(response.ok, Some(serde_json::json!({})));
                mode_ok = true;
            }
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {}
            message => {
                let snapshot = assert_snapshot_event(&message);
                if snapshot.queue == [101, 102, 103] && snapshot.preload_lock.active {
                    assert_eq!(snapshot.pins, Vec::<usize>::new());
                    assert_eq!(snapshot.next_track_id, Some(101));
                    assert!(snapshot.transition.is_some());
                    mode_snapshot = true;
                }
            }
        }
        if mode_ok && mode_snapshot {
            break;
        }
    }

    brain.send(&Message::request(
        5,
        MOVE_QUEUE_ENTRY_METHOD,
        serde_json::json!({"from_position": 1, "to_position": 2}),
    ));
    let mut move_ok = false;
    let mut moved_snapshot = false;
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 5);
                assert!(response.error.is_none(), "move after next: {response:?}");
                assert_eq!(response.ok, Some(serde_json::json!({})));
                move_ok = true;
            }
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {}
            message => {
                let snapshot = assert_snapshot_event(&message);
                if snapshot.queue == [101, 103, 102] {
                    assert_eq!(snapshot.pins, vec![2]);
                    assert_eq!(snapshot.next_track_id, Some(101));
                    assert!(snapshot.preload_lock.active);
                    assert_eq!(snapshot.preload_lock.track_id, Some(101));
                    assert!(snapshot.transition.is_some());
                    moved_snapshot = true;
                }
            }
        }
        if move_ok && moved_snapshot {
            break;
        }
    }

    brain.send(&Message::request(
        6,
        REMOVE_QUEUE_ENTRY_METHOD,
        serde_json::json!({"position": 1}),
    ));
    let mut remove_ok = false;
    let mut removed_snapshot = false;
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 6);
                assert!(response.error.is_none(), "remove after next: {response:?}");
                assert_eq!(response.ok, Some(serde_json::json!({})));
                remove_ok = true;
            }
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {}
            message => {
                let snapshot = assert_snapshot_event(&message);
                if snapshot.queue == [101, 102] {
                    assert_eq!(snapshot.pins, vec![1]);
                    assert_eq!(snapshot.next_track_id, Some(101));
                    assert!(snapshot.preload_lock.active);
                    assert_eq!(snapshot.preload_lock.track_id, Some(101));
                    assert!(snapshot.transition.is_some());
                    removed_snapshot = true;
                }
            }
        }
        if remove_ok && removed_snapshot {
            break;
        }
    }

    brain.send(&Message::request(7, STOP_METHOD, serde_json::json!({})));
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 7);
                assert!(response.error.is_none());
                break;
            }
            _ => {}
        }
    }
    let (status, stderr) = brain.finish();
    assert!(status.success(), "stderr: {stderr}");
}

#[cfg(unix)]
#[test]
fn brain_mid_session_additions_land_in_pool_or_pinned_position_and_exclude_failed_analysis() {
    let temp = TempDir::new("brain-mid-session-add");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let fake = fake_engine(
        root,
        "engine-mid-session-add",
        r#"read handshake
printf '%s\n' '{"type":"handshake","protocol_version":1,"sender":{"name":"autodj-engine-sidecar","version":"0.1.0"}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":100,"bpm":120.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":101,"bpm":121.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":102,"bpm":122.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
imported=0
while read line; do
  printf 'request %s\n' "$line" >&2
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"mix_plan"'*)
      printf '{"type":"response","id":%s,"ok":{"status":"planned","from_track_id":100,"to_track_id":101,"plan":{"start":40.0,"end":48.0,"swap":null,"from":"outro","in_point":0.0,"from_phrase":null,"to_phrase":null}}}\n' "$id"
      ;;
    *'"method":"play"'*)
      printf '%s\n' '{"type":"event","event":"playback_state","data":{"state":"playing","deck":0,"track_id":100,"position":0.0,"duration":180.0,"preloaded_track_id":null}}'
      printf '{"type":"response","id":%s,"ok":{"deck":0,"track_id":100}}\n' "$id"
      ;;
    *'"method":"arm"'*)
      printf '{"type":"response","id":%s,"ok":{"deck":1,"track_id":101,"mode":"phrase_plan","mix_point":40.0,"mix_end":48.0,"in_point":0.0,"in_end":8.0,"plan":{"start":40.0,"end":48.0,"swap":null,"from":"outro","in_point":0.0,"from_phrase":null,"to_phrase":null},"warning":null}}\n' "$id"
      ;;
    *'"method":"track_features"'*)
      if printf '%s' "$line" | grep -qF '"track_id":202'; then
        printf '{"type":"response","id":%s,"ok":{"track_id":202,"bpm":124.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}\n' "$id"
      else
        printf '{"type":"response","id":%s,"error":{"code":"not_analysed","message":"track has not been analysed yet"}}\n' "$id"
      fi
      ;;
    *'"method":"analyse"'*)
      printf '{"type":"response","id":%s,"ok":{"queued":[]}}\n' "$id"
      if printf '%s' "$line" | grep -qF '"track_ids":[200]'; then
        printf '%s\n' '{"type":"event","event":"analysis_progress","data":{"track_id":200,"progress":0.5}}'
        printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":200,"bpm":125.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
      elif printf '%s' "$line" | grep -qF '"track_ids":[201]'; then
        printf '%s\n' '{"type":"event","event":"analysis_failed","data":{"track_id":201,"code":"analysis_failed","message":"could not decode audio"}}'
      elif printf '%s' "$line" | grep -qF '"track_ids":[203]'; then
        printf '%s\n' '{"type":"event","event":"analysis_progress","data":{"track_id":203,"progress":0.25}}'
        printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":203,"bpm":123.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
      fi
      ;;
    *'"method":"import"'*)
      imported=1
      printf '{"type":"response","id":%s,"ok":{"tracks":[{"track_id":203}],"errors":[]}}\n' "$id"
      ;;
    *'"method":"library_list"'*)
      if [ "$imported" -eq 1 ]; then
        printf '{"type":"response","id":%s,"ok":{"tracks":[{"track_id":203,"title":"mid-session","artist":null,"album":null,"duration":180.0,"bpm":123.0,"key":"8A","energy_rating":null,"analysis_status":{"status":"unanalysed"}}]}}\n' "$id"
      else
        printf '{"type":"response","id":%s,"ok":{"tracks":[]}}\n' "$id"
      fi
      ;;
    *'"method":"stop"'*)
      printf '{"type":"response","id":%s,"ok":{"state":"stopped","deck":null,"track_id":null,"position":0.0,"duration":0.0,"preloaded_track_id":null}}\n' "$id"
      exit 0
      ;;
  esac
done"#,
    );
    let mut brain = BrainProcess::spawn(root, &library, Some(&fake));
    handshake_and_snapshot(&mut brain);
    loop {
        match brain.read_message() {
            Message::Event(event) if event.event == LIBRARY_SNAPSHOT_EVENT => {}
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {}
            message => {
                let snapshot = assert_snapshot_event(&message);
                if snapshot.track_features.len() == 3 {
                    break;
                }
            }
        }
    }
    queue_tracks_for_test(&mut brain, &[100, 101, 102]);

    brain.send(&Message::request(1, START_METHOD, serde_json::json!({})));
    let mut start_ok = false;
    let mut locked = false;
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 1);
                assert!(response.error.is_none(), "start error: {response:?}");
                start_ok = true;
            }
            Message::Event(event) if event.event == LIBRARY_SNAPSHOT_EVENT => {}
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {}
            message => {
                let snapshot = assert_snapshot_event(&message);
                if snapshot.current_track_id == Some(100)
                    && snapshot.next_track_id == Some(101)
                    && snapshot.queue == [101, 102]
                    && snapshot.preload_lock.active
                    && snapshot.preload_lock.track_id == Some(101)
                {
                    locked = true;
                }
            }
        }
        if start_ok && locked {
            break;
        }
    }

    brain.send(&Message::request(
        2,
        ADD_TO_QUEUE_METHOD,
        serde_json::json!({"track_id": 202}),
    ));
    let mut add_queue_ok = false;
    let mut appended = false;
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 2);
                assert!(response.error.is_none(), "add_to_queue error: {response:?}");
                add_queue_ok = true;
            }
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {}
            message => {
                let snapshot = assert_snapshot_event(&message);
                if snapshot.queue == [101, 102, 202]
                    && snapshot.pins.is_empty()
                    && snapshot.next_track_id == Some(101)
                    && snapshot.pool.contains(&202)
                {
                    appended = true;
                }
            }
        }
        if add_queue_ok && appended {
            break;
        }
    }

    brain.send(&Message::request(
        3,
        IMPORT_LIBRARY_METHOD,
        serde_json::json!({"paths": ["/music/mid-session.wav"]}),
    ));
    let mut import_ok = false;
    let mut library_refreshed = false;
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 3);
                assert!(
                    response.error.is_none(),
                    "mid-session import error: {response:?}"
                );
                import_ok = true;
            }
            Message::Event(event) if event.event == LIBRARY_SNAPSHOT_EVENT => {
                let snapshot: LibrarySnapshot =
                    serde_json::from_value(event.data).expect("library snapshot payload");
                if snapshot.tracks.iter().any(|track| track.track_id == 203)
                    && snapshot.tracks.iter().all(|track| {
                        track.analysis_status != autodj_protocol::AnalysisStatus::Unanalysed
                    })
                {
                    library_refreshed = true;
                }
            }
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {}
            message => {
                let snapshot = assert_snapshot_event(&message);
                assert_eq!(snapshot.queue, vec![101, 102, 202]);
                assert_eq!(snapshot.pool.len(), 4);
                assert!(snapshot.pool.contains(&202));
                assert!(!snapshot.pool.contains(&203));
            }
        }
        if import_ok && library_refreshed {
            break;
        }
    }

    brain.send(&Message::request(4, STOP_METHOD, serde_json::json!({})));
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 4);
                assert!(response.error.is_none());
                break;
            }
            _ => {}
        }
    }
    let (status, stderr) = brain.finish();
    assert!(status.success(), "stderr: {stderr}");
}

#[cfg(unix)]
#[test]
fn terminal_brain_client_edits_queue_and_observes_preload_lock_refusal() {
    let temp = TempDir::new("brain-client-queue-edit");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let fake = queue_edit_engine(root, "client-queue-edit-engine");
    let script = "wait 1500\nadd_to_queue 100\nadd_to_queue 101\nadd_to_queue 102\nadd_to_queue 103\norder_queue\nwait 400\nstart\nwait 1000\nmove_queue_entry 0 1\nwait 500\nadd_to_queue 104\nwait 1000\nmove_queue_entry 1 2\nwait 500\nremove_queue_entry 2\nwait 500\nadd_to_queue 105\nwait 1000\nstop\n";
    let output = run_brain_client(root, &library, script, brain_binary(), Some(&fake));
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "brain client failed\nstdout: {stdout}\nstderr: {stderr}"
    );
    assert!(
        stdout.contains(
            "Response move_queue_entry error preload_lock: next track is locked by the Preload lock"
        ),
        "stdout: {stdout}"
    );
    assert_eq!(
        stdout.matches("Response add_to_queue ok {}").count(),
        6,
        "stdout: {stdout}"
    );
    assert!(
        stdout.contains("Response move_queue_entry ok {}"),
        "stdout: {stdout}"
    );
    assert!(
        stdout.contains("Response remove_queue_entry ok {}"),
        "stdout: {stdout}"
    );
    assert!(stdout.contains("Response stop ok"), "stdout: {stdout}");
    let snapshots: Vec<serde_json::Value> = stdout
        .lines()
        .filter_map(|line| line.strip_prefix("Event session_snapshot "))
        .map(|json| serde_json::from_str(json).expect("snapshot JSON"))
        .collect();
    assert!(
        snapshots.iter().any(|snapshot| {
            snapshot["queue"] == serde_json::json!([101, 102, 103])
                && snapshot["warnings"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|warning| {
                        warning["code"] == "preload_lock"
                            && warning["message"] == "next track is locked by the Preload lock"
                            && warning["track_id"] == 101
                    })
        }),
        "expected the Preload lock refusal warning in a snapshot: {stdout}"
    );
    assert!(
        snapshots.iter().any(|snapshot| {
            snapshot["pool"]
                .as_array()
                .unwrap()
                .contains(&serde_json::json!(104))
                && snapshot["queue"] == serde_json::json!([101, 102, 103, 104])
        }),
        "expected add_to_queue to update the Pool and Queue: {stdout}"
    );
    assert!(
        snapshots.iter().any(|snapshot| {
            snapshot["queue"] == serde_json::json!([101, 103, 102, 104])
                && snapshot["pins"] == serde_json::json!([2])
        }),
        "expected move_queue_entry to update the Queue and Pin: {stdout}"
    );
    assert!(
        snapshots.iter().any(|snapshot| {
            snapshot["queue"] == serde_json::json!([101, 103, 104])
                && snapshot["pins"] == serde_json::json!([])
                && snapshot["next_track_id"] == 101
                && snapshot["preload_lock"]["active"] == true
                && snapshot["preload_lock"]["track_id"] == 101
        }),
        "expected remove_queue_entry to update the Queue while the lock holds: {stdout}"
    );
    assert!(
        snapshots.iter().any(|snapshot| {
            snapshot["queue"] == serde_json::json!([101, 103, 104, 105])
                && snapshot["pins"] == serde_json::json!([])
                && snapshot["next_track_id"] == 101
                && snapshot["preload_lock"]["active"] == true
        }),
        "expected add_to_queue to append below the latest Pin while the lock holds: {stdout}"
    );
}

#[cfg(unix)]
#[test]
fn brain_loops_fresh_passes_and_avoids_immediate_repeats() {
    let temp = TempDir::new("brain-fresh-passes");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let fake = fake_engine(
        root,
        "engine-fresh-passes",
        r#"read handshake
printf '%s\n' '{"type":"handshake","protocol_version":1,"sender":{"name":"autodj-engine-sidecar","version":"0.1.0"}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":100,"bpm":120.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":101,"bpm":121.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":102,"bpm":122.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
current=100
arms=0
while read line; do
  printf 'request %s\n' "$line" >&2
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"mix_plan"'*)
      from=$(printf '%s' "$line" | sed -n 's/.*"from_track_id":\([0-9]*\).*/\1/p')
      to=$(printf '%s' "$line" | sed -n 's/.*"to_track_id":\([0-9]*\).*/\1/p')
      printf '{"type":"response","id":%s,"ok":{"status":"planned","from_track_id":%s,"to_track_id":%s,"plan":{"start":40.0,"end":48.0,"swap":null,"from":"outro","in_point":0.0,"from_phrase":null,"to_phrase":null}}}\n' "$id" "$from" "$to"
      current=$from
      ;;
    *'"method":"play"'*)
      printf '%s\n' '{"type":"event","event":"playback_state","data":{"state":"playing","deck":0,"track_id":100,"position":0.0,"duration":180.0,"preloaded_track_id":null}}'
      printf '{"type":"response","id":%s,"ok":{"deck":0,"track_id":100}}\n' "$id"
      current=100
      ;;
    *'"method":"arm"'*)
      tid=$(printf '%s' "$line" | sed -n 's/.*"track_id":\([0-9]*\).*/\1/p')
      arms=$((arms + 1))
      printf '{"type":"response","id":%s,"ok":{"deck":1,"track_id":%s,"mode":"phrase_plan","mix_point":40.0,"mix_end":48.0,"in_point":0.0,"in_end":8.0,"plan":{"start":40.0,"end":48.0,"swap":null,"from":"outro","in_point":0.0,"from_phrase":null,"to_phrase":null},"warning":null}}\n' "$id" "$tid"
      if [ "$arms" -le 5 ]; then
        printf '{"type":"event","event":"transition_finished","data":{"from_track_id":%s,"to_track_id":%s}}\n' "$current" "$tid"
        printf '{"type":"event","event":"playback_state","data":{"state":"playing","deck":1,"track_id":%s,"position":0.0,"duration":180.0,"preloaded_track_id":null}}\n' "$tid"
        current=$tid
      fi
      ;;
    *'"method":"stop"'*)
      printf '{"type":"response","id":%s,"ok":{"state":"stopped","deck":null,"track_id":null,"position":0.0,"duration":0.0,"preloaded_track_id":null}}\n' "$id"
      exit 0
      ;;
  esac
done"#,
    );
    let mut brain = BrainProcess::spawn(root, &library, Some(&fake));
    handshake_and_snapshot(&mut brain);
    loop {
        let snapshot = read_snapshot(&mut brain);
        if snapshot.track_features.len() == 3 {
            assert_eq!(snapshot.pass_number, 0);
            assert!(!snapshot.fresh_pass_active);
            break;
        }
    }
    queue_tracks_for_test(&mut brain, &[100, 101, 102]);
    brain.send(&Message::request(1, START_METHOD, serde_json::json!({})));
    let mut start_ok = false;
    let mut saw_initial = false;
    let mut saw_pass_two = false;
    let mut saw_pass_three = false;
    let mut saw_armed_after_loops = false;
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 1);
                assert!(response.error.is_none(), "start error: {response:?}");
                start_ok = true;
            }
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {}
            message => {
                let snapshot = assert_snapshot_event(&message);
                if let Some(current) = snapshot.current_track_id {
                    assert!(!snapshot.queue.contains(&current));
                }
                if snapshot.pass_number == 1 && !snapshot.fresh_pass_active {
                    if snapshot.current_track_id == Some(100)
                        && snapshot.next_track_id == Some(101)
                        && snapshot.queue == [101, 102]
                    {
                        saw_initial = true;
                    }
                }
                if snapshot.pass_number == 2 && snapshot.fresh_pass_active {
                    if snapshot.current_track_id == Some(102)
                        && snapshot.next_track_id == Some(101)
                        && snapshot.queue == [101, 100]
                        && snapshot.transition.is_none()
                    {
                        saw_pass_two = true;
                    }
                }
                if snapshot.pass_number == 3 && snapshot.fresh_pass_active {
                    if snapshot.current_track_id == Some(100)
                        && snapshot.next_track_id == Some(102)
                        && snapshot.queue == [102, 101]
                        && snapshot.transition.is_none()
                    {
                        saw_pass_three = true;
                    }
                    if snapshot.current_track_id == Some(102)
                        && snapshot.next_track_id == Some(101)
                        && snapshot.queue == [101]
                        && snapshot.transition.is_some()
                    {
                        saw_armed_after_loops = true;
                    }
                }
                if snapshot.fresh_pass_active {
                    assert_ne!(snapshot.next_track_id, snapshot.current_track_id);
                }
            }
        }
        if start_ok && saw_initial && saw_pass_two && saw_pass_three && saw_armed_after_loops {
            break;
        }
    }
    brain.send(&Message::request(2, STOP_METHOD, serde_json::json!({})));
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 2);
                assert!(response.error.is_none());
                break;
            }
            _ => {}
        }
    }
    let (status, stderr) = brain.finish();
    assert!(status.success(), "stderr: {stderr}");
    assert!(
        stderr.matches("\"method\":\"arm\"").count() >= 6,
        "Brain should keep arming following passes: {stderr}"
    );
}

#[cfg(unix)]
#[test]
fn brain_planned_length_changed_mid_session_lets_the_current_track_finish() {
    let temp = TempDir::new("brain-mid-planned");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let fake = fake_engine(
        root,
        "engine-mid-planned",
        r#"read handshake
printf '%s\n' '{"type":"handshake","protocol_version":1,"sender":{"name":"autodj-engine-sidecar","version":"0.1.0"}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":100,"bpm":120.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":101,"bpm":121.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
while read line; do
  printf 'request %s\n' "$line" >&2
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"mix_plan"'*)
      printf '{"type":"response","id":%s,"ok":{"status":"planned","from_track_id":100,"to_track_id":101,"plan":{"start":40.0,"end":48.0,"swap":null,"from":"outro","in_point":0.0,"from_phrase":null,"to_phrase":null}}}\n' "$id"
      ;;
    *'"method":"play"'*)
      printf '%s\n' '{"type":"event","event":"playback_state","data":{"state":"playing","deck":0,"track_id":100,"position":0.0,"duration":180.0,"preloaded_track_id":null}}'
      printf '{"type":"response","id":%s,"ok":{"deck":0,"track_id":100}}\n' "$id"
      ;;
    *'"method":"arm"'*)
      printf '{"type":"response","id":%s,"ok":{"deck":1,"track_id":101,"mode":"phrase_plan","mix_point":40.0,"mix_end":48.0,"in_point":0.0,"in_end":8.0,"plan":{"start":40.0,"end":48.0,"swap":null,"from":"outro","in_point":0.0,"from_phrase":null,"to_phrase":null},"warning":null}}\n' "$id"
      ;;
    *'"method":"disarm"'*)
      printf '{"type":"response","id":%s,"ok":{"state":"playing","deck":0,"track_id":100,"position":0.0,"duration":180.0,"preloaded_track_id":null}}\n' "$id"
      printf '%s\n' '{"type":"event","event":"track_finished","data":{"deck":0,"track_id":100,"position":180.0,"duration":180.0}}'
      ;;
    *'"method":"stop"'*)
      printf '{"type":"response","id":%s,"ok":{"state":"stopped","deck":null,"track_id":null,"position":0.0,"duration":0.0,"preloaded_track_id":null}}\n' "$id"
      exit 0
      ;;
  esac
done"#,
    );
    let mut brain = BrainProcess::spawn(root, &library, Some(&fake));
    handshake_and_snapshot(&mut brain);
    loop {
        let snapshot = read_snapshot(&mut brain);
        if snapshot.track_features.len() == 2 {
            break;
        }
    }
    queue_tracks_for_test(&mut brain, &[100, 101]);
    brain.send(&Message::request(1, START_METHOD, serde_json::json!({})));
    let mut start_ok = false;
    let mut armed = false;
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 1);
                assert!(response.error.is_none(), "start error: {response:?}");
                start_ok = true;
            }
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {}
            message => {
                let snapshot = assert_snapshot_event(&message);
                if snapshot.current_track_id == Some(100)
                    && snapshot.next_track_id == Some(101)
                    && snapshot.transition.is_some()
                    && snapshot.planned_length_seconds.is_none()
                {
                    assert_eq!(snapshot.pass_number, 1);
                    assert!(!snapshot.fresh_pass_active);
                    armed = true;
                }
            }
        }
        if start_ok && armed {
            break;
        }
    }
    brain.send(&Message::request(
        2,
        SET_PLANNED_LENGTH_METHOD,
        serde_json::json!({"planned_length_seconds": 0.0}),
    ));
    let mut planned_cleared = false;
    let mut stopped = false;
    let mut saw_fresh_pass = false;
    while let Some(line) = brain.read_line() {
        let message = Message::from_json_line(&line).expect("brain protocol line");
        match message {
            Message::Response(response) => {
                if response.id == 2 {
                    assert!(response.error.is_none(), "set_planned_length error: {response:?}");
                }
            }
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {}
            message => {
                let snapshot = assert_snapshot_event(&message);
                if snapshot.fresh_pass_active || snapshot.pass_number > 1 {
                    saw_fresh_pass = true;
                }
                if snapshot.planned_length_seconds == Some(0.0)
                    && snapshot.current_track_id == Some(100)
                    && snapshot.next_track_id.is_none()
                    && snapshot.queue.is_empty()
                    && snapshot.transition.is_none()
                    && !snapshot.preload_lock.active
                {
                    assert_eq!(snapshot.pass_number, 1);
                    assert!(!snapshot.fresh_pass_active);
                    planned_cleared = true;
                }
                if snapshot.playback_state == TransportState::Stopped
                    && snapshot.current_track_id.is_none()
                {
                    assert_eq!(snapshot.pass_number, 0);
                    assert!(!snapshot.fresh_pass_active);
                    stopped = true;
                }
            }
        }
    }
    assert!(planned_cleared, "planned tail should clear next and Queue while current track plays out");
    assert!(!saw_fresh_pass, "no fresh pass should start at the planned end");
    assert!(stopped, "planned end should stop the Session after the current track finishes");
    let (status, stderr) = brain.finish();
    assert!(status.success(), "stderr: {stderr}");
    assert_eq!(stderr.matches("\"method\":\"mix_plan\"").count(), 1, "no extra mix plan: {stderr}");
    assert_eq!(stderr.matches("\"method\":\"arm\"").count(), 1, "no extra arm: {stderr}");
    assert_eq!(stderr.matches("\"method\":\"disarm\"").count(), 1, "armed next pair should disarm: {stderr}");
    assert_eq!(stderr.matches("\"method\":\"stop\"").count(), 1, "planned end should request one Engine Stop: {stderr}");
}

#[cfg(unix)]
#[test]
fn terminal_brain_client_changes_planned_length_and_observes_fresh_pass() {
    let temp = TempDir::new("brain-client-planned");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let fake = fake_engine(
        root,
        "client-planned-engine",
        r#"read handshake
printf '%s\n' '{"type":"handshake","protocol_version":1,"sender":{"name":"autodj-engine-sidecar","version":"0.1.0"}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":100,"bpm":120.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":101,"bpm":121.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
arms=0
while read line; do
  printf 'request %s\n' "$line" >&2
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"mix_plan"'*)
      from=$(printf '%s' "$line" | sed -n 's/.*"from_track_id":\([0-9]*\).*/\1/p')
      to=$(printf '%s' "$line" | sed -n 's/.*"to_track_id":\([0-9]*\).*/\1/p')
      printf '{"type":"response","id":%s,"ok":{"status":"planned","from_track_id":%s,"to_track_id":%s,"plan":{"start":40.0,"end":48.0,"swap":null,"from":"outro","in_point":0.0,"from_phrase":null,"to_phrase":null}}}\n' "$id" "$from" "$to"
      ;;
    *'"method":"play"'*)
      printf '%s\n' '{"type":"event","event":"playback_state","data":{"state":"playing","deck":0,"track_id":100,"position":0.0,"duration":180.0,"preloaded_track_id":null}}'
      printf '{"type":"response","id":%s,"ok":{"deck":0,"track_id":100}}\n' "$id"
      ;;
    *'"method":"arm"'*)
      tid=$(printf '%s' "$line" | sed -n 's/.*"track_id":\([0-9]*\).*/\1/p')
      arms=$((arms + 1))
      printf '{"type":"response","id":%s,"ok":{"deck":1,"track_id":%s,"mode":"phrase_plan","mix_point":40.0,"mix_end":48.0,"in_point":0.0,"in_end":8.0,"plan":{"start":40.0,"end":48.0,"swap":null,"from":"outro","in_point":0.0,"from_phrase":null,"to_phrase":null},"warning":null}}\n' "$id" "$tid"
      if [ "$arms" -eq 1 ]; then
        printf '{"type":"event","event":"transition_finished","data":{"from_track_id":100,"to_track_id":%s}}\n' "$tid"
        printf '{"type":"event","event":"playback_state","data":{"state":"playing","deck":1,"track_id":%s,"position":0.0,"duration":180.0,"preloaded_track_id":null}}\n' "$tid"
      fi
      ;;
    *'"method":"stop"'*)
      printf '{"type":"response","id":%s,"ok":{"state":"stopped","deck":null,"track_id":null,"position":0.0,"duration":0.0,"preloaded_track_id":null}}\n' "$id"
      exit 0
      ;;
  esac
done"#,
    );
    let script = "wait 1200\nadd_to_queue 100\nadd_to_queue 101\norder_queue\nwait 200\nstart\nwait 1500\nset_planned_length 3600\nwait 400\nset_planned_length none\nwait 400\nset_planned_length -5\nwait 400\nstop\n";
    let output = run_brain_client(root, &library, script, brain_binary(), Some(&fake));
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "brain client failed\nstdout: {stdout}\nstderr: {stderr}"
    );
    assert!(
        stdout.matches("Response set_planned_length ok {}").count() == 2,
        "stdout: {stdout}"
    );
    assert!(
        stdout.contains(
            "Response set_planned_length error invalid_request: planned length must be a finite non-negative number"
        ),
        "stdout: {stdout}"
    );
    let snapshots: Vec<serde_json::Value> = stdout
        .lines()
        .filter_map(|line| line.strip_prefix("Event session_snapshot "))
        .map(|json| serde_json::from_str(json).expect("snapshot JSON"))
        .collect();
    assert!(
        snapshots.iter().any(|snapshot| {
            snapshot["pass_number"] == 2
                && snapshot["fresh_pass_active"] == true
                && snapshot["current_track_id"] == 101
                && snapshot["next_track_id"] == 100
                && snapshot["queue"] == serde_json::json!([100])
        }),
        "expected a fresh pass snapshot: {stdout}"
    );
    assert!(
        snapshots.iter().any(|snapshot| {
            snapshot["fresh_pass_active"] == true && snapshot["planned_length_seconds"] == 3600.0
        }),
        "expected planned length 3600 observed during a fresh pass: {stdout}"
    );
    assert!(
        snapshots
            .iter()
            .any(|snapshot| snapshot["fresh_pass_active"] == true
                && snapshot["planned_length_seconds"].is_null()),
        "expected planned length cleared during a fresh pass: {stdout}"
    );
    assert!(
        snapshots
            .iter()
            .any(|snapshot| snapshot["playback_state"] == "stopped"),
        "expected a stopped snapshot: {stdout}"
    );
}

#[cfg(unix)]
#[test]
fn brain_disarms_stale_engine_pair_before_replacing_or_clearing_next() {
    let temp = TempDir::new("brain-disarm");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let fake = fake_engine(
        root,
        "engine-disarm",
        r#"read handshake
printf '%s\n' '{"type":"handshake","protocol_version":1,"sender":{"name":"autodj-engine-sidecar","version":"0.1.0"}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":100,"bpm":120.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":101,"bpm":121.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":102,"bpm":122.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
while read line; do
  printf 'request %s\n' "$line" >&2
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"mix_plan"'*)
      from=$(printf '%s' "$line" | sed -n 's/.*"from_track_id":\([0-9]*\).*/\1/p')
      to=$(printf '%s' "$line" | sed -n 's/.*"to_track_id":\([0-9]*\).*/\1/p')
      printf '{"type":"response","id":%s,"ok":{"status":"planned","from_track_id":%s,"to_track_id":%s,"plan":{"start":160.0,"end":192.0,"swap":null,"from":"outro","in_point":0.0,"from_phrase":null,"to_phrase":null}}}\n' "$id" "$from" "$to"
      ;;
    *'"method":"play"'*)
      tid=$(printf '%s' "$line" | sed -n 's/.*"track_id":\([0-9]*\).*/\1/p')
      printf '{"type":"event","event":"playback_state","data":{"state":"playing","deck":0,"track_id":%s,"position":0.0,"duration":180.0,"preloaded_track_id":null}}\n' "$tid"
      printf '{"type":"response","id":%s,"ok":{"deck":0,"track_id":%s}}\n' "$id" "$tid"
      ;;
    *'"method":"arm"'*)
      tid=$(printf '%s' "$line" | sed -n 's/.*"track_id":\([0-9]*\).*/\1/p')
      printf '{"type":"response","id":%s,"ok":{"deck":1,"track_id":%s,"mode":"phrase_plan","mix_point":160.0,"mix_end":192.0,"in_point":0.0,"in_end":32.0,"plan":{"start":160.0,"end":192.0,"swap":null,"from":"outro","in_point":0.0,"from_phrase":null,"to_phrase":null},"warning":null}}\n' "$id" "$tid"
      ;;
    *'"method":"disarm"'*)
      printf '{"type":"response","id":%s,"ok":{"state":"playing","deck":0,"track_id":100,"position":0.0,"duration":180.0,"preloaded_track_id":null}}\n' "$id"
      ;;
    *'"method":"stop"'*)
      printf '{"type":"response","id":%s,"ok":{"state":"stopped","deck":null,"track_id":null,"position":0.0,"duration":0.0,"preloaded_track_id":null}}\n' "$id"
      exit 0
      ;;
  esac
done"#,
    );
    let mut brain = BrainProcess::spawn(root, &library, Some(&fake));
    handshake_and_snapshot(&mut brain);
    loop {
        let snapshot = read_snapshot(&mut brain);
        if snapshot.track_features.len() == 3 {
            break;
        }
    }
    queue_tracks_for_test(&mut brain, &[100, 101, 102]);

    brain.send(&Message::request(1, START_METHOD, serde_json::json!({})));
    let mut start_ok = false;
    let mut armed = false;
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 1);
                assert!(response.error.is_none(), "start error: {response:?}");
                start_ok = true;
            }
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {}
            message => {
                let snapshot = assert_snapshot_event(&message);
                if snapshot.current_track_id == Some(100)
                    && snapshot.next_track_id == Some(101)
                    && snapshot.queue == [101, 102]
                    && snapshot.transition.is_some()
                    && !snapshot.preload_lock.active
                {
                    armed = true;
                }
            }
        }
        if start_ok && armed {
            break;
        }
    }

    brain.send(&Message::request(
        2,
        REMOVE_QUEUE_ENTRY_METHOD,
        serde_json::json!({"position": 0}),
    ));
    let mut remove_one_ok = false;
    let mut replaced = false;
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 2);
                assert!(response.error.is_none(), "remove next error: {response:?}");
                remove_one_ok = true;
            }
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {}
            message => {
                let snapshot = assert_snapshot_event(&message);
                if snapshot.queue == [102]
                    && snapshot.next_track_id == Some(102)
                    && snapshot
                        .transition
                        .as_ref()
                        .is_some_and(|transition| transition.to_track_id == 102)
                {
                    replaced = true;
                }
            }
        }
        if remove_one_ok && replaced {
            break;
        }
    }

    brain.send(&Message::request(
        3,
        REMOVE_QUEUE_ENTRY_METHOD,
        serde_json::json!({"position": 0}),
    ));
    let mut remove_last_ok = false;
    let mut cleared = false;
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 3);
                assert!(
                    response.error.is_none(),
                    "remove last next error: {response:?}"
                );
                remove_last_ok = true;
            }
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {}
            message => {
                let snapshot = assert_snapshot_event(&message);
                if snapshot.queue.is_empty()
                    && snapshot.next_track_id.is_none()
                    && snapshot.transition.is_none()
                    && !snapshot.preload_lock.active
                {
                    cleared = true;
                }
            }
        }
        if remove_last_ok && cleared {
            break;
        }
    }

    brain.send(&Message::request(4, STOP_METHOD, serde_json::json!({})));
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 4);
                assert!(response.error.is_none());
                break;
            }
            _ => {}
        }
    }
    let (status, stderr) = brain.finish();
    assert!(status.success(), "stderr: {stderr}");
    let requests: Vec<&str> = stderr
        .lines()
        .filter_map(|line| line.strip_prefix("request "))
        .collect();
    let first_disarm = requests
        .iter()
        .position(|line| line.contains("\"method\":\"disarm\""))
        .expect("Brain must disarm before replacing next");
    let replacement_plan = requests
        .iter()
        .position(|line| {
            line.contains("\"method\":\"mix_plan\"") && line.contains("\"to_track_id\":102")
        })
        .expect("Brain must plan the replacement pair");
    assert!(
        first_disarm < replacement_plan,
        "disarm must precede the replacement mix_plan: {stderr}"
    );
    assert_eq!(
        requests
            .iter()
            .filter(|line| line.contains("\"method\":\"disarm\""))
            .count(),
        2,
        "replacement and clearing next must each disarm: {stderr}"
    );
}

#[cfg(unix)]
#[test]
fn brain_track_finished_without_planned_end_starts_a_fresh_pass_and_plays_the_head() {
    let temp = TempDir::new("brain-finished-fresh");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let fake = fake_engine(
        root,
        "engine-finished-fresh",
        r#"read handshake
printf '%s\n' '{"type":"handshake","protocol_version":1,"sender":{"name":"autodj-engine-sidecar","version":"0.1.0"}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":100,"bpm":120.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":101,"bpm":121.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
fired=0
while read line; do
  printf 'request %s\n' "$line" >&2
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"mix_plan"'*)
      from=$(printf '%s' "$line" | sed -n 's/.*"from_track_id":\([0-9]*\).*/\1/p')
      to=$(printf '%s' "$line" | sed -n 's/.*"to_track_id":\([0-9]*\).*/\1/p')
      printf '{"type":"response","id":%s,"ok":{"status":"planned","from_track_id":%s,"to_track_id":%s,"plan":{"start":160.0,"end":192.0,"swap":null,"from":"outro","in_point":0.0,"from_phrase":null,"to_phrase":null}}}\n' "$id" "$from" "$to"
      ;;
    *'"method":"play"'*)
      tid=$(printf '%s' "$line" | sed -n 's/.*"track_id":\([0-9]*\).*/\1/p')
      printf '{"type":"event","event":"playback_state","data":{"state":"playing","deck":0,"track_id":%s,"position":0.0,"duration":180.0,"preloaded_track_id":null}}\n' "$tid"
      printf '{"type":"response","id":%s,"ok":{"deck":0,"track_id":%s}}\n' "$id" "$tid"
      ;;
    *'"method":"arm"'*)
      tid=$(printf '%s' "$line" | sed -n 's/.*"track_id":\([0-9]*\).*/\1/p')
      printf '{"type":"response","id":%s,"ok":{"deck":1,"track_id":%s,"mode":"phrase_plan","mix_point":160.0,"mix_end":192.0,"in_point":0.0,"in_end":32.0,"plan":{"start":160.0,"end":192.0,"swap":null,"from":"outro","in_point":0.0,"from_phrase":null,"to_phrase":null},"warning":null}}\n' "$id" "$tid"
      ;;
    *'"method":"disarm"'*)
      printf '{"type":"response","id":%s,"ok":{"state":"playing","deck":0,"track_id":100,"position":0.0,"duration":180.0,"preloaded_track_id":null}}\n' "$id"
      if [ "$fired" -eq 0 ]; then
        fired=1
        printf '%s\n' '{"type":"event","event":"track_finished","data":{"deck":0,"track_id":100,"position":180.0,"duration":180.0}}'
        printf '%s\n' '{"type":"event","event":"playback_state","data":{"state":"stopped","deck":null,"track_id":null,"position":0.0,"duration":0.0,"preloaded_track_id":null}}'
      fi
      ;;
    *'"method":"stop"'*)
      printf '{"type":"response","id":%s,"ok":{"state":"stopped","deck":null,"track_id":null,"position":0.0,"duration":0.0,"preloaded_track_id":null}}\n' "$id"
      exit 0
      ;;
  esac
done"#,
    );
    let mut brain = BrainProcess::spawn(root, &library, Some(&fake));
    handshake_and_snapshot(&mut brain);
    loop {
        let snapshot = read_snapshot(&mut brain);
        if snapshot.track_features.len() == 2 {
            break;
        }
    }
    queue_tracks_for_test(&mut brain, &[100, 101]);
    brain.send(&Message::request(1, START_METHOD, serde_json::json!({})));
    let mut start_ok = false;
    let mut armed = false;
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 1);
                assert!(response.error.is_none(), "start error: {response:?}");
                start_ok = true;
            }
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {}
            message => {
                let snapshot = assert_snapshot_event(&message);
                if snapshot.current_track_id == Some(100)
                    && snapshot.next_track_id == Some(101)
                    && snapshot.transition.is_some()
                {
                    armed = true;
                }
            }
        }
        if start_ok && armed {
            break;
        }
    }
    // Removing the only upcoming track empties the Queue and disarms old next;
    // the fake Engine then reports track_finished for 100.
    brain.send(&Message::request(
        2,
        REMOVE_QUEUE_ENTRY_METHOD,
        serde_json::json!({"position": 0}),
    ));
    let mut fresh_pass = false;
    let mut replay_armed = false;
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 2);
                assert!(response.error.is_none(), "remove next error: {response:?}");
            }
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {}
            message => {
                let snapshot = assert_snapshot_event(&message);
                if snapshot.pass_number == 2
                    && snapshot.fresh_pass_active
                    && snapshot.current_track_id == Some(101)
                    && snapshot.next_track_id == Some(100)
                    && snapshot.queue == [100]
                    && snapshot.transition.is_none()
                {
                    fresh_pass = true;
                }
                if snapshot.pass_number == 2
                    && snapshot.fresh_pass_active
                    && snapshot.current_track_id == Some(101)
                    && snapshot.next_track_id == Some(100)
                    && snapshot
                        .transition
                        .as_ref()
                        .is_some_and(|transition| transition.to_track_id == 100)
                {
                    replay_armed = true;
                }
            }
        }
        if fresh_pass && replay_armed {
            break;
        }
    }
    brain.send(&Message::request(3, STOP_METHOD, serde_json::json!({})));
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 3);
                break;
            }
            _ => {}
        }
    }
    let (status, stderr) = brain.finish();
    assert!(status.success(), "stderr: {stderr}");
    assert!(
        stderr.contains("\"method\":\"play\"") && stderr.contains("\"track_id\":101"),
        "fresh pass must play the pass head: {stderr}"
    );
    assert!(
        stderr.contains("\"method\":\"mix_plan\"") && stderr.contains("\"from_track_id\":101"),
        "fresh pass must plan the following pair: {stderr}"
    );
}

#[cfg(unix)]
#[test]
fn brain_track_finished_at_planned_end_stops_without_starting_a_fresh_pass() {
    let temp = TempDir::new("brain-finished-planned");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let fake = fake_engine(
        root,
        "engine-finished-planned",
        r#"read handshake
printf '%s\n' '{"type":"handshake","protocol_version":1,"sender":{"name":"autodj-engine-sidecar","version":"0.1.0"}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":100,"bpm":120.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":101,"bpm":121.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
while read line; do
  printf 'request %s\n' "$line" >&2
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"mix_plan"'*)
      from=$(printf '%s' "$line" | sed -n 's/.*"from_track_id":\([0-9]*\).*/\1/p')
      to=$(printf '%s' "$line" | sed -n 's/.*"to_track_id":\([0-9]*\).*/\1/p')
      printf '{"type":"response","id":%s,"ok":{"status":"planned","from_track_id":%s,"to_track_id":%s,"plan":{"start":160.0,"end":192.0,"swap":null,"from":"outro","in_point":0.0,"from_phrase":null,"to_phrase":null}}}\n' "$id" "$from" "$to"
      ;;
    *'"method":"play"'*)
      printf '%s\n' '{"type":"event","event":"playback_state","data":{"state":"playing","deck":0,"track_id":100,"position":0.0,"duration":180.0,"preloaded_track_id":null}}'
      printf '{"type":"response","id":%s,"ok":{"deck":0,"track_id":100}}\n' "$id"
      printf '%s\n' '{"type":"event","event":"track_finished","data":{"deck":0,"track_id":100,"position":180.0,"duration":180.0}}'
      ;;
    *'"method":"stop"'*)
      printf '{"type":"response","id":%s,"ok":{"state":"stopped","deck":null,"track_id":null,"position":0.0,"duration":0.0,"preloaded_track_id":null}}\n' "$id"
      exit 0
      ;;
  esac
done"#,
    );
    let mut brain = BrainProcess::spawn(root, &library, Some(&fake));
    handshake_and_snapshot(&mut brain);
    loop {
        let snapshot = read_snapshot(&mut brain);
        if snapshot.track_features.len() == 2 {
            break;
        }
    }
    queue_tracks_for_test(&mut brain, &[100, 101]);
    brain.send(&Message::request(
        0,
        SET_PLANNED_LENGTH_METHOD,
        serde_json::json!({"planned_length_seconds": 180.0}),
    ));
    loop {
        match brain.read_message() {
            Message::Response(response) => assert_eq!(response.id, 0),
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {}
            message => {
                let snapshot = assert_snapshot_event(&message);
                if snapshot.planned_length_seconds == Some(180.0) {
                    break;
                }
            }
        }
    }
    brain.send(&Message::request(90, ORDER_QUEUE_METHOD, serde_json::json!({})));
    let mut ordered_responded = false;
    let mut ordered_seen = false;
    while !(ordered_responded && ordered_seen) {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 90);
                assert!(response.error.is_none(), "order_queue error: {response:?}");
                ordered_responded = true;
            }
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {}
            message => {
                let snapshot = assert_snapshot_event(&message);
                if snapshot.queue_ordered {
                    ordered_seen = true;
                }
            }
        }
    }
    brain.send(&Message::request(1, START_METHOD, serde_json::json!({})));
    let mut start_ok = false;
    let mut tail_chosen = false;
    let mut stopped = false;
    while let Some(line) = brain.read_line() {
        let message = Message::from_json_line(&line).expect("brain protocol line");
        match message {
            Message::Response(response) => {
                if response.id == 1 {
                    assert!(response.error.is_none(), "start error: {response:?}");
                    start_ok = true;
                }
            }
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {}
            message => {
                let snapshot = assert_snapshot_event(&message);
                if snapshot.planned_length_seconds != Some(180.0) {
                    continue;
                }
                if snapshot.current_track_id == Some(100)
                    && snapshot.next_track_id.is_none()
                    && snapshot.queue.is_empty()
                    && snapshot.transition.is_none()
                    && snapshot.playback_state == TransportState::Playing
                {
                    tail_chosen = true;
                }
                if snapshot.playback_state == TransportState::Stopped
                    && snapshot.current_track_id.is_none()
                    && snapshot.next_track_id.is_none()
                    && snapshot.pass_number == 0
                {
                    stopped = true;
                }
            }
        }
    }
    assert!(start_ok);
    assert!(tail_chosen, "planned tail should be selected before arming the next track");
    assert!(stopped, "planned end must stop the Session cleanly");
    let (status, stderr) = brain.finish();
    assert!(status.success(), "stderr: {stderr}");
    assert_eq!(stderr.matches("\"method\":\"stop\"").count(), 1, "planned end must send one Engine Stop: {stderr}");
    assert_eq!(stderr.matches("\"method\":\"play\"").count(), 1, "planned end must not play a fresh pass head: {stderr}");
    assert_eq!(stderr.matches("\"method\":\"arm\"").count(), 0, "planned tail must not arm the next track: {stderr}");
}

#[cfg(unix)]
#[test]
fn brain_refuses_unanalysed_queue_adds_and_only_queues_analysed_tracks_explicitly() {
    let temp = TempDir::new("brain-import-pin");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let fake = fake_engine(
        root,
        "engine-import-pin",
        r#"read handshake
printf '%s\n' '{"type":"handshake","protocol_version":1,"sender":{"name":"autodj-engine-sidecar","version":"0.1.0"}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":100,"bpm":120.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":101,"bpm":121.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":102,"bpm":122.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
while read line; do
  printf 'request %s\n' "$line" >&2
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"mix_plan"'*)
      from=$(printf '%s' "$line" | sed -n 's/.*"from_track_id":\([0-9]*\).*/\1/p')
      to=$(printf '%s' "$line" | sed -n 's/.*"to_track_id":\([0-9]*\).*/\1/p')
      printf '{"type":"response","id":%s,"ok":{"status":"planned","from_track_id":%s,"to_track_id":%s,"plan":{"start":160.0,"end":192.0,"swap":null,"from":"outro","in_point":0.0,"from_phrase":null,"to_phrase":null}}}\n' "$id" "$from" "$to"
      ;;
    *'"method":"play"'*)
      tid=$(printf '%s' "$line" | sed -n 's/.*"track_id":\([0-9]*\).*/\1/p')
      printf '{"type":"event","event":"playback_state","data":{"state":"playing","deck":0,"track_id":%s,"position":0.0,"duration":180.0,"preloaded_track_id":null}}\n' "$tid"
      printf '{"type":"response","id":%s,"ok":{"deck":0,"track_id":%s}}\n' "$id" "$tid"
      ;;
    *'"method":"arm"'*)
      tid=$(printf '%s' "$line" | sed -n 's/.*"track_id":\([0-9]*\).*/\1/p')
      printf '{"type":"response","id":%s,"ok":{"deck":1,"track_id":%s,"mode":"phrase_plan","mix_point":160.0,"mix_end":192.0,"in_point":0.0,"in_end":32.0,"plan":{"start":160.0,"end":192.0,"swap":null,"from":"outro","in_point":0.0,"from_phrase":null,"to_phrase":null},"warning":null}}\n' "$id" "$tid"
      ;;
    *'"method":"import"'*)
      printf '{"type":"response","id":%s,"ok":{"tracks":[{"track_id":300},{"track_id":301}],"errors":[]}}\n' "$id"
      ;;
    *'"method":"analyse"'*)
      printf '{"type":"response","id":%s,"ok":{"queued":[300,301]}}\n' "$id"
      ;;
    *'"method":"track_features"'*)
      if printf '%s' "$line" | grep -qF '"track_id":300'; then
        printf '{"type":"response","id":%s,"error":{"code":"not_analysed","message":"track has not been analysed yet"}}\n' "$id"
        printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":300,"bpm":125.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
        printf '%s\n' '{"type":"event","event":"analysis_failed","data":{"track_id":301,"code":"analysis_failed","message":"could not decode audio"}}'
      else
        printf '{"type":"response","id":%s,"error":{"code":"track_not_found","message":"track not found"}}\n' "$id"
      fi
      ;;
    *'"method":"stop"'*)
      printf '{"type":"response","id":%s,"ok":{"state":"stopped","deck":null,"track_id":null,"position":0.0,"duration":0.0,"preloaded_track_id":null}}\n' "$id"
      exit 0
      ;;
  esac
done"#,
    );
    let mut brain = BrainProcess::spawn(root, &library, Some(&fake));
    handshake_and_snapshot(&mut brain);
    loop {
        let snapshot = read_snapshot(&mut brain);
        if snapshot.track_features.len() == 3 {
            break;
        }
    }
    queue_tracks_for_test(&mut brain, &[100, 101, 102]);
    brain.send(&Message::request(1, START_METHOD, serde_json::json!({})));
    let mut start_ok = false;
    let mut armed = false;
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 1);
                assert!(response.error.is_none(), "start error: {response:?}");
                start_ok = true;
            }
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {}
            message => {
                let snapshot = assert_snapshot_event(&message);
                if snapshot.current_track_id == Some(100)
                    && snapshot.next_track_id == Some(101)
                    && snapshot.queue == [101, 102]
                    && snapshot.transition.is_some()
                {
                    armed = true;
                }
            }
        }
        if start_ok && armed {
            break;
        }
    }

    brain.send(&Message::request(
        2,
        IMPORT_LIBRARY_METHOD,
        serde_json::json!({"paths": ["/music/new-a.wav", "/music/new-b.wav"]}),
    ));
    let imported_ids: Vec<usize> = loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 2);
                assert!(response.error.is_none(), "import error: {response:?}");
                let payload: autodj_protocol::ImportResponse =
                    serde_json::from_value(response.ok.clone().expect("import ok payload"))
                        .expect("import_library response is an ImportResponse");
                let ids: Vec<usize> = payload.tracks.iter().map(|track| track.track_id).collect();
                assert_eq!(ids, vec![300, 301]);
                break ids;
            }
            _ => {}
        }
    };
    brain.send(&Message::request(
        3,
        ADD_TO_QUEUE_METHOD,
        serde_json::json!({"track_id": imported_ids[0]}),
    ));
    let mut add_rejected = false;
    let mut failed_warning_seen = false;
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 3);
                let error = response.error.expect("unanalysed add should be refused");
                assert_eq!(error.code, "not_analysed");
                assert_eq!(
                    error.message,
                    "Songs need to be analysed before they can be added to the queue"
                );
                add_rejected = true;
            }
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {}
            message => {
                let snapshot = assert_snapshot_event(&message);
                assert_eq!(snapshot.current_track_id, Some(100));
                assert_eq!(snapshot.next_track_id, Some(101));
                assert_eq!(snapshot.queue, vec![101, 102]);
                assert!(!snapshot.pool.contains(&300));
                assert!(!snapshot.pool.contains(&301));
                if snapshot.warnings.iter().any(|warning| {
                    warning.code == "analysis_failed"
                        && warning.track_id == Some(301)
                        && warning.message == "could not decode audio"
                }) {
                    failed_warning_seen = true;
                }
            }
        }
        if add_rejected && failed_warning_seen {
            break;
        }
    }

    brain.send(&Message::request(
        4,
        ADD_TO_QUEUE_METHOD,
        serde_json::json!({"track_id": imported_ids[0]}),
    ));
    let mut later_add_ok = false;
    let mut queued_later = false;
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 4);
                assert!(response.error.is_none(), "analysed add error: {response:?}");
                later_add_ok = true;
            }
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {}
            message => {
                let snapshot = assert_snapshot_event(&message);
                if snapshot.queue == [101, 102, 300]
                    && snapshot.pins.is_empty()
                    && snapshot.pool.contains(&300)
                    && !snapshot.pool.contains(&301)
                {
                    assert!(
                        !snapshot.warnings.iter().any(|warning| {
                            warning.code == "not_analysed" && warning.track_id == Some(300)
                        }),
                        "stale not_analysed warning remained after queueing: {:?}",
                        snapshot.warnings
                    );
                    queued_later = true;
                }
            }
        }
        if later_add_ok && queued_later {
            break;
        }
    }
    brain.send(&Message::request(5, STOP_METHOD, serde_json::json!({})));
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 5);
                break;
            }
            _ => {}
        }
    }
    let (status, stderr) = brain.finish();
    assert!(status.success(), "stderr: {stderr}");
}

#[cfg(unix)]
#[test]
fn brain_start_mix_plan_error_falls_back_to_default_fade_with_warning() {
    let temp = TempDir::new("brain-start-mix-error");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let fake = fake_engine(
        root,
        "engine-start-mix-error",
        r#"read handshake
printf '%s\n' '{"type":"handshake","protocol_version":1,"sender":{"name":"autodj-engine-sidecar","version":"0.1.0"}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":100,"bpm":120.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":101,"bpm":121.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
while read line; do
  printf 'request %s\n' "$line" >&2
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"mix_plan"'*)
      printf '{"type":"response","id":%s,"error":{"code":"mix_plan_failed","message":"no plan available"}}\n' "$id"
      ;;
    *'"method":"play"'*)
      tid=$(printf '%s' "$line" | sed -n 's/.*"track_id":\([0-9]*\).*/\1/p')
      printf '{"type":"event","event":"playback_state","data":{"state":"playing","deck":0,"track_id":%s,"position":0.0,"duration":180.0,"preloaded_track_id":null}}\n' "$tid"
      printf '{"type":"response","id":%s,"ok":{"deck":0,"track_id":%s}}\n' "$id" "$tid"
      ;;
    *'"method":"arm"'*)
      tid=$(printf '%s' "$line" | sed -n 's/.*"track_id":\([0-9]*\).*/\1/p')
      if printf '%s' "$line" | grep -q '"plan":null'; then
        printf '{"type":"response","id":%s,"ok":{"deck":1,"track_id":%s,"mode":"default_fade","mix_point":178.0,"mix_end":180.0,"in_point":0.0,"in_end":2.0,"plan":null,"warning":null}}\n' "$id" "$tid"
      else
        printf '{"type":"response","id":%s,"ok":{"deck":1,"track_id":%s,"mode":"phrase_plan","mix_point":40.0,"mix_end":48.0,"in_point":0.0,"in_end":8.0,"plan":{"start":40.0,"end":48.0,"swap":null,"from":"outro","in_point":0.0,"from_phrase":null,"to_phrase":null},"warning":null}}\n' "$id" "$tid"
      fi
      ;;
    *'"method":"stop"'*)
      printf '{"type":"response","id":%s,"ok":{"state":"stopped","deck":null,"track_id":null,"position":0.0,"duration":0.0,"preloaded_track_id":null}}\n' "$id"
      exit 0
      ;;
  esac
done"#,
    );
    let mut brain = BrainProcess::spawn(root, &library, Some(&fake));
    let initial = handshake_and_snapshot(&mut brain);
    let log_dir = PathBuf::from(
        assert_snapshot_event(&initial)
            .log_directory
            .expect("initial snapshot exposes log_directory"),
    );
    loop {
        let snapshot = read_snapshot(&mut brain);
        if snapshot.track_features.len() == 2 {
            break;
        }
    }
    queue_tracks_for_test(&mut brain, &[100, 101]);
    brain.send(&Message::request(1, START_METHOD, serde_json::json!({})));
    let mut start_ok = false;
    let mut fallback_seen = false;
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 1);
                assert!(response.error.is_none(), "start error: {response:?}");
                start_ok = true;
            }
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {}
            message => {
                let snapshot = assert_snapshot_event(&message);
                if let Some(transition) = &snapshot.transition {
                    if transition.mode == ArmMode::DefaultFade
                        && transition.to_track_id == 101
                        && transition.fallback_reason == Some(MixPlanFallbackReason::NoUsablePlan)
                    {
                        let warning = transition.warning.as_deref().expect("fallback warning");
                        assert!(warning.contains("no plan available"), "warning: {warning}");
                        assert!(warning.contains("Default fade"), "warning: {warning}");
                        assert!(snapshot.warnings.iter().any(|diagnostic| {
                            diagnostic.code == "mix_plan_error"
                                && diagnostic.track_id == Some(101)
                                && diagnostic.message.contains("no plan available")
                        }));
                        assert!(snapshot.warnings.iter().any(|diagnostic| {
                            diagnostic.code == "transition_fallback"
                                && diagnostic.track_id == Some(101)
                        }));
                        fallback_seen = true;
                    }
                }
            }
        }
        if start_ok && fallback_seen {
            break;
        }
    }
    brain.send(&Message::request(2, STOP_METHOD, serde_json::json!({})));
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 2);
                break;
            }
            _ => {}
        }
    }
    let (status, stderr) = brain.finish();
    assert!(status.success(), "stderr: {stderr}");
    assert!(
        stderr.contains("\"method\":\"play\"")
            && stderr.contains("\"method\":\"arm\"")
            && stderr.contains("\"plan\":null"),
        "mix_plan error must still play and arm the Default fade: {stderr}"
    );
    let brain_logs = read_jsonl(&log_dir.join("brain.jsonl"));
    assert!(events_named(&brain_logs, "warning").iter().any(|entry| {
        entry["data"]["code"] == "mix_plan_error" && entry["data"]["track_id"] == 101
    }));
}

#[cfg(unix)]
#[test]
fn brain_advance_mix_plan_error_falls_back_to_default_fade_with_warning() {
    let temp = TempDir::new("brain-advance-mix-error");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let fake = fake_engine(
        root,
        "engine-advance-mix-error",
        r#"read handshake
printf '%s\n' '{"type":"handshake","protocol_version":1,"sender":{"name":"autodj-engine-sidecar","version":"0.1.0"}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":100,"bpm":120.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":101,"bpm":121.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":102,"bpm":122.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
plans=0
while read line; do
  printf 'request %s\n' "$line" >&2
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"mix_plan"'*)
      plans=$((plans + 1))
      if [ "$plans" -eq 1 ]; then
        from=$(printf '%s' "$line" | sed -n 's/.*"from_track_id":\([0-9]*\).*/\1/p')
        to=$(printf '%s' "$line" | sed -n 's/.*"to_track_id":\([0-9]*\).*/\1/p')
        printf '{"type":"response","id":%s,"ok":{"status":"planned","from_track_id":%s,"to_track_id":%s,"plan":{"start":160.0,"end":192.0,"swap":null,"from":"outro","in_point":0.0,"from_phrase":null,"to_phrase":null}}}\n' "$id" "$from" "$to"
      else
        printf '{"type":"response","id":%s,"error":{"code":"mix_plan_failed","message":"re-plan failed"}}\n' "$id"
      fi
      ;;
    *'"method":"play"'*)
      tid=$(printf '%s' "$line" | sed -n 's/.*"track_id":\([0-9]*\).*/\1/p')
      printf '{"type":"event","event":"playback_state","data":{"state":"playing","deck":0,"track_id":%s,"position":0.0,"duration":180.0,"preloaded_track_id":null}}\n' "$tid"
      printf '{"type":"response","id":%s,"ok":{"deck":0,"track_id":%s}}\n' "$id" "$tid"
      ;;
    *'"method":"arm"'*)
      tid=$(printf '%s' "$line" | sed -n 's/.*"track_id":\([0-9]*\).*/\1/p')
      if printf '%s' "$line" | grep -q '"plan":null'; then
        printf '{"type":"response","id":%s,"ok":{"deck":1,"track_id":%s,"mode":"default_fade","mix_point":178.0,"mix_end":180.0,"in_point":0.0,"in_end":2.0,"plan":null,"warning":null}}\n' "$id" "$tid"
      else
        printf '{"type":"response","id":%s,"ok":{"deck":1,"track_id":%s,"mode":"phrase_plan","mix_point":160.0,"mix_end":192.0,"in_point":0.0,"in_end":32.0,"plan":{"start":160.0,"end":192.0,"swap":null,"from":"outro","in_point":0.0,"from_phrase":null,"to_phrase":null},"warning":null}}\n' "$id" "$tid"
      fi
      ;;
    *'"method":"disarm"'*)
      printf '{"type":"response","id":%s,"ok":{"state":"playing","deck":0,"track_id":100,"position":0.0,"duration":180.0,"preloaded_track_id":null}}\n' "$id"
      ;;
    *'"method":"stop"'*)
      printf '{"type":"response","id":%s,"ok":{"state":"stopped","deck":null,"track_id":null,"position":0.0,"duration":0.0,"preloaded_track_id":null}}\n' "$id"
      exit 0
      ;;
  esac
done"#,
    );
    let mut brain = BrainProcess::spawn(root, &library, Some(&fake));
    handshake_and_snapshot(&mut brain);
    loop {
        let snapshot = read_snapshot(&mut brain);
        if snapshot.track_features.len() == 3 {
            break;
        }
    }
    queue_tracks_for_test(&mut brain, &[100, 101, 102]);
    brain.send(&Message::request(1, START_METHOD, serde_json::json!({})));
    let mut start_ok = false;
    let mut armed = false;
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 1);
                start_ok = true;
            }
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {}
            message => {
                let snapshot = assert_snapshot_event(&message);
                if snapshot.current_track_id == Some(100)
                    && snapshot.next_track_id == Some(101)
                    && snapshot.transition.is_some()
                {
                    armed = true;
                }
            }
        }
        if start_ok && armed {
            break;
        }
    }
    brain.send(&Message::request(
        2,
        REMOVE_QUEUE_ENTRY_METHOD,
        serde_json::json!({"position": 0}),
    ));
    let mut edit_ok = false;
    let mut fallback_seen = false;
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 2);
                assert!(response.error.is_none(), "remove error: {response:?}");
                edit_ok = true;
            }
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {}
            message => {
                let snapshot = assert_snapshot_event(&message);
                if snapshot.queue == [102]
                    && snapshot.next_track_id == Some(102)
                    && snapshot.transition.as_ref().is_some_and(|transition| {
                        transition.to_track_id == 102
                            && transition.mode == ArmMode::DefaultFade
                            && transition.fallback_reason
                                == Some(MixPlanFallbackReason::NoUsablePlan)
                            && transition.warning.as_deref().is_some_and(|warning| {
                                warning.contains("re-plan failed")
                                    && warning.contains("Default fade")
                            })
                    })
                {
                    assert!(snapshot.warnings.iter().any(|diagnostic| {
                        diagnostic.code == "mix_plan_error" && diagnostic.track_id == Some(102)
                    }));
                    fallback_seen = true;
                }
            }
        }
        if edit_ok && fallback_seen {
            break;
        }
    }
    brain.send(&Message::request(3, STOP_METHOD, serde_json::json!({})));
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 3);
                break;
            }
            _ => {}
        }
    }
    let (status, stderr) = brain.finish();
    assert!(status.success(), "stderr: {stderr}");
    assert!(
        stderr.matches("\"plan\":null").count() >= 1,
        "re-arm must use the Default fade: {stderr}"
    );
}

#[cfg(unix)]
#[test]
fn brain_logs_ui_snapshot_write_failure_before_exiting() {
    let temp = TempDir::new("brain-snapshot-write-fail");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let home = root.join("home");
    fs::create_dir_all(&home).expect("create home");
    let fake = fake_engine(
        root,
        "engine-slow-handshake",
        r#"read handshake
sleep 0.4
printf '%s\n' '{"type":"handshake","protocol_version":1,"sender":{"name":"autodj-engine-sidecar","version":"0.1.0"}}'"#,
    );
    let mut command = Command::new(brain_binary());
    command
        .env("AUTODJ_LIBRARY_PATH", &library)
        .env("OPENDJ_NO_AUDIO", "1")
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_CACHE_HOME", root.join("cache"))
        .env("AUTODJ_LOG_DIR", root.join("logs"))
        .env("AUTODJ_ENGINE_PATH", &fake)
        .env_remove("OPENDJ_CONFIG")
        .env_remove("OPENDJ_MUSIC")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().expect("spawn brain");
    let mut stdin = child.stdin.take().expect("brain stdin");
    let mut stdout = BufReader::new(child.stdout.take().expect("brain stdout"));
    let mut line = String::new();
    stdout.read_line(&mut line).expect("read brain handshake");
    assert!(line.contains("handshake"), "brain handshake line: {line:?}");
    let handshake = Message::handshake("test-client", "0.1.0");
    stdin
        .write_all(handshake.to_json_line().as_bytes())
        .expect("write UI handshake");
    stdin.flush().expect("flush UI handshake");
    drop(stdout);
    let status = wait_child(&mut child);
    let mut stderr = String::new();
    if let Some(mut pipe) = child.stderr.take() {
        pipe.read_to_string(&mut stderr).expect("read brain stderr");
    }
    assert!(status.success(), "stderr: {stderr}");
    let log_dir = only_session_log_dir(root);
    let brain_logs = read_jsonl(&log_dir.join("brain.jsonl"));
    assert!(
        events_named(&brain_logs, "link_failure")
            .iter()
            .any(|entry| {
                entry["data"]["link"] == "ui"
                    && entry["data"]["kind"] == "write_failed"
                    && entry["data"]["reason"].as_str().is_some_and(|reason| {
                        reason.contains("snapshot") || reason.contains("write")
                    })
            }),
        "snapshot write failure must be logged as a UI link failure: {brain_logs:?}"
    );
    let ends = events_named(&brain_logs, "session_end");
    assert_eq!(
        ends.last().expect("session_end log")["data"]["reason"],
        "initial_snapshot_failed"
    );
}

#[cfg(unix)]
#[test]
fn brain_refuses_unanalysed_add_while_the_next_track_is_locked() {
    let temp = TempDir::new("brain-pending-lock-log");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let fake = fake_engine(
        root,
        "engine-pending-lock-log",
        r#"read handshake
printf '%s\n' '{"type":"handshake","protocol_version":1,"sender":{"name":"autodj-engine-sidecar","version":"0.1.0"}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":100,"bpm":120.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":101,"bpm":121.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
while read line; do
  printf 'request %s\n' "$line" >&2
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"mix_plan"'*)
      from=$(printf '%s' "$line" | sed -n 's/.*"from_track_id":\([0-9]*\).*/\1/p')
      to=$(printf '%s' "$line" | sed -n 's/.*"to_track_id":\([0-9]*\).*/\1/p')
      printf '{"type":"response","id":%s,"ok":{"status":"planned","from_track_id":%s,"to_track_id":%s,"plan":{"start":160.0,"end":192.0,"swap":null,"from":"outro","in_point":0.0,"from_phrase":null,"to_phrase":null}}}\n' "$id" "$from" "$to"
      ;;
    *'"method":"play"'*)
      tid=$(printf '%s' "$line" | sed -n 's/.*"track_id":\([0-9]*\).*/\1/p')
      printf '{"type":"event","event":"playback_state","data":{"state":"playing","deck":0,"track_id":%s,"position":0.0,"duration":180.0,"preloaded_track_id":null}}\n' "$tid"
      printf '{"type":"response","id":%s,"ok":{"deck":0,"track_id":%s}}\n' "$id" "$tid"
      ;;
    *'"method":"arm"'*)
      tid=$(printf '%s' "$line" | sed -n 's/.*"track_id":\([0-9]*\).*/\1/p')
      printf '{"type":"response","id":%s,"ok":{"deck":1,"track_id":%s,"mode":"phrase_plan","mix_point":160.0,"mix_end":192.0,"in_point":0.0,"in_end":32.0,"plan":{"start":160.0,"end":192.0,"swap":null,"from":"outro","in_point":0.0,"from_phrase":null,"to_phrase":null},"warning":null}}\n' "$id" "$tid"
      ;;
    *'"method":"track_features"'*)
      if printf '%s' "$line" | grep -qF '"track_id":150'; then
        printf '{"type":"response","id":%s,"error":{"code":"not_analysed","message":"track has not been analysed yet"}}\n' "$id"
      else
        printf '{"type":"response","id":%s,"error":{"code":"track_not_found","message":"track not found"}}\n' "$id"
      fi
      ;;
    *'"method":"analyse"'*)
      printf '{"type":"response","id":%s,"ok":{"queued":[150]}}\n' "$id"
      if printf '%s' "$line" | grep -qF '"track_ids":[150]'; then
        printf '%s\n' '{"type":"event","event":"playback_position","data":{"deck":0,"track_id":100,"position":120.0,"duration":180.0}}'
        printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":150,"bpm":125.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
      fi
      ;;
    *'"method":"disarm"'*)
      printf '{"type":"response","id":%s,"ok":{"state":"playing","deck":0,"track_id":100,"position":0.0,"duration":180.0,"preloaded_track_id":null}}\n' "$id"
      ;;
    *'"method":"stop"'*)
      printf '{"type":"response","id":%s,"ok":{"state":"stopped","deck":null,"track_id":null,"position":0.0,"duration":0.0,"preloaded_track_id":null}}\n' "$id"
      exit 0
      ;;
  esac
done"#,
    );
    let mut brain = BrainProcess::spawn(root, &library, Some(&fake));
    let initial = handshake_and_snapshot(&mut brain);
    let log_dir = PathBuf::from(
        assert_snapshot_event(&initial)
            .log_directory
            .expect("initial snapshot exposes log_directory"),
    );
    loop {
        let snapshot = read_snapshot(&mut brain);
        if snapshot.track_features.len() == 2 {
            break;
        }
    }
    queue_tracks_for_test(&mut brain, &[100, 101]);
    brain.send(&Message::request(1, START_METHOD, serde_json::json!({})));
    let mut start_ok = false;
    let mut armed = false;
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 1);
                start_ok = true;
            }
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {}
            message => {
                let snapshot = assert_snapshot_event(&message);
                if snapshot.current_track_id == Some(100)
                    && snapshot.next_track_id == Some(101)
                    && snapshot.transition.is_some()
                    && !snapshot.preload_lock.active
                {
                    armed = true;
                }
            }
        }
        if start_ok && armed {
            break;
        }
    }
    brain.send(&Message::request(
        2,
        ADD_TO_QUEUE_METHOD,
        serde_json::json!({"track_id": 150}),
    ));
    let mut add_rejected = false;
    let mut queue_unchanged = false;
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 2);
                let error = response.error.expect("unanalysed add should be refused");
                assert_eq!(error.code, "not_analysed");
                add_rejected = true;
            }
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {}
            message => {
                let snapshot = assert_snapshot_event(&message);
                assert_eq!(snapshot.current_track_id, Some(100));
                assert_eq!(snapshot.next_track_id, Some(101));
                assert_eq!(snapshot.queue, vec![101]);
                assert!(!snapshot.pool.contains(&150));
                if snapshot
                    .warnings
                    .iter()
                    .any(|warning| {
                        warning.code == "not_analysed"
                            && warning.track_id == Some(150)
                            && warning.message
                                == "Songs need to be analysed before they can be added to the queue"
                    })
                {
                    queue_unchanged = true;
                }
            }
        }
        if add_rejected && queue_unchanged {
            break;
        }
    }
    brain.send(&Message::request(3, STOP_METHOD, serde_json::json!({})));
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 3);
                break;
            }
            _ => {}
        }
    }
    let (status, stderr) = brain.finish();
    assert!(status.success(), "stderr: {stderr}");
    let brain_logs = read_jsonl(&log_dir.join("brain.jsonl"));
    assert!(
        events_named(&brain_logs, "warning").iter().any(|entry| {
            entry["data"]["code"] == "not_analysed"
                && entry["data"]["track_id"] == 150
                && entry["data"]["message"]
                    == "Songs need to be analysed before they can be added to the queue"
        }),
        "unanalysed add refusal must be logged"
    );
}

#[cfg(unix)]
#[test]
fn brain_audio_error_stopped_state_continues_with_the_queued_head() {
    let temp = TempDir::new("brain-audio-error-stopped");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let fake = fake_engine(
        root,
        "engine-audio-error-stopped",
        r#"read handshake
printf '%s\n' '{"type":"handshake","protocol_version":1,"sender":{"name":"autodj-engine-sidecar","version":"0.1.0"}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":100,"bpm":120.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":101,"bpm":121.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
while read line; do
  printf 'request %s\n' "$line" >&2
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"import"'*)
      printf 'received-unanswered-import %s\n' "$line" >&2
      ;;
    *'"method":"mix_plan"'*)
      from=$(printf '%s' "$line" | sed -n 's/.*"from_track_id":\([0-9]*\).*/\1/p')
      to=$(printf '%s' "$line" | sed -n 's/.*"to_track_id":\([0-9]*\).*/\1/p')
      printf '{"type":"response","id":%s,"ok":{"status":"planned","from_track_id":%s,"to_track_id":%s,"plan":{"start":160.0,"end":192.0,"swap":null,"from":"outro","in_point":0.0,"from_phrase":null,"to_phrase":null}}}\n' "$id" "$from" "$to"
      ;;
    *'"method":"play"'*)
      tid=$(printf '%s' "$line" | sed -n 's/.*"track_id":\([0-9]*\).*/\1/p')
      printf '{"type":"event","event":"playback_state","data":{"state":"playing","deck":0,"track_id":%s,"position":0.0,"duration":180.0,"preloaded_track_id":null}}\n' "$tid"
      printf '{"type":"response","id":%s,"ok":{"deck":0,"track_id":%s}}\n' "$id" "$tid"
      ;;
    *'"method":"arm"'*)
      tid=$(printf '%s' "$line" | sed -n 's/.*"track_id":\([0-9]*\).*/\1/p')
      printf '{"type":"response","id":%s,"ok":{"deck":1,"track_id":%s,"mode":"phrase_plan","mix_point":160.0,"mix_end":192.0,"in_point":0.0,"in_end":32.0,"plan":{"start":160.0,"end":192.0,"swap":null,"from":"outro","in_point":0.0,"from_phrase":null,"to_phrase":null},"warning":null}}\n' "$id" "$tid"
      printf '%s\n' '{"type":"event","event":"audio_error","data":{"message":"audio output lost"}}'
      printf '%s\n' '{"type":"event","event":"playback_state","data":{"state":"stopped","deck":null,"track_id":null,"position":0.0,"duration":0.0,"preloaded_track_id":null}}'
      ;;
    *'"method":"disarm"'*)
      printf '{"type":"response","id":%s,"ok":{"state":"stopped","deck":null,"track_id":null,"position":0.0,"duration":0.0,"preloaded_track_id":null}}\n' "$id"
      ;;
    *'"method":"stop"'*)
      printf '{"type":"response","id":%s,"ok":{"state":"stopped","deck":null,"track_id":null,"position":0.0,"duration":0.0,"preloaded_track_id":null}}\n' "$id"
      exit 0
      ;;
  esac
done"#,
    );
    let mut brain = BrainProcess::spawn(root, &library, Some(&fake));
    handshake_and_snapshot(&mut brain);
    loop {
        let snapshot = read_snapshot(&mut brain);
        if snapshot.track_features.len() == 2 {
            break;
        }
    }
    queue_tracks_for_test(&mut brain, &[100, 101]);
    brain.send(&Message::request(
        1,
        IMPORT_LIBRARY_METHOD,
        serde_json::json!({"paths": ["/music/slow-import.wav"]}),
    ));
    loop {
        let snapshot = read_snapshot(&mut brain);
        if snapshot
            .import_progress
            .as_ref()
            .is_some_and(|progress| progress.total_paths == 1 && progress.completed_paths == 0)
        {
            break;
        }
    }
    brain.send(&Message::request(2, START_METHOD, serde_json::json!({})));
    let mut saw_audio_error = false;
    let mut continued_with_import_pending = false;
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 2);
            }
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {}
            message => {
                let snapshot = assert_snapshot_event(&message);
                if snapshot
                    .errors
                    .iter()
                    .any(|error| error.code == "audio_error")
                {
                    saw_audio_error = true;
                }
                if snapshot.current_track_id == Some(101)
                    && snapshot.next_track_id.is_none()
                    && snapshot.queue.is_empty()
                    && snapshot.playback_state == TransportState::Playing
                    && snapshot.import_progress.is_some()
                {
                    continued_with_import_pending = true;
                }
            }
        }
        if saw_audio_error && continued_with_import_pending {
            break;
        }
    }
    brain.send(&Message::request(3, STOP_METHOD, serde_json::json!({})));
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 3);
                break;
            }
            _ => {}
        }
    }
    let (status, stderr) = brain.finish();
    assert!(status.success(), "stderr: {stderr}");
    assert!(
        stderr.contains("\"method\":\"import\"") && stderr.contains("received-unanswered-import"),
        "import request must remain unanswered in flight: {stderr}"
    );
    assert!(
        stderr.contains("\"method\":\"play\"") && stderr.contains("\"track_id\":101"),
        "audio-error stopped state must continue with the queued head: {stderr}"
    );
}

#[cfg(unix)]
#[test]
fn brain_energy_aware_replan_updates_queue_and_next_and_rearms_through_transition_policy() {
    let temp = TempDir::new("brain-replan-rearm");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let fake = fake_engine(
        root,
        "engine-replan-rearm",
        r#"read handshake
printf '%s\n' '{"type":"handshake","protocol_version":1,"sender":{"name":"autodj-engine-sidecar","version":"0.1.0"}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":100,"bpm":120.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":101,"bpm":121.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":102,"bpm":122.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":103,"bpm":123.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
failed=0
arms=0
while read line; do
  printf 'request %s\n' "$line" >&2
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"mix_plan"'*)
      from=$(printf '%s' "$line" | sed -n 's/.*"from_track_id":\([0-9]*\).*/\1/p')
      to=$(printf '%s' "$line" | sed -n 's/.*"to_track_id":\([0-9]*\).*/\1/p')
      if [ "$to" = "102" ]; then
        printf '{"type":"response","id":%s,"ok":{"status":"fallback","from_track_id":%s,"to_track_id":%s,"reason":"no_usable_plan","message":"no phrase mix fits"}}\n' "$id" "$from" "$to"
      else
        printf '{"type":"response","id":%s,"ok":{"status":"planned","from_track_id":%s,"to_track_id":%s,"plan":{"start":160.0,"end":192.0,"swap":null,"from":"outro","in_point":0.0,"from_phrase":null,"to_phrase":null}}}\n' "$id" "$from" "$to"
      fi
      ;;
    *'"method":"play"'*)
      tid=$(printf '%s' "$line" | sed -n 's/.*"track_id":\([0-9]*\).*/\1/p')
      printf '{"type":"event","event":"playback_state","data":{"state":"playing","deck":0,"track_id":%s,"position":0.0,"duration":180.0,"preloaded_track_id":null}}\n' "$tid"
      printf '{"type":"response","id":%s,"ok":{"deck":0,"track_id":%s}}\n' "$id" "$tid"
      ;;
    *'"method":"arm"'*)
      tid=$(printf '%s' "$line" | sed -n 's/.*"track_id":\([0-9]*\).*/\1/p')
      arms=$((arms + 1))
      if printf '%s' "$line" | grep -q '"plan":null'; then
        printf '{"type":"response","id":%s,"ok":{"deck":1,"track_id":%s,"mode":"default_fade","mix_point":178.0,"mix_end":180.0,"in_point":0.0,"in_end":2.0,"plan":null,"warning":null}}\n' "$id" "$tid"
      else
        printf '{"type":"response","id":%s,"ok":{"deck":1,"track_id":%s,"mode":"phrase_plan","mix_point":160.0,"mix_end":192.0,"in_point":0.0,"in_end":32.0,"plan":{"start":160.0,"end":192.0,"swap":null,"from":"outro","in_point":0.0,"from_phrase":null,"to_phrase":null},"warning":null}}\n' "$id" "$tid"
      fi
      if [ "$arms" -eq 1 ] && [ "$failed" -eq 0 ]; then
        failed=1
        printf '%s\n' '{"type":"event","event":"analysis_failed","data":{"track_id":101,"code":"analysis_failed","message":"could not decode audio"}}'
      fi
      ;;
    *'"method":"disarm"'*)
      printf '{"type":"response","id":%s,"ok":{"state":"playing","deck":0,"track_id":100,"position":0.0,"duration":180.0,"preloaded_track_id":null}}\n' "$id"
      ;;
    *'"method":"stop"'*)
      printf '{"type":"response","id":%s,"ok":{"state":"stopped","deck":null,"track_id":null,"position":0.0,"duration":0.0,"preloaded_track_id":null}}\n' "$id"
      exit 0
      ;;
  esac
done"#,
    );
    let mut brain = BrainProcess::spawn(root, &library, Some(&fake));
    let initial = handshake_and_snapshot(&mut brain);
    let log_dir = PathBuf::from(
        assert_snapshot_event(&initial)
            .log_directory
            .expect("initial snapshot exposes log_directory"),
    );
    loop {
        let snapshot = read_snapshot(&mut brain);
        if snapshot.track_features.len() == 4 {
            assert_eq!(snapshot.order_mode, autodj_protocol::OrderMode::EnergyAware);
            break;
        }
    }
    queue_tracks_for_test(&mut brain, &[100, 101, 102, 103]);

    brain.send(&Message::request(1, START_METHOD, serde_json::json!({})));
    let mut start_ok = false;
    let mut replanned = false;
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 1);
                assert!(response.error.is_none(), "start error: {response:?}");
                start_ok = true;
            }
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {}
            message => {
                let snapshot = assert_snapshot_event(&message);
                if let Some(transition) = &snapshot.transition {
                    if transition.to_track_id == 102
                        && transition.mode == ArmMode::DefaultFade
                        && transition.fallback_reason == Some(MixPlanFallbackReason::NoUsablePlan)
                    {
                        assert_eq!(snapshot.current_track_id, Some(100));
                        assert_eq!(snapshot.next_track_id, Some(102));
                        assert_eq!(snapshot.queue, vec![102, 103]);
                        assert_eq!(snapshot.order_mode, autodj_protocol::OrderMode::EnergyAware);
                        let warning = transition
                            .warning
                            .as_deref()
                            .expect("replan fallback warning");
                        assert!(warning.contains("no phrase mix fits"), "warning: {warning}");
                        assert!(warning.contains("Default fade"), "warning: {warning}");
                        assert!(snapshot.warnings.iter().any(|diagnostic| {
                            diagnostic.code == "analysis_failed" && diagnostic.track_id == Some(101)
                        }));
                        assert!(snapshot.warnings.iter().any(|diagnostic| {
                            diagnostic.code == "transition_fallback"
                                && diagnostic.track_id == Some(102)
                        }));
                        replanned = true;
                    }
                }
            }
        }
        if start_ok && replanned {
            break;
        }
    }

    brain.send(&Message::request(2, STOP_METHOD, serde_json::json!({})));
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 2);
                break;
            }
            _ => {}
        }
    }
    let (status, stderr) = brain.finish();
    assert!(status.success(), "stderr: {stderr}");
    let requests: Vec<&str> = stderr
        .lines()
        .filter_map(|line| line.strip_prefix("request "))
        .collect();
    let initial_plan = requests
        .iter()
        .position(|line| {
            line.contains("\"method\":\"mix_plan\"") && line.contains("\"to_track_id\":101")
        })
        .expect("initial pair mix_plan");
    let disarm = requests
        .iter()
        .position(|line| line.contains("\"method\":\"disarm\""))
        .expect("replan must disarm the stale pair");
    let replanned_plan = requests
        .iter()
        .position(|line| {
            line.contains("\"method\":\"mix_plan\"") && line.contains("\"to_track_id\":102")
        })
        .expect("replan must plan the replacement pair");
    assert!(initial_plan < disarm, "disarm after initial plan: {stderr}");
    assert!(
        disarm < replanned_plan,
        "disarm before replacement plan: {stderr}"
    );
    assert_eq!(
        requests
            .iter()
            .filter(|line| line.contains("\"method\":\"disarm\""))
            .count(),
        1,
        "one disarm for the replanned pair: {stderr}"
    );

    let brain_logs = read_jsonl(&log_dir.join("brain.jsonl"));
    assert!(
        events_named(&brain_logs, "ordering_decision")
            .iter()
            .any(|entry| {
                entry["data"]["reason"] == "analysis_failed"
                    && entry["data"]["order_mode"] == "energy_aware"
                    && entry["data"]["queue"] == serde_json::json!([102, 103])
            })
    );
    assert!(events_named(&brain_logs, "transition").iter().any(|entry| {
        entry["data"]["reason"] == "advance_arm"
            && entry["data"]["to_track_id"] == 102
            && entry["data"]["mode"] == "default_fade"
            && entry["data"]["rule"] == "fallback:no_usable_plan"
            && entry["data"]["fallback_reason"] == "no_usable_plan"
    }));
}

#[cfg(unix)]
#[test]
fn brain_reuses_stored_library_status_and_sends_reanalyse_tracks() {
    let temp = TempDir::new("brain-library-reanalyse");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let fake = fake_engine(
        root,
        "engine-library-reanalyse",
        r#"read handshake
printf '%s\n' '{"type":"handshake","protocol_version":1,"sender":{"name":"autodj-engine-sidecar","version":"0.1.0"}}'
while read line; do
  printf 'request %s\n' "$line" >&2
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"library_list"'*)
      printf '{"type":"response","id":%s,"ok":{"tracks":[{"track_id":300,"title":"Stored","artist":"artist-a","album":null,"duration":180.0,"bpm":124.0,"key":"8A","energy_rating":7,"analysis_status":{"status":"analysed"}},{"track_id":301,"title":"Broken","artist":null,"album":null,"duration":0.0,"bpm":0.0,"key":"","energy_rating":null,"analysis_status":{"status":"failed","message":"could not decode audio"}}]}}\n' "$id"
      ;;
    *'"method":"reanalyse"'*)
      printf '{"type":"response","id":%s,"ok":{"queued":[301]}}\n' "$id"
      printf '%s\n' '{"type":"event","event":"analysis_progress","data":{"track_id":301,"progress":0.5}}'
      printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":301,"title":"Fresh","bpm":126.0,"key":"9A","artist":"artist-b","album":"Album B","energy_rating":8,"energy_score":0.7,"energy_curve":[],"duration":200.0,"sound_start":0.0,"sound_end":200.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
      ;;
    *'"method":"stop"'*)
      printf '{"type":"response","id":%s,"ok":{"state":"stopped","deck":null,"track_id":null,"position":0.0,"duration":0.0,"preloaded_track_id":null}}\n' "$id"
      exit 0
      ;;
  esac
done"#,
    );
    let mut brain = BrainProcess::spawn(root, &library, Some(&fake));
    handshake_and_snapshot(&mut brain);
    let initial_library = loop {
        match brain.read_message() {
            Message::Event(event) if event.event == LIBRARY_SNAPSHOT_EVENT => {
                let library: LibrarySnapshot =
                    serde_json::from_value(event.data).expect("library snapshot payload");
                if library.tracks.len() == 2 {
                    break library;
                }
            }
            Message::Event(_) => {}
            other => panic!("unexpected message before library snapshot: {other:?}"),
        }
    };
    assert_eq!(
        initial_library.tracks[0].analysis_status,
        autodj_protocol::AnalysisStatus::Analysed
    );
    assert!(matches!(
        initial_library.tracks[1].analysis_status,
        autodj_protocol::AnalysisStatus::Failed { .. }
    ));

    brain.send(&Message::request(
        1,
        autodj_protocol::REANALYSE_TRACKS_METHOD,
        serde_json::json!({"track_ids": [301]}),
    ));
    let mut response_ok = false;
    let mut saw_analysing = false;
    let mut saw_fresh = false;
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 1);
                assert!(response.error.is_none(), "reanalyse error: {response:?}");
                response_ok = true;
            }
            Message::Event(event) if event.event == LIBRARY_SNAPSHOT_EVENT => {
                let library: LibrarySnapshot =
                    serde_json::from_value(event.data).expect("library snapshot payload");
                let track = library
                    .tracks
                    .iter()
                    .find(|track| track.track_id == 301)
                    .expect("track 301");
                if matches!(
                    track.analysis_status,
                    autodj_protocol::AnalysisStatus::Analysing { .. }
                ) {
                    saw_analysing = true;
                }
                if track.analysis_status == autodj_protocol::AnalysisStatus::Analysed
                    && track.title == "Fresh"
                    && track.artist.as_deref() == Some("artist-b")
                    && track.album.as_deref() == Some("Album B")
                    && track.bpm == 126.0
                    && track.energy_rating == Some(8)
                {
                    saw_fresh = true;
                }
            }
            _ => {}
        }
        if response_ok && saw_analysing && saw_fresh {
            break;
        }
    }
    brain.send(&Message::request(2, STOP_METHOD, serde_json::json!({})));
    loop {
        match brain.read_message() {
            Message::Response(response) if response.id == 2 => break,
            _ => {}
        }
    }
    let (status, stderr) = brain.finish();
    assert!(status.success(), "stderr: {stderr}");
    assert!(
        !stderr.contains("\"method\":\"analyse\""),
        "stored analyses must not be re-analysed on startup: {stderr}"
    );
    assert!(
        stderr.contains("\"method\":\"reanalyse\""),
        "reanalyse_tracks must reach the Engine: {stderr}"
    );
}

#[cfg(unix)]
#[test]
fn brain_order_queue_while_playing_syncs_the_changed_next_pair() {
    let temp = TempDir::new("brain-playing-order-queue");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let fake = fake_engine(
        root,
        "engine-playing-order-queue",
        r#"read handshake
printf '%s\n' '{"type":"handshake","protocol_version":1,"sender":{"name":"autodj-engine-sidecar","version":"0.1.0"}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":100,"bpm":120.0,"key":"8A","energy_rating":2,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":101,"bpm":120.0,"key":"8A","energy_rating":4,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":102,"bpm":120.0,"key":"8A","energy_rating":3,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
while read line; do
  printf 'request %s\n' "$line" >&2
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"mix_plan"'*)
      from=$(printf '%s' "$line" | sed -n 's/.*"from_track_id":\([0-9]*\).*/\1/p')
      to=$(printf '%s' "$line" | sed -n 's/.*"to_track_id":\([0-9]*\).*/\1/p')
      printf '{"type":"response","id":%s,"ok":{"status":"planned","from_track_id":%s,"to_track_id":%s,"plan":{"start":160.0,"end":192.0,"swap":null,"from":"outro","in_point":0.0,"from_phrase":null,"to_phrase":null}}}\n' "$id" "$from" "$to"
      ;;
    *'"method":"play"'*)
      tid=$(printf '%s' "$line" | sed -n 's/.*"track_id":\([0-9]*\).*/\1/p')
      printf '{"type":"event","event":"playback_state","data":{"state":"playing","deck":0,"track_id":%s,"position":0.0,"duration":180.0,"preloaded_track_id":null}}\n' "$tid"
      printf '{"type":"response","id":%s,"ok":{"deck":0,"track_id":%s}}\n' "$id" "$tid"
      ;;
    *'"method":"arm"'*)
      tid=$(printf '%s' "$line" | sed -n 's/.*"track_id":\([0-9]*\).*/\1/p')
      printf '{"type":"response","id":%s,"ok":{"deck":1,"track_id":%s,"mode":"phrase_plan","mix_point":160.0,"mix_end":192.0,"in_point":0.0,"in_end":32.0,"plan":{"start":160.0,"end":192.0,"swap":null,"from":"outro","in_point":0.0,"from_phrase":null,"to_phrase":null},"warning":null}}\n' "$id" "$tid"
      ;;
    *'"method":"disarm"'*)
      printf '{"type":"response","id":%s,"ok":{"state":"playing","deck":0,"track_id":100,"position":0.0,"duration":180.0,"preloaded_track_id":null}}\n' "$id"
      ;;
    *'"method":"stop"'*)
      printf '{"type":"response","id":%s,"ok":{"state":"stopped","deck":null,"track_id":null,"position":0.0,"duration":0.0,"preloaded_track_id":null}}\n' "$id"
      exit 0
      ;;
  esac
done"#,
    );
    let mut brain = BrainProcess::spawn(root, &library, Some(&fake));
    handshake_and_snapshot(&mut brain);
    loop {
        let snapshot = read_snapshot(&mut brain);
        if snapshot.track_features.len() == 3 {
            break;
        }
    }
    queue_tracks_for_test(&mut brain, &[100, 101, 102]);

    brain.send(&Message::request(1, START_METHOD, serde_json::json!({})));
    let mut start_ok = false;
    let mut armed = false;
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 1);
                assert!(response.error.is_none(), "start error: {response:?}");
                start_ok = true;
            }
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {}
            message => {
                let snapshot = assert_snapshot_event(&message);
                if snapshot.current_track_id == Some(100)
                    && snapshot.next_track_id == Some(101)
                    && snapshot.queue == [101, 102]
                    && snapshot
                        .transition
                        .as_ref()
                        .is_some_and(|transition| transition.to_track_id == 101)
                    && !snapshot.preload_lock.active
                {
                    armed = true;
                }
            }
        }
        if start_ok && armed {
            break;
        }
    }

    brain.send(&Message::request(
        2,
        ORDER_QUEUE_METHOD,
        serde_json::json!({}),
    ));
    let mut order_ok = false;
    let mut resynced = false;
    loop {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 2);
                assert!(response.error.is_none(), "order_queue error: {response:?}");
                order_ok = true;
            }
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {}
            message => {
                let snapshot = assert_snapshot_event(&message);
                if snapshot.queue == [102, 101]
                    && snapshot.next_track_id == Some(102)
                    && snapshot
                        .transition
                        .as_ref()
                        .is_some_and(|transition| transition.to_track_id == 102)
                {
                    resynced = true;
                }
            }
        }
        if order_ok && resynced {
            break;
        }
    }

    stop_brain(&mut brain, 3);
    let (status, stderr) = brain.finish();
    assert!(status.success(), "stderr: {stderr}");
    let requests: Vec<&str> = stderr
        .lines()
        .filter_map(|line| line.strip_prefix("request "))
        .collect();
    let start_plan = requests
        .iter()
        .position(|line| {
            line.contains("\"method\":\"mix_plan\"") && line.contains("\"to_track_id\":101")
        })
        .expect("Brain must plan the initial pair");
    let disarm = requests
        .iter()
        .enumerate()
        .skip(start_plan)
        .find(|(_, line)| line.contains("\"method\":\"disarm\""))
        .map(|(index, _)| index)
        .expect("order_queue must disarm the stale next pair");
    let replacement_plan = requests
        .iter()
        .position(|line| {
            line.contains("\"method\":\"mix_plan\"") && line.contains("\"to_track_id\":102")
        })
        .expect("order_queue must plan the changed next pair");
    let replacement_arm = requests
        .iter()
        .position(|line| line.contains("\"method\":\"arm\"") && line.contains("\"track_id\":102"))
        .expect("order_queue must arm the changed next track");
    assert!(
        start_plan < disarm && disarm < replacement_plan && replacement_plan < replacement_arm,
        "Engine next pair must resync after order_queue: {stderr}"
    );
}


#[cfg(unix)]
#[test]
fn brain_forwards_master_gain_and_emits_live_telemetry_while_playing() {
    let temp = TempDir::new("brain-live-telemetry");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let fake = fake_engine(
        root,
        "engine-live-telemetry",
        r#"read handshake
printf '%s\n' '{"type":"handshake","protocol_version":1,"sender":{"name":"autodj-engine-sidecar","version":"0.1.0"}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":100,"bpm":120.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
printf '%s\n' '{"type":"event","event":"analysis_finished","data":{"track_id":101,"bpm":124.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}'
while read line; do
  printf 'request %s\n' "$line" >&2
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"library_list"'*)
      printf '{"type":"response","id":%s,"ok":{"tracks":[]}}\n' "$id"
      ;;
    *'"method":"track_features"'*)
      tid=$(printf '%s' "$line" | sed -n 's/.*"track_id":\([0-9]*\).*/\1/p')
      printf '{"type":"response","id":%s,"ok":{"track_id":%s,"title":"Track %s","bpm":120.0,"key":"8A","energy_rating":6,"energy_score":0.5,"energy_curve":[],"duration":180.0,"sound_start":0.0,"sound_end":180.0,"beat_grid":{"markers":[],"beats_per_bar":4.0},"phrases":[],"markers":[],"mix_in":0.0,"mix_points":[]}}\n' "$id" "$tid" "$tid"
      ;;
    *'"method":"mix_plan"'*)
      from=$(printf '%s' "$line" | sed -n 's/.*"from_track_id":\([0-9]*\).*/\1/p')
      to=$(printf '%s' "$line" | sed -n 's/.*"to_track_id":\([0-9]*\).*/\1/p')
      printf '{"type":"response","id":%s,"ok":{"status":"planned","from_track_id":%s,"to_track_id":%s,"plan":{"start":140.0,"end":160.0,"swap":null,"from":"outro","in_point":0.0,"from_phrase":null,"to_phrase":null}}}\n' "$id" "$from" "$to"
      ;;
    *'"method":"play"'*)
      tid=$(printf '%s' "$line" | sed -n 's/.*"track_id":\([0-9]*\).*/\1/p')
      printf '{"type":"event","event":"playback_state","data":{"state":"playing","deck":0,"track_id":%s,"position":0.0,"duration":180.0,"preloaded_track_id":null}}\n' "$tid"
      printf '%s\n' '{"type":"event","event":"master_levels","data":{"left":0.62,"right":0.48}}'
      printf '{"type":"response","id":%s,"ok":{"deck":0,"track_id":%s}}\n' "$id" "$tid"
      ;;
    *'"method":"arm"'*)
      tid=$(printf '%s' "$line" | sed -n 's/.*"track_id":\([0-9]*\).*/\1/p')
      printf '{"type":"response","id":%s,"ok":{"deck":1,"track_id":%s,"mode":"phrase_plan","mix_point":140.0,"mix_end":160.0,"in_point":0.0,"in_end":20.0,"plan":{"start":140.0,"end":160.0,"swap":null,"from":"outro","in_point":0.0,"from_phrase":null,"to_phrase":null},"warning":null}}\n' "$id" "$tid"
      printf '%s\n' '{"type":"event","event":"playback_position","data":{"deck":0,"track_id":100,"position":20.0,"duration":180.0}}'
      ;;
    *'"method":"set_master_gain"'*)
      gain=$(printf '%s' "$line" | sed -n 's/.*"gain":\([0-9.]*\).*/\1/p')
      printf '{"type":"response","id":%s,"ok":{"gain":%s}}\n' "$id" "$gain"
      ;;
    *'"method":"stop"'*)
      printf '{"type":"response","id":%s,"ok":{"state":"stopped","deck":null,"track_id":null,"position":0.0,"duration":0.0,"preloaded_track_id":null}}\n' "$id"
      exit 0
      ;;
  esac
done"#,
    );
    let mut brain = BrainProcess::spawn(root, &library, Some(&fake));
    let initial = handshake_and_snapshot(&mut brain);
    let log_dir = PathBuf::from(
        assert_snapshot_event(&initial)
            .log_directory
            .expect("initial snapshot exposes log_directory"),
    );
    let _ = read_snapshot(&mut brain);
    let _ = read_snapshot(&mut brain);
    queue_tracks_for_test(&mut brain, &[100, 101]);

    brain.send(&Message::request(1, START_METHOD, serde_json::json!({})));
    let mut start_ok = false;
    let mut playing = false;
    let mut live_events: Vec<SessionLiveEvent> = Vec::new();
    let live_started = Instant::now();
    while !(start_ok && playing) {
        match brain.read_message() {
            Message::Response(response) => {
                assert_eq!(response.id, 1);
                assert!(response.error.is_none(), "start error: {response:?}");
                start_ok = true;
            }
            Message::Event(event) if event.event == SESSION_SNAPSHOT_EVENT => {
                let snapshot: SessionSnapshot =
                    serde_json::from_value(event.data).expect("snapshot payload");
                if snapshot.playback_state == TransportState::Playing {
                    playing = true;
                }
            }
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {
                live_events.push(
                    serde_json::from_value(event.data).expect("session live payload"),
                );
            }
            Message::Event(_) => {}
            other => panic!("unexpected message while starting: {other:?}"),
        }
    }

    brain.send(&Message::request(
        2,
        SET_MASTER_GAIN_METHOD,
        serde_json::json!({"gain": 0.8}),
    ));
    let mut gain_ok = false;
    let mut adopt_snapshot = false;
    while !(gain_ok && adopt_snapshot) {
        match brain.read_message() {
            Message::Response(response) if response.id == 2 => {
                assert!(response.error.is_none(), "gain error: {response:?}");
                let applied: MasterGainResponse = serde_json::from_value(
                    response.ok.expect("master gain ok payload"),
                )
                .expect("master gain response payload");
                assert!((applied.gain - 0.8).abs() < 1e-9);
                gain_ok = true;
            }
            Message::Response(other) => panic!("unexpected response {other:?}"),
            Message::Event(event) if event.event == SESSION_SNAPSHOT_EVENT => {
                let snapshot: SessionSnapshot =
                    serde_json::from_value(event.data).expect("snapshot payload");
                if (snapshot.master_gain - 0.8).abs() < 1e-9 {
                    adopt_snapshot = true;
                }
            }
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => {
                live_events.push(
                    serde_json::from_value(event.data).expect("session live payload"),
                );
            }
            Message::Event(_) => {}
            other => panic!("unexpected message while setting gain: {other:?}"),
        }
    }

    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        let has_expected = live_events.iter().any(|live| {
            (live.position - 20.0).abs() < 1e-6
                && (live.runout_seconds - 320.0).abs() < 1e-6
                && (live.master_left - 0.62).abs() < 1e-6
                && (live.master_right - 0.48).abs() < 1e-6
        });
        if has_expected && live_events.len() >= 2 {
            break;
        }
        let message = brain.read_message();
        if let Message::Event(event) = message
            && event.event == SESSION_LIVE_EVENT
        {
            live_events.push(serde_json::from_value(event.data).expect("session live payload"));
        }
    }
    assert!(
        live_started.elapsed() < Duration::from_secs(3),
        "live telemetry should stream near 10 Hz, took {:?}",
        live_started.elapsed()
    );
    assert!(
        live_events.iter().any(|live| {
            (live.position - 20.0).abs() < 1e-6
                && (live.runout_seconds - 320.0).abs() < 1e-6
                && (live.master_left - 0.62).abs() < 1e-6
                && (live.master_right - 0.48).abs() < 1e-6
        }),
        "live telemetry should carry position, runout and master levels: {live_events:?}"
    );
    assert!(
        live_events.len() >= 2,
        "expected repeated live telemetry events: {live_events:?}"
    );

    brain.send(&Message::request(
        3,
        SET_MASTER_GAIN_METHOD,
        serde_json::json!({"gain": 1.5}),
    ));
    let rejected = loop {
        match brain.read_message() {
            Message::Response(response) if response.id == 3 => break response,
            Message::Event(_) => {}
            other => panic!("unexpected message while rejecting gain: {other:?}"),
        }
    };
    assert_eq!(
        rejected.error.expect("invalid master gain error").code,
        "invalid_request"
    );

    stop_brain(&mut brain, 4);
    let (status, stderr) = brain.finish();
    assert!(status.success(), "stderr: {stderr}");
    assert!(
        stderr.contains("\"method\":\"set_master_gain\""),
        "Brain should forward master gain to the Engine: {stderr}"
    );
    let brain_logs = read_jsonl(&log_dir.join("brain.jsonl"));
    assert!(events_named(&brain_logs, "intent").iter().any(|entry| {
        entry["data"]["method"] == "set_master_gain" && entry["data"]["params"]["gain"] == 0.8
    }));
    let engine_logs = read_jsonl(&log_dir.join("engine.jsonl"));
    let engine_events = events_named(&engine_logs, "engine_event");
    assert!(engine_events
        .iter()
        .any(|entry| entry["data"]["engine_event"] == "master_levels"));
}

#[cfg(unix)]
#[test]
fn brain_proxies_lazy_cover_art_and_keeps_errors_out_of_session_state() {
    let temp = TempDir::new("brain-track-art");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let fake = fake_engine(
        root,
        "engine-track-art",
        r#"read handshake
printf '%s\n' '{"type":"handshake","protocol_version":1,"sender":{"name":"autodj-engine-sidecar","version":"0.1.0"}}'
while read line; do
  printf 'request %s\n' "$line" >&2
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"library_list"'*)
      printf '{"type":"response","id":%s,"ok":{"tracks":[],"crates":[]}}\n' "$id"
      ;;
    *'"method":"track_art"'*)
      tid=$(printf '%s' "$line" | sed -n 's/.*"track_id":\([0-9]*\).*/\1/p')
      if [ "$tid" = "100" ]; then
        printf '{"type":"response","id":%s,"ok":{"track_id":100,"art":{"width":2,"height":2,"rgba_base64":"/wAA/wD/AP8AAP///////w=="}}}\n' "$id"
      elif [ "$tid" = "101" ]; then
        printf '{"type":"response","id":%s,"ok":{"track_id":101,"art":null}}\n' "$id"
      else
        printf '{"type":"response","id":%s,"error":{"code":"not_analysed","message":"track %s has not been analysed"}}\n' "$id" "$tid"
      fi
      ;;
    *'"method":"stop"'*)
      printf '{"type":"response","id":%s,"ok":{"state":"stopped","deck":null,"track_id":null,"position":0.0,"duration":0.0,"preloaded_track_id":null}}\n' "$id"
      exit 0
      ;;
  esac
done"#,
    );
    let mut brain = BrainProcess::spawn(root, &library, Some(&fake));
    let initial = handshake_and_snapshot(&mut brain);
    let log_dir = PathBuf::from(
        assert_snapshot_event(&initial)
            .log_directory
            .expect("initial snapshot exposes log_directory"),
    );
    let mut startup_snapshots = Vec::new();
    let startup_library = wait_for_library_snapshot(&mut brain, &mut startup_snapshots);
    assert!(startup_library.tracks.is_empty());

    let mut snapshots = Vec::new();
    let mut libraries = Vec::new();
    brain.send(&Message::request(
        1,
        GET_TRACK_ART_METHOD,
        serde_json::json!({"track_id": 100}),
    ));
    let response = wait_for_response(&mut brain, 1, &mut snapshots, &mut libraries);
    assert!(response.error.is_none(), "art response error: {response:?}");
    let art: TrackArtResponse =
        serde_json::from_value(response.ok.expect("art ok payload")).expect("typed art payload");
    assert_eq!(
        art,
        TrackArtResponse {
            track_id: 100,
            art: Some(CoverArt {
                width: 2,
                height: 2,
                rgba_base64: "/wAA/wD/AP8AAP///////w==".into(),
            }),
        }
    );
    assert!(snapshots.is_empty(), "lazy art success must not send a snapshot");

    brain.send(&Message::request(
        2,
        GET_TRACK_ART_METHOD,
        serde_json::json!({"track_id": 101}),
    ));
    let response = wait_for_response(&mut brain, 2, &mut snapshots, &mut libraries);
    assert!(response.error.is_none(), "null art response error: {response:?}");
    let empty: TrackArtResponse =
        serde_json::from_value(response.ok.expect("null art ok payload")).expect("typed art payload");
    assert_eq!(
        empty,
        TrackArtResponse {
            track_id: 101,
            art: None
        }
    );
    assert!(snapshots.is_empty());

    brain.send(&Message::request(
        3,
        GET_TRACK_ART_METHOD,
        serde_json::json!({"track_id": 404}),
    ));
    let response = wait_for_response(&mut brain, 3, &mut snapshots, &mut libraries);
    assert_eq!(
        response.error.as_ref().map(|error| error.code.as_str()),
        Some("not_analysed")
    );
    assert!(snapshots.is_empty(), "lazy art failure must not send a snapshot");

    brain.send(&Message::request(4, STOP_METHOD, serde_json::json!({})));
    let stopped = wait_for_response(&mut brain, 4, &mut snapshots, &mut libraries);
    assert!(stopped.error.is_none(), "stop error: {stopped:?}");
    assert!(
        snapshots.is_empty(),
        "lazy art failure must not surface a session diagnostic snapshot: {snapshots:?}"
    );
    let (status, stderr) = brain.finish();
    assert!(status.success(), "stderr: {stderr}");
    assert!(
        stderr.contains("\"method\":\"track_art\"") && stderr.contains("\"track_id\":100"),
        "Brain should forward get_track_art to Engine track_art: {stderr}"
    );
    let brain_logs = read_jsonl(&log_dir.join("brain.jsonl"));
    assert!(events_named(&brain_logs, "intent").iter().any(|entry| {
        entry["data"]["method"] == "get_track_art"
            && entry["data"]["params"]["track_id"] == 100
    }));
    assert!(events_named(&brain_logs, "error").iter().any(|entry| {
        entry["data"]["code"] == "not_analysed"
            && entry["data"]["message"]
                .as_str()
                .is_some_and(|message| message.contains("404"))
    }));
    let engine_logs = read_jsonl(&log_dir.join("engine.jsonl"));
    assert!(events_named(&engine_logs, "engine_request").iter().any(|entry| {
        entry["data"]["method"] == "track_art" && entry["data"]["params"]["track_id"] == 100
    }));
}


#[cfg(unix)]
#[test]
fn brain_proxies_get_track_waveform_and_surfaces_lazy_errors_without_snapshots() {
    let temp = TempDir::new("brain-waveform");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let fake = fake_engine(
        root,
        "engine-waveform",
        r#"read handshake
printf '%s\n' '{"type":"handshake","protocol_version":1,"sender":{"name":"autodj-engine-sidecar","version":"0.1.0"}}'
while read line; do
  printf 'request %s\n' "$line" >&2
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"track_waveform"'*)
      tid=$(printf '%s' "$line" | sed -n 's/.*"track_id":\([0-9]*\).*/\1/p')
      case "$tid" in
        100)
          printf '{"type":"response","id":%s,"ok":{"track_id":100,"slices":[[200,160,120,200,150,110,80,150],[201,162,118,202,148,108,78,149]]}}\n' "$id"
          ;;
        101)
          printf '{"type":"response","id":%s,"error":{"code":"waveform_unavailable","message":"waveform summary for track 101 is unavailable"}}\n' "$id"
          ;;
        *)
          printf '{"type":"response","id":%s,"error":{"code":"not_analysed","message":"track %s has not been analysed"}}\n' "$id" "$tid"
          ;;
      esac
      ;;
    *'"method":"library_list"'*)
      printf '{"type":"response","id":%s,"ok":{"tracks":[],"crates":[]}}\n' "$id"
      ;;
    *'"method":"stop"'*)
      printf '{"type":"response","id":%s,"ok":{"state":"stopped","deck":null,"track_id":null,"position":0.0,"duration":0.0,"preloaded_track_id":null}}\n' "$id"
      exit 0
      ;;
  esac
done"#,
    );
    let mut brain = BrainProcess::spawn(root, &library, Some(&fake));
    let initial = handshake_and_snapshot(&mut brain);
    let log_dir = PathBuf::from(
        assert_snapshot_event(&initial)
            .log_directory
            .expect("initial snapshot exposes log_directory"),
    );
    let mut snapshots = Vec::new();
    let mut libraries = Vec::new();
    let initial_library = wait_for_library_snapshot(&mut brain, &mut snapshots);
    assert!(initial_library.tracks.is_empty());
    snapshots.clear();

    brain.send(&Message::request(
        1,
        GET_TRACK_WAVEFORM_METHOD,
        serde_json::json!({"track_id": 100}),
    ));
    let response = wait_for_response(&mut brain, 1, &mut snapshots, &mut libraries);
    assert!(response.error.is_none(), "waveform error: {response:?}");
    let waveform: TrackWaveformResponse =
        serde_json::from_value(response.ok.expect("waveform ok payload")).expect("waveform payload");
    assert_eq!(waveform.track_id, 100);
    assert_eq!(
        waveform.slices,
        vec![
            [200, 160, 120, 200, 150, 110, 80, 150],
            [201, 162, 118, 202, 148, 108, 78, 149],
        ]
    );

    brain.send(&Message::request(
        2,
        GET_TRACK_WAVEFORM_METHOD,
        serde_json::json!({"track_id": 101}),
    ));
    let response = wait_for_response(&mut brain, 2, &mut snapshots, &mut libraries);
    let error = response.error.expect("lazy waveform engine error");
    assert_eq!(error.code, "waveform_unavailable");
    assert_eq!(
        error.message, "waveform summary for track 101 is unavailable",
        "lazy error replies verbatim"
    );

    brain.send(&Message::request(
        3,
        GET_TRACK_WAVEFORM_METHOD,
        serde_json::json!({"track_id": 102}),
    ));
    let response = wait_for_response(&mut brain, 3, &mut snapshots, &mut libraries);
    assert_eq!(
        response.error.expect("not analysed error").code,
        "not_analysed"
    );

    brain.send(&Message::request(
        4,
        GET_TRACK_WAVEFORM_METHOD,
        serde_json::json!({"track_id": "bad"}),
    ));
    let response = wait_for_response(&mut brain, 4, &mut snapshots, &mut libraries);
    assert_eq!(
        response.error.expect("invalid params error").code,
        "invalid_request"
    );
    assert!(
        snapshots.is_empty() && libraries.is_empty(),
        "lazy waveform reads must not emit snapshots: {snapshots:?} {libraries:?}"
    );

    brain.send(&Message::request(5, STOP_METHOD, serde_json::json!({})));
    let response = wait_for_response(&mut brain, 5, &mut snapshots, &mut libraries);
    assert!(response.error.is_none(), "stop error: {response:?}");
    let stopped = read_snapshot(&mut brain);
    assert!(
        stopped.warnings.is_empty() && stopped.errors.is_empty(),
        "lazy waveform failures must not become session diagnostics: {stopped:?}"
    );
    let (status, stderr) = brain.finish();
    assert!(status.success(), "stderr: {stderr}");
    assert!(
        stderr.contains("\"method\":\"track_waveform\"")
            && stderr.contains("\"track_id\":100")
            && stderr.contains("\"track_id\":101"),
        "Brain should forward lazy waveform reads to the Engine: {stderr}"
    );
    let brain_logs = read_jsonl(&log_dir.join("brain.jsonl"));
    assert!(events_named(&brain_logs, "error").iter().any(|entry| {
        entry["data"]["code"] == "waveform_unavailable"
            && entry["data"]["message"]
                .as_str()
                .is_some_and(|message| message.contains("101"))
    }));
}
