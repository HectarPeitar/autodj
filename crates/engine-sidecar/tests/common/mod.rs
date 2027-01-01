#![allow(dead_code)]

use std::collections::{BTreeSet, VecDeque};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use autodj_protocol::{
    ANALYSE_METHOD, ANALYSIS_FAILED_EVENT, ANALYSIS_FINISHED_EVENT, AnalyseRequest,
    AnalyseResponse, AnalysisFailure, ArmRequest, IMPORT_METHOD, ImportRequest, ImportResponse,
    MIX_PLAN_METHOD, Message, MixPlan, MixPlanRequest, NEXT_METHOD, PAUSE_METHOD, PLAY_METHOD,
    PLAYBACK_STATE_EVENT, PRELOAD_METHOD, PlayRequest, PlaybackStateEvent, RESUME_METHOD, Response,
    SEEK_METHOD, SeekRequest, TRACK_ART_METHOD, TRACK_FEATURES_METHOD, TRACK_WAVEFORM_METHOD,
    TrackArtRequest, TrackFeatures, TrackFeaturesRequest, TrackWaveformRequest,
};

pub const ENGINE_SENDER: &str = "autodj-engine-sidecar";

pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub fn new(name: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("autodj-engine-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

pub struct EngineOutput {
    pub status: ExitStatus,
    pub stderr: String,
}

pub struct EngineProcess {
    child: Child,
    stdin: ChildStdin,
    messages: Receiver<Message>,
    events: VecDeque<Message>,
    stderr: Option<ChildStderr>,
    reader: Option<JoinHandle<()>>,
}

impl EngineProcess {
    pub fn spawn(root: &Path) -> Self {
        let mut engine = Self::spawn_raw(root);
        engine.complete_handshake();
        engine
    }

    pub fn spawn_raw(root: &Path) -> Self {
        let library = root.join("library.sqlite");
        let home = root.join("home");
        fs::create_dir_all(&home).expect("create home");
        let mut command = Command::new(env!("CARGO_BIN_EXE_autodj-engine-sidecar"));
        command
            .env("AUTODJ_LIBRARY_PATH", &library)
            .env("OPENDJ_NO_AUDIO", "1")
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", root.join("config"))
            .env("XDG_CACHE_HOME", root.join("cache"))
            .env_remove("OPENDJ_CONFIG")
            .env_remove("OPENDJ_MUSIC")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        Self::start(&mut command)
    }

    pub fn spawn_with_env(library_path: Option<&Path>, extra_env: &[(&str, &Path)]) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_autodj-engine-sidecar"));
        command
            .env("OPENDJ_NO_AUDIO", "1")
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
        let mut engine = Self::start(&mut command);
        engine.complete_handshake();
        engine
    }

    fn start(command: &mut Command) -> Self {
        let mut child = command.spawn().expect("spawn engine sidecar");
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = BufReader::new(child.stdout.take().expect("piped stdout"));
        let stderr = child.stderr.take();
        let (tx, rx) = mpsc::channel();
        let reader = thread::spawn(move || {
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
        Self {
            child,
            stdin,
            messages: rx,
            events: VecDeque::new(),
            stderr,
            reader: Some(reader),
        }
    }

    pub fn read_handshake(&mut self) -> autodj_protocol::Handshake {
        match self.receive_timeout(Duration::from_secs(5)) {
            Message::Handshake(handshake) => handshake,
            other => panic!("expected engine handshake, got {other:?}"),
        }
    }

    pub fn complete_handshake(&mut self) {
        let handshake = self.read_handshake();
        assert_eq!(handshake.sender.name, ENGINE_SENDER);
        self.send(&Message::handshake("test-client", "0.1.0"));
    }

    pub fn send(&mut self, message: &Message) {
        self.write_raw(&message.to_json_line());
    }

    pub fn write_raw(&mut self, line: &str) {
        self.stdin.write_all(line.as_bytes()).expect("write stdin");
        self.stdin.flush().expect("flush stdin");
    }

    pub fn receive_timeout(&mut self, timeout: Duration) -> Message {
        match self.messages.recv_timeout(timeout) {
            Ok(message) => message,
            Err(RecvTimeoutError::Timeout) => panic!("timed out waiting for engine message"),
            Err(RecvTimeoutError::Disconnected) => {
                panic!("engine closed stdout before sending a message")
            }
        }
    }

    pub fn next_event(&mut self, timeout: Duration) -> Option<Message> {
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

    pub fn wait_for_event(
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

    pub fn request(&mut self, id: u64, method: &str, params: serde_json::Value) -> Response {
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

    pub fn library_list(&mut self, id: u64) -> Response {
        self.request(
            id,
            autodj_protocol::LIBRARY_LIST_METHOD,
            serde_json::json!({}),
        )
    }

    pub fn reanalyse_request(&mut self, id: u64, track_ids: &[usize]) -> AnalyseResponse {
        let params = serde_json::to_value(autodj_protocol::ReanalyseRequest {
            track_ids: track_ids.to_vec(),
        })
        .expect("encode reanalyse params");
        ok_payload(self.request(id, autodj_protocol::REANALYSE_METHOD, params))
    }

    pub fn import(&mut self, id: u64, paths: &[&Path]) -> Response {
        let params = serde_json::to_value(ImportRequest {
            paths: paths
                .iter()
                .map(|path| path.to_string_lossy().into_owned())
                .collect(),
        })
        .expect("encode import params");
        self.request(id, IMPORT_METHOD, params)
    }

    pub fn import_ok(&mut self, id: u64, paths: &[&Path]) -> ImportResponse {
        ok_payload(self.import(id, paths))
    }

    pub fn analyse_request(&mut self, id: u64, track_ids: &[usize]) -> AnalyseResponse {
        let params = serde_json::to_value(AnalyseRequest {
            track_ids: track_ids.to_vec(),
        })
        .expect("encode analyse params");
        ok_payload(self.request(id, ANALYSE_METHOD, params))
    }

    pub fn wait_for_analysis(&mut self, requested: &[usize]) -> Vec<Message> {
        let mut remaining: BTreeSet<usize> = requested.iter().copied().collect();
        let mut events = Vec::new();
        let buffered: Vec<Message> = self.events.drain(..).collect();
        for message in buffered {
            if let Some(track_id) = terminal_analysis_track(&message) {
                remaining.remove(&track_id);
            }
            events.push(message);
        }
        while !remaining.is_empty() {
            let message = self.receive_timeout(Duration::from_secs(60));
            if let Some(track_id) = terminal_analysis_track(&message) {
                remaining.remove(&track_id);
            }
            events.push(message);
        }
        events
    }

    pub fn clear_events(&mut self) {
        self.events.clear();
    }

    pub fn drain_events(&mut self) -> Vec<Message> {
        self.events.drain(..).collect()
    }

    pub fn buffered_terminal_tracks(&self) -> Vec<usize> {
        self.events
            .iter()
            .filter_map(terminal_analysis_track)
            .collect()
    }

    pub fn query_features(&mut self, id: u64, track_id: usize) -> Response {
        let params = serde_json::to_value(TrackFeaturesRequest { track_id })
            .expect("encode features params");
        self.request(id, TRACK_FEATURES_METHOD, params)
    }

    pub fn query_art(&mut self, id: u64, track_id: usize) -> Response {
        let params = serde_json::to_value(TrackArtRequest { track_id }).expect("encode art params");
        self.request(id, TRACK_ART_METHOD, params)
    }

    pub fn track_waveform(&mut self, id: u64, track_id: usize) -> Response {
        let params = serde_json::to_value(TrackWaveformRequest { track_id })
            .expect("encode waveform params");
        self.request(id, TRACK_WAVEFORM_METHOD, params)
    }

    pub fn play(&mut self, id: u64, track_id: usize) -> Response {
        let params = serde_json::to_value(PlayRequest { track_id }).expect("encode play");
        self.request(id, PLAY_METHOD, params)
    }

    pub fn preload(&mut self, id: u64, track_id: usize) -> Response {
        let params = serde_json::to_value(PlayRequest { track_id }).expect("encode preload");
        self.request(id, PRELOAD_METHOD, params)
    }

    pub fn seek(&mut self, id: u64, position: f64) -> Response {
        let params = serde_json::to_value(SeekRequest { position }).expect("encode seek");
        self.request(id, SEEK_METHOD, params)
    }

    pub fn pause(&mut self, id: u64) -> Response {
        self.request(id, PAUSE_METHOD, serde_json::json!({}))
    }

    pub fn resume(&mut self, id: u64) -> Response {
        self.request(id, RESUME_METHOD, serde_json::json!({}))
    }

    pub fn arm(&mut self, id: u64, track_id: usize, plan: Option<MixPlan>) -> Response {
        let params = serde_json::to_value(ArmRequest { track_id, plan }).expect("encode arm");
        self.request(id, autodj_protocol::ARM_METHOD, params)
    }

    pub fn next(&mut self, id: u64) -> Response {
        self.request(id, NEXT_METHOD, serde_json::json!({}))
    }

    pub fn mix_plan(&mut self, id: u64, from_track_id: usize, to_track_id: usize) -> Response {
        let params = serde_json::to_value(MixPlanRequest {
            from_track_id,
            to_track_id,
        })
        .expect("encode mix_plan");
        self.request(id, MIX_PLAN_METHOD, params)
    }

    pub fn wait_for_state(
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

    pub fn finish(mut self) -> EngineOutput {
        drop(self.stdin);
        let status = wait_child(&mut self.child);
        let stderr = read_stderr(self.stderr.take());
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        EngineOutput { status, stderr }
    }

    pub fn finish_clean(mut self) -> EngineOutput {
        drop(self.stdin);
        let status = wait_child(&mut self.child);
        let stderr = read_stderr(self.stderr.take());
        if let Some(reader) = self.reader.take() {
            reader.join().expect("engine stdout reader panicked");
        }
        let mut leftover = Vec::new();
        while let Ok(message) = self.messages.try_recv() {
            leftover.push(format!("{message:?}"));
        }
        leftover.extend(self.events.drain(..).map(|message| format!("{message:?}")));
        assert!(
            leftover.is_empty(),
            "engine stdout carried unexpected messages: {leftover:?}"
        );
        EngineOutput { status, stderr }
    }
}

fn wait_child(child: &mut Child) -> ExitStatus {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match child.try_wait().expect("try wait") {
            Some(status) => return status,
            None if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                panic!("engine did not exit within 10 s");
            }
            None => thread::sleep(Duration::from_millis(10)),
        }
    }
}

fn read_stderr(stderr: Option<ChildStderr>) -> String {
    let mut text = String::new();
    if let Some(mut pipe) = stderr {
        pipe.read_to_string(&mut text).expect("read stderr");
    }
    text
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

pub fn ok_payload<T: serde::de::DeserializeOwned>(response: Response) -> T {
    assert!(
        response.error.is_none(),
        "unexpected error: {:?}",
        response.error
    );
    serde_json::from_value(response.ok.expect("ok payload")).expect("response payload")
}

pub fn write_wav(path: &Path, seconds: f64) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create wav parent");
    }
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

/// Writes openDJ's deterministic 4/4 synthetic fixture with `bars` bars, returning its duration.
pub fn write_fixture_wav(path: &Path, bars: usize) -> f64 {
    let fixture = opendj_engine::fixtures::odd_meter(4, 120.0, bars);
    write_audio_wav(path, &fixture.audio);
    fixture.audio.duration()
}

/// Writes the deterministic fixture WAV with a RIFF INFO `IART` artist tag.
pub fn write_fixture_wav_with_artist(path: &Path, bars: usize, artist: &str) -> f64 {
    write_fixture_wav_with_tags(path, bars, Some(artist), None, None)
}

/// Writes the deterministic fixture WAV with RIFF INFO title/artist/album tags.
pub fn write_fixture_wav_with_tags(
    path: &Path,
    bars: usize,
    artist: Option<&str>,
    title: Option<&str>,
    album: Option<&str>,
) -> f64 {
    let duration = write_fixture_wav(path, bars);
    let mut body = Vec::new();
    body.extend_from_slice(b"INFO");
    for (id, value) in [(b"IART", artist), (b"INAM", title), (b"IPRD", album)] {
        let Some(value) = value else { continue };
        let mut bytes = value.as_bytes().to_vec();
        bytes.push(0);
        let pad = bytes.len() % 2;
        body.extend_from_slice(id);
        body.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        body.extend_from_slice(&bytes);
        if pad == 1 {
            body.push(0);
        }
    }
    let mut bytes = fs::read(path).expect("read fixture wav");
    let mut list = Vec::new();
    list.extend_from_slice(b"LIST");
    list.extend_from_slice(&(body.len() as u32).to_le_bytes());
    list.extend_from_slice(&body);
    let riff_size = (bytes.len() + list.len() - 8) as u32;
    bytes[4..8].copy_from_slice(&riff_size.to_le_bytes());
    bytes.extend_from_slice(&list);
    fs::write(path, bytes).expect("write wav");
    duration
}
