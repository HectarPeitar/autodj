use std::fs;
use std::time::Duration;

use autodj_protocol::{
    ANALYSIS_FINISHED_EVENT, ANALYSIS_PROGRESS_EVENT, Message, TrackWaveformResponse,
};

mod common;
use common::*;

fn waveform(engine: &mut EngineProcess, id: u64, track_id: usize) -> TrackWaveformResponse {
    let response = engine.track_waveform(id, track_id);
    assert!(
        response.error.is_none(),
        "waveform error: {:?}",
        response.error
    );
    ok_payload(response)
}

fn summary_slices(seconds: f64) -> usize {
    (seconds * autodj_engine_sidecar::pipeline::WAVEFORM_SUMMARY_RATE)
        .ceil()
        .max(1.0) as usize
}

fn assert_overview_shape(slices: &[[u8; 8]], seconds: f64) {
    assert_eq!(slices.len(), summary_slices(seconds));
    assert!(
        slices.iter().all(
            |[low_peak, mid_peak, high_peak, all_peak, low_rms, mid_rms, high_rms, all_rms]| {
                *low_rms <= *low_peak
                    && *mid_rms <= *mid_peak
                    && *high_rms <= *high_peak
                    && *all_rms <= *all_peak
            }
        ),
        "summary slices must keep each band's rms <= peak"
    );
    assert!(
        slices.iter().any(|slice| slice[3] > 0),
        "fixture audio should produce audible peaks"
    );
}

fn stored_summary_len(root: &std::path::Path, track_id: usize) -> Option<usize> {
    let db = rusqlite::Connection::open(root.join("library.sqlite")).expect("open library");
    db.query_row(
        "SELECT length(slices) FROM autodj_track_waveform_bins WHERE track_id = ?1",
        [track_id as i64],
        |row| row.get::<_, i64>(0),
    )
    .ok()
    .map(|len| len as usize)
}

#[test]
fn waveform_summary_persists_across_restart_and_reuses_stored_analysis() {
    let temp = TempDir::new("waveform-persist");
    let root = temp.path();
    let wav = root.join("fixture.wav");
    let duration = write_fixture_wav(&wav, 8);

    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import_ok(1, &[&wav]);
    let track_id = imported.tracks[0].track_id;
    let accepted = engine.analyse_request(2, &[track_id]);
    assert_eq!(accepted.queued, [track_id]);
    let _ = engine.wait_for_analysis(&[track_id]);
    assert_eq!(
        stored_summary_len(root, track_id),
        Some(summary_slices(duration) * 8),
        "analysis should persist the waveform summary before any lazy read"
    );
    fs::remove_dir_all(root.join("cache")).expect("remove openDJ overview cache");
    let first = waveform(&mut engine, 3, track_id);
    assert_eq!(first.track_id, track_id);
    assert_overview_shape(&first.slices, duration);
    let output = engine.finish_clean();
    assert!(output.status.success(), "stderr: {}", output.stderr);

    let mut restarted = EngineProcess::spawn(root);
    let second = waveform(&mut restarted, 1, track_id);
    assert_eq!(second, first, "stored summary survives a restart");

    let accepted = restarted.analyse_request(2, &[track_id]);
    assert_eq!(accepted.queued, [track_id]);
    let events = restarted.wait_for_analysis(&[track_id]);
    let kinds: Vec<&str> = events
        .iter()
        .filter_map(|message| match message {
            Message::Event(event) => Some(event.event.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        kinds.contains(&ANALYSIS_FINISHED_EVENT),
        "stored features must still be returned: {kinds:?}"
    );
    assert!(
        !kinds.contains(&ANALYSIS_PROGRESS_EVENT),
        "restart must reuse stored analysis: {kinds:?}"
    );
    let third = waveform(&mut restarted, 3, track_id);
    assert_eq!(third, first);
    let output = restarted.finish_clean();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}

#[test]
fn analysed_track_without_stored_summary_falls_back_to_cached_overview_without_reanalysis() {
    let temp = TempDir::new("waveform-fallback");
    let root = temp.path();
    let wav = root.join("fixture.wav");
    let duration = write_fixture_wav(&wav, 8);

    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import_ok(1, &[&wav]);
    let track_id = imported.tracks[0].track_id;
    engine.analyse_request(2, &[track_id]);
    let _ = engine.wait_for_analysis(&[track_id]);
    let original = waveform(&mut engine, 3, track_id);
    let output = engine.finish_clean();
    assert!(output.status.success(), "stderr: {}", output.stderr);

    // Simulate a Library analysed before waveform summaries were stored.
    let db = rusqlite::Connection::open(root.join("library.sqlite")).expect("open library");
    let deleted = db
        .execute(
            "DELETE FROM autodj_track_waveform_bins WHERE track_id = ?1",
            [track_id as i64],
        )
        .expect("delete stored waveform summary");
    assert_eq!(deleted, 1);

    let mut restarted = EngineProcess::spawn(root);
    let fallback = waveform(&mut restarted, 1, track_id);
    assert_eq!(fallback, original, "openDJ cache summary matches analysis");
    assert!(
        restarted.next_event(Duration::from_millis(150)).is_none(),
        "lazy waveform fallback must not run analysis"
    );
    assert_eq!(
        stored_summary_len(root, track_id),
        Some(summary_slices(duration) * 8),
        "fallback summary must be persisted"
    );
    let output = restarted.finish_clean();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}

#[test]
fn waveform_reports_unknown_unanalysed_and_unavailable_and_reanalysis_restores_it() {
    let temp = TempDir::new("waveform-errors");
    let root = temp.path();
    let wav = root.join("unanalysed.wav");
    let duration = write_fixture_wav(&wav, 2);

    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import_ok(1, &[&wav]);
    let track_id = imported.tracks[0].track_id;

    let missing = engine.track_waveform(2, 999_999_999);
    assert_eq!(
        missing.error.expect("missing track error").code,
        "track_not_found"
    );
    let not_analysed = engine.track_waveform(3, track_id);
    assert_eq!(
        not_analysed.error.expect("unanalysed track error").code,
        "not_analysed"
    );

    let accepted = engine.analyse_request(4, &[track_id]);
    assert_eq!(accepted.queued, [track_id]);
    let _ = engine.wait_for_analysis(&[track_id]);
    assert_overview_shape(&waveform(&mut engine, 5, track_id).slices, duration);
    let output = engine.finish_clean();
    assert!(output.status.success(), "stderr: {}", output.stderr);

    // Remove both the stored summary and openDJ's cache fallback.
    let db = rusqlite::Connection::open(root.join("library.sqlite")).expect("open library");
    db.execute(
        "DELETE FROM autodj_track_waveform_bins WHERE track_id = ?1",
        [track_id as i64],
    )
    .expect("delete stored waveform summary");
    drop(db);
    fs::remove_dir_all(root.join("cache")).expect("remove openDJ cache");

    let mut restarted = EngineProcess::spawn(root);
    let unavailable = restarted.track_waveform(1, track_id);
    assert_eq!(
        unavailable.error.expect("unavailable waveform error").code,
        "waveform_unavailable"
    );

    let accepted = restarted.reanalyse_request(2, &[track_id]);
    assert_eq!(accepted.queued, [track_id]);
    let _ = restarted.wait_for_analysis(&[track_id]);
    let rebuilt = waveform(&mut restarted, 3, track_id);
    assert_overview_shape(&rebuilt.slices, duration);
    assert_eq!(
        stored_summary_len(root, track_id),
        Some(summary_slices(duration) * 8)
    );
    let output = restarted.finish_clean();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}
