use autodj_protocol::{
    MIX_PLAN_METHOD, Message, MixPlan, MixPlanFallbackReason, MixPlanRequest, MixPlanResponse,
    MixPlanStart, PhraseFeatures,
};

fn mix_plan_fixture_lines() -> Vec<String> {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/protocol/mix_plan.jsonl");
    std::fs::read_to_string(path)
        .expect("read mix_plan fixture")
        .lines()
        .map(str::to_owned)
        .collect()
}

#[test]
fn mix_plan_request_and_planned_response_round_trip() {
    let request = Message::request(
        17,
        MIX_PLAN_METHOD,
        serde_json::to_value(MixPlanRequest {
            from_track_id: 1_000_000,
            to_track_id: 1_000_001,
        })
        .expect("encode mix_plan params"),
    );
    let Message::Request(parsed) =
        Message::from_json_line(&request.to_json_line()).expect("parse mix_plan request")
    else {
        panic!("expected request");
    };
    assert_eq!(parsed.method, MIX_PLAN_METHOD);
    let params: MixPlanRequest =
        serde_json::from_value(parsed.params).expect("mix_plan request params");
    assert_eq!(params.from_track_id, 1_000_000);
    assert_eq!(params.to_track_id, 1_000_001);

    let response = MixPlanResponse::Planned {
        from_track_id: 1_000_000,
        to_track_id: 1_000_001,
        plan: MixPlan {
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
        },
    };
    let encoded = serde_json::to_value(&response).expect("encode planned response");
    assert_eq!(encoded["status"], "planned");
    assert_eq!(encoded["plan"]["from"], "outro");
    assert_eq!(encoded["plan"]["from_phrase"]["kind"], "Outro");
    assert_eq!(encoded["plan"]["to_phrase"]["kind"], "Intro");
    let decoded: MixPlanResponse =
        serde_json::from_value(encoded).expect("decode planned response");
    assert_eq!(decoded, response);
}

#[test]
fn mix_plan_fallback_responses_round_trip() {
    for (reason, wire) in [
        (MixPlanFallbackReason::MissingFeatures, "missing_features"),
        (MixPlanFallbackReason::NoUsablePlan, "no_usable_plan"),
    ] {
        let response = MixPlanResponse::Fallback {
            from_track_id: 1_000_000,
            to_track_id: 1_000_002,
            reason,
            message: "explanation".into(),
        };
        let encoded = serde_json::to_value(&response).expect("encode fallback");
        assert_eq!(encoded["status"], "fallback");
        assert_eq!(encoded["reason"], wire);
        assert_eq!(encoded["message"], "explanation");
        let decoded: MixPlanResponse = serde_json::from_value(encoded).expect("decode fallback");
        assert_eq!(decoded, response);
    }
}

#[test]
fn mix_plan_fixture_lines_match_typed_messages() {
    let lines = mix_plan_fixture_lines();
    assert_eq!(lines.len(), 4);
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

    let Message::Request(request) = Message::from_json_line(&lines[0]).unwrap() else {
        panic!("expected mix_plan request");
    };
    assert_eq!(request.method, MIX_PLAN_METHOD);
    assert_eq!(
        serde_json::from_value::<MixPlanRequest>(request.params).expect("request params"),
        MixPlanRequest {
            from_track_id: 1_000_000,
            to_track_id: 1_000_001,
        }
    );

    let Message::Response(planned) = Message::from_json_line(&lines[1]).unwrap() else {
        panic!("expected planned response");
    };
    let planned: MixPlanResponse =
        serde_json::from_value(planned.ok.expect("planned payload")).expect("planned response");
    let MixPlanResponse::Planned {
        from_track_id,
        to_track_id,
        plan,
    } = planned
    else {
        panic!("expected planned response");
    };
    assert_eq!((from_track_id, to_track_id), (1_000_000, 1_000_001));
    assert_eq!(plan.start, 160.0);
    assert_eq!(plan.end, 192.0);
    assert_eq!(plan.from, MixPlanStart::Outro);
    assert_eq!(plan.in_point, 0.0);
    assert_eq!(plan.from_phrase.expect("outgoing phrase").kind, "Outro");
    assert_eq!(plan.to_phrase.expect("incoming phrase").kind, "Intro");

    let fallbacks: Vec<MixPlanResponse> = lines[2..]
        .iter()
        .map(|line| match Message::from_json_line(line).unwrap() {
            Message::Response(response) => {
                serde_json::from_value(response.ok.expect("fallback payload"))
                    .expect("fallback response")
            }
            other => panic!("expected fallback response, got {other:?}"),
        })
        .collect();
    assert!(matches!(
        &fallbacks[0],
        MixPlanResponse::Fallback {
            reason: MixPlanFallbackReason::MissingFeatures,
            message,
            ..
        } if !message.is_empty()
    ));
    assert!(matches!(
        &fallbacks[1],
        MixPlanResponse::Fallback {
            reason: MixPlanFallbackReason::NoUsablePlan,
            message,
            ..
        } if !message.is_empty()
    ));
}
