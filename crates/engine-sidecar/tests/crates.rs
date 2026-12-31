use autodj_protocol::{
    ADD_TO_CRATE_METHOD, CREATE_CRATE_METHOD, Crate, CrateTracksRequest, CreateCrateRequest,
    DELETE_CRATE_METHOD, DeleteCrateRequest, LibraryListResponse, REMOVE_FROM_CRATE_METHOD,
    RENAME_CRATE_METHOD, RenameCrateRequest,
};
use opendj_library::{Library, PlaylistKind};

mod common;
use common::*;

fn create_crate(engine: &mut EngineProcess, id: u64, name: &str, track_ids: &[usize]) -> Crate {
    let params = serde_json::to_value(CreateCrateRequest {
        name: name.into(),
        track_ids: track_ids.to_vec(),
    })
    .expect("encode create_crate");
    ok_payload(engine.request(id, CREATE_CRATE_METHOD, params))
}

fn rename_crate(engine: &mut EngineProcess, id: u64, crate_id: usize, name: &str) -> Crate {
    let params = serde_json::to_value(RenameCrateRequest {
        crate_id,
        name: name.into(),
    })
    .expect("encode rename_crate");
    ok_payload(engine.request(id, RENAME_CRATE_METHOD, params))
}

fn add_to_crate(
    engine: &mut EngineProcess,
    id: u64,
    crate_id: usize,
    track_ids: &[usize],
) -> Crate {
    let params = serde_json::to_value(CrateTracksRequest {
        crate_id,
        track_ids: track_ids.to_vec(),
    })
    .expect("encode add_to_crate");
    ok_payload(engine.request(id, ADD_TO_CRATE_METHOD, params))
}

fn remove_from_crate(
    engine: &mut EngineProcess,
    id: u64,
    crate_id: usize,
    track_ids: &[usize],
) -> Crate {
    let params = serde_json::to_value(CrateTracksRequest {
        crate_id,
        track_ids: track_ids.to_vec(),
    })
    .expect("encode remove_from_crate");
    ok_payload(engine.request(id, REMOVE_FROM_CRATE_METHOD, params))
}

fn delete_crate(engine: &mut EngineProcess, id: u64, crate_id: usize) {
    let params =
        serde_json::to_value(DeleteCrateRequest { crate_id }).expect("encode delete_crate");
    let response = engine.request(id, DELETE_CRATE_METHOD, params);
    assert!(
        response.error.is_none(),
        "delete error: {:?}",
        response.error
    );
    assert_eq!(response.ok, Some(serde_json::json!({})));
}

fn library_list(engine: &mut EngineProcess, id: u64) -> LibraryListResponse {
    ok_payload(engine.library_list(id))
}

