use std::fs;
use std::path::Path;

use autodj_protocol::{
    ANALYSIS_FAILED_EVENT, ANALYSIS_FINISHED_EVENT, CoverArt, Message, TrackArtResponse,
};

mod common;
use common::*;

const SAMPLE_PNG_2X2: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 2, 0, 0, 0, 2, 8, 6, 0,
    0, 0, 114, 182, 13, 36, 0, 0, 0, 18, 73, 68, 65, 84, 120, 218, 99, 248, 207, 192, 240, 31, 12,
    129, 52, 24, 0, 0, 73, 200, 9, 247, 3, 217, 100, 241, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96,
    130,
];
const BLACK_PNG_2X2: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 2, 0, 0, 0, 2, 8, 6, 0,
    0, 0, 114, 182, 13, 36, 0, 0, 0, 16, 73, 68, 65, 84, 120, 218, 99, 96, 96, 96, 248, 15, 197,
    16, 6, 0, 29, 244, 3, 253, 32, 224, 89, 39, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];
const SAMPLE_RGBA_BASE64: &str = "/wAA/wD/AP8AAP///////w==";
const BLACK_RGBA_BASE64: &str = "AAAA/wAAAP8AAAD/AAAA/w==";

fn expected_art(track_id: usize, rgba_base64: &str) -> TrackArtResponse {
    TrackArtResponse {
        track_id,
        art: Some(CoverArt {
            width: 2,
            height: 2,
            rgba_base64: rgba_base64.into(),
        }),
    }
}

fn analyse(engine: &mut EngineProcess, request_id: u64, track_id: usize) -> Vec<Message> {
    let accepted = engine.analyse_request(request_id, &[track_id]);
    assert_eq!(accepted.queued, [track_id]);
    engine.wait_for_analysis(&[track_id])
}

fn art(engine: &mut EngineProcess, request_id: u64, track_id: usize) -> TrackArtResponse {
    ok_payload(engine.query_art(request_id, track_id))
}

fn write_file(path: &Path, bytes: &[u8]) {
    fs::write(path, bytes).expect("write test image");
}

fn stored_art_len(root: &Path, track_id: usize) -> Option<usize> {
    let db = rusqlite::Connection::open(root.join("library.sqlite")).expect("open library");
    db.query_row(
        "SELECT length(rgba) FROM autodj_track_art WHERE track_id = ?1",
        [track_id as i64],
        |row| row.get::<_, i64>(0),
    )
    .ok()
    .map(|len| len as usize)
}

#[test]
fn analysis_extracts_album_named_cover_and_serves_it_after_restart() {
    let temp = TempDir::new("art-persist");
    let root = temp.path();
    let wav = root.join("tagged.wav");
    write_fixture_wav_with_tags(
        &wav,
        2,
        Some("artist-tag"),
        Some("Title Tag"),
        Some("Night Drive"),
    );
    write_file(&root.join("night drive.png"), SAMPLE_PNG_2X2);
    write_file(&root.join("scan.png"), BLACK_PNG_2X2);

    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import_ok(1, &[&wav]);
    let track_id = imported.tracks[0].track_id;
    let events = analyse(&mut engine, 2, track_id);
    assert!(
        events.iter().any(|message| matches!(
            message,
            Message::Event(event) if event.event == ANALYSIS_FINISHED_EVENT
        )),
        "analysis should finish even with cover extraction"
    );
    assert!(
        stored_art_len(root, track_id).is_some(),
        "analysis should persist cover art before any lazy read"
    );
    fs::remove_file(root.join("night drive.png")).expect("remove album image");
    fs::remove_file(root.join("scan.png")).expect("remove extra image");
    let stored = art(&mut engine, 3, track_id);
    assert_eq!(stored, expected_art(track_id, SAMPLE_RGBA_BASE64));
    let output = engine.finish_clean();
    assert!(output.status.success(), "stderr: {}", output.stderr);

    let mut restarted = EngineProcess::spawn(root);
    let reused = art(&mut restarted, 1, track_id);
    assert_eq!(
        reused, stored,
        "restart should reuse stored cover art without the source image"
    );
    let output = restarted.finish_clean();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}

#[test]
fn analysed_track_without_stored_art_extracts_cover_lazily_and_persists() {
    let temp = TempDir::new("art-lazy");
    let root = temp.path();
    let wav = root.join("plain.wav");
    write_fixture_wav(&wav, 2);

    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import_ok(1, &[&wav]);
    let track_id = imported.tracks[0].track_id;
    let _ = analyse(&mut engine, 2, track_id);
    let before = art(&mut engine, 3, track_id);
    assert_eq!(
        before,
        TrackArtResponse {
            track_id,
            art: None
        }
    );

    write_file(&root.join("cover.png"), SAMPLE_PNG_2X2);
    let extracted = art(&mut engine, 4, track_id);
    assert_eq!(extracted, expected_art(track_id, SAMPLE_RGBA_BASE64));
    fs::remove_file(root.join("cover.png")).expect("remove lazy cover");
    let output = engine.finish_clean();
    assert!(output.status.success(), "stderr: {}", output.stderr);

    let mut restarted = EngineProcess::spawn(root);
    let persisted = art(&mut restarted, 1, track_id);
    assert_eq!(
        persisted, extracted,
        "lazily extracted art should persist across restarts"
    );
    let output = restarted.finish_clean();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}

