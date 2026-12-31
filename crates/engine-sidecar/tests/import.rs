use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use autodj_protocol::{IMPORT_METHOD, ImportRequest, ImportResponse, Message};
use opendj_library::Library;

mod common;
use common::*;

fn files_under(dir: &Path) -> BTreeSet<PathBuf> {
    let mut files = BTreeSet::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(entries) = fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                files.insert(path);
            }
        }
    }
    files
}

fn app_config_dir(base: &Path, name: &str) -> PathBuf {
    if cfg!(target_os = "macos") {
        base.join("Library/Application Support").join(name)
    } else {
        base.join(name)
    }
}

fn library_paths(library_path: &Path) -> BTreeSet<PathBuf> {
    let library = Library::open(library_path).expect("open library");
    library
        .all_tracks(|_| true)
        .expect("read library tracks")
        .into_iter()
        .filter_map(|track| match track.source {
            opendj_engine::Source::File(path) => Some(path),
            _ => None,
        })
        .collect()
}

#[test]
fn import_writes_only_to_dedicated_library_not_opendj_library() {
    let temp = TempDir::new("dedicated");
    let root = temp.path();
    let dedicated = root.join("dedicated/library.sqlite");
    let config = root.join("config");
    let decoy = config.join("opendj/library.sqlite");
    fs::create_dir_all(decoy.parent().expect("decoy parent")).expect("create decoy dir");
    fs::write(&decoy, b"openDJ live library sentinel").expect("write decoy");
    let audio = root.join("track.wav");
    write_wav(&audio, 0.1);

    let mut engine = EngineProcess::spawn_with_env(
        Some(&dedicated),
        &[
            ("XDG_CONFIG_HOME", &config),
            ("APPDATA", &config),
            ("HOME", &config),
        ],
    );
    let imported = engine.import_ok(1, &[&audio]);
    let output = engine.finish_clean();
    assert!(output.status.success(), "stderr: {}", output.stderr);

    assert_eq!(imported.tracks.len(), 1);
    assert_eq!(library_paths(&dedicated), BTreeSet::from([audio]));
    assert_eq!(
        fs::read(&decoy).expect("read decoy"),
        b"openDJ live library sentinel"
    );
    assert_eq!(
        files_under(&config),
        BTreeSet::from([decoy]),
        "import must not create or touch files in openDJ's config folder"
    );
}

#[test]
fn engine_derives_default_library_under_autodj_config_not_opendj() {
    let temp = TempDir::new("default-path");
    let root = temp.path();
    let xdg = root.join("xdg");
    let appdata = root.join("appdata");
    let home = root.join("home");

    let engine = EngineProcess::spawn_with_env(
        None,
        &[
            ("XDG_CONFIG_HOME", &xdg),
            ("APPDATA", &appdata),
            ("HOME", &home),
        ],
    );
    let output = engine.finish_clean();
    assert!(output.status.success(), "stderr: {}", output.stderr);

    let base = if cfg!(target_os = "macos") {
        home
    } else if cfg!(windows) {
        appdata
    } else {
        xdg
    };
    let expected = app_config_dir(&base, "autodj").join("library.sqlite");
    let open_dj = app_config_dir(&base, "opendj").join("library.sqlite");
    assert!(
        expected.is_file(),
        "default Library should be at {}",
        expected.display()
    );
    assert!(
        !open_dj.exists(),
        "default Library must not use openDJ's path {}",
        open_dj.display()
    );
}

#[test]
fn import_request_with_invalid_params_returns_invalid_request() {
    let temp = TempDir::new("invalid-params");
    let mut engine = EngineProcess::spawn(temp.path());
    let response = engine.request(1, IMPORT_METHOD, serde_json::json!({"paths": "nope"}));
    assert!(response.ok.is_none());
    let error = response.error.expect("error response");
    assert_eq!(error.code, "invalid_request");
    assert!(!error.message.is_empty());

    let missing_field = engine.request(2, IMPORT_METHOD, serde_json::json!({}));
    let error = missing_field.error.expect("error response");
    assert_eq!(error.code, "invalid_request");
    assert!(
        error.message.contains("paths"),
        "message: {}",
        error.message
    );
    let output = engine.finish_clean();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}

