use std::time::Duration;

use autodj_protocol::{
    ANALYSIS_FINISHED_EVENT, MASTER_LEVELS_EVENT, Message, MixPlanFallbackReason, MixPlanResponse,
    PAUSE_METHOD, PLAYBACK_POSITION_EVENT, PlayResponse, PlaybackPositionEvent,
    PlaybackStateEvent, PreloadResponse, TrackFeatures, TransportState,
};

mod common;
use common::*;

fn features_for(events: &[Message], track_id: usize) -> TrackFeatures {
    events
        .iter()
        .find_map(|message| {
            let Message::Event(event) = message else {
                return None;
            };
            if event.event != ANALYSIS_FINISHED_EVENT {
                return None;
            }
            let features: TrackFeatures =
                serde_json::from_value(event.data.clone()).expect("finished features");
            (features.track_id == track_id).then_some(features)
        })
        .expect("analysed track features")
}

fn wait_for_position(
    engine: &mut EngineProcess,
    timeout: Duration,
    track_id: usize,
) -> PlaybackPositionEvent {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        assert!(!left.is_zero(), "timed out waiting for playback position");
        let message = engine
            .next_event(left)
            .expect("timed out waiting for playback position");
        if let Message::Event(event) = &message
            && event.event == PLAYBACK_POSITION_EVENT
            && let Ok(position) =
                serde_json::from_value::<PlaybackPositionEvent>(event.data.clone())
            && position.track_id == track_id
        {
            return position;
        }
    }
}

#[test]
fn mix_plan_returns_phrase_plan_and_leaves_playback_state_untouched() {
    let temp = TempDir::new("planned");
    let root = temp.path();
    let a_path = root.join("a.wav");
    let b_path = root.join("b.wav");
    write_fixture_wav(&a_path, 24);
    write_fixture_wav(&b_path, 24);
    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import_ok(1, &[&a_path, &b_path]);
    assert_eq!(imported.tracks.len(), 2, "errors: {:?}", imported.errors);
    let (a, b) = (imported.tracks[0].track_id, imported.tracks[1].track_id);
    let accepted = engine.analyse_request(2, &[a, b]);
    assert_eq!(accepted.queued, [a, b]);
    let analysis = engine.wait_for_analysis(&[a, b]);
    let a_features = features_for(&analysis, a);
    let b_features = features_for(&analysis, b);
    assert!(
        !a_features.phrases.is_empty() && !b_features.phrases.is_empty(),
        "synthetic fixture should yield phrases: a={:?} b={:?}",
        a_features.phrases,
        b_features.phrases
    );

    let response = engine.mix_plan(3, a, b);
    assert!(
        response.error.is_none(),
        "mix_plan error: {:?}",
        response.error
    );
    let response: MixPlanResponse =
        serde_json::from_value(response.ok.expect("mix_plan ok")).expect("mix_plan response");
    let MixPlanResponse::Planned {
        from_track_id,
        to_track_id,
        plan,
    } = response
    else {
        panic!("expected a usable plan, got {response:?}");
    };
    assert_eq!((from_track_id, to_track_id), (a, b));
    assert!(plan.start >= 0.0, "start: {}", plan.start);
    assert!(
        plan.end > plan.start,
        "end {} start {}",
        plan.end,
        plan.start
    );
    assert!(
        plan.end <= a_features.sound_end + 1e-6,
        "end {} beyond sound_end {}",
        plan.end,
        a_features.sound_end
    );
    assert!(plan.in_point >= 0.0, "in_point: {}", plan.in_point);
    let from_phrase = plan.from_phrase.expect("outgoing phrase details");
    assert!(!from_phrase.kind.is_empty());
    assert!(from_phrase.start <= plan.start + 1e-3);
    assert!(from_phrase.end >= plan.start);
    let to_phrase = plan.to_phrase.expect("incoming phrase details");
    assert!(!to_phrase.kind.is_empty());
    assert!(to_phrase.start <= plan.in_point + 1e-3);
    assert!(to_phrase.end > plan.in_point);

    let _: PlayResponse = ok_payload(engine.play(4, a));
    engine.wait_for_state(Duration::from_secs(5), |state| {
        state.state == TransportState::Playing && state.track_id == Some(a)
    });
    let _: PreloadResponse = ok_payload(engine.preload(5, b));
    engine.wait_for_state(Duration::from_secs(5), |state| {
        state.state == TransportState::Playing
            && state.track_id == Some(a)
            && state.preloaded_track_id == Some(b)
    });
    engine.clear_events();
    let queried: MixPlanResponse = ok_payload(engine.mix_plan(6, a, b));
    assert!(
        matches!(queried, MixPlanResponse::Planned { .. }),
        "expected plan while playing, got {queried:?}"
    );
    for message in engine.drain_events() {
        if let Message::Event(event) = message {
            assert!(
                event.event == PLAYBACK_POSITION_EVENT || event.event == MASTER_LEVELS_EVENT,
                "mix_plan must not emit playback changes: {}",
                event.event
            );
        }
    }
    let position = wait_for_position(&mut engine, Duration::from_secs(5), a);
    assert!(position.position >= 0.0);
    let paused: PlaybackStateEvent =
        ok_payload(engine.request(7, PAUSE_METHOD, serde_json::json!({})));
    assert_eq!(paused.state, TransportState::Paused);
    assert_eq!(paused.track_id, Some(a));
    assert_eq!(paused.preloaded_track_id, Some(b));

    let output = engine.finish();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}

