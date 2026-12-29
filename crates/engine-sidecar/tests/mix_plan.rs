use std::collections::{BTreeSet, VecDeque};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use autodj_protocol::{
    ANALYSE_METHOD, ANALYSIS_FAILED_EVENT, ANALYSIS_FINISHED_EVENT, AnalyseRequest,
    AnalyseResponse, AnalysisFailure, IMPORT_METHOD, ImportRequest, ImportResponse,
    MIX_PLAN_METHOD, Message, MixPlanFallbackReason, MixPlanRequest, MixPlanResponse, PAUSE_METHOD,
    PLAY_METHOD, PLAYBACK_POSITION_EVENT, PLAYBACK_STATE_EVENT, PRELOAD_METHOD, PlayRequest,
    PlayResponse, PlaybackPositionEvent, PlaybackStateEvent, PreloadResponse, Response,
    TrackFeatures, TransportState,
};

const ENGINE_SENDER: &str = "autodj-engine-sidecar";

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "autodj-engine-mix-plan-{name}-{}",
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

/// Writes a Pcm16 stereo WAV from openDJ's deterministic synthetic audio.
fn write_fixture_wav(path: &Path, bars: usize) {
    let fixture = opendj_engine::fixtures::odd_meter(4, 120.0, bars);
    let mut samples = Vec::new();
    for chunk in fixture.audio.decoded_chunks() {
        for frame in chunk {
            for channel in *frame {
                let s = (channel.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16;
                samples.extend_from_slice(&s.to_le_bytes());
            }
        }
    }
    let channels = 2u16;
    let rate = fixture.audio.sample_rate;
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

struct EngineProcess {
    child: Child,
    stdin: ChildStdin,
    messages: Receiver<Message>,
    events: VecDeque<Message>,
    stderr: Option<std::process::ChildStderr>,
}

impl EngineProcess {
    fn spawn(root: &Path) -> Self {
        let library = root.join("library.sqlite");
        let home = root.join("home");
        fs::create_dir_all(&home).expect("create home");
        let mut child = Command::new(env!("CARGO_BIN_EXE_autodj-engine-sidecar"))
            .env("AUTODJ_LIBRARY_PATH", &library)
            .env("OPENDJ_NO_AUDIO", "1")
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", root.join("config"))
            .env("XDG_CACHE_HOME", root.join("cache"))
            .env_remove("OPENDJ_CONFIG")
            .env_remove("OPENDJ_MUSIC")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn engine sidecar");
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = BufReader::new(child.stdout.take().expect("piped stdout"));
        let stderr = child.stderr.take();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut stdout = stdout;
            loop {
                let mut line = String::new();
                match stdout.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => match Message::from_json_line(&line) {
                        Ok(message) => {
                            if tx.send(message).is_err() {
                                break;
                            }
                        }
                        Err(error) => {
                            panic!("engine emitted invalid protocol line {line:?}: {error}")
                        }
                    },
                }
            }
        });
        let mut engine = Self {
            child,
            stdin,
            messages: rx,
            events: VecDeque::new(),
            stderr,
        };
        match engine.receive_timeout(Duration::from_secs(5)) {
            Message::Handshake(handshake) => {
                assert_eq!(handshake.sender.name, ENGINE_SENDER);
            }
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

    fn receive_timeout(&mut self, timeout: Duration) -> Message {
        match self.messages.recv_timeout(timeout) {
            Ok(message) => message,
            Err(RecvTimeoutError::Timeout) => panic!("timed out waiting for engine message"),
            Err(RecvTimeoutError::Disconnected) => {
                panic!("engine closed stdout before sending a message")
            }
        }
    }

    fn request(&mut self, id: u64, method: &str, params: serde_json::Value) -> Response {
        self.send(&Message::request(id, method, params));
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "timed out waiting for response {id}");
            let message = self
                .messages
                .recv_timeout(left)
                .unwrap_or_else(|error| panic!("waiting for response {id}: {error}"));
            match message {
                Message::Response(response) => {
                    assert_eq!(response.id, id, "response id mismatch");
                    return response;
                }
                event @ Message::Event(_) => self.events.push_back(event),
                other => panic!("unexpected message while waiting for response: {other:?}"),
            }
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
        ok_payload(self.request(id, IMPORT_METHOD, params))
    }

    fn analyse(&mut self, id: u64, track_ids: &[usize]) -> Vec<Message> {
        let params = serde_json::to_value(AnalyseRequest {
            track_ids: track_ids.to_vec(),
        })
        .expect("encode analyse params");
        let accepted: AnalyseResponse = ok_payload(self.request(id, ANALYSE_METHOD, params));
        assert_eq!(accepted.queued, track_ids);
        let mut remaining: BTreeSet<usize> = track_ids.iter().copied().collect();
        let mut seen = Vec::new();
        let queued: Vec<Message> = self.events.drain(..).collect();
        for message in queued {
            if let Some(track_id) = terminal_analysis_track(&message) {
                remaining.remove(&track_id);
            }
            seen.push(message);
        }
        while !remaining.is_empty() {
            let message = self.receive_timeout(Duration::from_secs(60));
            if let Some(track_id) = terminal_analysis_track(&message) {
                remaining.remove(&track_id);
            }
            seen.push(message);
        }
        seen
    }

    fn mix_plan(&mut self, id: u64, from_track_id: usize, to_track_id: usize) -> Response {
        let params = serde_json::to_value(MixPlanRequest {
            from_track_id,
            to_track_id,
        })
        .expect("encode mix_plan params");
        self.request(id, MIX_PLAN_METHOD, params)
    }

    fn play(&mut self, id: u64, track_id: usize) -> Response {
        let params = serde_json::to_value(PlayRequest { track_id }).expect("encode play");
        self.request(id, PLAY_METHOD, params)
    }

    fn preload(&mut self, id: u64, track_id: usize) -> Response {
        let params = serde_json::to_value(PlayRequest { track_id }).expect("encode preload");
        self.request(id, PRELOAD_METHOD, params)
    }

    fn next_event(&mut self, timeout: Duration) -> Option<Message> {
        if let Some(event) = self.events.pop_front() {
            return Some(event);
        }
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            match self.messages.recv_timeout(left) {
                Ok(message @ Message::Event(_)) => return Some(message),
                Ok(message) => self.events.push_back(message),
                Err(RecvTimeoutError::Timeout) => return None,
                Err(RecvTimeoutError::Disconnected) => return None,
            }
        }
    }

    fn wait_for_state(
        &mut self,
        timeout: Duration,
        predicate: impl Fn(&PlaybackStateEvent) -> bool,
    ) -> PlaybackStateEvent {
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "timed out waiting for playback state");
            let message = self
                .next_event(left)
                .expect("timed out waiting for playback state");
            if let Message::Event(event) = &message
                && event.event == PLAYBACK_STATE_EVENT
            {
                let state: PlaybackStateEvent =
                    serde_json::from_value(event.data.clone()).expect("state payload");
                if predicate(&state) {
                    return state;
                }
            }
        }
    }

    fn wait_for_position(&mut self, timeout: Duration, track_id: usize) -> PlaybackPositionEvent {
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "timed out waiting for playback position");
            let message = self
                .next_event(left)
                .expect("timed out waiting for playback position");
            if let Message::Event(event) = &message
                && event.event == PLAYBACK_POSITION_EVENT
                && let Ok(position) =
                    serde_json::from_value::<PlaybackPositionEvent>(event.data.clone())
                && position.track_id == track_id
            {
                return position;
            }
        }
    }

    fn finish(mut self) -> EngineOutput {
        drop(self.stdin);
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match self.child.try_wait().expect("try wait") {
                Some(status) => {
                    let mut stderr = String::new();
                    if let Some(mut pipe) = self.stderr.take() {
                        pipe.read_to_string(&mut stderr).expect("read stderr");
                    }
                    return EngineOutput { status, stderr };
                }
                None if Instant::now() >= deadline => {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    panic!("engine did not exit within 10 s");
                }
                None => thread::sleep(Duration::from_millis(10)),
            }
        }
    }
}

