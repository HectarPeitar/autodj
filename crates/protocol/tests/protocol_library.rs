mod common;
use common::fixture_lines;

use autodj_protocol::{
    ADD_TO_CRATE_METHOD, AnalysisStatus, CREATE_CRATE_METHOD, Crate, CrateTracksRequest,
    CreateCrateRequest, DELETE_CRATE_METHOD, DeleteCrateRequest, LIBRARY_LIST_METHOD,
    LIBRARY_SNAPSHOT_EVENT, LibraryListResponse, LibrarySnapshot, LibraryTrack, Message,
    REANALYSE_METHOD, REMOVE_FROM_CRATE_METHOD, RENAME_CRATE_METHOD, ReanalyseRequest,
    RenameCrateRequest,
};

#[test]
fn library_fixture_lines_match_typed_messages() {
    let lines = fixture_lines("library.jsonl");
    assert_eq!(lines.len(), 14);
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
    assert_eq!(
        payload.crates,
        [
            Crate {
                crate_id: 7,
                name: "Warm-up".into(),
                track_ids: vec![1_000_000],
            },
            Crate {
                crate_id: 8,
                name: "Peak".into(),
                track_ids: Vec::new(),
            },
        ]
    );

    let Message::Request(request) = &messages[2] else {
        panic!("expected reanalyse request");
    };
    assert_eq!(request.method, REANALYSE_METHOD);
    let params: ReanalyseRequest =
        serde_json::from_value(request.params.clone()).expect("reanalyse params");
    assert_eq!(params.track_ids, [1_000_002]);

    let request = |method: &str| {
        messages
            .iter()
            .find_map(|message| match message {
                Message::Request(request) if request.method == method => Some(request),
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing {method} fixture"))
    };
    let create: CreateCrateRequest =
        serde_json::from_value(request(CREATE_CRATE_METHOD).params.clone())
            .expect("create_crate params");
    assert_eq!(create.name, "Closing");
    assert_eq!(create.track_ids, [1_000_002]);
    let rename: RenameCrateRequest =
        serde_json::from_value(request(RENAME_CRATE_METHOD).params.clone())
            .expect("rename_crate params");
    assert_eq!(rename.crate_id, 7);
    assert_eq!(rename.name, "Warm up");
    let add: CrateTracksRequest =
        serde_json::from_value(request(ADD_TO_CRATE_METHOD).params.clone())
            .expect("add_to_crate params");
    assert_eq!(add.crate_id, 7);
    assert_eq!(add.track_ids, [1_000_002, 1_000_000]);
    let remove: CrateTracksRequest =
        serde_json::from_value(request(REMOVE_FROM_CRATE_METHOD).params.clone())
            .expect("remove_from_crate params");
    assert_eq!(remove.crate_id, 7);
    assert_eq!(remove.track_ids, [1_000_000]);
    let delete: DeleteCrateRequest =
        serde_json::from_value(request(DELETE_CRATE_METHOD).params.clone())
            .expect("delete_crate params");
    assert_eq!(delete.crate_id, 9);

    let created = messages
        .iter()
        .find_map(|message| match message {
            Message::Response(response) if response.id == 42 => response.ok.clone(),
            _ => None,
        })
        .expect("create_crate response");
    let created: Crate = serde_json::from_value(created).expect("crate response");
    assert_eq!(
        created,
        Crate {
            crate_id: 9,
            name: "Closing".into(),
            track_ids: vec![1_000_002],
        }
    );
    let deleted = messages
        .iter()
        .find_map(|message| match message {
            Message::Response(response) if response.id == 46 => response.ok.clone(),
            _ => None,
        })
        .expect("delete_crate response");
    assert_eq!(deleted, serde_json::json!({}));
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
    assert_eq!(snapshot.crates.len(), 2);
    assert_eq!(snapshot.crates[0].name, "Warm-up");
    assert_eq!(snapshot.crates[0].track_ids, [1_000_000, 1_000_001]);
    assert!(snapshot.crates[1].track_ids.is_empty());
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
