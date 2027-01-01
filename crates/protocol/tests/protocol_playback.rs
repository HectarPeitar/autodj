use autodj_protocol::{
    AUDIO_ERROR_EVENT, AudioErrorEvent, MASTER_LEVELS_EVENT, Message, NEXT_METHOD, PAUSE_METHOD,
    PLAY_METHOD, PLAYBACK_POSITION_EVENT, PLAYBACK_STATE_EVENT, PRELOAD_METHOD,
    SET_MASTER_GAIN_METHOD, STOP_METHOD, SEEK_METHOD, RESUME_METHOD, MasterGainRequest,
    MasterGainResponse, MasterLevelsEvent, PlayRequest, PlayResponse, PlaybackPositionEvent,
    PlaybackStateEvent, PreloadResponse, SeekRequest, SeekResponse, TRACK_FINISHED_EVENT,
    TRANSITION_FINISHED_EVENT, TRANSITION_PROGRESS_EVENT, TrackFinishedEvent,
    TransitionFinishedEvent, TransitionProgressEvent, TransportState,
};
use serde_json::Value;

mod common;
use common::fixture_lines;

fn playback_fixtures() -> Vec<(Value, Message)> {
    fixture_lines("playback.jsonl")
        .into_iter()
        .map(|line| {
            let value: Value = serde_json::from_str(&line).expect("fixture is JSON");
            let message = Message::from_json_line(&line).expect("fixture is a protocol message");
            (value, message)
        })
        .collect()
}

#[test]
fn playback_fixtures_round_trip_through_json_lines() {
    let fixtures = playback_fixtures();
    assert!(!fixtures.is_empty());
    for (expected, message) in fixtures {
        let encoded = message.to_json_line();
        assert_eq!(encoded.matches('\n').count(), 1, "one line per message");
        let actual: Value = serde_json::from_str(&encoded).expect("encode message");
        assert_eq!(actual, expected);
        assert_eq!(
            Message::from_json_line(&encoded).expect("reparse message"),
            message
        );
    }
}

#[test]
fn playback_request_fixtures_match_typed_params() {
    let requests: Vec<_> = playback_fixtures()
        .into_iter()
        .filter_map(|(_, message)| match message {
            Message::Request(request) => Some(request),
            _ => None,
        })
        .collect();
    let methods: Vec<&str> = requests.iter().map(|r| r.method.as_str()).collect();
    for method in [
        PLAY_METHOD,
        PRELOAD_METHOD,
        PAUSE_METHOD,
        RESUME_METHOD,
        SEEK_METHOD,
        NEXT_METHOD,
        STOP_METHOD,
        SET_MASTER_GAIN_METHOD,
    ] {
        assert!(methods.contains(&method), "missing fixture for {method}");
    }
    let play = requests
        .iter()
        .find(|r| r.method == PLAY_METHOD)
        .expect("play request");
    assert_eq!(
        serde_json::from_value::<PlayRequest>(play.params.clone()).expect("play params"),
        PlayRequest {
            track_id: 1_000_000
        }
    );
    let preload = requests
        .iter()
        .find(|r| r.method == PRELOAD_METHOD)
        .expect("preload request");
    assert_eq!(
        serde_json::from_value::<PlayRequest>(preload.params.clone()).expect("preload params"),
        PlayRequest {
            track_id: 1_000_001
        }
    );
    let seek = requests
        .iter()
        .find(|r| r.method == SEEK_METHOD)
        .expect("seek request");
    assert_eq!(
        serde_json::from_value::<SeekRequest>(seek.params.clone()).expect("seek params"),
        SeekRequest { position: 42.5 }
    );
    let gain = requests
        .iter()
        .find(|r| r.method == SET_MASTER_GAIN_METHOD)
        .expect("master gain request");
    assert_eq!(
        serde_json::from_value::<MasterGainRequest>(gain.params.clone()).expect("gain params"),
        MasterGainRequest { gain: 0.8 }
    );
}

