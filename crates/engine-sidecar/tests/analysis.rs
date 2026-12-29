use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, Stdio};

use autodj_protocol::{
    ANALYSE_METHOD, ANALYSIS_FAILED_EVENT, ANALYSIS_FINISHED_EVENT, ANALYSIS_PROGRESS_EVENT,
    AnalyseRequest, AnalyseResponse, AnalysisFailure, AnalysisProgress, IMPORT_METHOD,
    ImportRequest, ImportResponse, Message, Response, TRACK_FEATURES_METHOD, TrackFeatures,
    TrackFeaturesRequest,
};

const ENGINE_SENDER: &str = "autodj-engine-sidecar";

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "autodj-engine-analysis-{name}-{}",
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
        let mut command = Command::new(env!("CARGO_BIN_EXE_autodj-engine-sidecar"));
        command
            .env("AUTODJ_LIBRARY_PATH", library_path)
            .env_remove("OPENDJ_CONFIG")
            .env_remove("OPENDJ_MUSIC")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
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
        match engine.receive() {
            Message::Handshake(handshake) => assert_eq!(handshake.sender.name, ENGINE_SENDER),
            other => panic!("expected engine handshake, got {other:?}"),
        }
        engine.send(&Message::handshake("test-client", "0.1.0"));
        engine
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

    fn import(&mut self, id: u64, paths: &[&Path]) -> ImportResponse {
        let params = serde_json::to_value(ImportRequest {
            paths: paths
                .iter()
                .map(|path| path.to_string_lossy().into_owned())
                .collect(),
        })
        .expect("encode import params");
        let response = self.request(id, IMPORT_METHOD, params);
        assert!(
            response.error.is_none(),
            "import error: {:?}",
            response.error
        );
        serde_json::from_value(response.ok.expect("import ok")).expect("import response")
    }

    fn analyse_request(&mut self, id: u64, track_ids: &[usize]) -> AnalyseResponse {
        let params = serde_json::to_value(AnalyseRequest {
            track_ids: track_ids.to_vec(),
        })
        .expect("encode analyse params");
        let response = self.request(id, ANALYSE_METHOD, params);
        assert!(
            response.error.is_none(),
            "analyse error: {:?}",
            response.error
        );
        serde_json::from_value(response.ok.expect("analyse ok")).expect("analyse response")
    }

    fn wait_for_analysis(&mut self, requested: &[usize]) -> Vec<Message> {
        let remaining: BTreeSet<usize> = requested.iter().copied().collect();
        let mut remaining = remaining;
        let mut events = Vec::new();
        while !remaining.is_empty() {
            let message = self.receive();
            if let Message::Event(event) = &message {
                match event.event.as_str() {
                    ANALYSIS_FINISHED_EVENT => {
                        if let Ok(features) =
                            serde_json::from_value::<TrackFeatures>(event.data.clone())
                        {
                            remaining.remove(&features.track_id);
                        }
                    }
                    ANALYSIS_FAILED_EVENT => {
                        if let Ok(failure) =
                            serde_json::from_value::<AnalysisFailure>(event.data.clone())
                        {
                            remaining.remove(&failure.track_id);
                        }
                    }
                    _ => {}
                }
            }
            events.push(message);
        }
        events
    }

    fn query_features(&mut self, id: u64, track_id: usize) -> Response {
        let params = serde_json::to_value(TrackFeaturesRequest { track_id })
            .expect("encode features params");
        self.request(id, TRACK_FEATURES_METHOD, params)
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

/// Writes a Pcm16 WAV from any decoded audio.
fn write_audio_wav(path: &Path, audio: &opendj_engine::track::Audio) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create wav parent");
    }
    let mut samples = Vec::new();
    for chunk in audio.decoded_chunks() {
        for frame in chunk {
            for channel in *frame {
                let s = (channel.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16;
                samples.extend_from_slice(&s.to_le_bytes());
            }
        }
    }
    let channels = 2u16;
    let rate = audio.sample_rate;
    let block = channels * 2;
    let data_len = samples.len() as u32;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&channels.to_le_bytes());
    bytes.extend_from_slice(&rate.to_le_bytes());
    bytes.extend_from_slice(&(rate * u32::from(block)).to_le_bytes());
    bytes.extend_from_slice(&block.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    bytes.extend_from_slice(&samples);
    fs::write(path, bytes).expect("write wav");
}