struct EngineOutput {
    status: std::process::ExitStatus,
    stderr: String,
}

fn terminal_analysis_track(message: &Message) -> Option<usize> {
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

fn ok_payload<T: serde::de::DeserializeOwned>(response: Response) -> T {
    assert!(
        response.error.is_none(),
        "unexpected error: {:?}",
        response.error
    );
    serde_json::from_value(response.ok.expect("ok payload")).expect("response payload")
}

fn features_for(events: &[Message], track_id: usize) -> TrackFeatures {
    events
        .iter()
        .find_map(|message| {
            let Message::Event(event) = message else {
                return None;
            };
            if event.event != ANALYSIS_FINISHED_EVENT {
                return None;
            }
            let features: TrackFeatures =
                serde_json::from_value(event.data.clone()).expect("finished features");
            (features.track_id == track_id).then_some(features)
        })
        .expect("analysed track features")
}

#[test]
fn mix_plan_returns_phrase_plan_and_leaves_playback_state_untouched() {
    let temp = TempDir::new("planned");
    let root = temp.path();
    let a_path = root.join("a.wav");
    let b_path = root.join("b.wav");
    write_fixture_wav(&a_path, 24);
    write_fixture_wav(&b_path, 24);
    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import(1, &[&a_path, &b_path]);
    assert_eq!(imported.tracks.len(), 2, "errors: {:?}", imported.errors);
    let (a, b) = (imported.tracks[0].track_id, imported.tracks[1].track_id);
    let analysis = engine.analyse(2, &[a, b]);
    let a_features = features_for(&analysis, a);
    let b_features = features_for(&analysis, b);
    assert!(
        !a_features.phrases.is_empty() && !b_features.phrases.is_empty(),
        "synthetic fixture should yield phrases: a={:?} b={:?}",
        a_features.phrases,
        b_features.phrases
    );

    let response = engine.mix_plan(3, a, b);
    assert!(
        response.error.is_none(),
        "mix_plan error: {:?}",
        response.error
    );
    let response: MixPlanResponse =
        serde_json::from_value(response.ok.expect("mix_plan ok")).expect("mix_plan response");
    let MixPlanResponse::Planned {
        from_track_id,
        to_track_id,
        plan,
    } = response
    else {
        panic!("expected a usable plan, got {response:?}");
    };
    assert_eq!((from_track_id, to_track_id), (a, b));
    assert!(plan.start >= 0.0, "start: {}", plan.start);
    assert!(
        plan.end > plan.start,
        "end {} start {}",
        plan.end,
        plan.start
    );
    assert!(
        plan.end <= a_features.sound_end + 1e-6,
        "end {} beyond sound_end {}",
        plan.end,
        a_features.sound_end
    );
    assert!(plan.in_point >= 0.0, "in_point: {}", plan.in_point);
    let from_phrase = plan.from_phrase.expect("outgoing phrase details");
    assert!(!from_phrase.kind.is_empty());
    assert!(from_phrase.start <= plan.start + 1e-3);
    assert!(from_phrase.end >= plan.start);
    let to_phrase = plan.to_phrase.expect("incoming phrase details");
    assert!(!to_phrase.kind.is_empty());
    assert!(to_phrase.start <= plan.in_point + 1e-3);
    assert!(to_phrase.end > plan.in_point);

    let _: PlayResponse = ok_payload(engine.play(4, a));
    engine.wait_for_state(Duration::from_secs(5), |state| {
        state.state == TransportState::Playing && state.track_id == Some(a)
    });
    let _: PreloadResponse = ok_payload(engine.preload(5, b));
    engine.wait_for_state(Duration::from_secs(5), |state| {
        state.state == TransportState::Playing
            && state.track_id == Some(a)
            && state.preloaded_track_id == Some(b)
    });
    engine.events.clear();
    let queried: MixPlanResponse = ok_payload(engine.mix_plan(6, a, b));
    assert!(
        matches!(queried, MixPlanResponse::Planned { .. }),
        "expected plan while playing, got {queried:?}"
    );
    for message in engine.events.drain(..) {
        if let Message::Event(event) = message {
            assert_eq!(
                event.event, PLAYBACK_POSITION_EVENT,
                "mix_plan must not emit playback changes"
            );
        }
    }
    let position = engine.wait_for_position(Duration::from_secs(5), a);
    assert!(position.position >= 0.0);
    let paused: PlaybackStateEvent =
        ok_payload(engine.request(7, PAUSE_METHOD, serde_json::json!({})));
    assert_eq!(paused.state, TransportState::Paused);
    assert_eq!(paused.track_id, Some(a));
    assert_eq!(paused.preloaded_track_id, Some(b));

    let output = engine.finish();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}

#[test]
fn mix_plan_falls_back_when_features_are_missing_or_no_plan_fits() {
    let temp = TempDir::new("fallback");
    let root = temp.path();
    let a_path = root.join("a.wav");
    let b_path = root.join("b.wav");
    let short_path = root.join("short.wav");
    write_fixture_wav(&a_path, 24);
    write_fixture_wav(&b_path, 24);
    write_fixture_wav(&short_path, 2);
    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import(1, &[&a_path, &b_path, &short_path]);
    assert_eq!(imported.tracks.len(), 3, "errors: {:?}", imported.errors);
    let a = imported.tracks[0].track_id;
    let b = imported.tracks[1].track_id;
    let short = imported.tracks[2].track_id;

    let missing_both: MixPlanResponse = ok_payload(engine.mix_plan(2, a, b));
    let MixPlanResponse::Fallback {
        reason, message, ..
    } = &missing_both
    else {
        panic!("expected missing features fallback, got {missing_both:?}");
    };
    assert_eq!(*reason, MixPlanFallbackReason::MissingFeatures);
    assert!(
        message.contains(&b.to_string()),
        "message should name the unanalysed track: {message}"
    );

    engine.analyse(3, &[a, short]);
    let missing_b: MixPlanResponse = ok_payload(engine.mix_plan(4, a, b));
    let MixPlanResponse::Fallback {
        reason, message, ..
    } = &missing_b
    else {
        panic!("expected missing features fallback, got {missing_b:?}");
    };
    assert_eq!(*reason, MixPlanFallbackReason::MissingFeatures);
    assert!(
        message.contains(&b.to_string()),
        "message should name the unanalysed track: {message}"
    );

    let no_plan: MixPlanResponse = ok_payload(engine.mix_plan(5, short, a));
    let MixPlanResponse::Fallback {
        reason, message, ..
    } = &no_plan
    else {
        panic!("expected no usable plan fallback, got {no_plan:?}");
    };
    assert_eq!(*reason, MixPlanFallbackReason::NoUsablePlan);
    assert!(
        message.contains(&short.to_string()),
        "message should name the outgoing track: {message}"
    );

    let missing = engine.mix_plan(6, 999_999_999, a);
    let error = missing.error.expect("unknown track error");
    assert_eq!(error.code, "track_not_found");
    assert!(!error.message.is_empty());

    let output = engine.finish();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}
