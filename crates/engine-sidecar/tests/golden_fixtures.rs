use std::collections::HashSet;
use std::path::PathBuf;

use autodj_engine_sidecar::fixtures::{
    FixtureMarkerKind, FixturePlan, FixtureStart, ORDER_NAMES, compute_order, compute_plan,
    load_ordering, load_plans,
};

#[test]
fn order_names_match_opendj() {
    let names: Vec<&str> = opendj_engine::mix_order::ORDERS
        .into_iter()
        .map(|order| order.name())
        .collect();
    assert_eq!(names, ORDER_NAMES);
}

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

fn assert_plan_eq(case: &str, got: &Option<FixturePlan>, want: &Option<FixturePlan>) {
    match (got, want) {
        (None, None) => {}
        (Some(g), Some(w)) => {
            assert!((g.start - w.start).abs() <= 1e-9, "{case} plan start");
            assert!((g.end - w.end).abs() <= 1e-9, "{case} plan end");
            match (g.swap, w.swap) {
                (None, None) => {}
                (Some(a), Some(b)) => assert!((a - b).abs() <= 1e-9, "{case} plan swap"),
                other => panic!("{case} plan swap: got {other:?}"),
            }
            assert_eq!(g.from, w.from, "{case} plan from");
        }
        (None, Some(_)) | (Some(_), None) => panic!("{case} plan: got {got:?}, want {want:?}"),
    }
}

fn assert_ordering_fixture(file: &str, id_prefix: &str) {
    let fixture = load_ordering(&fixtures_dir().join(file)).expect("fixture");
    assert!(!fixture.tracks.is_empty(), "{file} tracks");
    assert!(!fixture.cases.is_empty(), "{file} cases");
    for track in &fixture.tracks {
        assert!(
            track.id.starts_with(id_prefix),
            "{file}: unexpected id {}",
            track.id
        );
    }
    for case in &fixture.cases {
        assert_eq!(
            case.orders.len(),
            ORDER_NAMES.len(),
            "{file} case {}",
            case.name
        );
        for name in ORDER_NAMES {
            let got = compute_order(
                &fixture.tracks,
                case.fixed,
                case.mixing,
                case.shuffle_seed,
                name,
            )
            .unwrap_or_else(|e| panic!("{file} {} {name}: {e}", case.name));
            let want = case
                .orders
                .get(name)
                .unwrap_or_else(|| panic!("{file} {} missing order {name}", case.name));
            assert_eq!(&got, want, "{file} {} order {name}", case.name);
            let mut seen = HashSet::new();
            assert_eq!(got.len(), fixture.tracks.len());
            for id in &got {
                assert!(
                    seen.insert(id),
                    "{file} {} {name}: duplicate {id}",
                    case.name
                );
            }
        }
    }
}

fn assert_plans_fixture(file: &str, id_prefix: &str) -> usize {
    let fixture = load_plans(&fixtures_dir().join(file)).expect("fixture");
    assert!(!fixture.tracks.is_empty(), "{file} tracks");
    assert!(!fixture.cases.is_empty(), "{file} cases");
    for track in &fixture.tracks {
        assert!(
            track.id.starts_with(id_prefix),
            "{file}: unexpected id {}",
            track.id
        );
    }
    let mut with_plan = 0;
    for case in &fixture.cases {
        let (in_point, plan) = compute_plan(&fixture.tracks, case)
            .unwrap_or_else(|e| panic!("{file} {}: {e}", case.name));
        assert!(
            (in_point - case.in_point).abs() <= 1e-9,
            "{file} {} in_point",
            case.name
        );
        assert_plan_eq(&case.name, &plan, &case.plan);
        if case.plan.is_some() {
            with_plan += 1;
        }
    }
    with_plan
}

#[test]
fn synthetic_ordering_fixture_matches_opendj_for_all_six_orders() {
    assert_ordering_fixture("ordering_synthetic.json", "synthetic:");
}

#[test]
fn recorded_ordering_fixture_matches_opendj_for_all_six_orders() {
    assert_ordering_fixture("ordering_recorded.json", "sha256:");
}

#[test]
fn synthetic_plan_fixture_matches_opendj_pipeline() {
    assert!(assert_plans_fixture("plans_synthetic.json", "synthetic:") > 0);
}

#[test]
fn recorded_plan_fixture_matches_opendj_pipeline() {
    assert!(assert_plans_fixture("plans_recorded.json", "sha256:") > 0);
}

#[test]
fn synthetic_plan_fixture_covers_every_plan_source() {
    let fixture = load_plans(&fixtures_dir().join("plans_synthetic.json")).expect("fixture");
    let sources: HashSet<FixtureStart> = fixture
        .cases
        .iter()
        .filter_map(|case| case.plan.as_ref().map(|plan| plan.from))
        .collect();
    for source in [
        FixtureStart::Outro,
        FixtureStart::Phrase,
        FixtureStart::Imported,
        FixtureStart::Paired,
    ] {
        assert!(sources.contains(&source), "missing plan source {source:?}");
    }
    assert!(
        fixture.cases.iter().any(|case| case.plan.is_none()),
        "missing no-plan case"
    );
    assert!(
        fixture
            .cases
            .iter()
            .any(|case| case.plan.as_ref().is_some_and(|plan| plan.swap.is_some())),
        "missing bass-swap case"
    );
}

fn assert_stable_id(id: &str) {
    if let Some(hex) = id.strip_prefix("sha256:") {
        assert_eq!(hex.len(), 64, "bad sha256 id {id}");
        assert!(
            hex.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
            "bad sha256 id {id}"
        );
    } else if let Some(name) = id.strip_prefix("synthetic:") {
        assert!(!name.is_empty(), "empty synthetic id");
        assert!(
            name.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
            "bad synthetic id {id}"
        );
    } else {
        panic!("unstable track id {id}");
    }
}

fn assert_markers(tracks: &[autodj_engine_sidecar::fixtures::FixtureTrack]) {
    const PHRASES: [&str; 7] = [
        "Intro",
        "Build",
        "Drop",
        "Breakdown",
        "Outro",
        "Chorus",
        "Verse",
    ];
    for track in tracks {
        for marker in &track.markers {
            match marker.kind {
                FixtureMarkerKind::Phrase => {
                    assert!(
                        PHRASES.contains(&marker.name.as_str()),
                        "phrase name {}",
                        marker.name
                    )
                }
                FixtureMarkerKind::Automix => {
                    assert!(
                        matches!(marker.name.as_str(), "fadeStart" | "realStart"),
                        "automix name {}",
                        marker.name
                    )
                }
            }
        }
    }
}

#[test]
fn all_committed_fixtures_use_stable_ids_and_closed_names() {
    for file in ["ordering_synthetic.json", "ordering_recorded.json"] {
        let fixture = load_ordering(&fixtures_dir().join(file)).expect("fixture");
        let mut ids = HashSet::new();
        for track in &fixture.tracks {
            assert_stable_id(&track.id);
            assert!(ids.insert(track.id.as_str()), "duplicate id {}", track.id);
            assert_markers(std::slice::from_ref(track));
        }
    }
    for file in ["plans_synthetic.json", "plans_recorded.json"] {
        let fixture = load_plans(&fixtures_dir().join(file)).expect("fixture");
        let mut ids = HashSet::new();
        for track in &fixture.tracks {
            assert_stable_id(&track.id);
            assert!(ids.insert(track.id.as_str()), "duplicate id {}", track.id);
            assert_markers(std::slice::from_ref(track));
        }
    }
}
