use autodj_protocol::{
    ARM_METHOD, ArmMode, ArmRequest, ArmResponse, Message, MixPlan, MixPlanStart, PhraseFeatures,
    TRANSITION_FINISHED_EVENT, TRANSITION_PROGRESS_EVENT, TransitionFinishedEvent,
    TransitionProgressEvent,
};

fn transition_fixture_lines() -> Vec<String> {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/protocol/transition.jsonl");
    std::fs::read_to_string(path)
        .expect("read transition fixture")
        .lines()
        .map(str::to_owned)
        .collect()
}

fn sample_plan() -> MixPlan {
    MixPlan {
        start: 160.0,
        end: 192.0,
        swap: None,
        from: MixPlanStart::Outro,
        in_point: 0.0,
        from_phrase: Some(PhraseFeatures {
            start: 160.0,
            end: 192.0,
            kind: "Outro".into(),
            energy: 4,
        }),
        to_phrase: Some(PhraseFeatures {
            start: 0.0,
            end: 32.0,
            kind: "Intro".into(),
            energy: 3,
        }),
    }
}

#[test]
fn transition_fixture_lines_round_trip_through_json_lines() {
    let lines = transition_fixture_lines();
    assert_eq!(lines.len(), 6);
    for line in &lines {
        let expected: serde_json::Value =
            serde_json::from_str(line).expect("fixture line is valid JSON");
        let message = Message::from_json_line(line).expect("fixture line is protocol JSON");
        let encoded: serde_json::Value =
            serde_json::from_str(&message.to_json_line()).expect("encoded fixture JSON");
        assert_eq!(encoded, expected, "round-trip mismatch for {line}");
    }
}

#[test]
fn arm_requests_decode_phrase_plan_and_default_fade() {
    let lines = transition_fixture_lines();
    let Message::Request(planned) = Message::from_json_line(&lines[0]).unwrap() else {
        panic!("expected arm request");
    };
    assert_eq!(planned.method, ARM_METHOD);
    let params: ArmRequest = serde_json::from_value(planned.params).expect("arm params");
    assert_eq!(params.track_id, 1_000_001);
    assert_eq!(params.plan, Some(sample_plan()));

    let Message::Request(default_fade) = Message::from_json_line(&lines[1]).unwrap() else {
        panic!("expected default fade arm request");
    };
    let params: ArmRequest = serde_json::from_value(default_fade.params).expect("arm params");
    assert_eq!(params.track_id, 1_000_002);
    assert_eq!(params.plan, None);

    let omitted: ArmRequest =
        serde_json::from_value(serde_json::json!({"track_id": 7})).expect("omitted plan");
    assert_eq!(
        omitted,
        ArmRequest {
            track_id: 7,
            plan: None
        }
    );
}

#[test]
fn arm_response_fixtures_decode_phrase_and_default_fade() {
    let lines = transition_fixture_lines();
    let Message::Response(planned) = Message::from_json_line(&lines[2]).unwrap() else {
        panic!("expected arm response");
    };
    let planned: ArmResponse =
        serde_json::from_value(planned.ok.expect("ok payload")).expect("arm response");
    assert_eq!(
        planned,
        ArmResponse {
            deck: 1,
            track_id: 1_000_001,
            mode: ArmMode::PhrasePlan,
            mix_point: 160.0,
            mix_end: 192.0,
            plan: Some(sample_plan()),
            warning: None,
        }
    );

    let Message::Response(fallback) = Message::from_json_line(&lines[3]).unwrap() else {
        panic!("expected default fade arm response");
    };
    let fallback: ArmResponse =
        serde_json::from_value(fallback.ok.expect("ok payload")).expect("arm response");
    assert_eq!(fallback.deck, 1);
    assert_eq!(fallback.track_id, 1_000_002);
    assert_eq!(fallback.mode, ArmMode::DefaultFade);
    assert_eq!((fallback.mix_point, fallback.mix_end), (178.0, 180.0));
    assert_eq!(fallback.plan, None);
    assert_eq!(
        fallback.warning.as_deref(),
        Some("track 1000002 has not been analysed; using Default fade")
    );
}

#[test]
fn transition_events_remain_valid_after_arming() {
    let lines = transition_fixture_lines();
    let Message::Event(progress) = Message::from_json_line(&lines[4]).unwrap() else {
        panic!("expected progress event");
    };
    assert_eq!(progress.event, TRANSITION_PROGRESS_EVENT);
    let progress: TransitionProgressEvent =
        serde_json::from_value(progress.data).expect("progress payload");
    assert_eq!(progress.from_track_id, Some(1_000_000));
    assert_eq!(progress.to_track_id, 1_000_001);
    assert_eq!(progress.progress, 0.0);

    let Message::Event(finished) = Message::from_json_line(&lines[5]).unwrap() else {
        panic!("expected finished event");
    };
    assert_eq!(finished.event, TRANSITION_FINISHED_EVENT);
    let finished: TransitionFinishedEvent =
        serde_json::from_value(finished.data).expect("finished payload");
    assert_eq!(finished.from_track_id, Some(1_000_000));
    assert_eq!(finished.to_track_id, 1_000_001);
}
