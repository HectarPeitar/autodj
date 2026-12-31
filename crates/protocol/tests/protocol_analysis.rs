mod common;
use common::fixture_lines;

use autodj_protocol::{
    ANALYSE_METHOD, ANALYSIS_FAILED_EVENT, ANALYSIS_FINISHED_EVENT, ANALYSIS_PROGRESS_EVENT,
    AnalyseRequest, AnalyseResponse, AnalysisFailure, AnalysisProgress, BeatGridFeatures,
    BeatMarker, MarkerFeatures, Message, MixPoint, PhraseFeatures, TRACK_FEATURES_METHOD,
    TrackFeatures, TrackFeaturesRequest,
};

fn sample_features() -> TrackFeatures {
    TrackFeatures {
        track_id: 1_000_000,
        title: Some("title-a".into()),
        bpm: 120.0,
        key: "8B".into(),
        artist: Some("artist-a".into()),
        album: Some("album-a".into()),
        energy_rating: Some(6),
        energy_score: Some(0.55),
        energy_curve: vec![4, 5, 6, 6, 5],
        duration: 40.0,
        sound_start: 0.5,
        sound_end: 39.5,
        beat_grid: BeatGridFeatures {
            markers: vec![BeatMarker {
                seconds: 0.5,
                bpm: 120.0,
            }],
            beats_per_bar: 4.0,
            start: None,
        },
        phrases: vec![PhraseFeatures {
            start: 0.5,
            end: 16.5,
            kind: "Intro".into(),
            energy: 3,
        }],
        markers: vec![MarkerFeatures {
            kind: "phrase".into(),
            seconds: 0.5,
            end: Some(16.5),
            name: "Intro".into(),
            color: None,
            detected: true,
        }],
        mix_in: 0.5,
        mix_points: vec![MixPoint {
            name: "Intro".into(),
            seconds: 0.5,
        }],
    }
}

#[test]
fn analyse_request_response_and_feature_query_round_trip() {
    let request = Message::request(
        7,
        ANALYSE_METHOD,
        serde_json::to_value(AnalyseRequest {
            track_ids: vec![1_000_000, 1_000_001],
        })
        .expect("encode analyse params"),
    );
    let parsed = Message::from_json_line(&request.to_json_line()).expect("parse analyse request");
    let Message::Request(parsed) = parsed else {
        panic!("expected request");
    };
    assert_eq!(parsed.method, ANALYSE_METHOD);
    let params: AnalyseRequest = serde_json::from_value(parsed.params).expect("analyse params");
    assert_eq!(params.track_ids, [1_000_000, 1_000_001]);

    let accepted = AnalyseResponse {
        queued: vec![1_000_000, 1_000_001],
    };
    assert_eq!(
        serde_json::to_value(&accepted).expect("encode analyse response"),
        serde_json::json!({"queued": [1000000, 1000001]})
    );

    let query = Message::request(
        8,
        TRACK_FEATURES_METHOD,
        serde_json::to_value(TrackFeaturesRequest {
            track_id: 1_000_000,
        })
        .expect("encode query params"),
    );
    let Message::Request(query) = Message::from_json_line(&query.to_json_line()).expect("parse")
    else {
        panic!("expected request");
    };
    assert_eq!(query.method, TRACK_FEATURES_METHOD);
    assert_eq!(
        serde_json::from_value::<TrackFeaturesRequest>(query.params)
            .expect("query params")
            .track_id,
        1_000_000
    );
}

