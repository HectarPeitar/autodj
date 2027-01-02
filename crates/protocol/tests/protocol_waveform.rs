mod common;
use common::fixture_lines;

use autodj_protocol::{
    GET_TRACK_WAVEFORM_METHOD, Message, TRACK_WAVEFORM_METHOD, TrackWaveformRequest,
    TrackWaveformResponse,
};

#[test]
fn waveform_methods_use_the_contract_names() {
    assert_eq!(TRACK_WAVEFORM_METHOD, "track_waveform");
    assert_eq!(GET_TRACK_WAVEFORM_METHOD, "get_track_waveform");
}

#[test]
fn waveform_fixtures_decode_engine_and_ui_requests_and_responses() {
    let lines = fixture_lines("waveform.jsonl");
    assert_eq!(lines.len(), 6);
    let messages: Vec<Message> = lines
        .iter()
        .map(|line| Message::from_json_line(line).expect("valid waveform fixture line"))
        .collect();

    let Message::Request(engine_request) = &messages[0] else {
        panic!("expected engine request");
    };
    assert_eq!(engine_request.id, 50);
    assert_eq!(engine_request.method, TRACK_WAVEFORM_METHOD);
    assert_eq!(
        serde_json::from_value::<TrackWaveformRequest>(engine_request.params.clone())
            .expect("engine waveform params"),
        TrackWaveformRequest {
            track_id: 1_000_000
        }
    );

    let expected = TrackWaveformResponse {
        track_id: 1_000_000,
        slices: vec![
            [200, 160, 120, 200, 150, 110, 80, 150],
            [201, 162, 118, 202, 148, 108, 78, 149],
        ],
    };
    let Message::Response(engine_response) = &messages[1] else {
        panic!("expected engine response");
    };
    assert_eq!(engine_response.id, 50);
    assert_eq!(
        serde_json::from_value::<TrackWaveformResponse>(
            engine_response.ok.clone().expect("engine response payload")
        )
        .expect("engine waveform response"),
        expected
    );

    let Message::Response(error) = &messages[3] else {
        panic!("expected error response");
    };
    assert_eq!(error.id, 51);
    assert_eq!(
        error.error.as_ref().map(|error| error.code.as_str()),
        Some("not_analysed")
    );

    let Message::Request(ui_request) = &messages[4] else {
        panic!("expected UI request");
    };
    assert_eq!(ui_request.id, 52);
    assert_eq!(ui_request.method, GET_TRACK_WAVEFORM_METHOD);
    assert_eq!(
        serde_json::from_value::<TrackWaveformRequest>(ui_request.params.clone())
            .expect("UI waveform params"),
        TrackWaveformRequest {
            track_id: 1_000_000
        }
    );
    let Message::Response(ui_response) = &messages[5] else {
        panic!("expected UI response");
    };
    assert_eq!(ui_response.id, 52);
    assert_eq!(
        serde_json::from_value::<TrackWaveformResponse>(
            ui_response.ok.clone().expect("UI response payload")
        )
        .expect("UI waveform response"),
        expected
    );
}

#[test]
fn waveform_response_encodes_slices_as_eight_byte_arrays() {
    let response = TrackWaveformResponse {
        track_id: 7,
        slices: vec![[1, 2, 3, 4, 5, 6, 7, 8]],
    };
    let value = serde_json::to_value(&response).expect("encode waveform response");
    assert_eq!(
        value,
        serde_json::json!({"track_id": 7, "slices": [[1, 2, 3, 4, 5, 6, 7, 8]]})
    );
    assert_eq!(
        serde_json::from_value::<TrackWaveformResponse>(value).expect("decode waveform response"),
        response
    );
}
