use std::collections::BTreeMap;
use std::fs;

use autodj_protocol::{
    ANALYSIS_FAILED_EVENT, ANALYSIS_FINISHED_EVENT, ANALYSIS_PROGRESS_EVENT, AnalysisFailure,
    AnalysisProgress, Message, TrackFeatures,
};

mod common;
use common::*;

fn features_from_events(events: &[Message]) -> BTreeMap<usize, TrackFeatures> {
    let mut out = BTreeMap::new();
    for message in events {
        let Message::Event(event) = message else {
            continue;
        };
        if event.event != ANALYSIS_FINISHED_EVENT {
            continue;
        }
        let features: TrackFeatures =
            serde_json::from_value(event.data.clone()).expect("finished event features");
        out.insert(features.track_id, features);
    }
    out
}

fn progress_from_events(events: &[Message], track_id: usize) -> Vec<f64> {
    events
        .iter()
        .filter_map(|message| {
            let Message::Event(event) = message else {
                return None;
            };
            if event.event != ANALYSIS_PROGRESS_EVENT {
                return None;
            }
            let progress: AnalysisProgress = serde_json::from_value(event.data.clone()).ok()?;
            (progress.track_id == track_id).then_some(progress.progress)
        })
        .collect()
}

fn failures_from_events(events: &[Message]) -> BTreeMap<usize, AnalysisFailure> {
    let mut out = BTreeMap::new();
    for message in events {
        let Message::Event(event) = message else {
            continue;
        };
        if event.event != ANALYSIS_FAILED_EVENT {
            continue;
        }
        let failure: AnalysisFailure =
            serde_json::from_value(event.data.clone()).expect("failed event data");
        out.insert(failure.track_id, failure);
    }
    out
}

#[test]
fn analysis_emits_progress_and_finished_feature_record_and_query_returns_it() {
    let temp = TempDir::new("progress-finished");
    let root = temp.path();
    let wav = root.join("fixture.wav");
    let expected_duration = write_fixture_wav(&wav, 24);

    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import_ok(1, &[&wav]);
    assert_eq!(imported.tracks.len(), 1, "errors: {:?}", imported.errors);
    let track_id = imported.tracks[0].track_id;

    let accepted = engine.analyse_request(2, &[track_id]);
    assert_eq!(accepted.queued, [track_id]);
    let events = engine.wait_for_analysis(&[track_id]);

    let progress = progress_from_events(&events, track_id);
    assert!(
        progress.len() >= 2,
        "expected incremental progress, got {progress:?}"
    );
    assert!(
        progress.windows(2).all(|pair| pair[0] <= pair[1]),
        "progress must not go backwards: {progress:?}"
    );
    assert_eq!(progress.first().copied(), Some(0.0));
    assert!(
        progress.iter().any(|p| *p > 0.0 && *p < 1.0),
        "expected intermediate progress: {progress:?}"
    );
    assert_eq!(progress.last().copied(), Some(1.0));

    let mut finished = features_from_events(&events);
    let features = finished.remove(&track_id).expect("finished feature record");
    assert_eq!(features.track_id, track_id);
    assert_eq!(features.artist, None, "untagged fixture has unknown artist");
    assert!((features.bpm - 120.0).abs() <= 0.5, "bpm: {}", features.bpm);
    assert!(!features.key.is_empty(), "key must be detected");
    assert!(
        features.key.ends_with('A') || features.key.ends_with('B'),
        "key should be Camelot: {}",
        features.key
    );
    let rating = features.energy_rating.expect("energy rating");
    assert!((1..=10).contains(&rating), "rating: {rating}");
    assert!(
        features.energy_curve.len() >= 2,
        "energy curve: {:?}",
        features.energy_curve
    );
    assert!(
        features
            .energy_curve
            .iter()
            .all(|value| (1..=10).contains(value)),
        "energy curve: {:?}",
        features.energy_curve
    );
    assert!(
        (features.duration - expected_duration).abs() < 0.1,
        "duration {} vs {expected_duration}",
        features.duration
    );
    assert!(features.sound_start >= 0.0 && features.sound_start < features.duration);
    assert!(
        features.sound_end > features.duration - 1.0 && features.sound_end <= features.duration,
        "sound_end {} of {}",
        features.sound_end,
        features.duration
    );
    assert_eq!(features.beat_grid.beats_per_bar, 4.0);
    assert!(!features.beat_grid.markers.is_empty());
    assert!(
        (features.beat_grid.markers[0].bpm - 120.0).abs() <= 0.5,
        "grid bpm: {}",
        features.beat_grid.markers[0].bpm
    );
    assert!(
        !features.phrases.is_empty(),
        "expected phrases for the arranged fixture: {features:#?}"
    );
    assert!(features.phrases.iter().all(|p| p.end > p.start));
    assert!(
        features.markers.iter().any(|m| m.kind == "phrase"),
        "markers: {:?}",
        features.markers
    );
    assert!(
        !features.mix_points.is_empty(),
        "expected available mix points"
    );
    assert!(features.mix_in >= 0.0 && features.mix_in <= features.duration);

    let response = engine.query_features(3, track_id);
    assert!(
        response.error.is_none(),
        "query error: {:?}",
        response.error
    );
    let queried: TrackFeatures =
        serde_json::from_value(response.ok.expect("query ok")).expect("query features");
    assert_eq!(queried, features);

    let output = engine.finish_clean();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}