/// A deterministic 120 BPM, 4/4 dance fixture of `bars` bars.
fn write_fixture_wav(path: &Path, bars: usize) -> f64 {
    let fixture = opendj_engine::fixtures::odd_meter(4, 120.0, bars);
    write_audio_wav(path, &fixture.audio);
    fixture.audio.duration()
}

fn features_from_events(events: &[Message]) -> BTreeMap<usize, TrackFeatures> {
    let mut out = BTreeMap::new();
    for message in events {
        let Message::Event(event) = message else {
            continue;
        };
        if event.event != ANALYSIS_FINISHED_EVENT {
            continue;
        }
        let features: TrackFeatures =
            serde_json::from_value(event.data.clone()).expect("finished event features");
        out.insert(features.track_id, features);
    }
    out
}

fn progress_from_events(events: &[Message], track_id: usize) -> Vec<f64> {
    events
        .iter()
        .filter_map(|message| {
            let Message::Event(event) = message else {
                return None;
            };
            if event.event != ANALYSIS_PROGRESS_EVENT {
                return None;
            }
            let progress: AnalysisProgress = serde_json::from_value(event.data.clone()).ok()?;
            (progress.track_id == track_id).then_some(progress.progress)
        })
        .collect()
}

fn failures_from_events(events: &[Message]) -> BTreeMap<usize, AnalysisFailure> {
    let mut out = BTreeMap::new();
    for message in events {
        let Message::Event(event) = message else {
            continue;
        };
        if event.event != ANALYSIS_FAILED_EVENT {
            continue;
        }
        let failure: AnalysisFailure =
            serde_json::from_value(event.data.clone()).expect("failed event data");
        out.insert(failure.track_id, failure);
    }
    out
}

#[test]
fn analysis_emits_progress_and_finished_feature_record_and_query_returns_it() {
    let temp = TempDir::new("progress-finished");
    let root = temp.path();
    let wav = root.join("fixture.wav");
    let expected_duration = write_fixture_wav(&wav, 24);
    let library = root.join("library.sqlite");

    let mut engine = EngineProcess::spawn(&library);
    let imported = engine.import(1, &[&wav]);
    assert_eq!(imported.tracks.len(), 1, "errors: {:?}", imported.errors);
    let track_id = imported.tracks[0].track_id;

    let accepted = engine.analyse_request(2, &[track_id]);
    assert_eq!(accepted.queued, [track_id]);
    let events = engine.wait_for_analysis(&[track_id]);

    let progress = progress_from_events(&events, track_id);
    assert!(
        progress.len() >= 2,
        "expected incremental progress, got {progress:?}"
    );
    assert!(
        progress.windows(2).all(|pair| pair[0] <= pair[1]),
        "progress must not go backwards: {progress:?}"
    );
    assert_eq!(progress.first().copied(), Some(0.0));
    assert!(
        progress.iter().any(|p| *p > 0.0 && *p < 1.0),
        "expected intermediate progress: {progress:?}"
    );
    assert_eq!(progress.last().copied(), Some(1.0));

    let mut finished = features_from_events(&events);
    let features = finished.remove(&track_id).expect("finished feature record");
    assert_eq!(features.track_id, track_id);
    assert!((features.bpm - 120.0).abs() <= 0.5, "bpm: {}", features.bpm);
    assert!(!features.key.is_empty(), "key must be detected");
    assert!(
        features.key.ends_with('A') || features.key.ends_with('B'),
        "key should be Camelot: {}",
        features.key
    );
    let rating = features.energy_rating.expect("energy rating");
    assert!((1..=10).contains(&rating), "rating: {rating}");
    assert!(
        features.energy_curve.len() >= 2,
        "energy curve: {:?}",
        features.energy_curve
    );
    assert!(
        features
            .energy_curve
            .iter()
            .all(|value| (1..=10).contains(value)),
        "energy curve: {:?}",
        features.energy_curve
    );
    assert!(
        (features.duration - expected_duration).abs() < 0.1,
        "duration {} vs {expected_duration}",
        features.duration
    );
    assert!(features.sound_start >= 0.0 && features.sound_start < features.duration);
    assert!(
        features.sound_end > features.duration - 1.0 && features.sound_end <= features.duration,
        "sound_end {} of {}",
        features.sound_end,
        features.duration
    );
    assert_eq!(features.beat_grid.beats_per_bar, 4.0);
    assert!(!features.beat_grid.markers.is_empty());
    assert!(
        (features.beat_grid.markers[0].bpm - 120.0).abs() <= 0.5,
        "grid bpm: {}",
        features.beat_grid.markers[0].bpm
    );
    assert!(
        !features.phrases.is_empty(),
        "expected phrases for the arranged fixture: {features:#?}"
    );
    assert!(features.phrases.iter().all(|p| p.end > p.start));
    assert!(
        features.markers.iter().any(|m| m.kind == "phrase"),
        "markers: {:?}",
        features.markers
    );
    assert!(
        !features.mix_points.is_empty(),
        "expected available mix points"
    );
    assert!(features.mix_in >= 0.0 && features.mix_in <= features.duration);

    let response = engine.query_features(3, track_id);
    assert!(
        response.error.is_none(),
        "query error: {:?}",
        response.error
    );
    let queried: TrackFeatures =
        serde_json::from_value(response.ok.expect("query ok")).expect("query features");
    assert_eq!(queried, features);

    let output = engine.finish();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}