#[test]
fn undecodable_cover_does_not_fail_analysis_and_art_is_null() {
    let temp = TempDir::new("art-bad");
    let root = temp.path();
    let wav = root.join("bad-cover.wav");
    write_fixture_wav(&wav, 2);
    write_file(&root.join("cover.png"), b"not an image");

    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import_ok(1, &[&wav]);
    let track_id = imported.tracks[0].track_id;
    let events = analyse(&mut engine, 2, track_id);
    assert!(
        events.iter().any(|message| matches!(
            message,
            Message::Event(event) if event.event == ANALYSIS_FINISHED_EVENT
        )),
        "bad cover must not fail analysis"
    );
    assert!(
        !events.iter().any(|message| matches!(
            message,
            Message::Event(event) if event.event == ANALYSIS_FAILED_EVENT
        )),
        "bad cover must not emit analysis_failed"
    );
    assert_eq!(
        art(&mut engine, 3, track_id),
        TrackArtResponse {
            track_id,
            art: None
        }
    );
    let output = engine.finish_clean();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}

#[test]
fn reanalysis_replaces_and_then_clears_stored_cover_art() {
    let temp = TempDir::new("art-reanalyse");
    let root = temp.path();
    let wav = root.join("replaced.wav");
    write_fixture_wav(&wav, 2);
    write_file(&root.join("cover.png"), SAMPLE_PNG_2X2);

    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import_ok(1, &[&wav]);
    let track_id = imported.tracks[0].track_id;
    let _ = analyse(&mut engine, 2, track_id);
    assert_eq!(
        art(&mut engine, 3, track_id),
        expected_art(track_id, SAMPLE_RGBA_BASE64)
    );

    write_file(&root.join("cover.png"), BLACK_PNG_2X2);
    let accepted = engine.reanalyse_request(4, &[track_id]);
    assert_eq!(accepted.queued, [track_id]);
    let _ = engine.wait_for_analysis(&[track_id]);
    assert_eq!(
        art(&mut engine, 5, track_id),
        expected_art(track_id, BLACK_RGBA_BASE64)
    );

    fs::remove_file(root.join("cover.png")).expect("remove cover");
    let accepted = engine.reanalyse_request(6, &[track_id]);
    assert_eq!(accepted.queued, [track_id]);
    let _ = engine.wait_for_analysis(&[track_id]);
    assert_eq!(
        art(&mut engine, 7, track_id),
        TrackArtResponse {
            track_id,
            art: None
        }
    );
    let output = engine.finish_clean();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}

#[test]
fn track_art_reports_unknown_and_unanalysed_tracks() {
    let temp = TempDir::new("art-errors");
    let root = temp.path();
    let analysed_wav = root.join("analysed.wav");
    write_fixture_wav(&analysed_wav, 2);
    let unanalysed_wav = root.join("unanalysed.wav");
    write_fixture_wav(&unanalysed_wav, 2);

    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import_ok(1, &[&analysed_wav, &unanalysed_wav]);
    let analysed_id = imported.tracks[0].track_id;
    let unanalysed_id = imported.tracks[1].track_id;
    let _ = analyse(&mut engine, 2, analysed_id);
    assert_eq!(
        art(&mut engine, 3, analysed_id),
        TrackArtResponse {
            track_id: analysed_id,
            art: None
        }
    );

    let not_analysed = engine.query_art(4, unanalysed_id);
    let error = not_analysed.error.expect("unanalysed art error");
    assert_eq!(error.code, "not_analysed");
    assert!(!error.message.is_empty());

    let missing = engine.query_art(5, 999_999_999);
    let error = missing.error.expect("missing track art error");
    assert_eq!(error.code, "track_not_found");
    assert!(!error.message.is_empty());
    let output = engine.finish_clean();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}

#[test]
fn track_art_reports_library_read_failure_as_library_failed() {
    let temp = TempDir::new("art-library-failed");
    let root = temp.path();
    let wav = root.join("analysed.wav");
    write_fixture_wav(&wav, 2);

    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import_ok(1, &[&wav]);
    let track_id = imported.tracks[0].track_id;
    let _ = analyse(&mut engine, 2, track_id);
    let db = rusqlite::Connection::open(root.join("library.sqlite")).expect("open library");
    db.execute_batch("DROP TABLE tracks;").expect("drop tracks table");
    drop(db);

    let response = engine.query_art(3, track_id);
    let error = response.error.expect("library read error");
    assert_eq!(error.code, "library_failed");
    assert!(!error.message.is_empty());
    let output = engine.finish_clean();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}