#[test]
fn feature_record_and_analysis_events_round_trip() {
    let features = sample_features();
    let encoded = serde_json::to_value(&features).expect("encode features");
    assert_eq!(encoded["track_id"], 1_000_000);
    assert_eq!(encoded["bpm"], 120.0);
    assert_eq!(encoded["key"], "8B");
    assert_eq!(encoded["artist"], "artist-a");
    assert_eq!(encoded["title"], "title-a");
    assert_eq!(encoded["album"], "album-a");
    assert_eq!(encoded["energy_rating"], 6);
    assert_eq!(encoded["energy_curve"], serde_json::json!([4, 5, 6, 6, 5]));
    assert_eq!(encoded["duration"], 40.0);
    assert_eq!(encoded["sound_start"], 0.5);
    assert_eq!(encoded["sound_end"], 39.5);
    assert_eq!(encoded["beat_grid"]["markers"][0]["bpm"], 120.0);
    assert_eq!(encoded["phrases"][0]["kind"], "Intro");
    assert_eq!(encoded["markers"][0]["kind"], "phrase");
    assert_eq!(encoded["mix_points"][0]["seconds"], 0.5);
    let decoded: TrackFeatures = serde_json::from_value(encoded).expect("decode features");
    assert_eq!(decoded, features);

    let finished = Message::event(
        ANALYSIS_FINISHED_EVENT,
        serde_json::to_value(&features).expect("encode event"),
    );
    let Message::Event(event) = Message::from_json_line(&finished.to_json_line()).expect("parse")
    else {
        panic!("expected event");
    };
    assert_eq!(event.event, ANALYSIS_FINISHED_EVENT);
    assert_eq!(
        serde_json::from_value::<TrackFeatures>(event.data).expect("event features"),
        features
    );

    let failure = AnalysisFailure {
        track_id: 1_000_002,
        code: "analysis_failed".into(),
        message: "could not decode".into(),
    };
    let failed = Message::event(
        ANALYSIS_FAILED_EVENT,
        serde_json::to_value(&failure).expect("encode failure"),
    );
    let Message::Event(event) = Message::from_json_line(&failed.to_json_line()).expect("parse")
    else {
        panic!("expected event");
    };
    assert_eq!(event.event, ANALYSIS_FAILED_EVENT);
    assert_eq!(
        serde_json::from_value::<AnalysisFailure>(event.data).expect("failure"),
        failure
    );
}

#[test]
fn feature_record_without_metadata_decodes_as_unknown() {
    let mut encoded = serde_json::to_value(sample_features()).expect("encode features");
    let object = encoded.as_object_mut().expect("object");
    object.remove("artist");
    object.remove("title");
    object.remove("album");
    let decoded: TrackFeatures =
        serde_json::from_value(encoded).expect("decode features without metadata");
    assert_eq!(decoded.artist, None);
    assert_eq!(decoded.title, None);
    assert_eq!(decoded.album, None);
}

#[test]
fn existing_analysis_progress_fixture_matches_typed_event() {
    let lines = fixture_lines("event.jsonl");
    let parsed = Message::from_json_line(&lines[0]).expect("parse fixture");
    let Message::Event(event) = parsed else {
        panic!("expected event");
    };
    assert_eq!(event.event, ANALYSIS_PROGRESS_EVENT);
    let progress: AnalysisProgress = serde_json::from_value(event.data).expect("progress payload");
    assert_eq!(progress.track_id, 7);
    assert_eq!(progress.progress, 0.5);
}

#[test]
fn analysis_fixture_lines_match_typed_messages() {
    let lines = fixture_lines("analysis.jsonl");
    assert_eq!(lines.len(), 7);
    for line in &lines {
        let expected: serde_json::Value =
            serde_json::from_str(line).expect("fixture line is valid JSON");
        let message = Message::from_json_line(line).expect("fixture line is protocol JSON");
        let encoded: serde_json::Value =
            serde_json::from_str(&message.to_json_line()).expect("encoded fixture JSON");
        assert_eq!(encoded, expected, "round-trip mismatch for {line}");
        assert_eq!(
            Message::from_json_line(&message.to_json_line()).expect("re-parse"),
            message
        );
    }

    let feature_line = &lines[3];
    let Message::Response(response) = Message::from_json_line(feature_line).unwrap() else {
        panic!("expected feature response");
    };
    let features: TrackFeatures =
        serde_json::from_value(response.ok.expect("feature payload")).expect("typed features");
    assert_eq!(features, sample_features());
    assert!(matches!(
        Message::from_json_line(&lines[4]).unwrap(),
        Message::Event(ref event)
            if serde_json::from_value::<AnalysisProgress>(event.data.clone()).unwrap()
                == AnalysisProgress {
                    track_id: 1_000_000,
                    progress: 0.5,
                }
    ));
    assert!(matches!(
        Message::from_json_line(&lines[5]).unwrap(),
        Message::Event(_)
    ));
    assert!(matches!(
        Message::from_json_line(&lines[6]).unwrap(),
        Message::Event(_)
    ));
}
