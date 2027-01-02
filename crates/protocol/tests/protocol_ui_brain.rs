mod common;
use common::fixture_lines;

use autodj_protocol::{
    ADD_TO_CRATE_METHOD, ADD_TO_QUEUE_METHOD, AddToQueueRequest, ArmMode, CREATE_CRATE_METHOD,
    CrateTracksRequest, CreateCrateRequest, DELETE_CRATE_METHOD, DeleteCrateRequest, Diagnostic,
    GET_TRACK_ART_METHOD, IMPORT_LIBRARY_METHOD, ImportLibraryRequest, ImportProgress,
    ImportResponse, LIBRARY_SNAPSHOT_EVENT, MOVE_QUEUE_ENTRY_METHOD, MasterGainRequest, Message,
    MoveQueueEntryRequest, NEXT_METHOD, ORDER_QUEUE_METHOD, OrderMode, PAUSE_METHOD, PreloadLock,
    QUEUE_CRATE_METHOD, QueueCrateRequest, QueueEndBehavior, REANALYSE_TRACKS_METHOD,
    REMOVE_FROM_CRATE_METHOD, REMOVE_QUEUE_ENTRY_METHOD, RENAME_CRATE_METHOD, RESUME_METHOD,
    ReanalyseTracksRequest, RemoveQueueEntryRequest, RenameCrateRequest, SESSION_LIVE_EVENT,
    SESSION_SNAPSHOT_EVENT, SET_MASTER_GAIN_METHOD, SET_ORDER_MODE_METHOD,
    SET_PLANNED_LENGTH_METHOD, SET_QUEUE_END_BEHAVIOR_METHOD, START_METHOD, STOP_METHOD,
    SessionLiveEvent, SessionSnapshot, SetOrderModeRequest, SetPlannedLengthRequest,
    SetQueueEndBehaviorRequest, TrackArtRequest, TransitionState, TransitionStatus, TransportState,
};
use serde_json::Value;

fn ui_fixture() -> Vec<Message> {
    fixture_lines("ui_brain.jsonl")
        .into_iter()
        .map(|line| Message::from_json_line(&line).expect("fixture is a protocol message"))
        .collect()
}

fn requests() -> Vec<autodj_protocol::Request> {
    ui_fixture()
        .into_iter()
        .filter_map(|message| match message {
            Message::Request(request) => Some(request),
            _ => None,
        })
        .collect()
}

fn request_params<T: serde::de::DeserializeOwned>(method: &str, index: usize) -> T {
    let requests = requests();
    let matching: Vec<_> = requests
        .into_iter()
        .filter(|request| request.method == method)
        .collect();
    let request = matching
        .get(index)
        .unwrap_or_else(|| panic!("missing {method} request at index {index}"));
    serde_json::from_value(request.params.clone())
        .unwrap_or_else(|error| panic!("decode {method} params: {error}"))
}

#[test]
fn ui_fixture_covers_handshake_and_every_operator_intent() {
    let fixture = ui_fixture();
    let handshake = fixture
        .iter()
        .find_map(|message| match message {
            Message::Handshake(handshake) => Some(handshake),
            _ => None,
        })
        .expect("UI handshake sample");
    assert_eq!(handshake.sender.name, "autodj-ui-rune");
    handshake
        .check_compatible()
        .expect("UI handshake is compatible");

    let requests = requests();
    let methods: Vec<&str> = requests
        .iter()
        .map(|request| request.method.as_str())
        .collect();
    for method in [
        IMPORT_LIBRARY_METHOD,
        REANALYSE_TRACKS_METHOD,
        ADD_TO_QUEUE_METHOD,
        QUEUE_CRATE_METHOD,
        MOVE_QUEUE_ENTRY_METHOD,
        REMOVE_QUEUE_ENTRY_METHOD,
        ORDER_QUEUE_METHOD,
        START_METHOD,
        PAUSE_METHOD,
        RESUME_METHOD,
        NEXT_METHOD,
        STOP_METHOD,
        SET_ORDER_MODE_METHOD,
        SET_PLANNED_LENGTH_METHOD,
        SET_QUEUE_END_BEHAVIOR_METHOD,
        CREATE_CRATE_METHOD,
        RENAME_CRATE_METHOD,
        DELETE_CRATE_METHOD,
        ADD_TO_CRATE_METHOD,
        REMOVE_FROM_CRATE_METHOD,
        SET_MASTER_GAIN_METHOD,
        GET_TRACK_ART_METHOD,
    ] {
        assert!(methods.contains(&method), "missing intent fixture {method}");
    }
}

