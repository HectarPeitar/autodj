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

use autodj_protocol::{Handshake, Message, PROTOCOL_VERSION, SESSION_SNAPSHOT_EVENT, STOP_METHOD};

use common::{TempDir, driver_command};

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
            .expect("run `blood build` for the Brain (Blood 0.0.27 must be installed)");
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
        stdout.contains("\"order_mode\":\"smooth_flow\""),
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
        "set_order_mode smooth_flow\nstart\nstop\n",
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
        stdout.contains("Response set_order_mode error not_implemented"),
        "stdout: {stdout}"
    );
    assert!(
        stdout.contains("Response start error not_implemented"),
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
read line
id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
printf '%s\n' '{"type":"event","event":"audio_error","data":{"message":"interleaved"}}'
printf '{"type":"response","id":%s,"ok":{}}\n' "$id""#,
    );
    let mut brain = BrainProcess::spawn(root, &library, Some(&fake));
    handshake_and_snapshot(&mut brain);
    brain.send(&Message::request(42, STOP_METHOD, serde_json::json!({})));
    let response = brain.read_message();
    match response {
        Message::Response(response) => {
            assert_eq!(response.id, 42);
            assert!(response.error.is_none());
        }
        other => panic!("expected matching response, got {other:?}"),
    }
    let (status, stderr) = brain.finish();
    assert!(status.success(), "stderr: {stderr}");
}