#[test]
fn missing_and_unsupported_paths_are_reported_while_valid_files_import() {
    let temp = TempDir::new("partial-errors");
    let root = temp.path();
    let missing = root.join("missing.wav");
    let unsupported = root.join("notes.txt");
    let valid = root.join("valid.wav");
    fs::write(&unsupported, "not audio").expect("write notes");
    write_wav(&valid, 0.1);

    let library_path = root.join("library.sqlite");
    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import_ok(1, &[&missing, &unsupported, &valid]);
    let output = engine.finish_clean();
    assert!(output.status.success(), "stderr: {}", output.stderr);

    assert_eq!(imported.tracks.len(), 1);
    assert_eq!(library_paths(&library_path), BTreeSet::from([valid]));
    assert_eq!(imported.errors.len(), 2, "errors: {:?}", imported.errors);

    let missing_error = imported
        .errors
        .iter()
        .find(|error| error.path == missing.to_string_lossy())
        .expect("missing path error");
    assert_eq!(missing_error.code, "not_found");
    assert!(!missing_error.message.is_empty());

    let unsupported_error = imported
        .errors
        .iter()
        .find(|error| error.path == unsupported.to_string_lossy())
        .expect("unsupported path error");
    assert_eq!(unsupported_error.code, "unsupported");
    assert!(!unsupported_error.message.is_empty());
}

#[test]
fn playlist_reports_missing_and_unsupported_entries_while_valid_entries_import() {
    let temp = TempDir::new("playlist-errors");
    let root = temp.path();
    let valid = root.join("valid.wav");
    let missing = root.join("missing.wav");
    let unsupported = root.join("notes.txt");
    let playlist = root.join("list.m3u8");
    write_wav(&valid, 0.1);
    fs::write(&unsupported, "not audio").expect("write notes");
    fs::write(
        &playlist,
        "#EXTM3U\nvalid.wav\nmissing.wav\nnotes.txt\nhttps://example.com/stream.mp3\n",
    )
    .expect("write playlist");

    let library_path = root.join("library.sqlite");
    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import_ok(1, &[&playlist]);
    let output = engine.finish_clean();
    assert!(output.status.success(), "stderr: {}", output.stderr);

    assert_eq!(imported.tracks.len(), 1);
    assert_eq!(library_paths(&library_path), BTreeSet::from([valid]));
    assert_eq!(imported.errors.len(), 3, "errors: {:?}", imported.errors);

    let codes: Vec<&str> = imported.errors.iter().map(|e| e.code.as_str()).collect();
    assert_eq!(
        codes.iter().filter(|code| **code == "not_found").count(),
        1,
        "errors: {:?}",
        imported.errors
    );
    assert_eq!(
        codes.iter().filter(|code| **code == "unsupported").count(),
        2,
        "errors: {:?}",
        imported.errors
    );
    assert!(
        imported
            .errors
            .iter()
            .all(|error| !error.message.is_empty())
    );
    assert!(
        imported
            .errors
            .iter()
            .any(|error| error.path == missing.to_string_lossy()),
        "errors: {:?}",
        imported.errors
    );
    assert!(
        imported
            .errors
            .iter()
            .any(|error| error.path == unsupported.to_string_lossy()),
        "errors: {:?}",
        imported.errors
    );
    assert!(
        imported
            .errors
            .iter()
            .any(|error| error.path == "https://example.com/stream.mp3"),
        "errors: {:?}",
        imported.errors
    );
}