#[test]
fn ui_intent_fixture_params_decode_to_typed_requests() {
    assert_eq!(
        request_params::<ImportLibraryRequest>(IMPORT_LIBRARY_METHOD, 0).paths,
        ["/music/set", "/music/list.m3u8", "/music/a.wav"]
    );
    assert_eq!(
        request_params::<ReanalyseTracksRequest>(REANALYSE_TRACKS_METHOD, 0),
        ReanalyseTracksRequest {
            track_ids: vec![1_000_002]
        }
    );
    assert_eq!(
        request_params::<AddToQueueRequest>(ADD_TO_QUEUE_METHOD, 0),
        AddToQueueRequest {
            track_id: 1_000_000
        }
    );
    assert_eq!(
        request_params::<QueueCrateRequest>(QUEUE_CRATE_METHOD, 0),
        QueueCrateRequest { crate_id: 7 }
    );
    assert_eq!(
        request_params::<MoveQueueEntryRequest>(MOVE_QUEUE_ENTRY_METHOD, 0),
        MoveQueueEntryRequest {
            from_position: 2,
            to_position: 0
        }
    );
    assert_eq!(
        request_params::<RemoveQueueEntryRequest>(REMOVE_QUEUE_ENTRY_METHOD, 0),
        RemoveQueueEntryRequest { position: 1 }
    );
    assert_eq!(
        request_params::<SetOrderModeRequest>(SET_ORDER_MODE_METHOD, 0),
        SetOrderModeRequest {
            order_mode: OrderMode::SmoothFlow
        }
    );
    assert_eq!(
        request_params::<SetPlannedLengthRequest>(SET_PLANNED_LENGTH_METHOD, 0),
        SetPlannedLengthRequest {
            planned_length_seconds: Some(5_400.0)
        }
    );
    assert_eq!(
        request_params::<SetPlannedLengthRequest>(SET_PLANNED_LENGTH_METHOD, 1),
        SetPlannedLengthRequest {
            planned_length_seconds: None
        }
    );
    assert_eq!(
        request_params::<SetQueueEndBehaviorRequest>(SET_QUEUE_END_BEHAVIOR_METHOD, 0),
        SetQueueEndBehaviorRequest {
            queue_end_behavior: QueueEndBehavior::Stop
        }
    );
    assert_eq!(
        request_params::<SetQueueEndBehaviorRequest>(SET_QUEUE_END_BEHAVIOR_METHOD, 1),
        SetQueueEndBehaviorRequest {
            queue_end_behavior: QueueEndBehavior::Repeat
        }
    );
    assert_eq!(
        request_params::<CreateCrateRequest>(CREATE_CRATE_METHOD, 0),
        CreateCrateRequest {
            name: "Warm-up".into(),
            track_ids: vec![1_000_000],
        }
    );
    assert_eq!(
        request_params::<RenameCrateRequest>(RENAME_CRATE_METHOD, 0),
        RenameCrateRequest {
            crate_id: 7,
            name: "Warm up".into(),
        }
    );
    assert_eq!(
        request_params::<DeleteCrateRequest>(DELETE_CRATE_METHOD, 0),
        DeleteCrateRequest { crate_id: 7 }
    );
    assert_eq!(
        request_params::<CrateTracksRequest>(ADD_TO_CRATE_METHOD, 0),
        CrateTracksRequest {
            crate_id: 7,
            track_ids: vec![1_000_000, 1_000_001],
        }
    );
    assert_eq!(
        request_params::<CrateTracksRequest>(REMOVE_FROM_CRATE_METHOD, 0),
        CrateTracksRequest {
            crate_id: 7,
            track_ids: vec![1_000_000],
        }
    );
    assert_eq!(
        request_params::<MasterGainRequest>(SET_MASTER_GAIN_METHOD, 0),
        MasterGainRequest { gain: 0.8 }
    );
    assert_eq!(
        request_params::<TrackArtRequest>(GET_TRACK_ART_METHOD, 0),
        TrackArtRequest {
            track_id: 1_000_000
        }
    );
    for method in [
        ORDER_QUEUE_METHOD,
        START_METHOD,
        PAUSE_METHOD,
        RESUME_METHOD,
        NEXT_METHOD,
        STOP_METHOD,
    ] {
        let request = requests()
            .into_iter()
            .find(|request| request.method == method)
            .expect("method fixture");
        assert_eq!(request.params, serde_json::json!({}));
    }
}

