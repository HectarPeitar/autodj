use std::thread;
use std::time::Duration;

use autodj_protocol::{
    ANALYSIS_FAILED_EVENT, ANALYSIS_FINISHED_EVENT, AnalysisFailure, ArmMode, ArmResponse,
    DISARM_METHOD, Message, MixPlan, MixPlanFallbackReason, MixPlanResponse, MixPlanStart,
    NEXT_METHOD, PlayResponse, PlaybackPositionEvent, PlaybackStateEvent, PreloadResponse,
    STOP_METHOD, TRANSITION_FINISHED_EVENT, TRANSITION_PROGRESS_EVENT, TrackFeatures,
    TransitionFinishedEvent, TransitionProgressEvent, TransportState,
};

mod common;
use common::*;

fn transition_finished(message: &Message) -> Option<TransitionFinishedEvent> {
    let Message::Event(event) = message else {
        return None;
    };
    (event.event == TRANSITION_FINISHED_EVENT)
        .then(|| serde_json::from_value(event.data.clone()).expect("finished payload"))
}

fn transition_progress(message: &Message) -> Option<TransitionProgressEvent> {
    let Message::Event(event) = message else {
        return None;
    };
    (event.event == TRANSITION_PROGRESS_EVENT)
        .then(|| serde_json::from_value(event.data.clone()).expect("progress payload"))
}

fn sample_plan(start: f64, end: f64) -> MixPlan {
    MixPlan {
        start,
        end,
        swap: Some((start + end) / 2.0),
        from: MixPlanStart::Outro,
        in_point: 0.0,
        from_phrase: None,
        to_phrase: None,
    }
}

/// Pauses, seeks while the deck is still, and resumes. Seeking while the
/// audio thread is processing a buffer can be overwritten, so settle
/// between the steps.
fn pause_seek_resume(engine: &mut EngineProcess, base_id: u64, position: f64) {
    let paused: PlaybackStateEvent = ok_payload(engine.pause(base_id));
    assert_eq!(paused.state, TransportState::Paused);
    thread::sleep(Duration::from_millis(100));
    let _ = engine.seek(base_id + 1, position);
    thread::sleep(Duration::from_millis(100));
    let resumed: PlaybackStateEvent = ok_payload(engine.resume(base_id + 2));
    assert_eq!(resumed.state, TransportState::Playing);
}

fn analyse_features(
    engine: &mut EngineProcess,
    id: u64,
    track_ids: &[usize],
) -> Vec<TrackFeatures> {
    let accepted = engine.analyse_request(id, track_ids);
    assert_eq!(accepted.queued, track_ids);
    let mut features = Vec::new();
    for message in engine.wait_for_analysis(track_ids) {
        let Message::Event(event) = message else {
            continue;
        };
        if event.event == ANALYSIS_FINISHED_EVENT {
            features.push(serde_json::from_value(event.data).expect("features payload"));
        } else if event.event == ANALYSIS_FAILED_EVENT {
            let failure: AnalysisFailure =
                serde_json::from_value(event.data).expect("failure payload");
            panic!(
                "analysis failed for {}: {}",
                failure.track_id, failure.message
            );
        }
    }
    features
}

