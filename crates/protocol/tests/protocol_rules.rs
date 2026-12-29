use autodj_protocol::{Handshake, Message, PROTOCOL_VERSION, Sender};

#[test]
fn malformed_json_line_is_rejected() {
    let error = Message::from_json_line("{not json").expect_err("malformed line must fail");
    assert!(error.to_string().contains("invalid JSON message"));
}

#[test]
fn response_ok_with_null_payload_round_trips() {
    let message = Message::response_ok(1, serde_json::Value::Null);
    let reparsed = Message::from_json_line(&message.to_json_line()).expect("null payload is valid");
    assert_eq!(reparsed, message);
}

#[test]
fn response_with_both_ok_and_error_is_rejected() {
    let line = r#"{"type":"response","id":1,"ok":{},"error":{"code":"x","message":"y"}}"#;
    let error = Message::from_json_line(line).expect_err("ambiguous response must fail");
    assert!(error.to_string().contains("both ok and error"));
}

#[test]
fn response_with_neither_ok_nor_error_is_rejected() {
    let line = r#"{"type":"response","id":1}"#;
    let error = Message::from_json_line(line).expect_err("empty response must fail");
    assert!(error.to_string().contains("neither ok nor error"));
}

#[test]
fn compatible_handshake_is_accepted() {
    let handshake = Handshake {
        protocol_version: PROTOCOL_VERSION,
        sender: Sender {
            name: "autodj-brain".into(),
            version: "0.1.0".into(),
        },
    };
    assert_eq!(handshake.check_compatible(), Ok(()));
}

#[test]
fn mismatched_handshake_reports_both_versions() {
    let handshake = Handshake {
        protocol_version: PROTOCOL_VERSION + 1,
        sender: Sender {
            name: "autodj-brain".into(),
            version: "9.9.9".into(),
        },
    };
    let error = handshake
        .check_compatible()
        .expect_err("mismatched protocol version must fail");
    assert!(error.contains("protocol version mismatch"));
    assert!(error.contains("autodj-brain 9.9.9"));
    assert!(error.contains(&(PROTOCOL_VERSION + 1).to_string()));
    assert!(error.contains(&PROTOCOL_VERSION.to_string()));
}