#[test]
fn reimporting_same_paths_returns_same_ids_without_duplicates() {
    let temp = TempDir::new("reimport");
    let root = temp.path();
    let folder = root.join("folder");
    let folder_a = folder.join("a.wav");
    let single = root.join("single.wav");
    let playlist = root.join("list.m3u8");
    write_wav(&folder_a, 0.1);
    write_wav(&single, 0.1);
    fs::write(&playlist, "#EXTM3U\nsingle.wav\n").expect("write playlist");

    let library_path = root.join("library.sqlite");
    let mut engine = EngineProcess::spawn(root);
    let first = engine.import_ok(1, &[&folder, &playlist, &single]);
    let second = engine.import_ok(2, &[&folder, &playlist, &single]);
    let third = engine.import_ok(3, &[&single, &single]);
    let output = engine.finish_clean();
    assert!(output.status.success(), "stderr: {}", output.stderr);

    let first_ids: BTreeSet<usize> = first.tracks.iter().map(|t| t.track_id).collect();
    let second_ids: BTreeSet<usize> = second.tracks.iter().map(|t| t.track_id).collect();
    assert_eq!(first_ids.len(), 2);
    assert_eq!(first_ids, second_ids);
    assert_eq!(third.tracks.len(), 1);
    assert!(first_ids.contains(&third.tracks[0].track_id));
    assert!(first.errors.is_empty() && second.errors.is_empty() && third.errors.is_empty());
    assert_eq!(library_paths(&library_path).len(), 2);
}

#[test]
fn overlapping_imports_are_queued_behind_the_resolver() {
    let temp = TempDir::new("overlapping");
    let root = temp.path();
    let first = root.join("first.wav");
    let second = root.join("second.wav");
    write_wav(&first, 0.1);
    write_wav(&second, 0.1);

    let library_path = root.join("library.sqlite");
    let mut engine = EngineProcess::spawn(root);
    let params = |path: &Path| {
        serde_json::to_value(ImportRequest {
            paths: vec![path.to_string_lossy().into_owned()],
        })
        .expect("encode import params")
    };
    engine.send(&Message::request(1, IMPORT_METHOD, params(&first)));
    engine.send(&Message::request(2, IMPORT_METHOD, params(&second)));

    let mut imports = Vec::new();
    let mut response_ids = BTreeSet::new();
    for _ in 0..2 {
        match engine.receive_timeout(Duration::from_secs(10)) {
            Message::Response(response) => {
                assert!(response.error.is_none(), "error: {:?}", response.error);
                response_ids.insert(response.id);
                let imported: ImportResponse =
                    serde_json::from_value(response.ok.expect("ok payload"))
                        .expect("import response");
                imports.push(imported);
            }
            other => panic!("unexpected message while importing: {other:?}"),
        }
    }
    let output = engine.finish_clean();
    assert!(output.status.success(), "stderr: {}", output.stderr);

    assert_eq!(response_ids, BTreeSet::from([1, 2]));
    assert!(imports.iter().all(|import| import.tracks.len() == 1));
    assert_eq!(
        library_paths(&library_path),
        BTreeSet::from([first, second])
    );
}

#[test]
fn fresh_engine_imports_folder_playlist_and_individual_files() {
    let temp = TempDir::new("all-sources");
    let root = temp.path();
    let folder = root.join("folder");
    let folder_a = folder.join("a.wav");
    let folder_b = folder.join("nested/b.wav");
    let playlist_track = root.join("playlist-track.wav");
    let playlist = root.join("list.m3u8");
    let single = root.join("single.wav");
    write_wav(&folder_a, 0.1);
    write_wav(&folder_b, 0.1);
    write_wav(&playlist_track, 0.1);
    write_wav(&single, 0.1);
    fs::write(&playlist, "#EXTM3U\nplaylist-track.wav\n").expect("write playlist");

    let library_path = root.join("library.sqlite");
    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import_ok(1, &[&folder, &playlist, &single]);
    let output = engine.finish_clean();
    assert!(output.status.success(), "stderr: {}", output.stderr);

    assert!(imported.errors.is_empty(), "errors: {:?}", imported.errors);
    let ids: Vec<usize> = imported.tracks.iter().map(|track| track.track_id).collect();
    assert_eq!(ids.len(), 4, "folder (2) + playlist (1) + single (1)");

    let expected_paths: BTreeSet<PathBuf> = [folder_a, folder_b, playlist_track, single]
        .into_iter()
        .collect();
    assert_eq!(library_paths(&library_path), expected_paths);

    let library = Library::open(&library_path).expect("open library");
    let stored_ids: BTreeSet<usize> = library
        .all_tracks(|_| true)
        .expect("read library tracks")
        .into_iter()
        .map(|track| track.id)
        .collect();
    assert_eq!(ids.into_iter().collect::<BTreeSet<_>>(), stored_ids);
}