#[test]
fn arm_phrase_plan_preloads_next_and_transitions_at_mix_point() {
    let temp = TempDir::new("phrase-plan");
    let root = temp.path();
    let a_path = root.join("a.wav");
    let b_path = root.join("b.wav");
    write_fixture_wav(&a_path, 2);
    write_fixture_wav(&b_path, 2);
    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import_ok(1, &[&a_path, &b_path]);
    let (a, b) = (imported.tracks[0].track_id, imported.tracks[1].track_id);
    let _ = analyse_features(&mut engine, 2, &[a, b]);

    let _: PlayResponse = ok_payload(engine.play(3, a));
    engine.wait_for_state(Duration::from_secs(5), |state| {
        state.state == TransportState::Playing && state.track_id == Some(a)
    });
    let mut plan = sample_plan(1.0, 1.4);
    plan.in_point = 0.6;
    let armed: ArmResponse = ok_payload(engine.arm(4, b, Some(plan.clone())));
    assert_eq!(armed.deck, 1);
    assert_eq!(armed.track_id, b);
    assert_eq!(armed.mode, ArmMode::PhrasePlan);
    assert_eq!((armed.mix_point, armed.mix_end), (1.0, 1.4));
    assert_eq!((armed.in_point, armed.in_end), (0.6, 1.0));
    assert_eq!(armed.plan, Some(plan));
    assert_eq!(armed.warning, None);
    engine.wait_for_state(Duration::from_secs(5), |state| {
        state.preloaded_track_id == Some(b) && state.track_id == Some(a)
    });

    let _ = engine.seek(5, 0.8);
    let progress = engine.wait_for_event(Duration::from_secs(5), |message| {
        transition_progress(message)
            .is_some_and(|p| p.from_track_id == Some(a) && p.to_track_id == b && p.progress > 0.0)
    });
    assert!(transition_progress(&progress).is_some());
    let finished = engine.wait_for_event(Duration::from_secs(5), |message| {
        transition_finished(message)
            .is_some_and(|f| f.from_track_id == Some(a) && f.to_track_id == b)
    });
    assert_eq!(
        transition_finished(&finished)
            .expect("finished event")
            .to_track_id,
        b
    );
    let now_playing = engine.wait_for_state(Duration::from_secs(5), |state| {
        state.state == TransportState::Playing && state.track_id == Some(b)
    });
    assert_eq!(now_playing.deck, Some(1));
    assert_eq!(now_playing.preloaded_track_id, None);
    assert!(
        now_playing.position >= 0.5,
        "incoming deck should have started at the plan's in point: {}",
        now_playing.position
    );

    let _: PlaybackStateEvent = ok_payload(engine.request(6, STOP_METHOD, serde_json::json!({})));
    let output = engine.finish();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}

#[test]
fn disarm_cancels_the_preloaded_armed_transition_before_it_fires() {
    let temp = TempDir::new("disarm");
    let root = temp.path();
    let a_path = root.join("a.wav");
    let b_path = root.join("b.wav");
    write_fixture_wav(&a_path, 2);
    write_fixture_wav(&b_path, 2);
    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import_ok(1, &[&a_path, &b_path]);
    let (a, b) = (imported.tracks[0].track_id, imported.tracks[1].track_id);
    let _ = analyse_features(&mut engine, 2, &[a, b]);

    let _: PlayResponse = ok_payload(engine.play(3, a));
    engine.wait_for_state(Duration::from_secs(5), |state| {
        state.state == TransportState::Playing && state.track_id == Some(a)
    });
    let armed: ArmResponse = ok_payload(engine.arm(4, b, Some(sample_plan(0.8, 1.2))));
    assert_eq!(armed.mode, ArmMode::PhrasePlan);
    engine.wait_for_state(Duration::from_secs(5), |state| {
        state.preloaded_track_id == Some(b)
    });

    let disarmed: PlaybackStateEvent =
        ok_payload(engine.request(5, DISARM_METHOD, serde_json::json!({})));
    assert_eq!(disarmed.state, TransportState::Playing);
    assert_eq!(disarmed.track_id, Some(a));
    assert_eq!(disarmed.preloaded_track_id, None);
    let next = engine.request(6, NEXT_METHOD, serde_json::json!({}));
    assert_eq!(next.error.expect("cancelled preload is gone").code, "nothing_preloaded");

    let _ = engine.seek(7, 1.1);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut saw_position_past_mix = false;
    while std::time::Instant::now() < deadline && !saw_position_past_mix {
        let Some(message) = engine.next_event(Duration::from_millis(100)) else {
            continue;
        };
        let Message::Event(event) = message else {
            continue;
        };
        assert_ne!(
            event.event, TRANSITION_PROGRESS_EVENT,
            "disarmed transition must not progress: {event:?}"
        );
        assert_ne!(
            event.event, TRANSITION_FINISHED_EVENT,
            "disarmed transition must not finish: {event:?}"
        );
        if event.event == autodj_protocol::PLAYBACK_POSITION_EVENT {
            let position: PlaybackPositionEvent =
                serde_json::from_value(event.data).expect("position payload");
            if position.track_id == a && position.position >= 1.3 {
                saw_position_past_mix = true;
            }
        }
    }
    assert!(saw_position_past_mix, "outgoing track should keep playing past the cancelled mix point");
    let _: PlaybackStateEvent = ok_payload(engine.request(8, STOP_METHOD, serde_json::json!({})));
    let output = engine.finish();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}

