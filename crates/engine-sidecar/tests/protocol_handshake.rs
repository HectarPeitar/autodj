use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

use autodj_protocol::{Handshake, Message, PROTOCOL_VERSION, Sender};

const ENGINE_SENDER: &str = "autodj-engine-sidecar";

struct EngineProcess {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    stderr: ChildStderr,
    library: PathBuf,
}

struct EngineOutput {
    status: ExitStatus,
    stdout: String,
    stderr: String,
}

impl EngineProcess {
    fn spawn() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let library = std::env::temp_dir().join(format!(
            "autodj-handshake-{}-{}.sqlite",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        remove_library_files(&library);
        let mut child = Command::new(env!("CARGO_BIN_EXE_autodj-engine-sidecar"))
            .env("AUTODJ_LIBRARY_PATH", &library)
            .env_remove("OPENDJ_CONFIG")
            .env_remove("OPENDJ_MUSIC")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn engine sidecar");
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = BufReader::new(child.stdout.take().expect("piped stdout"));
        let stderr = child.stderr.take().expect("piped stderr");
        Self {
            child,
            stdin,
            stdout,
            stderr,
            library,
        }
    }

    fn send(&mut self, message: &Message) {
        self.write_raw(&message.to_json_line());
    }

    fn write_raw(&mut self, line: &str) {
        self.stdin.write_all(line.as_bytes()).expect("write stdin");
        self.stdin.flush().expect("flush stdin");
    }

    fn receive(&mut self) -> Message {
        let mut line = String::new();
        let read = self.stdout.read_line(&mut line).expect("read stdout");
        assert!(read > 0, "engine closed stdout before sending a message");
        Message::from_json_line(&line).unwrap_or_else(|error| {
            panic!("engine stdout line is not protocol JSON: {line:?}: {error}")
        })
    }

    fn read_engine_handshake(&mut self) -> Handshake {
        match self.receive() {
            Message::Handshake(handshake) => {
                assert_eq!(handshake.protocol_version, PROTOCOL_VERSION);
                assert_eq!(handshake.sender.name, ENGINE_SENDER);
                assert_eq!(handshake.sender.version, env!("CARGO_PKG_VERSION"));
                handshake
            }
            other => panic!("expected engine handshake, got {other:?}"),
        }
    }

    fn finish(mut self) -> EngineOutput {
        drop(self.stdin);
        let status = self.child.wait().expect("wait for engine");
        let mut stdout = String::new();
        self.stdout
            .read_to_string(&mut stdout)
            .expect("read remaining stdout");
        let mut stderr = String::new();
        self.stderr
            .read_to_string(&mut stderr)
            .expect("read stderr");
        remove_library_files(&self.library);
        EngineOutput {
            status,
            stdout,
            stderr,
        }
    }
}

fn remove_library_files(library: &Path) {
    let _ = std::fs::remove_file(library);
    for suffix in ["-wal", "-shm"] {
        let mut sidecar = library.as_os_str().to_owned();
        sidecar.push(suffix);
        let _ = std::fs::remove_file(PathBuf::from(sidecar));
    }
}

fn complete_handshake(engine: &mut EngineProcess) {
    engine.read_engine_handshake();
    engine.send(&Message::handshake("test-client", "0.1.0"));
}

#[test]
fn engine_completes_handshake_and_exits_cleanly_on_eof() {
    let mut engine = EngineProcess::spawn();
    complete_handshake(&mut engine);
    let output = engine.finish();

    assert!(output.status.success(), "stderr: {}", output.stderr);
    assert!(
        output.stdout.is_empty(),
        "stdout must carry protocol lines only: {:?}",
        output.stdout
    );
    assert!(
        output.stderr.contains("handshake"),
        "stderr: {}",
        output.stderr
    );
}

#[test]
fn engine_refuses_mismatched_protocol_version() {
    let mut engine = EngineProcess::spawn();
    engine.read_engine_handshake();
    engine.send(&Message::Handshake(Handshake {
        protocol_version: PROTOCOL_VERSION + 1,
        sender: Sender {
            name: "test-client".into(),
            version: "0.1.0".into(),
        },
    }));
    let output = engine.finish();

    assert!(
        !output.status.success(),
        "engine must exit non-zero on protocol mismatch"
    );
    assert!(
        output.stdout.is_empty(),
        "stdout must carry protocol lines only: {:?}",
        output.stdout
    );
    assert!(
        output.stderr.contains("protocol version mismatch"),
        "stderr: {}",
        output.stderr
    );
    assert!(
        output.stderr.contains("test-client 0.1.0"),
        "stderr: {}",
        output.stderr
    );
    assert!(
        output.stderr.contains(&(PROTOCOL_VERSION + 1).to_string()),
        "stderr: {}",
        output.stderr
    );
}

#[test]
fn engine_treats_malformed_line_as_fatal_and_logs_it() {
    let mut engine = EngineProcess::spawn();
    complete_handshake(&mut engine);
    engine.write_raw("{not json\n");
    let output = engine.finish();

    assert!(!output.status.success());
    assert!(
        output.stdout.is_empty(),
        "stdout must carry protocol lines only: {:?}",
        output.stdout
    );
    assert!(
        output.stderr.contains("{not json"),
        "stderr must log the offending line: {}",
        output.stderr
    );
    assert!(
        output.stderr.contains("malformed"),
        "stderr: {}",
        output.stderr
    );
}

#[test]
fn engine_treats_request_before_handshake_as_fatal() {
    let mut engine = EngineProcess::spawn();
    engine.read_engine_handshake();
    engine.send(&Message::request(1, "example", Default::default()));
    let output = engine.finish();

    assert!(!output.status.success());
    assert!(
        output.stdout.is_empty(),
        "stdout must carry protocol lines only: {:?}",
        output.stdout
    );
    assert!(
        output
            .stderr
            .contains("unexpected message before handshake"),
        "stderr: {}",
        output.stderr
    );
    assert!(
        output.stderr.contains("example"),
        "stderr must log the offending line: {}",
        output.stderr
    );
}

#[test]
fn engine_treats_second_handshake_as_unexpected_after_handshake() {
    let mut engine = EngineProcess::spawn();
    complete_handshake(&mut engine);
    engine.send(&Message::handshake("test-client", "0.1.0"));
    let output = engine.finish();

    assert!(!output.status.success());
    assert!(
        output.stdout.is_empty(),
        "stdout must carry protocol lines only: {:?}",
        output.stdout
    );
    assert!(
        output.stderr.contains("unexpected message"),
        "stderr: {}",
        output.stderr
    );
}

#[test]
fn unknown_request_method_gets_error_response_with_same_id() {
    let mut engine = EngineProcess::spawn();
    complete_handshake(&mut engine);
    engine.send(&Message::request(42, "missing_method", Default::default()));

    match engine.receive() {
        Message::Response(response) => {
            assert_eq!(response.id, 42);
            assert!(response.ok.is_none());
            let error = response.error.expect("error body");
            assert_eq!(error.code, "unknown_method");
            assert!(error.message.contains("missing_method"));
        }
        other => panic!("expected error response, got {other:?}"),
    }

    let output = engine.finish();
    assert!(output.status.success(), "stderr: {}", output.stderr);
    assert!(
        output.stdout.is_empty(),
        "stdout must carry protocol lines only: {:?}",
        output.stdout
    );
}
