use std::collections::VecDeque;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use autodj_protocol::{
    ANALYSE_METHOD, ANALYSIS_FAILED_EVENT, ANALYSIS_FINISHED_EVENT, ARM_METHOD, AnalyseRequest,
    AnalyseResponse, AnalysisFailure, ArmMode, ArmRequest, ArmResponse, IMPORT_METHOD,
    ImportRequest, ImportResponse, MIX_PLAN_METHOD, Message, MixPlan, MixPlanRequest,
    MixPlanResponse, MixPlanStart, NEXT_METHOD, PAUSE_METHOD, PLAY_METHOD, PLAYBACK_STATE_EVENT,
    PRELOAD_METHOD, PlayRequest, PlayResponse, PlaybackStateEvent, PreloadResponse, RESUME_METHOD,
    Response, SEEK_METHOD, STOP_METHOD, SeekRequest, TRANSITION_FINISHED_EVENT,
    TRANSITION_PROGRESS_EVENT, TrackFeatures, TransitionFinishedEvent, TransitionProgressEvent,
    TransportState,
};

const ENGINE_SENDER: &str = "autodj-engine-sidecar";

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "autodj-engine-transition-{name}-{}",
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

fn write_wav(path: &Path, seconds: f64) {
    let samples = vec![0i16; (44_100.0 * seconds) as usize];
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

/// Writes a Pcm16 WAV from openDJ's deterministic synthetic audio.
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

struct EngineOutput {
    status: std::process::ExitStatus,
    stderr: String,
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
                Ok(message) => {
                    self.events.push_back(message);
                }
                Err(RecvTimeoutError::Timeout) => return None,
                Err(RecvTimeoutError::Disconnected) => return None,
            }
        }
    }

    fn wait_for_event(
        &mut self,
        timeout: Duration,
        predicate: impl Fn(&Message) -> bool,
    ) -> Message {
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "timed out waiting for matching event");
            let message = self
                .next_event(left)
                .unwrap_or_else(|| panic!("timed out waiting for matching event"));
            if predicate(&message) {
                return message;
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

    fn analyse(&mut self, id: u64, track_ids: &[usize]) -> Vec<TrackFeatures> {
        let params = serde_json::to_value(AnalyseRequest {
            track_ids: track_ids.to_vec(),
        })
        .expect("encode analyse params");
        let accepted: AnalyseResponse = ok_payload(self.request(id, ANALYSE_METHOD, params));
        assert_eq!(accepted.queued, track_ids);
        let mut remaining = track_ids.len();
        let mut features = Vec::new();
        while remaining > 0 {
            let deadline = Instant::now() + Duration::from_secs(60);
            let left = deadline.saturating_duration_since(Instant::now());
            let message = self
                .next_event(left)
                .expect("timed out waiting for analysis");
            if let Message::Event(event) = &message {
                if event.event == ANALYSIS_FINISHED_EVENT {
                    let finished: TrackFeatures =
                        serde_json::from_value(event.data.clone()).expect("features payload");
                    features.push(finished);
                    remaining -= 1;
                } else if event.event == ANALYSIS_FAILED_EVENT {
                    let failure: AnalysisFailure =
                        serde_json::from_value(event.data.clone()).expect("failure payload");
                    panic!(
                        "analysis failed for {}: {}",
                        failure.track_id, failure.message
                    );
                }
            }
        }
        features
    }

    fn play(&mut self, id: u64, track_id: usize) -> Response {
        let params = serde_json::to_value(PlayRequest { track_id }).expect("encode play");
        self.request(id, PLAY_METHOD, params)
    }

    fn seek(&mut self, id: u64, position: f64) -> Response {
        let params = serde_json::to_value(SeekRequest { position }).expect("encode seek");
        self.request(id, SEEK_METHOD, params)
    }

    fn pause(&mut self, id: u64) -> Response {
        self.request(id, PAUSE_METHOD, serde_json::json!({}))
    }

    fn resume(&mut self, id: u64) -> Response {
        self.request(id, RESUME_METHOD, serde_json::json!({}))
    }

    /// Pauses, seeks while the deck is still, and resumes. Seeking while the
    /// audio thread is processing a buffer can be overwritten, so settle
    /// between the steps.
    fn pause_seek_resume(&mut self, base_id: u64, position: f64) {
        let paused: PlaybackStateEvent = ok_payload(self.pause(base_id));
        assert_eq!(paused.state, TransportState::Paused);
        thread::sleep(Duration::from_millis(100));
        let _ = self.seek(base_id + 1, position);
        thread::sleep(Duration::from_millis(100));
        let resumed: PlaybackStateEvent = ok_payload(self.resume(base_id + 2));
        assert_eq!(resumed.state, TransportState::Playing);
    }

    fn arm(&mut self, id: u64, track_id: usize, plan: Option<MixPlan>) -> Response {
        let params = serde_json::to_value(ArmRequest { track_id, plan }).expect("encode arm");
        self.request(id, ARM_METHOD, params)
    }

    fn preload(&mut self, id: u64, track_id: usize) -> Response {
        let params = serde_json::to_value(PlayRequest { track_id }).expect("encode preload");
        self.request(id, PRELOAD_METHOD, params)
    }

    fn mix_plan(&mut self, id: u64, from_track_id: usize, to_track_id: usize) -> MixPlanResponse {
        let params = serde_json::to_value(MixPlanRequest {
            from_track_id,
            to_track_id,
        })
        .expect("encode mix_plan");
        ok_payload(self.request(id, MIX_PLAN_METHOD, params))
    }

    fn next(&mut self, id: u64) -> Response {
        self.request(id, NEXT_METHOD, serde_json::json!({}))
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
            let message = self.next_event(left).expect("timed out waiting for state");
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

    fn finish(mut self) -> EngineOutput {
        drop(self.stdin);
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match self.child.try_wait().expect("try wait") {
                Some(status) => {
                    let mut stderr = String::new();
                    if let Some(mut pipe) = self.stderr.take() {
                        use std::io::Read;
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

fn ok_payload<T: serde::de::DeserializeOwned>(response: Response) -> T {
    assert!(
        response.error.is_none(),
        "unexpected error: {:?}",
        response.error
    );
    serde_json::from_value(response.ok.expect("ok payload")).expect("response payload")
}

fn transition_finished(message: &Message) -> Option<TransitionFinishedEvent> {
    let Message::Event(event) = message else {
        return None;
    };
    (event.event == TRANSITION_FINISHED_EVENT)
        .then(|| serde_json::from_value(event.data.clone()).expect("finished payload"))
}

fn transition_progress(message: &Message) -> Option<TransitionProgressEvent> {
    let Message::Event(event) = message else {
        return None;
    };
    (event.event == TRANSITION_PROGRESS_EVENT)
        .then(|| serde_json::from_value(event.data.clone()).expect("progress payload"))
}

fn sample_plan(start: f64, end: f64) -> MixPlan {
    MixPlan {
        start,
        end,
        swap: Some((start + end) / 2.0),
        from: MixPlanStart::Outro,
        in_point: 0.0,
        from_phrase: None,
        to_phrase: None,
    }
}

#[test]
fn arm_phrase_plan_preloads_next_and_transitions_at_mix_point() {
    let temp = TempDir::new("phrase-plan");
    let root = temp.path();
    let a_path = root.join("a.wav");
    let b_path = root.join("b.wav");
    write_fixture_wav(&a_path, 2);
    write_fixture_wav(&b_path, 2);
    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import(1, &[&a_path, &b_path]);
    let (a, b) = (imported.tracks[0].track_id, imported.tracks[1].track_id);
    let _ = engine.analyse(2, &[a, b]);

    let _: PlayResponse = ok_payload(engine.play(3, a));
    engine.wait_for_state(Duration::from_secs(5), |state| {
        state.state == TransportState::Playing && state.track_id == Some(a)
    });
    let mut plan = sample_plan(1.0, 1.4);
    plan.in_point = 0.6;
    let armed: ArmResponse = ok_payload(engine.arm(4, b, Some(plan.clone())));
    assert_eq!(armed.deck, 1);
    assert_eq!(armed.track_id, b);
    assert_eq!(armed.mode, ArmMode::PhrasePlan);
    assert_eq!((armed.mix_point, armed.mix_end), (1.0, 1.4));
    assert_eq!(armed.plan, Some(plan));
    assert_eq!(armed.warning, None);
    engine.wait_for_state(Duration::from_secs(5), |state| {
        state.preloaded_track_id == Some(b) && state.track_id == Some(a)
    });

    let _ = engine.seek(5, 0.8);
    let progress = engine.wait_for_event(Duration::from_secs(5), |message| {
        transition_progress(message)
            .is_some_and(|p| p.from_track_id == Some(a) && p.to_track_id == b && p.progress > 0.0)
    });
    assert!(transition_progress(&progress).is_some());
    let finished = engine.wait_for_event(Duration::from_secs(5), |message| {
        transition_finished(message)
            .is_some_and(|f| f.from_track_id == Some(a) && f.to_track_id == b)
    });
    assert_eq!(
        transition_finished(&finished)
            .expect("finished event")
            .to_track_id,
        b
    );
    let now_playing = engine.wait_for_state(Duration::from_secs(5), |state| {
        state.state == TransportState::Playing && state.track_id == Some(b)
    });
    assert_eq!(now_playing.deck, Some(1));
    assert_eq!(now_playing.preloaded_track_id, None);
    assert!(
        now_playing.position >= 0.5,
        "incoming deck should have started at the plan's in point: {}",
        now_playing.position
    );

    let _: PlaybackStateEvent = ok_payload(engine.request(6, STOP_METHOD, serde_json::json!({})));
    let output = engine.finish();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}

#[test]
fn arm_unusable_plan_falls_back_to_default_fade_with_warning_and_completes() {
    let temp = TempDir::new("unusable-plan");
    let root = temp.path();
    let a_path = root.join("a.wav");
    let b_path = root.join("b.wav");
    write_fixture_wav(&a_path, 2);
    write_fixture_wav(&b_path, 2);
    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import(1, &[&a_path, &b_path]);
    let (a, b) = (imported.tracks[0].track_id, imported.tracks[1].track_id);
    let _ = engine.analyse(2, &[a, b]);

    let _: PlayResponse = ok_payload(engine.play(3, a));
    engine.wait_for_state(Duration::from_secs(5), |state| {
        state.state == TransportState::Playing && state.track_id == Some(a)
    });
    let _ = engine.seek(4, 3.5);
    let armed: ArmResponse = ok_payload(engine.arm(5, b, Some(sample_plan(8.0, 9.0))));
    assert_eq!(armed.mode, ArmMode::DefaultFade);
    assert_eq!(armed.deck, 1);
    assert_eq!(armed.track_id, b);
    assert_eq!(armed.plan, None);
    assert!(
        armed.mix_end > armed.mix_point && armed.mix_end <= 4.0 + 1e-3,
        "default fade points: {}..{}",
        armed.mix_point,
        armed.mix_end
    );
    let warning = armed.warning.expect("fallback warning");
    assert!(warning.contains("unusable"), "warning: {warning}");
    assert!(warning.contains("Default fade"), "warning: {warning}");

    engine.wait_for_event(Duration::from_secs(5), |message| {
        transition_finished(message)
            .is_some_and(|f| f.from_track_id == Some(a) && f.to_track_id == b)
    });
    let now_playing = engine.wait_for_state(Duration::from_secs(5), |state| {
        state.state == TransportState::Playing && state.track_id == Some(b)
    });
    assert_eq!(now_playing.deck, Some(1));

    let _: PlaybackStateEvent = ok_payload(engine.request(6, STOP_METHOD, serde_json::json!({})));
    let output = engine.finish();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}

#[test]
fn arm_missing_analysis_uses_default_fade_with_warning_and_completes() {
    let temp = TempDir::new("missing-analysis");
    let root = temp.path();
    let a_path = root.join("a.wav");
    let b_path = root.join("b.wav");
    write_wav(&a_path, 2.0);
    write_wav(&b_path, 2.0);
    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import(1, &[&a_path, &b_path]);
    let (a, b) = (imported.tracks[0].track_id, imported.tracks[1].track_id);

    let _: PlayResponse = ok_payload(engine.play(2, a));
    engine.wait_for_state(Duration::from_secs(5), |state| {
        state.state == TransportState::Playing && state.track_id == Some(a)
    });
    let armed: ArmResponse = ok_payload(engine.arm(3, b, None));
    assert_eq!(armed.mode, ArmMode::DefaultFade);
    assert_eq!(armed.deck, 1);
    assert_eq!(armed.track_id, b);
    assert_eq!(armed.plan, None);
    assert!(
        (armed.mix_end - 2.0).abs() < 0.1,
        "default fade end: {}",
        armed.mix_end
    );
    let warning = armed.warning.expect("missing analysis warning");
    assert!(warning.contains(&a.to_string()), "warning: {warning}");
    assert!(warning.contains(&b.to_string()), "warning: {warning}");
    assert!(warning.contains("not been analysed"), "warning: {warning}");

    engine.wait_for_event(Duration::from_secs(6), |message| {
        transition_finished(message)
            .is_some_and(|f| f.from_track_id == Some(a) && f.to_track_id == b)
    });
    let now_playing = engine.wait_for_state(Duration::from_secs(5), |state| {
        state.state == TransportState::Playing && state.track_id == Some(b)
    });
    assert_eq!(now_playing.deck, Some(1));

    let _: PlaybackStateEvent = ok_payload(engine.request(4, STOP_METHOD, serde_json::json!({})));
    let output = engine.finish();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}

#[test]
fn next_starts_a_fresh_transition_at_the_nearest_phrase_boundary() {
    let temp = TempDir::new("next-boundary");
    let root = temp.path();
    let a_path = root.join("a.wav");
    let b_path = root.join("b.wav");
    write_fixture_wav(&a_path, 24);
    write_fixture_wav(&b_path, 24);
    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import(1, &[&a_path, &b_path]);
    let (a, b) = (imported.tracks[0].track_id, imported.tracks[1].track_id);
    let analysed = engine.analyse(2, &[a, b]);
    let a_features = analysed
        .iter()
        .find(|features| features.track_id == a)
        .expect("outgoing features")
        .clone();
    let plan = match engine.mix_plan(3, a, b) {
        MixPlanResponse::Planned { plan, .. } => plan,
        other => panic!("expected a phrase plan, got {other:?}"),
    };
    let length = plan.end - plan.start;
    let duration = a_features.duration;
    let boundary = a_features
        .phrases
        .iter()
        .map(|phrase| phrase.start)
        .filter(|&start| start > 0.0 && start + length <= duration)
        .min_by(f64::total_cmp)
        .expect("a phrase boundary with room for the mix");

    let _: PlayResponse = ok_payload(engine.play(4, a));
    engine.wait_for_state(Duration::from_secs(5), |state| {
        state.state == TransportState::Playing && state.track_id == Some(a)
    });
    let _: PreloadResponse = ok_payload(engine.preload(5, b));
    engine.wait_for_state(Duration::from_secs(5), |state| {
        state.preloaded_track_id == Some(b)
    });
    engine.pause_seek_resume(6, boundary - 2.0);
    let armed: ArmResponse = ok_payload(engine.next(9));
    assert_eq!(armed.deck, 1);
    assert_eq!(armed.track_id, b);
    assert_eq!(armed.mode, ArmMode::PhrasePlan);
    assert!(
        (armed.mix_point - boundary).abs() < 1e-3,
        "mix point {} should be the nearest boundary {boundary}",
        armed.mix_point
    );
    assert!(
        (armed.mix_end - (boundary + length)).abs() < 1e-3,
        "mix end {} should fit the plan length {length}",
        armed.mix_end
    );
    assert!(armed.mix_end <= duration + 1e-3, "mix ends past the track");
    assert_eq!(armed.warning, None);
    let chosen = armed.plan.expect("chosen phrase plan");
    assert!((chosen.start - boundary).abs() < 1e-3);
    assert_eq!(chosen.in_point, plan.in_point);
    assert_eq!(chosen.to_phrase, plan.to_phrase);

    // The chosen boundary is still ahead; jumping near the mix end lets the
    // armed transition start and finish without waiting out the whole mix.
    engine.pause_seek_resume(10, armed.mix_end - 0.2);
    let progress = engine.wait_for_event(Duration::from_secs(5), |message| {
        transition_progress(message)
            .is_some_and(|p| p.from_track_id == Some(a) && p.to_track_id == b)
    });
    assert!(transition_progress(&progress).is_some());
    let finished = engine.wait_for_event(Duration::from_secs(5), |message| {
        transition_finished(message)
            .is_some_and(|f| f.from_track_id == Some(a) && f.to_track_id == b)
    });
    assert!(transition_finished(&finished).is_some());
    let now_playing = engine.wait_for_state(Duration::from_secs(5), |state| {
        state.state == TransportState::Playing && state.track_id == Some(b)
    });
    assert_eq!(now_playing.deck, Some(1));

    let _: PlaybackStateEvent = ok_payload(engine.request(13, STOP_METHOD, serde_json::json!({})));
    let output = engine.finish();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}

#[test]
fn next_without_a_fitting_boundary_falls_back_to_default_fade_with_warning() {
    let temp = TempDir::new("next-no-fit");
    let root = temp.path();
    let a_path = root.join("a.wav");
    let b_path = root.join("b.wav");
    write_fixture_wav(&a_path, 24);
    write_fixture_wav(&b_path, 24);
    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import(1, &[&a_path, &b_path]);
    let (a, b) = (imported.tracks[0].track_id, imported.tracks[1].track_id);
    let analysed = engine.analyse(2, &[a, b]);
    let a_features = analysed
        .iter()
        .find(|features| features.track_id == a)
        .expect("outgoing features")
        .clone();
    let plan = match engine.mix_plan(3, a, b) {
        MixPlanResponse::Planned { plan, .. } => plan,
        other => panic!("expected a phrase plan, got {other:?}"),
    };
    let _ = plan;
    let duration = a_features.duration;
    let position = duration - 0.5;

    let _: PlayResponse = ok_payload(engine.play(4, a));
    engine.wait_for_state(Duration::from_secs(5), |state| {
        state.state == TransportState::Playing && state.track_id == Some(a)
    });
    let _: PreloadResponse = ok_payload(engine.preload(5, b));
    engine.wait_for_state(Duration::from_secs(5), |state| {
        state.preloaded_track_id == Some(b)
    });
    engine.pause_seek_resume(6, position);
    let armed: ArmResponse = ok_payload(engine.next(9));
    assert_eq!(armed.mode, ArmMode::DefaultFade);
    assert_eq!(armed.deck, 1);
    assert_eq!(armed.track_id, b);
    assert_eq!(armed.plan, None);
    assert!(
        armed.mix_point >= position - 0.1 && armed.mix_end > armed.mix_point,
        "fallback fade points: {}..{}",
        armed.mix_point,
        armed.mix_end
    );
    assert!(armed.mix_end <= duration + 0.5);
    let warning = armed.warning.expect("no-fit warning");
    assert!(warning.contains("phrase boundary"), "warning: {warning}");
    assert!(warning.contains("Default fade"), "warning: {warning}");

    engine.wait_for_event(Duration::from_secs(5), |message| {
        transition_finished(message)
            .is_some_and(|f| f.from_track_id == Some(a) && f.to_track_id == b)
    });
    let now_playing = engine.wait_for_state(Duration::from_secs(5), |state| {
        state.state == TransportState::Playing && state.track_id == Some(b)
    });
    assert_eq!(now_playing.deck, Some(1));

    let _: PlaybackStateEvent = ok_payload(engine.request(10, STOP_METHOD, serde_json::json!({})));
    let output = engine.finish();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}

#[test]
fn next_missing_analysis_uses_default_fade_with_warning() {
    let temp = TempDir::new("next-missing-analysis");
    let root = temp.path();
    let a_path = root.join("a.wav");
    let b_path = root.join("b.wav");
    write_wav(&a_path, 4.0);
    write_wav(&b_path, 4.0);
    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import(1, &[&a_path, &b_path]);
    let (a, b) = (imported.tracks[0].track_id, imported.tracks[1].track_id);

    let _: PlayResponse = ok_payload(engine.play(2, a));
    engine.wait_for_state(Duration::from_secs(5), |state| {
        state.state == TransportState::Playing && state.track_id == Some(a)
    });
    let _: PreloadResponse = ok_payload(engine.preload(3, b));
    engine.wait_for_state(Duration::from_secs(5), |state| {
        state.preloaded_track_id == Some(b)
    });
    let armed: ArmResponse = ok_payload(engine.next(4));
    assert_eq!(armed.mode, ArmMode::DefaultFade);
    assert_eq!(armed.deck, 1);
    assert_eq!(armed.track_id, b);
    assert_eq!(armed.plan, None);
    assert!(armed.mix_end > armed.mix_point && armed.mix_end <= 4.5);
    let warning = armed.warning.expect("missing analysis warning");
    assert!(warning.contains(&a.to_string()), "warning: {warning}");
    assert!(warning.contains(&b.to_string()), "warning: {warning}");
    assert!(warning.contains("not been analysed"), "warning: {warning}");

    engine.wait_for_event(Duration::from_secs(5), |message| {
        transition_finished(message)
            .is_some_and(|f| f.from_track_id == Some(a) && f.to_track_id == b)
    });
    let now_playing = engine.wait_for_state(Duration::from_secs(5), |state| {
        state.state == TransportState::Playing && state.track_id == Some(b)
    });
    assert_eq!(now_playing.deck, Some(1));

    let _: PlaybackStateEvent = ok_payload(engine.request(5, STOP_METHOD, serde_json::json!({})));
    let output = engine.finish();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}

#[test]
fn arm_reports_errors_for_no_playback_and_missing_track() {
    let temp = TempDir::new("errors");
    let root = temp.path();
    let a_path = root.join("a.wav");
    write_wav(&a_path, 4.0);
    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import(1, &[&a_path]);
    let a = imported.tracks[0].track_id;

    let no_playback = engine.arm(2, a, None);
    assert!(no_playback.ok.is_none());
    assert_eq!(
        no_playback.error.expect("error response").code,
        "not_playing"
    );

    let _: PlayResponse = ok_payload(engine.play(3, a));
    engine.wait_for_state(Duration::from_secs(5), |state| {
        state.state == TransportState::Playing && state.track_id == Some(a)
    });
    let missing = engine.arm(4, 999_999, None);
    assert!(missing.ok.is_none());
    assert_eq!(
        missing.error.expect("error response").code,
        "track_not_found"
    );

    let _: PlaybackStateEvent = ok_payload(engine.request(5, STOP_METHOD, serde_json::json!({})));
    let output = engine.finish();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}
