use std::collections::BTreeSet;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, Stdio};

use autodj_protocol::{IMPORT_METHOD, ImportRequest, ImportResponse, Message, Response};
use opendj_library::Library;

const ENGINE_SENDER: &str = "autodj-engine-sidecar";

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "autodj-engine-import-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

struct EngineProcess {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    stderr: ChildStderr,
}

struct EngineOutput {
    status: std::process::ExitStatus,
    stderr: String,
}

impl EngineProcess {
    fn spawn(library_path: &Path) -> Self {
        Self::spawn_with_env(Some(library_path), &[])
    }

    fn spawn_default(extra_env: &[(&str, &Path)]) -> Self {
        Self::spawn_with_env(None, extra_env)
    }

    fn spawn_with_env(library_path: Option<&Path>, extra_env: &[(&str, &Path)]) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_autodj-engine-sidecar"));
        command
            .env_remove("AUTODJ_LIBRARY_PATH")
            .env_remove("OPENDJ_CONFIG")
            .env_remove("OPENDJ_MUSIC")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(library_path) = library_path {
            command.env("AUTODJ_LIBRARY_PATH", library_path);
        }
        for (key, value) in extra_env {
            command.env(key, value);
        }
        let mut child = command.spawn().expect("spawn engine sidecar");
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = BufReader::new(child.stdout.take().expect("piped stdout"));
        let stderr = child.stderr.take().expect("piped stderr");
        let mut engine = Self {
            child,
            stdin,
            stdout,
            stderr,
        };
        engine.complete_handshake();
        engine
    }

    fn complete_handshake(&mut self) {
        match self.receive() {
            Message::Handshake(handshake) => {
                assert_eq!(handshake.sender.name, ENGINE_SENDER);
            }
            other => panic!("expected engine handshake, got {other:?}"),
        }
        self.send(&Message::handshake("test-client", "0.1.0"));
    }

    fn send(&mut self, message: &Message) {
        self.stdin
            .write_all(message.to_json_line().as_bytes())
            .expect("write stdin");
        self.stdin.flush().expect("flush stdin");
    }

    fn receive(&mut self) -> Message {
        let mut line = String::new();
        let read = self.stdout.read_line(&mut line).expect("read stdout");
        assert!(read > 0, "engine closed stdout before sending a message");
        Message::from_json_line(&line).unwrap_or_else(|error| {
            panic!("engine stdout line is not protocol JSON: {line:?}: {error}")
        })
    }

    fn request(&mut self, id: u64, method: &str, params: serde_json::Value) -> Response {
        self.send(&Message::request(id, method, params));
        match self.receive() {
            Message::Response(response) => {
                assert_eq!(response.id, id);
                response
            }
            other => panic!("expected response, got {other:?}"),
        }
    }

    fn import(&mut self, id: u64, paths: &[&Path]) -> Response {
        let params = serde_json::to_value(ImportRequest {
            paths: paths
                .iter()
                .map(|path| path.to_string_lossy().into_owned())
                .collect(),
        })
        .expect("encode import params");
        self.request(id, IMPORT_METHOD, params)
    }

    fn finish(mut self) -> EngineOutput {
        drop(self.stdin);
        let status = self.child.wait().expect("wait for engine");
        let mut stdout = String::new();
        self.stdout
            .read_to_string(&mut stdout)
            .expect("read remaining stdout");
        assert!(
            stdout.is_empty(),
            "stdout must carry protocol lines only: {stdout:?}"
        );
        let mut stderr = String::new();
        self.stderr
            .read_to_string(&mut stderr)
            .expect("read stderr");
        EngineOutput { status, stderr }
    }
}

fn import_ok(response: Response) -> ImportResponse {
    assert!(
        response.error.is_none(),
        "unexpected error response: {:?}",
        response.error
    );
    serde_json::from_value(response.ok.expect("ok payload")).expect("import response payload")
}

fn write_wav(path: &Path) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create wav parent");
    }
    let samples = vec![0i16; 4_410];
    let data_len = (samples.len() * 2) as u32;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&44_100u32.to_le_bytes());
    bytes.extend_from_slice(&(44_100u32 * 2).to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    for sample in samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    fs::write(path, bytes).expect("write wav");
}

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
    write_wav(&audio);

    let mut engine = EngineProcess::spawn_with_env(
        Some(&dedicated),
        &[
            ("XDG_CONFIG_HOME", &config),
            ("APPDATA", &config),
            ("HOME", &config),
        ],
    );
    let imported = import_ok(engine.import(1, &[&audio]));
    let output = engine.finish();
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

    let engine = EngineProcess::spawn_default(&[
        ("XDG_CONFIG_HOME", &xdg),
        ("APPDATA", &appdata),
        ("HOME", &home),
    ]);
    let output = engine.finish();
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
    let library_path = temp.path().join("library.sqlite");
    let mut engine = EngineProcess::spawn(&library_path);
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
    let output = engine.finish();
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
    write_wav(&valid);

    let library_path = root.join("library.sqlite");
    let mut engine = EngineProcess::spawn(&library_path);
    let imported = import_ok(engine.import(1, &[&missing, &unsupported, &valid]));
    let output = engine.finish();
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
    write_wav(&valid);
    fs::write(&unsupported, "not audio").expect("write notes");
    fs::write(
        &playlist,
        "#EXTM3U\nvalid.wav\nmissing.wav\nnotes.txt\nhttps://example.com/stream.mp3\n",
    )
    .expect("write playlist");

    let library_path = root.join("library.sqlite");
    let mut engine = EngineProcess::spawn(&library_path);
    let imported = import_ok(engine.import(1, &[&playlist]));
    let output = engine.finish();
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
    write_wav(&folder_a);
    write_wav(&single);
    fs::write(&playlist, "#EXTM3U\nsingle.wav\n").expect("write playlist");

    let library_path = root.join("library.sqlite");
    let mut engine = EngineProcess::spawn(&library_path);
    let first = import_ok(engine.import(1, &[&folder, &playlist, &single]));
    let second = import_ok(engine.import(2, &[&folder, &playlist, &single]));
    let third = import_ok(engine.import(3, &[&single, &single]));
    let output = engine.finish();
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
fn fresh_engine_imports_folder_playlist_and_individual_files() {
    let temp = TempDir::new("all-sources");
    let root = temp.path();
    let folder = root.join("folder");
    let folder_a = folder.join("a.wav");
    let folder_b = folder.join("nested/b.wav");
    let playlist_track = root.join("playlist-track.wav");
    let playlist = root.join("list.m3u8");
    let single = root.join("single.wav");
    write_wav(&folder_a);
    write_wav(&folder_b);
    write_wav(&playlist_track);
    write_wav(&single);
    fs::write(&playlist, "#EXTM3U\nplaylist-track.wav\n").expect("write playlist");

    let library_path = root.join("library.sqlite");
    let mut engine = EngineProcess::spawn(&library_path);
    let response = engine.import(1, &[&folder, &playlist, &single]);
    let imported = import_ok(response);
    let output = engine.finish();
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