#[test]
fn arm_unusable_plan_falls_back_to_default_fade_with_warning_and_completes() {
    let temp = TempDir::new("unusable-plan");
    let root = temp.path();
    let a_path = root.join("a.wav");
    let b_path = root.join("b.wav");
    write_fixture_wav(&a_path, 2);
    write_fixture_wav(&b_path, 2);
    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import_ok(1, &[&a_path, &b_path]);
    let (a, b) = (imported.tracks[0].track_id, imported.tracks[1].track_id);
    let _ = analyse_features(&mut engine, 2, &[a, b]);

    let _: PlayResponse = ok_payload(engine.play(3, a));
    engine.wait_for_state(Duration::from_secs(5), |state| {
        state.state == TransportState::Playing && state.track_id == Some(a)
    });
    let _ = engine.seek(4, 3.5);
    let armed: ArmResponse = ok_payload(engine.arm(5, b, Some(sample_plan(8.0, 9.0))));
    assert_eq!(armed.mode, ArmMode::DefaultFade);
    assert_eq!(armed.deck, 1);
    assert_eq!(armed.track_id, b);
    assert_eq!(armed.plan, None);
    assert!(
        armed.mix_end > armed.mix_point && armed.mix_end <= 4.0 + 1e-3,
        "default fade points: {}..{}",
        armed.mix_point,
        armed.mix_end
    );
    let warning = armed.warning.expect("fallback warning");
    assert!(warning.contains("unusable"), "warning: {warning}");
    assert!(warning.contains("Default fade"), "warning: {warning}");

    engine.wait_for_event(Duration::from_secs(15), |message| {
        transition_finished(message)
            .is_some_and(|f| f.from_track_id == Some(a) && f.to_track_id == b)
    });
    let now_playing = engine.wait_for_state(Duration::from_secs(15), |state| {
        state.state == TransportState::Playing && state.track_id == Some(b)
    });
    assert_eq!(now_playing.deck, Some(1));

    let _: PlaybackStateEvent = ok_payload(engine.request(6, STOP_METHOD, serde_json::json!({})));
    let output = engine.finish();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}