#[test]
fn ui_snapshot_fixture_decodes_to_typed_snapshots() {
    let snapshots: Vec<SessionSnapshot> = ui_fixture()
        .into_iter()
        .filter_map(|message| match message {
            Message::Event(event) if event.event == SESSION_SNAPSHOT_EVENT => {
                Some(serde_json::from_value(event.data).expect("snapshot payload"))
            }
            Message::Event(_) => None,
            _ => None,
        })
        .collect();
    assert_eq!(snapshots.len(), 3);

    let idle = &snapshots[0];
    assert!(idle.pool.is_empty());
    assert!(idle.queue.is_empty());
    assert!(idle.track_features.is_empty());
    assert_eq!(idle.current_track_id, None);
    assert_eq!(idle.next_track_id, None);
    assert_eq!(idle.playback_state, TransportState::Stopped);
    assert_eq!(idle.order_mode, OrderMode::SmoothFlow);
    assert!(!idle.queue_ordered);
    assert_eq!(idle.queue_end_behavior, QueueEndBehavior::Repeat);
    assert_eq!(idle.planned_length_seconds, None);
    assert_eq!(idle.master_gain, 0.5);
    assert_eq!(idle.pass_number, 0);
    assert!(!idle.fresh_pass_active);
    assert_eq!(
        idle.preload_lock,
        PreloadLock {
            active: false,
            track_id: None
        }
    );
    assert_eq!(idle.transition, None);
    assert_eq!(idle.import_progress, None);
    assert!(idle.analysis_progress.is_empty());
    assert!(idle.warnings.is_empty());
    assert!(idle.errors.is_empty());
    assert_eq!(idle.log_directory, None);
    assert_eq!(idle.engine_version.as_deref(), Some("0.1.0"));

    let active = &snapshots[1];
    assert_eq!(active.pool, [1_000_000, 1_000_001]);
    assert_eq!(active.queue, [1_000_001]);
    assert_eq!(active.pins, [0]);
    assert_eq!(active.track_features.len(), 2);
    assert_eq!(active.track_features[0].track_id, 1_000_000);
    assert_eq!(active.track_features[0].artist.as_deref(), Some("artist-a"));
    assert_eq!(active.track_features[1].track_id, 1_000_001);
    assert_eq!(active.track_features[1].artist, None);
    assert_eq!(active.track_features[1].beat_grid.start, Some(0.0));
    assert_eq!(active.current_track_id, Some(1_000_000));
    assert_eq!(active.next_track_id, Some(1_000_001));
    assert_eq!(active.playback_state, TransportState::Playing);
    assert_eq!(active.order_mode, OrderMode::SmoothFlow);
    assert!(active.queue_ordered);
    assert_eq!(active.queue_end_behavior, QueueEndBehavior::Repeat);
    assert_eq!(active.planned_length_seconds, Some(5_400.0));
    assert_eq!(active.master_gain, 0.8);
    assert_eq!(active.pass_number, 1);
    assert!(!active.fresh_pass_active);
    assert_eq!(
        active.preload_lock,
        PreloadLock {
            active: true,
            track_id: Some(1_000_001)
        }
    );
    assert_eq!(
        active.transition,
        Some(TransitionStatus {
            from_track_id: Some(1_000_000),
            to_track_id: 1_000_001,
            mode: ArmMode::PhrasePlan,
            state: TransitionState::InProgress,
            mix_point: 160.0,
            mix_end: 192.0,
            in_point: 0.0,
            in_end: 32.0,
            progress: 0.5,
            fallback_reason: None,
            warning: None,
        })
    );
    assert_eq!(
        active.import_progress,
        Some(ImportProgress {
            completed_paths: 3,
            total_paths: 3
        })
    );
    assert_eq!(active.analysis_progress.len(), 1);
    assert_eq!(active.analysis_progress[0].track_id, 1_000_003);
    assert_eq!(active.analysis_progress[0].progress, 0.75);
    assert_eq!(
        active.warnings,
        [Diagnostic {
            code: "preload_lock".into(),
            message: "next track is locked by the Preload lock".into(),
            track_id: Some(1_000_001),
            path: None,
        }]
    );
    assert_eq!(
        active.errors,
        [Diagnostic {
            code: "not_found".into(),
            message: "path does not exist".into(),
            track_id: None,
            path: Some("/music/missing.wav".into()),
        }]
    );
    assert_eq!(active.log_directory.as_deref(), Some("logs/session-1"));
    assert_eq!(active.engine_version.as_deref(), Some("0.1.0"));

    let opener = &snapshots[2];
    assert_eq!(opener.playback_state, TransportState::Stopped);
    assert_eq!(opener.current_track_id, None);
    assert_eq!(opener.queue, [1_000_000, 1_000_001]);
    assert_eq!(opener.pins, [0]);
    assert!(!opener.queue_ordered);
    assert_eq!(opener.queue_end_behavior, QueueEndBehavior::Stop);
    assert_eq!(opener.engine_version.as_deref(), Some("0.1.0"));

    let live_event = ui_fixture()
        .into_iter()
        .find_map(|message| match message {
            Message::Event(event) if event.event == SESSION_LIVE_EVENT => Some(event),
            _ => None,
        })
        .expect("session_live fixture event");
    let live: SessionLiveEvent =
        serde_json::from_value(live_event.data).expect("session live payload");
    assert_eq!(
        live,
        SessionLiveEvent {
            position: 12.5,
            runout_seconds: 287.0,
            planned_remaining_seconds: Some(5387.5),
            master_left: 0.62,
            master_right: 0.48,
        }
    );

    let library_event = ui_fixture()
        .into_iter()
        .find_map(|message| match message {
            Message::Event(event) if event.event == LIBRARY_SNAPSHOT_EVENT => Some(event),
            _ => None,
        })
        .expect("library_snapshot fixture event");
    let library: autodj_protocol::LibrarySnapshot =
        serde_json::from_value(library_event.data).expect("library snapshot payload");
    assert_eq!(library.tracks.len(), 5);
    assert_eq!(library.tracks[0].title, "Title 1000000");
    assert_eq!(library.crates.len(), 2);
    assert_eq!(library.crates[0].crate_id, 7);
    assert_eq!(library.crates[0].name, "Warm-up");
    assert_eq!(library.crates[0].track_ids, [1_000_000, 1_000_001]);
    assert!(library.crates[1].track_ids.is_empty());
}

