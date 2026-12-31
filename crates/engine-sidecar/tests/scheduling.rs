use autodj_protocol::{
    ANALYSIS_FAILED_EVENT, ANALYSIS_FINISHED_EVENT, ANALYSIS_PROGRESS_EVENT, AnalysisFailure,
    AnalysisProgress, LibraryListResponse, Message, TrackFeatures,
};

mod common;
use common::*;

fn terminal_track(message: &Message) -> Option<usize> {
    let Message::Event(event) = message else {
        return None;
    };
    match event.event.as_str() {
        ANALYSIS_FINISHED_EVENT => serde_json::from_value::<TrackFeatures>(event.data.clone())
            .ok()
            .map(|features| features.track_id),
        ANALYSIS_FAILED_EVENT => serde_json::from_value::<AnalysisFailure>(event.data.clone())
            .ok()
            .map(|failure| failure.track_id),
        _ => None,
    }
}

fn progress_track(message: &Message) -> Option<usize> {
    let Message::Event(event) = message else {
        return None;
    };
    if event.event != ANALYSIS_PROGRESS_EVENT {
        return None;
    }
    serde_json::from_value::<AnalysisProgress>(event.data.clone())
        .ok()
        .map(|progress| progress.track_id)
}

fn terminal_order(events: &[Message]) -> Vec<usize> {
    events.iter().filter_map(terminal_track).collect()
}

fn write_backlog(root: &std::path::Path) -> Vec<std::path::PathBuf> {
    // Long fixtures keep queued backlog work alive across the priority request's round trip.
    (0..3)
        .map(|index| {
            let path = root.join(format!("backlog-{index}.wav"));
            write_fixture_wav(&path, 32);
            path
        })
        .collect()
}

fn assert_priority_over_backlog(
    engine: &mut EngineProcess,
    backlog_ids: &[usize],
    priority_id: usize,
    label: &str,
) {
    // Older tracks observed terminating before the priority request was handled
    // may legitimately precede it; at most the one in-flight analysis may still do so.
    let already_terminated = engine
        .buffered_terminal_tracks()
        .into_iter()
        .filter(|track_id| backlog_ids.contains(track_id))
        .count();
    let mut requested_ids = backlog_ids.to_vec();
    requested_ids.push(priority_id);
    let events = engine.wait_for_analysis(&requested_ids);
    let order = terminal_order(&events);
    assert_eq!(
        order.len(),
        requested_ids.len(),
        "{label} terminal order: {order:?}"
    );
    let position = order
        .iter()
        .position(|&track_id| track_id == priority_id)
        .unwrap_or_else(|| panic!("{label} did not finish: {order:?}"));
    assert!(
        position <= already_terminated + 1,
        "{label} waited for more than the running analysis (already terminated: {already_terminated}): {order:?}"
    );
    assert_eq!(
        order
            .iter()
            .filter(|track_id| backlog_ids.contains(*track_id))
            .count(),
        backlog_ids.len(),
        "{label} backlog tracks: {order:?}"
    );
}

#[test]
fn import_resolves_and_appears_in_library_while_slow_analysis_is_in_flight() {
    let temp = TempDir::new("import-during-analysis");
    let root = temp.path();
    let slow = root.join("slow.wav");
    let requested = root.join("requested.wav");
    write_fixture_wav(&slow, 24);
    write_fixture_wav(&requested, 2);

    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import_ok(1, &[&slow]);
    let slow_id = imported.tracks[0].track_id;
    let accepted = engine.analyse_request(2, &[slow_id]);
    assert_eq!(accepted.queued, [slow_id]);

    let imported_requested = engine.import_ok(3, &[&requested]);
    let requested_id = imported_requested.tracks[0].track_id;

    let buffered = engine.drain_events();
    assert!(
        !buffered
            .iter()
            .any(|message| terminal_track(message) == Some(slow_id)),
        "import waited for the in-flight analysis: {buffered:?}"
    );

    let listed: LibraryListResponse = ok_payload(engine.library_list(4));
    assert!(
        listed
            .tracks
            .iter()
            .any(|track| track.track_id == requested_id),
        "imported track missing from Library: {listed:?}"
    );

    let events = engine.wait_for_analysis(&[slow_id]);
    assert!(
        events
            .iter()
            .any(|message| terminal_track(message) == Some(slow_id)),
        "slow analysis did not finish: {events:?}"
    );
    let output = engine.finish_clean();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}