#[test]
fn playback_response_fixtures_match_typed_payloads() {
    let responses: Vec<_> = playback_fixtures()
        .into_iter()
        .filter_map(|(_, message)| match message {
            Message::Response(response) => Some(response),
            _ => None,
        })
        .collect();
    let play_ok = responses
        .iter()
        .find(|r| r.id == 10)
        .and_then(|r| r.ok.clone())
        .expect("play response");
    assert_eq!(
        serde_json::from_value::<PlayResponse>(play_ok).expect("play response payload"),
        PlayResponse {
            deck: 0,
            track_id: 1_000_000
        }
    );
    let preload_ok = responses
        .iter()
        .find(|r| r.id == 11)
        .and_then(|r| r.ok.clone())
        .expect("preload response");
    assert_eq!(
        serde_json::from_value::<PreloadResponse>(preload_ok).expect("preload payload"),
        PreloadResponse {
            deck: 1,
            track_id: 1_000_001
        }
    );
    let pause_ok = responses
        .iter()
        .find(|r| r.id == 12)
        .and_then(|r| r.ok.clone())
        .expect("pause response");
    let state: PlaybackStateEvent =
        serde_json::from_value(pause_ok).expect("pause response payload");
    assert_eq!(state.state, TransportState::Paused);
    assert_eq!(state.track_id, Some(1_000_000));
    assert_eq!(state.preloaded_track_id, Some(1_000_001));
    let gain_ok = responses
        .iter()
        .find(|r| r.id == 17)
        .and_then(|r| r.ok.clone())
        .expect("master gain response");
    assert_eq!(
        serde_json::from_value::<MasterGainResponse>(gain_ok).expect("gain response payload"),
        MasterGainResponse { gain: 0.8 }
    );
}

#[test]
fn playback_event_fixtures_match_typed_payloads() {
    let events: Vec<_> = playback_fixtures()
        .into_iter()
        .filter_map(|(_, message)| match message {
            Message::Event(event) => Some((event.event, event.data)),
            _ => None,
        })
        .collect();
    let payload = |name: &str| {
        events
            .iter()
            .find(|(event, _)| event == name)
            .map(|(_, data)| data.clone())
            .unwrap_or_else(|| panic!("missing fixture event {name}"))
    };
    let state: PlaybackStateEvent =
        serde_json::from_value(payload(PLAYBACK_STATE_EVENT)).expect("state event");
    assert_eq!(state.state, TransportState::Playing);
    assert_eq!(state.deck, Some(0));
    assert_eq!(state.track_id, Some(1_000_000));
    assert_eq!(state.preloaded_track_id, Some(1_000_001));
    let stopped: PlaybackStateEvent = serde_json::from_value(
        events
            .iter()
            .filter(|(name, _)| name == PLAYBACK_STATE_EVENT)
            .find(|(_, data)| data["state"] == "stopped")
            .map(|(_, data)| data.clone())
            .expect("stopped state fixture"),
    )
    .expect("stopped state");
    assert_eq!(stopped.state, TransportState::Stopped);
    assert_eq!(stopped.deck, None);
    assert_eq!(stopped.track_id, None);
    assert_eq!(stopped.preloaded_track_id, None);

    let position: PlaybackPositionEvent =
        serde_json::from_value(payload(PLAYBACK_POSITION_EVENT)).expect("position event");
    assert_eq!(position.deck, 0);
    assert_eq!(position.position, 1.35);
    let finished: TrackFinishedEvent =
        serde_json::from_value(payload(TRACK_FINISHED_EVENT)).expect("track finished event");
    assert_eq!(finished.track_id, 1_000_000);
    let progress: TransitionProgressEvent =
        serde_json::from_value(payload(TRANSITION_PROGRESS_EVENT)).expect("progress event");
    assert_eq!(progress.from_track_id, Some(1_000_000));
    assert_eq!(progress.to_track_id, 1_000_001);
    assert_eq!(progress.progress, 0.5);
    let transition_finished: TransitionFinishedEvent =
        serde_json::from_value(payload(TRANSITION_FINISHED_EVENT)).expect("finished event");
    assert_eq!(transition_finished.to_track_id, 1_000_001);
    let audio_error: AudioErrorEvent =
        serde_json::from_value(payload(AUDIO_ERROR_EVENT)).expect("audio error event");
    assert_eq!(audio_error.message, "audio output lost");
    let levels: MasterLevelsEvent =
        serde_json::from_value(payload(MASTER_LEVELS_EVENT)).expect("master levels event");
    assert_eq!(
        levels,
        MasterLevelsEvent {
            left: 0.62,
            right: 0.48,
        }
    );
    let _: SeekResponse = serde_json::from_value(serde_json::json!({
        "deck": 0, "track_id": 1_000_000, "position": 42.5
    }))
    .expect("seek response");
}