#[test]
fn arm_missing_analysis_uses_default_fade_with_warning_and_completes() {
    let temp = TempDir::new("missing-analysis");
    let root = temp.path();
    let a_path = root.join("a.wav");
    let b_path = root.join("b.wav");
    write_wav(&a_path, 2.0);
    write_wav(&b_path, 2.0);
    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import_ok(1, &[&a_path, &b_path]);
    let (a, b) = (imported.tracks[0].track_id, imported.tracks[1].track_id);

    let _: PlayResponse = ok_payload(engine.play(2, a));
    engine.wait_for_state(Duration::from_secs(5), |state| {
        state.state == TransportState::Playing && state.track_id == Some(a)
    });
    let armed: ArmResponse = ok_payload(engine.arm(3, b, None));
    assert_eq!(armed.mode, ArmMode::DefaultFade);
    assert_eq!(armed.deck, 1);
    assert_eq!(armed.track_id, b);
    assert_eq!(armed.plan, None);
    assert!(
        (armed.mix_end - 2.0).abs() < 0.1,
        "default fade end: {}",
        armed.mix_end
    );
    assert_eq!(
        armed.fallback_reason,
        Some(MixPlanFallbackReason::MissingFeatures)
    );
    let warning = armed.warning.expect("missing analysis warning");
    assert!(warning.contains(&a.to_string()), "warning: {warning}");
    assert!(warning.contains(&b.to_string()), "warning: {warning}");
    assert!(warning.contains("not been analysed"), "warning: {warning}");

    engine.wait_for_event(Duration::from_secs(15), |message| {
        transition_finished(message)
            .is_some_and(|f| f.from_track_id == Some(a) && f.to_track_id == b)
    });
    let now_playing = engine.wait_for_state(Duration::from_secs(15), |state| {
        state.state == TransportState::Playing && state.track_id == Some(b)
    });
    assert_eq!(now_playing.deck, Some(1));

    let _: PlaybackStateEvent = ok_payload(engine.request(4, STOP_METHOD, serde_json::json!({})));
    let output = engine.finish();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}

#[test]
fn next_starts_a_fresh_transition_at_the_nearest_phrase_boundary() {
    let temp = TempDir::new("next-boundary");
    let root = temp.path();
    let a_path = root.join("a.wav");
    let b_path = root.join("b.wav");
    write_fixture_wav(&a_path, 24);
    write_fixture_wav(&b_path, 24);
    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import_ok(1, &[&a_path, &b_path]);
    let (a, b) = (imported.tracks[0].track_id, imported.tracks[1].track_id);
    let analysed = analyse_features(&mut engine, 2, &[a, b]);
    let a_features = analysed
        .iter()
        .find(|features| features.track_id == a)
        .expect("outgoing features")
        .clone();
    let response: MixPlanResponse = ok_payload(engine.mix_plan(3, a, b));
    let plan = match response {
        MixPlanResponse::Planned { plan, .. } => plan,
        other => panic!("expected a phrase plan, got {other:?}"),
    };
    let length = plan.end - plan.start;
    let duration = a_features.duration;
    let boundary = a_features
        .phrases
        .iter()
        .map(|phrase| phrase.start)
        .filter(|&start| start > 0.0 && start + length <= duration)
        .min_by(f64::total_cmp)
        .expect("a phrase boundary with room for the mix");

    let _: PlayResponse = ok_payload(engine.play(4, a));
    engine.wait_for_state(Duration::from_secs(5), |state| {
        state.state == TransportState::Playing && state.track_id == Some(a)
    });
    let _: PreloadResponse = ok_payload(engine.preload(5, b));
    engine.wait_for_state(Duration::from_secs(5), |state| {
        state.preloaded_track_id == Some(b)
    });
    pause_seek_resume(&mut engine, 6, boundary - 2.0);
    let armed: ArmResponse = ok_payload(engine.next(9));
    assert_eq!(armed.deck, 1);
    assert_eq!(armed.track_id, b);
    assert_eq!(armed.mode, ArmMode::PhrasePlan);
    assert!(
        (armed.mix_point - boundary).abs() < 1e-3,
        "mix point {} should be the nearest boundary {boundary}",
        armed.mix_point
    );
    assert!(
        (armed.mix_end - (boundary + length)).abs() < 1e-3,
        "mix end {} should fit the plan length {length}",
        armed.mix_end
    );
    assert!(armed.mix_end <= duration + 1e-3, "mix ends past the track");
    assert_eq!(armed.warning, None);
    assert_eq!(armed.in_point, plan.in_point);
    assert!((armed.in_end - (plan.in_point + length)).abs() < 1e-6);
    let chosen = armed.plan.expect("chosen phrase plan");
    assert!((chosen.start - boundary).abs() < 1e-3);
    assert_eq!(chosen.in_point, plan.in_point);
    assert_eq!(chosen.to_phrase, plan.to_phrase);

    // The chosen boundary is still ahead; jumping near the mix end lets the
    // armed transition start and finish without waiting out the whole mix.
    pause_seek_resume(&mut engine, 10, armed.mix_end - 0.2);
    let progress = engine.wait_for_event(Duration::from_secs(5), |message| {
        transition_progress(message)
            .is_some_and(|p| p.from_track_id == Some(a) && p.to_track_id == b)
    });
    assert!(transition_progress(&progress).is_some());
    let finished = engine.wait_for_event(Duration::from_secs(5), |message| {
        transition_finished(message)
            .is_some_and(|f| f.from_track_id == Some(a) && f.to_track_id == b)
    });
    assert!(transition_finished(&finished).is_some());
    let now_playing = engine.wait_for_state(Duration::from_secs(5), |state| {
        state.state == TransportState::Playing && state.track_id == Some(b)
    });
    assert_eq!(now_playing.deck, Some(1));

    let _: PlaybackStateEvent = ok_payload(engine.request(13, STOP_METHOD, serde_json::json!({})));
    let output = engine.finish();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}