#[test]
fn newly_imported_track_is_analysed_before_older_backlog() {
    let temp = TempDir::new("new-import-priority");
    let root = temp.path();
    let backlog = write_backlog(root);
    let requested = root.join("requested.wav");
    write_fixture_wav(&requested, 2);

    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import_ok(1, &[&backlog[0], &backlog[1], &backlog[2]]);
    let backlog_ids: Vec<usize> = imported.tracks.iter().map(|track| track.track_id).collect();
    let accepted = engine.analyse_request(2, &backlog_ids);
    assert_eq!(accepted.queued, backlog_ids);

    let imported_new = engine.import_ok(3, &[&requested]);
    let new_id = imported_new.tracks[0].track_id;
    let accepted = engine.analyse_request(4, &[new_id]);
    assert_eq!(accepted.queued, [new_id]);

    assert_priority_over_backlog(&mut engine, &backlog_ids, new_id, "new track");
    let output = engine.finish_clean();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}

#[test]
fn reanalysed_track_is_analysed_before_older_backlog() {
    let temp = TempDir::new("reanalyse-priority");
    let root = temp.path();
    let backlog = write_backlog(root);
    let target = root.join("target.wav");
    write_fixture_wav(&target, 2);

    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import_ok(1, &[&target, &backlog[0], &backlog[1], &backlog[2]]);
    let target_id = imported.tracks[0].track_id;
    let backlog_ids: Vec<usize> = imported.tracks[1..]
        .iter()
        .map(|track| track.track_id)
        .collect();
    engine.analyse_request(2, &[target_id]);
    engine.wait_for_analysis(&[target_id]);

    let accepted = engine.analyse_request(3, &backlog_ids);
    assert_eq!(accepted.queued, backlog_ids);
    let accepted = engine.reanalyse_request(4, &[target_id]);
    assert_eq!(accepted.queued, [target_id]);

    assert_priority_over_backlog(&mut engine, &backlog_ids, target_id, "reanalysed track");
    let output = engine.finish_clean();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}

#[test]
fn bulk_analysis_keeps_one_worker_and_does_not_interleave_tracks() {
    let temp = TempDir::new("single-worker");
    let root = temp.path();
    let tracks: Vec<_> = (0..3)
        .map(|index| {
            let path = root.join(format!("track-{index}.wav"));
            write_fixture_wav(&path, 8);
            path
        })
        .collect();

    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import_ok(1, &[&tracks[0], &tracks[1], &tracks[2]]);
    let ids: Vec<usize> = imported.tracks.iter().map(|track| track.track_id).collect();
    let accepted = engine.analyse_request(2, &ids);
    assert_eq!(accepted.queued, ids);
    let events = engine.wait_for_analysis(&ids);

    let mut active: Option<usize> = None;
    for message in &events {
        if let Some(track_id) = progress_track(message) {
            match active {
                Some(active_id) if active_id != track_id => {
                    panic!("tracks {active_id} and {track_id} were analysed at the same time")
                }
                _ => active = Some(track_id),
            }
        }
        if let Some(track_id) = terminal_track(message) {
            assert_eq!(
                active,
                Some(track_id),
                "terminal event for {track_id} while {active:?} was active"
            );
            active = None;
        }
    }
    assert_eq!(active, None, "analysis left a track active");
    assert_eq!(terminal_order(&events).len(), 3);
    let output = engine.finish_clean();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}
