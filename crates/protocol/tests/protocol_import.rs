use std::fs;
use std::path::PathBuf;

use autodj_protocol::{IMPORT_METHOD, ImportRequest, ImportResponse, ImportedTrack, Message};

fn fixture_lines(name: &str) -> Vec<String> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/protocol")
        .join(name);
    fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("read fixture {name}: {error}"))
        .lines()
        .map(str::to_owned)
        .collect()
}

#[test]
fn import_request_fixture_matches_typed_params() {
    let line = fixture_lines("request.jsonl")
        .into_iter()
        .find(|line| {
            matches!(
                Message::from_json_line(line).unwrap(),
                Message::Request(request) if request.method == IMPORT_METHOD
            )
        })
        .expect("request.jsonl has an import request");
    let Message::Request(request) = Message::from_json_line(&line).unwrap() else {
        unreachable!("filtered to requests")
    };
    let params: ImportRequest = serde_json::from_value(request.params).expect("import params");
    assert_eq!(
        params.paths,
        ["/music/set", "/music/list.m3u8", "/music/a.wav"]
    );
}

#[test]
fn imported_track_reference_is_only_a_track_id() {
    let payload = ImportResponse {
        tracks: vec![ImportedTrack {
            track_id: 1_000_000,
        }],
        errors: Vec::new(),
    };
    assert_eq!(
        serde_json::to_value(payload).expect("serialize import response"),
        serde_json::json!({"tracks":[{"track_id":1000000}],"errors":[]})
    );
}

#[test]
fn import_response_fixtures_match_typed_payloads() {
    let payloads: Vec<ImportResponse> = fixture_lines("response_ok.jsonl")
        .into_iter()
        .filter_map(|line| match Message::from_json_line(&line).unwrap() {
            Message::Response(response) => response.ok,
            _ => None,
        })
        .filter(|ok| ok.get("tracks").is_some())
        .map(|ok| serde_json::from_value(ok).expect("import response payload"))
        .collect();

    assert_eq!(payloads.len(), 2);
    assert_eq!(payloads[0].tracks.len(), 2);
    assert_eq!(payloads[0].tracks[0].track_id, 1_000_000);
    assert!(payloads[0].errors.is_empty());

    assert_eq!(payloads[1].tracks.len(), 1);
    assert_eq!(payloads[1].errors.len(), 1);
    assert_eq!(payloads[1].errors[0].path, "/music/missing.wav");
    assert_eq!(payloads[1].errors[0].code, "not_found");
    assert!(!payloads[1].errors[0].message.is_empty());
}
