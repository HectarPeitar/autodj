use autodj_protocol::{
    ANALYSIS_FAILED_EVENT, ANALYSIS_FINISHED_EVENT, ANALYSIS_PROGRESS_EVENT, AnalysisFailure,
    AnalysisProgress, AnalysisStatus, LibraryListResponse, Message, TrackFeatures,
};

mod common;
use common::*;

fn library_list(engine: &mut EngineProcess, id: u64) -> LibraryListResponse {
    let response = engine.library_list(id);
    assert!(
        response.error.is_none(),
        "library_list error: {:?}",
        response.error
    );
    ok_payload(response)
}

fn event_kinds(events: &[Message]) -> Vec<&str> {
    events
        .iter()
        .filter_map(|message| match message {
            Message::Event(event) => Some(event.event.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn import_and_analysis_metadata_survives_restart_and_reuses_stored_features() {
    let temp = TempDir::new("library-persist");
    let root = temp.path();
    let tagged = root.join("tagged.wav");
    write_fixture_wav_with_tags(
        &tagged,
        2,
        Some("  artist-tag  "),
        Some("Title Tag"),
        Some("Album Tag"),
    );

    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import_ok(1, &[&tagged]);
    assert_eq!(imported.tracks.len(), 1);
    let track_id = imported.tracks[0].track_id;

    let listed = library_list(&mut engine, 2);
    assert_eq!(listed.tracks.len(), 1);
    let track = &listed.tracks[0];
    assert_eq!(track.track_id, track_id);
    assert_eq!(track.title, "Title Tag");
    assert_eq!(track.artist.as_deref(), Some("artist-tag"));
    assert_eq!(track.album.as_deref(), Some("Album Tag"));
    assert_eq!(track.analysis_status, AnalysisStatus::Unanalysed);

    let accepted = engine.analyse_request(3, &[track_id]);
    assert_eq!(accepted.queued, [track_id]);
    let events = engine.wait_for_analysis(&[track_id]);
    let features: TrackFeatures = events
        .iter()
        .find_map(|message| match message {
            Message::Event(event) if event.event == ANALYSIS_FINISHED_EVENT => {
                serde_json::from_value(event.data.clone()).ok()
            }
            _ => None,
        })
        .expect("finished feature record");
    assert_eq!(features.title.as_deref(), Some("Title Tag"));
    assert_eq!(features.artist.as_deref(), Some("artist-tag"));
    assert_eq!(features.album.as_deref(), Some("Album Tag"));

    let listed = library_list(&mut engine, 4);
    let track = &listed.tracks[0];
    assert_eq!(track.analysis_status, AnalysisStatus::Analysed);
    assert_eq!(track.energy_rating, features.energy_rating);
    assert_eq!(track.title, "Title Tag");
    assert_eq!(track.album.as_deref(), Some("Album Tag"));
    let output = engine.finish_clean();
    assert!(output.status.success(), "stderr: {}", output.stderr);

    let mut restarted = EngineProcess::spawn(root);
    let listed = library_list(&mut restarted, 1);
    assert_eq!(listed.tracks.len(), 1);
    assert_eq!(listed.tracks[0].track_id, track_id);
    assert_eq!(listed.tracks[0].analysis_status, AnalysisStatus::Analysed);
    assert_eq!(listed.tracks[0].title, "Title Tag");
    assert_eq!(listed.tracks[0].artist.as_deref(), Some("artist-tag"));

    let accepted = restarted.analyse_request(2, &[track_id]);
    assert_eq!(accepted.queued, [track_id]);
    let events = restarted.wait_for_analysis(&[track_id]);
    let kinds = event_kinds(&events);
    assert!(
        kinds.contains(&ANALYSIS_FINISHED_EVENT),
        "stored features must be returned: {kinds:?}"
    );
    assert!(
        !kinds.contains(&ANALYSIS_PROGRESS_EVENT),
        "ordinary analyse must not re-run decoding for stored features: {kinds:?}"
    );
    let output = restarted.finish_clean();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}

#[test]
fn unanalysed_track_title_falls_back_to_file_stem() {
    let temp = TempDir::new("library-stem");
    let root = temp.path();
    let wav = root.join("stem-fallback.wav");
    write_fixture_wav(&wav, 2);

    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import_ok(1, &[&wav]);
    let track_id = imported.tracks[0].track_id;
    let listed = library_list(&mut engine, 2);
    assert_eq!(listed.tracks[0].track_id, track_id);
    assert_eq!(listed.tracks[0].title, "stem-fallback");
    assert_eq!(listed.tracks[0].analysis_status, AnalysisStatus::Unanalysed);
    let output = engine.finish_clean();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}

#[test]
fn failed_analysis_is_surfaced_and_reanalyse_forces_a_fresh_run() {
    let temp = TempDir::new("library-failed");
    let root = temp.path();
    let bad = root.join("bad.wav");
    std::fs::write(&bad, b"not decodable audio").expect("write bad wav");
    let unanalysed = root.join("unanalysed.wav");
    write_fixture_wav(&unanalysed, 2);

    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import_ok(1, &[&bad, &unanalysed]);
    let bad_id = imported.tracks[0].track_id;
    let unanalysed_id = imported.tracks[1].track_id;
    engine.analyse_request(2, &[bad_id]);
    let events = engine.wait_for_analysis(&[bad_id]);
    let failure: AnalysisFailure = events
        .iter()
        .find_map(|message| match message {
            Message::Event(event) if event.event == ANALYSIS_FAILED_EVENT => {
                serde_json::from_value(event.data.clone()).ok()
            }
            _ => None,
        })
        .expect("analysis failure event");
    assert_eq!(failure.track_id, bad_id);

    let listed = library_list(&mut engine, 3);
    let bad_track = listed
        .tracks
        .iter()
        .find(|track| track.track_id == bad_id)
        .unwrap();
    assert_eq!(
        bad_track.analysis_status,
        AnalysisStatus::Failed {
            message: failure.message.clone()
        }
    );
    let unanalysed_track = listed
        .tracks
        .iter()
        .find(|track| track.track_id == unanalysed_id)
        .unwrap();
    assert_eq!(unanalysed_track.analysis_status, AnalysisStatus::Unanalysed);

    let accepted = engine.reanalyse_request(4, &[bad_id]);
    assert_eq!(accepted.queued, [bad_id]);
    let events = engine.wait_for_analysis(&[bad_id]);
    let kinds = event_kinds(&events);
    assert!(
        kinds.contains(&ANALYSIS_PROGRESS_EVENT),
        "reanalyse must run analysis again rather than reuse: {kinds:?}"
    );
    assert!(kinds.contains(&ANALYSIS_FAILED_EVENT), "kinds: {kinds:?}");
    let output = engine.finish_clean();
    assert!(output.status.success(), "stderr: {}", output.stderr);

    let mut restarted = EngineProcess::spawn(root);
    let listed = library_list(&mut restarted, 1);
    let bad_track = listed.tracks.iter().find(|track| track.track_id == bad_id).unwrap();
    assert_eq!(
        bad_track.analysis_status,
        AnalysisStatus::Failed {
            message: failure.message.clone()
        },
        "failed status survives a relaunch"
    );
    write_fixture_wav(&bad, 2);
    let accepted = restarted.reanalyse_request(2, &[bad_id]);
    assert_eq!(accepted.queued, [bad_id]);
    let events = restarted.wait_for_analysis(&[bad_id]);
    assert!(events.iter().any(|message| matches!(
        message,
        Message::Event(event) if event.event == ANALYSIS_FINISHED_EVENT
    )));
    let listed = library_list(&mut restarted, 3);
    let bad_track = listed.tracks.iter().find(|track| track.track_id == bad_id).unwrap();
    assert_eq!(bad_track.analysis_status, AnalysisStatus::Analysed);
    let output = restarted.finish_clean();
    assert!(output.status.success(), "stderr: {}", output.stderr);

    let mut restarted = EngineProcess::spawn(root);
    let listed = library_list(&mut restarted, 1);
    let bad_track = listed.tracks.iter().find(|track| track.track_id == bad_id).unwrap();
    assert_eq!(
        bad_track.analysis_status,
        AnalysisStatus::Analysed,
        "successful reanalysis clears the persisted failure"
    );
    let output = restarted.finish_clean();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}

#[test]
fn reanalysis_reports_progress_and_updates_stored_features() {
    let temp = TempDir::new("library-reanalyse");
    let root = temp.path();
    let wav = root.join("fresh.wav");
    write_fixture_wav(&wav, 2);

    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import_ok(1, &[&wav]);
    let track_id = imported.tracks[0].track_id;
    engine.analyse_request(2, &[track_id]);
    let first = engine.wait_for_analysis(&[track_id]);
    let first_features: TrackFeatures = first
        .iter()
        .find_map(|message| match message {
            Message::Event(event) if event.event == ANALYSIS_FINISHED_EVENT => {
                serde_json::from_value(event.data.clone()).ok()
            }
            _ => None,
        })
        .expect("first finished");
    assert_eq!(first_features.title.as_deref(), Some("fresh"));

    let accepted = engine.reanalyse_request(3, &[track_id]);
    assert_eq!(accepted.queued, [track_id]);
    let events = engine.wait_for_analysis(&[track_id]);
    let progress: Vec<AnalysisProgress> = events
        .iter()
        .filter_map(|message| match message {
            Message::Event(event) if event.event == ANALYSIS_PROGRESS_EVENT => {
                serde_json::from_value(event.data.clone()).ok()
            }
            _ => None,
        })
        .collect();
    assert!(progress.len() >= 2, "reanalyse progress: {progress:?}");
    assert!(events.iter().any(|message| matches!(
        message,
        Message::Event(event) if event.event == ANALYSIS_FINISHED_EVENT
    )));
    let listed = library_list(&mut engine, 4);
    assert_eq!(listed.tracks[0].analysis_status, AnalysisStatus::Analysed);
    let output = engine.finish_clean();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}