#[test]
fn feature_query_returns_stored_record_after_restart() {
    let temp = TempDir::new("restart");
    let root = temp.path();
    let wav = root.join("fixture.wav");
    write_fixture_wav(&wav, 2);
    let library = root.join("library.sqlite");

    let mut engine = EngineProcess::spawn(&library);
    let imported = engine.import(1, &[&wav]);
    let track_id = imported.tracks[0].track_id;
    let accepted = engine.analyse_request(2, &[track_id]);
    assert_eq!(accepted.queued, [track_id]);
    let events = engine.wait_for_analysis(&[track_id]);
    let features = features_from_events(&events)
        .remove(&track_id)
        .expect("finished feature record");
    let output = engine.finish();
    assert!(output.status.success(), "stderr: {}", output.stderr);

    let mut restarted = EngineProcess::spawn(&library);
    let response = restarted.query_features(1, track_id);
    assert!(
        response.error.is_none(),
        "query error: {:?}",
        response.error
    );
    let queried: TrackFeatures =
        serde_json::from_value(response.ok.expect("query ok")).expect("query features");
    assert_eq!(queried, features);
    let output = restarted.finish();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}

#[test]
fn undecodable_track_fails_individually_and_other_tracks_continue() {
    let temp = TempDir::new("undecodable");
    let root = temp.path();
    let bad = root.join("bad.wav");
    fs::write(&bad, b"this is not a decodable wav file").expect("write bad wav");
    let good = root.join("good.wav");
    write_fixture_wav(&good, 2);
    let unanalysed = root.join("unanalysed.wav");
    write_audio_wav(
        &unanalysed,
        &opendj_engine::fixtures::odd_meter(4, 120.0, 2).audio,
    );
    let library = root.join("library.sqlite");

    let mut engine = EngineProcess::spawn(&library);
    let imported = engine.import(1, &[&bad, &good, &unanalysed]);
    assert_eq!(imported.tracks.len(), 3, "errors: {:?}", imported.errors);
    let ids: Vec<usize> = imported.tracks.iter().map(|t| t.track_id).collect();
    let (bad_id, good_id, unanalysed_id) = (ids[0], ids[1], ids[2]);

    let accepted = engine.analyse_request(2, &[bad_id, good_id]);
    assert_eq!(accepted.queued, [bad_id, good_id]);
    let events = engine.wait_for_analysis(&[bad_id, good_id]);

    let failures = failures_from_events(&events);
    let failure = failures.get(&bad_id).expect("failed event for bad track");
    assert_eq!(failure.track_id, bad_id);
    assert!(!failure.code.is_empty());
    assert!(!failure.message.is_empty());

    let finished = features_from_events(&events);
    assert!(
        finished.contains_key(&good_id),
        "good track must still finish after bad track"
    );
    assert!(!finished.contains_key(&bad_id));

    let bad_query = engine.query_features(3, bad_id);
    let bad_error = bad_query.error.expect("failed track query error");
    assert_eq!(bad_error.code, "analysis_failed");
    assert!(!bad_error.message.is_empty());

    let not_analysed = engine.query_features(4, unanalysed_id);
    let not_analysed_error = not_analysed.error.expect("not analysed query error");
    assert_eq!(not_analysed_error.code, "not_analysed");

    let missing = engine.query_features(5, 999_999_999);
    let missing_error = missing.error.expect("missing track query error");
    assert_eq!(missing_error.code, "track_not_found");

    let good_query = engine.query_features(6, good_id);
    assert!(good_query.error.is_none());
    let output = engine.finish();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}
