mod common;
use common::fixture_lines;

use autodj_protocol::{
    CoverArt, GET_TRACK_ART_METHOD, Message, TRACK_ART_METHOD, TrackArtRequest, TrackArtResponse,
};

const SAMPLE_RGBA_BASE64: &str = "/wAA/wD/AP8AAP///////w==";

#[test]
fn art_fixture_lines_round_trip_through_json_lines() {
    let lines = fixture_lines("art.jsonl");
    assert_eq!(lines.len(), 8);
    for line in &lines {
        let expected: serde_json::Value =
            serde_json::from_str(line).expect("fixture line is valid JSON");
        let message = Message::from_json_line(line).expect("fixture line is protocol JSON");
        let encoded: serde_json::Value =
            serde_json::from_str(&message.to_json_line()).expect("encoded fixture JSON");
        assert_eq!(encoded, expected, "round-trip mismatch for {line}");
    }
}

#[test]
fn art_fixtures_decode_engine_and_ui_requests_and_responses() {
    let lines = fixture_lines("art.jsonl");
    let messages: Vec<Message> = lines
        .iter()
        .map(|line| Message::from_json_line(line).expect("valid fixture message"))
        .collect();

    let Message::Request(engine_request) = &messages[0] else {
        panic!("expected engine track_art request");
    };
    assert_eq!(engine_request.method, TRACK_ART_METHOD);
    let params: TrackArtRequest =
        serde_json::from_value(engine_request.params.clone()).expect("track_art params");
    assert_eq!(params.track_id, 1_000_000);

    let Message::Response(engine_ok) = &messages[1] else {
        panic!("expected engine track_art response");
    };
    let response: TrackArtResponse =
        serde_json::from_value(engine_ok.ok.clone().expect("engine art response payload"))
            .expect("track_art response payload");
    assert_eq!(
        response,
        TrackArtResponse {
            track_id: 1_000_000,
            art: Some(CoverArt {
                width: 2,
                height: 2,
                rgba_base64: SAMPLE_RGBA_BASE64.into(),
            }),
        }
    );

    let Message::Response(empty) = &messages[2] else {
        panic!("expected engine null-art response");
    };
    let response: TrackArtResponse =
        serde_json::from_value(empty.ok.clone().expect("null art payload"))
            .expect("track_art response payload");
    assert_eq!(
        response,
        TrackArtResponse {
            track_id: 1_000_001,
            art: None,
        }
    );
    assert_eq!(
        serde_json::to_value(&response).expect("encode null art"),
        serde_json::json!({"track_id": 1_000_001, "art": null})
    );

    let Message::Response(engine_error) = &messages[3] else {
        panic!("expected engine error response");
    };
    let error = engine_error.error.as_ref().expect("engine error payload");
    assert_eq!(error.code, "not_analysed");

    let Message::Request(ui_request) = &messages[4] else {
        panic!("expected UI get_track_art request");
    };
    assert_eq!(ui_request.method, GET_TRACK_ART_METHOD);
    let params: TrackArtRequest =
        serde_json::from_value(ui_request.params.clone()).expect("get_track_art params");
    assert_eq!(params.track_id, 1_000_000);

    let Message::Response(ui_ok) = &messages[5] else {
        panic!("expected UI track art response");
    };
    let response: TrackArtResponse =
        serde_json::from_value(ui_ok.ok.clone().expect("UI art response payload"))
            .expect("track_art response payload");
    assert_eq!(response.art.as_ref().map(|art| art.width), Some(2));

    let Message::Response(ui_error) = &messages[7] else {
        panic!("expected UI error response");
    };
    assert_eq!(
        ui_error.error.as_ref().map(|error| error.code.as_str()),
        Some("track_not_found")
    );
}
