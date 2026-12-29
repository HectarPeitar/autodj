use std::time::Duration;

use autodj_protocol::{Handshake, Message, PROTOCOL_VERSION, Sender};

mod common;
use common::{ENGINE_SENDER, EngineProcess, TempDir};

fn read_engine_handshake(engine: &mut EngineProcess) -> Handshake {
    let handshake = engine.read_handshake();
    assert_eq!(handshake.protocol_version, PROTOCOL_VERSION);
    assert_eq!(handshake.sender.name, ENGINE_SENDER);
    assert_eq!(handshake.sender.version, env!("CARGO_PKG_VERSION"));
    handshake
}

fn complete_handshake(engine: &mut EngineProcess) {
    read_engine_handshake(engine);
    engine.send(&Message::handshake("test-client", "0.1.0"));
}

#[test]
fn engine_completes_handshake_and_exits_cleanly_on_eof() {
    let temp = TempDir::new("handshake-eof");
    let mut engine = EngineProcess::spawn_raw(temp.path());
    complete_handshake(&mut engine);
    let output = engine.finish_clean();

    assert!(output.status.success(), "stderr: {}", output.stderr);
    assert!(
        output.stderr.contains("handshake"),
        "stderr: {}",
        output.stderr
    );
}

#[test]
fn engine_refuses_mismatched_protocol_version() {
    let temp = TempDir::new("handshake-mismatch");
    let mut engine = EngineProcess::spawn_raw(temp.path());
    read_engine_handshake(&mut engine);
    engine.send(&Message::Handshake(Handshake {
        protocol_version: PROTOCOL_VERSION + 1,
        sender: Sender {
            name: "test-client".into(),
            version: "0.1.0".into(),
        },
    }));
    let output = engine.finish_clean();

    assert!(
        !output.status.success(),
        "engine must exit non-zero on protocol mismatch"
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
    let temp = TempDir::new("handshake-malformed");
    let mut engine = EngineProcess::spawn_raw(temp.path());
    complete_handshake(&mut engine);
    engine.write_raw("{not json\n");
    let output = engine.finish_clean();

    assert!(!output.status.success());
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
    let temp = TempDir::new("handshake-request-before");
    let mut engine = EngineProcess::spawn_raw(temp.path());
    read_engine_handshake(&mut engine);
    engine.send(&Message::request(1, "example", Default::default()));
    let output = engine.finish_clean();

    assert!(!output.status.success());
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
    let temp = TempDir::new("handshake-second");
    let mut engine = EngineProcess::spawn_raw(temp.path());
    complete_handshake(&mut engine);
    engine.send(&Message::handshake("test-client", "0.1.0"));
    let output = engine.finish_clean();

    assert!(!output.status.success());
    assert!(
        output.stderr.contains("unexpected message"),
        "stderr: {}",
        output.stderr
    );
}

#[test]
fn unknown_request_method_gets_error_response_with_same_id() {
    let temp = TempDir::new("handshake-unknown");
    let mut engine = EngineProcess::spawn_raw(temp.path());
    complete_handshake(&mut engine);
    engine.send(&Message::request(42, "missing_method", Default::default()));

    match engine.receive_timeout(Duration::from_secs(5)) {
        Message::Response(response) => {
            assert_eq!(response.id, 42);
            assert!(response.ok.is_none());
            let error = response.error.expect("error body");
            assert_eq!(error.code, "unknown_method");
            assert!(error.message.contains("missing_method"));
        }
        other => panic!("expected error response, got {other:?}"),
    }

    let output = engine.finish_clean();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}