#[test]
fn next_without_a_fitting_boundary_falls_back_to_default_fade_with_warning() {
    let temp = TempDir::new("next-no-fit");
    let root = temp.path();
    let a_path = root.join("a.wav");
    let b_path = root.join("b.wav");
    write_fixture_wav(&a_path, 24);
    write_fixture_wav(&b_path, 24);
    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import_ok(1, &[&a_path, &b_path]);
    let (a, b) = (imported.tracks[0].track_id, imported.tracks[1].track_id);
    let analysed = analyse_features(&mut engine, 2, &[a, b]);
    let a_features = analysed
        .iter()
        .find(|features| features.track_id == a)
        .expect("outgoing features")
        .clone();
    let response: MixPlanResponse = ok_payload(engine.mix_plan(3, a, b));
    let plan = match response {
        MixPlanResponse::Planned { plan, .. } => plan,
        other => panic!("expected a phrase plan, got {other:?}"),
    };
    let _ = plan;
    let duration = a_features.duration;
    // Leave enough runway for loading the pair before playback reaches the end.
    let position = duration - 5.0;

    let _: PlayResponse = ok_payload(engine.play(4, a));
    engine.wait_for_state(Duration::from_secs(5), |state| {
        state.state == TransportState::Playing && state.track_id == Some(a)
    });
    let _: PreloadResponse = ok_payload(engine.preload(5, b));
    engine.wait_for_state(Duration::from_secs(5), |state| {
        state.preloaded_track_id == Some(b)
    });
    pause_seek_resume(&mut engine, 6, position);
    let armed: ArmResponse = ok_payload(engine.next(9));
    assert_eq!(armed.mode, ArmMode::DefaultFade);
    assert_eq!(armed.deck, 1);
    assert_eq!(armed.track_id, b);
    assert_eq!(armed.plan, None);
    assert_eq!(armed.in_point, 0.0);
    assert!((armed.in_end - (armed.mix_end - armed.mix_point)).abs() < 1e-6);
    assert!(
        armed.mix_point >= position - 0.1 && armed.mix_end > armed.mix_point,
        "fallback fade points: {}..{}",
        armed.mix_point,
        armed.mix_end
    );
    assert!(armed.mix_end <= duration + 0.5);
    assert_eq!(
        armed.fallback_reason,
        Some(MixPlanFallbackReason::NoUsablePlan)
    );
    let warning = armed.warning.expect("no-fit warning");
    assert!(warning.contains("phrase boundary"), "warning: {warning}");
    assert!(warning.contains("Default fade"), "warning: {warning}");

    engine.wait_for_event(Duration::from_secs(15), |message| {
        transition_finished(message)
            .is_some_and(|f| f.from_track_id == Some(a) && f.to_track_id == b)
    });
    let now_playing = engine.wait_for_state(Duration::from_secs(15), |state| {
        state.state == TransportState::Playing && state.track_id == Some(b)
    });
    assert_eq!(now_playing.deck, Some(1));

    let _: PlaybackStateEvent = ok_payload(engine.request(10, STOP_METHOD, serde_json::json!({})));
    let output = engine.finish();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}

