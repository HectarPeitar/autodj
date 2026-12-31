mod common;
use common::fixture_lines;

use autodj_protocol::{
    AnalysisStatus, LIBRARY_LIST_METHOD, LIBRARY_SNAPSHOT_EVENT, LibraryListResponse,
    LibrarySnapshot, LibraryTrack, Message, REANALYSE_METHOD, ReanalyseRequest,
};

#[test]
fn library_fixture_lines_match_typed_messages() {
    let lines = fixture_lines("library.jsonl");
    assert_eq!(lines.len(), 4);
    let messages: Vec<Message> = lines
        .iter()
        .map(|line| Message::from_json_line(line).expect("parse library fixture"))
        .collect();

    let Message::Request(request) = &messages[0] else {
        panic!("expected library_list request");
    };
    assert_eq!(request.method, LIBRARY_LIST_METHOD);
    assert_eq!(request.params, serde_json::json!({}));

    let Message::Response(response) = &messages[1] else {
        panic!("expected library_list response");
    };
    let payload: LibraryListResponse =
        serde_json::from_value(response.ok.clone().expect("ok payload")).expect("library list");
    assert_eq!(payload.tracks.len(), 4);
    assert_eq!(payload.tracks[0].title, "Title 1000000");
    assert_eq!(payload.tracks[0].analysis_status, AnalysisStatus::Analysed);
    assert_eq!(
        payload.tracks[1].analysis_status,
        AnalysisStatus::Failed {
            message: "could not decode audio".into()
        }
    );
    assert_eq!(
        payload.tracks[2].analysis_status,
        AnalysisStatus::Analysing { progress: 0.75 }
    );
    assert_eq!(
        payload.tracks[3].analysis_status,
        AnalysisStatus::Unanalysed
    );

    let Message::Request(request) = &messages[2] else {
        panic!("expected reanalyse request");
    };
    assert_eq!(request.method, REANALYSE_METHOD);
    let params: ReanalyseRequest =
        serde_json::from_value(request.params.clone()).expect("reanalyse params");
    assert_eq!(params.track_ids, [1_000_002]);
}

#[test]
fn library_snapshot_event_round_trips_through_ui_fixture() {
    let event = fixture_lines("ui_brain.jsonl")
        .into_iter()
        .find_map(
            |line| match Message::from_json_line(&line).expect("parse") {
                Message::Event(event) if event.event == LIBRARY_SNAPSHOT_EVENT => Some(event),
                _ => None,
            },
        )
        .expect("library_snapshot fixture event");
    let snapshot: LibrarySnapshot =
        serde_json::from_value(event.data).expect("decode library snapshot");
    assert_eq!(snapshot.tracks.len(), 5);
    assert_eq!(snapshot.tracks[0].track_id, 1_000_000);
    assert_eq!(snapshot.tracks[0].album.as_deref(), Some("album-a"));
    assert_eq!(
        snapshot.tracks[4].analysis_status,
        AnalysisStatus::Unanalysed
    );
}

#[test]
fn library_track_title_fallback_and_status_kinds_are_serialized_stably() {
    let track = LibraryTrack {
        track_id: 1_000_009,
        title: "file-stem".into(),
        artist: None,
        album: None,
        duration: 0.0,
        bpm: 0.0,
        key: String::new(),
        energy_rating: None,
        analysis_status: AnalysisStatus::Analysing { progress: 0.5 },
    };
    let value = serde_json::to_value(&track).expect("encode track");
    assert_eq!(value["title"], "file-stem");
    assert_eq!(
        value["analysis_status"],
        serde_json::json!({"status": "analysing", "progress": 0.5})
    );
}