#[test]
fn ui_response_fixtures_keep_ok_and_error_envelopes() {
    let fixture = ui_fixture();
    let ok = fixture
        .iter()
        .find_map(|message| match message {
            Message::Response(response) if response.id == 30 => Some(response),
            _ => None,
        })
        .expect("ok response fixture");
    let payload: ImportResponse = serde_json::from_value(ok.ok.clone().expect("ok payload"))
        .expect("import_library response payload");
    assert_eq!(payload.tracks.len(), 2);
    assert_eq!(payload.tracks[1].track_id, 1_000_001);
    assert!(payload.errors.is_empty());
    assert_eq!(ok.error, None);

    let error = fixture
        .iter()
        .find_map(|message| match message {
            Message::Response(response) if response.id == 33 => Some(response),
            _ => None,
        })
        .expect("error response fixture");
    assert_eq!(error.ok, None);
    let error = error.error.as_ref().expect("response error");
    assert_eq!(error.code, "invalid_request");
    assert!(!error.message.is_empty());
}

#[test]
fn order_mode_wire_names_are_snake_case() {
    for (mode, wire) in [
        (OrderMode::EnergyAware, "energy_aware"),
        (OrderMode::Shuffle, "shuffle"),
        (OrderMode::BpmLowToHigh, "bpm_low_to_high"),
        (OrderMode::BpmHighToLow, "bpm_high_to_low"),
        (OrderMode::HarmonicPath, "harmonic_path"),
        (OrderMode::SmoothFlow, "smooth_flow"),
        (OrderMode::Reverse, "reverse"),
    ] {
        assert_eq!(
            serde_json::to_value(mode).expect("encode order mode"),
            Value::String(wire.into())
        );
        assert_eq!(
            serde_json::from_value::<OrderMode>(Value::String(wire.into()))
                .expect("decode order mode"),
            mode
        );
    }
}
