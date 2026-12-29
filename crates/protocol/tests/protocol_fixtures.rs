use std::fs;
use std::path::PathBuf;

use autodj_protocol::Message;
use serde_json::Value;

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/protocol")
        .join(name)
}

fn fixture_lines(name: &str) -> Vec<String> {
    fs::read_to_string(fixture_path(name))
        .unwrap_or_else(|error| panic!("read fixture {name}: {error}"))
        .lines()
        .map(str::to_owned)
        .collect()
}

#[test]
fn sample_messages_round_trip_through_json_lines() {
    for name in [
        "handshake.jsonl",
        "request.jsonl",
        "response_ok.jsonl",
        "response_error.jsonl",
        "event.jsonl",
    ] {
        let lines = fixture_lines(name);
        assert!(!lines.is_empty(), "fixture {name} has no messages");
        for line in lines {
            let expected: Value = serde_json::from_str(&line).expect("fixture is valid JSON");
            let message = Message::from_json_line(&line)
                .unwrap_or_else(|error| panic!("parse fixture {name} line {line:?}: {error}"));
            let encoded = message.to_json_line();
            assert!(encoded.ends_with('\n'), "encoded line has trailing newline");
            assert_eq!(encoded.matches('\n').count(), 1, "encoded line is one line");
            let actual: Value =
                serde_json::from_str(&encoded).unwrap_or_else(|error| panic!("encode: {error}"));
            assert_eq!(actual, expected, "fixture {name} round-trip mismatch");
            assert_eq!(
                message,
                Message::from_json_line(&encoded).expect("re-parse encoded line"),
                "fixture {name} semantic round-trip mismatch"
            );
        }
    }
}

#[test]
fn fixtures_cover_every_message_role() {
    let handshakes = fixture_lines("handshake.jsonl");
    assert!(handshakes.iter().all(|line| matches!(
        Message::from_json_line(line).unwrap(),
        Message::Handshake(_)
    )));

    let requests = fixture_lines("request.jsonl");
    assert!(
        requests
            .iter()
            .all(|line| matches!(Message::from_json_line(line).unwrap(), Message::Request(_)))
    );

    let ok = fixture_lines("response_ok.jsonl");
    assert!(
        ok.iter()
            .all(|line| match Message::from_json_line(line).unwrap() {
                Message::Response(response) => response.ok.is_some() && response.error.is_none(),
                _ => false,
            })
    );

    let error = fixture_lines("response_error.jsonl");
    assert!(
        error
            .iter()
            .all(|line| match Message::from_json_line(line).unwrap() {
                Message::Response(response) => {
                    response.ok.is_none()
                        && response
                            .error
                            .as_ref()
                            .is_some_and(|err| !err.code.is_empty() && !err.message.is_empty())
                }
                _ => false,
            })
    );

    let events = fixture_lines("event.jsonl");
    assert!(
        events
            .iter()
            .all(|line| matches!(Message::from_json_line(line).unwrap(), Message::Event(_)))
    );
}