#[test]
fn crates_persist_membership_uniqueness_and_open_dj_crate_storage() {
    let temp = TempDir::new("crates-persist");
    let root = temp.path();
    let first_wav = root.join("first.wav");
    let second_wav = root.join("second.wav");
    write_wav(&first_wav, 0.1);
    write_wav(&second_wav, 0.1);
    let library_path = root.join("library.sqlite");

    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import_ok(1, &[&first_wav, &second_wav]);
    let first = imported.tracks[0].track_id;
    let second = imported.tracks[1].track_id;

    let empty = create_crate(&mut engine, 2, "  Empty  ", &[]);
    assert_eq!(empty.name, "Empty");
    assert!(empty.track_ids.is_empty());

    let warm = create_crate(&mut engine, 3, "Warm-up", &[first, first, 9_999_999]);
    assert_eq!(
        warm.track_ids,
        [first],
        "a crate holds each Library track once"
    );
    let peak = create_crate(&mut engine, 4, "Peak", &[second]);
    assert_eq!(peak.track_ids, [second], "a track may be in many Crates");

    let warm = add_to_crate(&mut engine, 5, warm.crate_id, &[second, first]);
    assert_eq!(warm.track_ids, [first, second]);
    let peak = add_to_crate(&mut engine, 6, peak.crate_id, &[second]);
    assert_eq!(peak.track_ids, [second]);

    let listed = library_list(&mut engine, 7);
    assert_eq!(
        listed.crates,
        vec![
            empty.clone(),
            Crate {
                crate_id: warm.crate_id,
                name: "Warm-up".into(),
                track_ids: vec![first, second],
            },
            Crate {
                crate_id: peak.crate_id,
                name: "Peak".into(),
                track_ids: vec![second],
            },
        ]
    );
    assert!(
        listed
            .tracks
            .iter()
            .all(|track| track.analysis_status == autodj_protocol::AnalysisStatus::Unanalysed)
    );

    let renamed = rename_crate(&mut engine, 8, warm.crate_id, "Warm up");
    assert_eq!(renamed.name, "Warm up");
    assert_eq!(renamed.track_ids, [first, second]);

    let removed = remove_from_crate(&mut engine, 9, warm.crate_id, &[first]);
    assert_eq!(removed.track_ids, [second]);
    let output = engine.finish_clean();
    assert!(output.status.success(), "stderr: {}", output.stderr);

    let storage = Library::open(&library_path).expect("open Library storage");
    let db_crates: Vec<_> = storage
        .playlists()
        .expect("read playlists")
        .into_iter()
        .filter(|playlist| playlist.kind == PlaylistKind::Crate)
        .collect();
    assert_eq!(db_crates.len(), 3);
    assert_eq!(
        db_crates
            .iter()
            .find(|playlist| playlist.name == "Warm up")
            .expect("renamed crate in openDJ storage")
            .id as usize,
        warm.crate_id
    );

    let mut restarted = EngineProcess::spawn(root);
    let listed = library_list(&mut restarted, 1);
    assert_eq!(listed.crates.len(), 3);
    let warm = listed
        .crates
        .iter()
        .find(|crate_record| crate_record.name == "Warm up")
        .expect("renamed crate survives restart");
    assert_eq!(warm.track_ids, [second]);
    assert_eq!(
        listed
            .crates
            .iter()
            .find(|crate_record| crate_record.name == "Empty")
            .expect("empty crate survives restart")
            .track_ids
            .len(),
        0
    );

    delete_crate(&mut restarted, 2, peak.crate_id);
    let listed = library_list(&mut restarted, 3);
    assert_eq!(listed.crates.len(), 2);
    assert!(
        listed
            .crates
            .iter()
            .all(|crate_record| crate_record.name != "Peak")
    );
    let output = restarted.finish_clean();
    assert!(output.status.success(), "stderr: {}", output.stderr);

    let mut restarted = EngineProcess::spawn(root);
    let listed = library_list(&mut restarted, 1);
    assert_eq!(listed.crates.len(), 2);
    assert!(
        listed
            .crates
            .iter()
            .all(|crate_record| crate_record.name != "Peak"),
        "deleted crate stays deleted after restart"
    );
    let output = restarted.finish_clean();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}

#[test]
fn crate_operations_reject_missing_crates_and_blank_names() {
    let temp = TempDir::new("crates-errors");
    let root = temp.path();
    let mut engine = EngineProcess::spawn(root);

    let blank = engine.request(
        1,
        CREATE_CRATE_METHOD,
        serde_json::json!({"name": "   ", "track_ids": []}),
    );
    let error = blank.error.expect("blank name rejected");
    assert_eq!(error.code, "invalid_request");

    let missing_rename = engine.request(
        2,
        RENAME_CRATE_METHOD,
        serde_json::json!({"crate_id": 404, "name": "New name"}),
    );
    assert_eq!(
        missing_rename
            .error
            .expect("missing crate rename error")
            .code,
        "crate_not_found"
    );

    let missing_add = engine.request(
        3,
        ADD_TO_CRATE_METHOD,
        serde_json::json!({"crate_id": 404, "track_ids": [1_000_000]}),
    );
    assert_eq!(
        missing_add.error.expect("missing crate add error").code,
        "crate_not_found"
    );

    let missing_remove = engine.request(
        4,
        REMOVE_FROM_CRATE_METHOD,
        serde_json::json!({"crate_id": 404, "track_ids": [1_000_000]}),
    );
    assert_eq!(
        missing_remove
            .error
            .expect("missing crate remove error")
            .code,
        "crate_not_found"
    );

    let missing_delete =
        engine.request(5, DELETE_CRATE_METHOD, serde_json::json!({"crate_id": 404}));
    assert_eq!(
        missing_delete
            .error
            .expect("missing crate delete error")
            .code,
        "crate_not_found"
    );

    let invalid = engine.request(6, CREATE_CRATE_METHOD, serde_json::json!({"name": 7}));
    assert_eq!(
        invalid.error.expect("invalid params error").code,
        "invalid_request"
    );

    let output = engine.finish_clean();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}