#[test]
fn feature_query_returns_stored_record_after_restart() {
    let temp = TempDir::new("restart");
    let root = temp.path();
    let wav = root.join("fixture.wav");
    write_fixture_wav(&wav, 2);

    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import_ok(1, &[&wav]);
    let track_id = imported.tracks[0].track_id;
    let accepted = engine.analyse_request(2, &[track_id]);
    assert_eq!(accepted.queued, [track_id]);
    let events = engine.wait_for_analysis(&[track_id]);
    let features = features_from_events(&events)
        .remove(&track_id)
        .expect("finished feature record");
    let output = engine.finish_clean();
    assert!(output.status.success(), "stderr: {}", output.stderr);

    let mut restarted = EngineProcess::spawn(root);
    let response = restarted.query_features(1, track_id);
    assert!(
        response.error.is_none(),
        "query error: {:?}",
        response.error
    );
    let queried: TrackFeatures =
        serde_json::from_value(response.ok.expect("query ok")).expect("query features");
    assert_eq!(queried, features);
    let output = restarted.finish();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}

#[test]
fn undecodable_track_fails_individually_and_other_tracks_continue() {
    let temp = TempDir::new("undecodable");
    let root = temp.path();
    let bad = root.join("bad.wav");
    fs::write(&bad, b"this is not a decodable wav file").expect("write bad wav");
    let good = root.join("good.wav");
    write_fixture_wav(&good, 2);
    let unanalysed = root.join("unanalysed.wav");
    write_fixture_wav(&unanalysed, 2);

    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import_ok(1, &[&bad, &good, &unanalysed]);
    assert_eq!(imported.tracks.len(), 3, "errors: {:?}", imported.errors);
    let ids: Vec<usize> = imported.tracks.iter().map(|t| t.track_id).collect();
    let (bad_id, good_id, unanalysed_id) = (ids[0], ids[1], ids[2]);

    let accepted = engine.analyse_request(2, &[bad_id, good_id]);
    assert_eq!(accepted.queued, [bad_id, good_id]);
    let events = engine.wait_for_analysis(&[bad_id, good_id]);

    let failures = failures_from_events(&events);
    let failure = failures.get(&bad_id).expect("failed event for bad track");
    assert_eq!(failure.track_id, bad_id);
    assert!(!failure.code.is_empty());
    assert!(!failure.message.is_empty());

    let finished = features_from_events(&events);
    assert!(
        finished.contains_key(&good_id),
        "good track must still finish after bad track"
    );
    assert!(!finished.contains_key(&bad_id));

    let bad_query = engine.query_features(3, bad_id);
    let bad_error = bad_query.error.expect("failed track query error");
    assert_eq!(bad_error.code, "analysis_failed");
    assert!(!bad_error.message.is_empty());

    let not_analysed = engine.query_features(4, unanalysed_id);
    let not_analysed_error = not_analysed.error.expect("not analysed query error");
    assert_eq!(not_analysed_error.code, "not_analysed");

    let missing = engine.query_features(5, 999_999_999);
    let missing_error = missing.error.expect("missing track query error");
    assert_eq!(missing_error.code, "track_not_found");

    let good_query = engine.query_features(6, good_id);
    assert!(good_query.error.is_none());
    let output = engine.finish_clean();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}

#[test]
fn analysis_carries_artist_metadata_into_feature_records() {
    let temp = TempDir::new("artist-features");
    let root = temp.path();
    let wav = root.join("tagged.wav");
    write_fixture_wav_with_artist(&wav, 2, "  token-artist  ");

    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import_ok(1, &[&wav]);
    assert_eq!(imported.tracks.len(), 1, "errors: {:?}", imported.errors);
    let track_id = imported.tracks[0].track_id;
    let accepted = engine.analyse_request(2, &[track_id]);
    assert_eq!(accepted.queued, [track_id]);
    let events = engine.wait_for_analysis(&[track_id]);
    let features = features_from_events(&events)
        .remove(&track_id)
        .expect("finished feature record");
    assert_eq!(features.artist.as_deref(), Some("token-artist"));

    let response = engine.query_features(3, track_id);
    let queried: TrackFeatures =
        serde_json::from_value(response.ok.expect("query ok")).expect("query features");
    assert_eq!(queried.artist.as_deref(), Some("token-artist"));
    let output = engine.finish_clean();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}