#[test]
fn next_missing_analysis_uses_default_fade_with_warning() {
    let temp = TempDir::new("next-missing-analysis");
    let root = temp.path();
    let a_path = root.join("a.wav");
    let b_path = root.join("b.wav");
    write_wav(&a_path, 4.0);
    write_wav(&b_path, 4.0);
    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import_ok(1, &[&a_path, &b_path]);
    let (a, b) = (imported.tracks[0].track_id, imported.tracks[1].track_id);

    let _: PlayResponse = ok_payload(engine.play(2, a));
    engine.wait_for_state(Duration::from_secs(5), |state| {
        state.state == TransportState::Playing && state.track_id == Some(a)
    });
    let _: PreloadResponse = ok_payload(engine.preload(3, b));
    engine.wait_for_state(Duration::from_secs(5), |state| {
        state.preloaded_track_id == Some(b)
    });
    let armed: ArmResponse = ok_payload(engine.next(4));
    assert_eq!(armed.mode, ArmMode::DefaultFade);
    assert_eq!(armed.deck, 1);
    assert_eq!(armed.track_id, b);
    assert_eq!(armed.plan, None);
    assert!(armed.mix_end > armed.mix_point && armed.mix_end <= 4.5);
    assert_eq!(armed.in_point, 0.0);
    assert!((armed.in_end - (armed.mix_end - armed.mix_point)).abs() < 1e-6);
    assert_eq!(
        armed.fallback_reason,
        Some(MixPlanFallbackReason::MissingFeatures)
    );
    let warning = armed.warning.expect("missing analysis warning");
    assert!(warning.contains(&a.to_string()), "warning: {warning}");
    assert!(warning.contains(&b.to_string()), "warning: {warning}");
    assert!(warning.contains("not been analysed"), "warning: {warning}");

    engine.wait_for_event(Duration::from_secs(15), |message| {
        transition_finished(message)
            .is_some_and(|f| f.from_track_id == Some(a) && f.to_track_id == b)
    });
    let now_playing = engine.wait_for_state(Duration::from_secs(15), |state| {
        state.state == TransportState::Playing && state.track_id == Some(b)
    });
    assert_eq!(now_playing.deck, Some(1));

    let _: PlaybackStateEvent = ok_payload(engine.request(5, STOP_METHOD, serde_json::json!({})));
    let output = engine.finish();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}

#[test]
fn arm_reports_errors_for_no_playback_and_missing_track() {
    let temp = TempDir::new("errors");
    let root = temp.path();
    let a_path = root.join("a.wav");
    write_wav(&a_path, 4.0);
    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import_ok(1, &[&a_path]);
    let a = imported.tracks[0].track_id;

    let no_playback = engine.arm(2, a, None);
    assert!(no_playback.ok.is_none());
    assert_eq!(
        no_playback.error.expect("error response").code,
        "not_playing"
    );

    let _: PlayResponse = ok_payload(engine.play(3, a));
    engine.wait_for_state(Duration::from_secs(5), |state| {
        state.state == TransportState::Playing && state.track_id == Some(a)
    });
    let missing = engine.arm(4, 999_999, None);
    assert!(missing.ok.is_none());
    assert_eq!(
        missing.error.expect("error response").code,
        "track_not_found"
    );

    let _: PlaybackStateEvent = ok_payload(engine.request(5, STOP_METHOD, serde_json::json!({})));
    let output = engine.finish();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}