#[test]
fn mix_plan_falls_back_when_features_are_missing_or_no_plan_fits() {
    let temp = TempDir::new("fallback");
    let root = temp.path();
    let a_path = root.join("a.wav");
    let b_path = root.join("b.wav");
    let short_path = root.join("short.wav");
    write_fixture_wav(&a_path, 24);
    write_fixture_wav(&b_path, 24);
    write_fixture_wav(&short_path, 2);
    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import_ok(1, &[&a_path, &b_path, &short_path]);
    assert_eq!(imported.tracks.len(), 3, "errors: {:?}", imported.errors);
    let a = imported.tracks[0].track_id;
    let b = imported.tracks[1].track_id;
    let short = imported.tracks[2].track_id;

    let missing_both: MixPlanResponse = ok_payload(engine.mix_plan(2, a, b));
    let MixPlanResponse::Fallback {
        reason, message, ..
    } = &missing_both
    else {
        panic!("expected missing features fallback, got {missing_both:?}");
    };
    assert_eq!(*reason, MixPlanFallbackReason::MissingFeatures);
    assert!(
        message.contains(&b.to_string()),
        "message should name the unanalysed track: {message}"
    );

    let accepted = engine.analyse_request(3, &[a, short]);
    assert_eq!(accepted.queued, [a, short]);
    let _ = engine.wait_for_analysis(&[a, short]);
    let missing_b: MixPlanResponse = ok_payload(engine.mix_plan(4, a, b));
    let MixPlanResponse::Fallback {
        reason, message, ..
    } = &missing_b
    else {
        panic!("expected missing features fallback, got {missing_b:?}");
    };
    assert_eq!(*reason, MixPlanFallbackReason::MissingFeatures);
    assert!(
        message.contains(&b.to_string()),
        "message should name the unanalysed track: {message}"
    );

    let no_plan: MixPlanResponse = ok_payload(engine.mix_plan(5, short, a));
    let MixPlanResponse::Fallback {
        reason, message, ..
    } = &no_plan
    else {
        panic!("expected no usable plan fallback, got {no_plan:?}");
    };
    assert_eq!(*reason, MixPlanFallbackReason::NoUsablePlan);
    assert!(
        message.contains(&short.to_string()),
        "message should name the outgoing track: {message}"
    );

    let missing = engine.mix_plan(6, 999_999_999, a);
    let error = missing.error.expect("unknown track error");
    assert_eq!(error.code, "track_not_found");
    assert!(!error.message.is_empty());

    let output = engine.finish();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}
