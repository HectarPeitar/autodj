use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::process::{ChildStdin, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use autodj_protocol::{
    AUDIO_ERROR_EVENT, IMPORT_METHOD, ImportRequest, ImportResponse, MASTER_LEVELS_EVENT,
    Message, NEXT_METHOD, PAUSE_METHOD, PLAY_METHOD, PLAYBACK_POSITION_EVENT,
    SET_MASTER_GAIN_METHOD, PlayRequest, PlayResponse, PlaybackPositionEvent,
    PlaybackStateEvent, PreloadResponse, RESUME_METHOD, SEEK_METHOD, STOP_METHOD, SeekRequest,
    SeekResponse, TRACK_FINISHED_EVENT, TRANSITION_FINISHED_EVENT, TRANSITION_PROGRESS_EVENT,
    MasterGainResponse, MasterLevelsEvent, TransitionFinishedEvent, TransitionProgressEvent,
    TransportState,
};
use autodj_protocol::{ArmMode, ArmResponse};

mod common;
use common::*;

#[test]
fn play_pause_resume_seek_preload_next_and_stop_work_over_protocol() {
    let temp = TempDir::new("flow");
    let root = temp.path();
    let track_a = root.join("a.wav");
    let track_b = root.join("b.wav");
    write_wav(&track_a, 24.0);
    write_wav(&track_b, 24.0);
    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import_ok(1, &[&track_a, &track_b]);
    assert_eq!(imported.tracks.len(), 2);
    let (a, b) = (imported.tracks[0].track_id, imported.tracks[1].track_id);

    let played: PlayResponse = ok_payload(engine.play(2, a));
    assert_eq!(played.track_id, a);
    assert_eq!(played.deck, 0);
    let state = engine.wait_for_state(Duration::from_secs(10), |s| {
        s.state == TransportState::Playing && s.track_id == Some(a)
    });
    assert_eq!(state.deck, Some(0));
    assert!(state.duration > 7.5, "duration: {}", state.duration);

    let position: PlaybackPositionEvent = engine
        .wait_for_event(Duration::from_secs(10), |message| {
            matches!(
                message,
                Message::Event(event) if event.event == PLAYBACK_POSITION_EVENT
            )
        })
        .pipe_payload(PLAYBACK_POSITION_EVENT);
    assert_eq!(position.deck, 0);
    assert_eq!(position.track_id, a);
    assert!(position.position < 2.0, "position: {}", position.position);

    let seek_params = serde_json::to_value(SeekRequest { position: 3.0 }).expect("seek params");
    let seek_response = engine.request(3, SEEK_METHOD, seek_params);
    let seek: SeekResponse = ok_payload(seek_response);
    assert_eq!(seek.track_id, a);
    assert!((seek.position - 3.0).abs() < 1e-6);
    let after_seek = engine.wait_for_event(Duration::from_secs(10), |message| {
        matches!(
            message,
            Message::Event(event) if event.event == PLAYBACK_POSITION_EVENT
                && serde_json::from_value::<PlaybackPositionEvent>(event.data.clone())
                    .is_ok_and(|p| p.track_id == a && p.position >= 3.0)
        )
    });
    let _ = after_seek;

    let pause_response = engine.request(4, PAUSE_METHOD, serde_json::json!({}));
    let paused: PlaybackStateEvent = ok_payload(pause_response);
    assert_eq!(paused.state, TransportState::Paused);
    assert_eq!(paused.track_id, Some(a));

    let resume_response = engine.request(5, RESUME_METHOD, serde_json::json!({}));
    let resumed: PlaybackStateEvent = ok_payload(resume_response);
    assert_eq!(resumed.state, TransportState::Playing);
    assert_eq!(resumed.track_id, Some(a));

    let preloaded: PreloadResponse = ok_payload(engine.preload(6, b));
    assert_eq!(preloaded.track_id, b);
    assert_eq!(preloaded.deck, 1);
    let preloaded_state =
        engine.wait_for_state(Duration::from_secs(10), |s| s.preloaded_track_id == Some(b));
    assert_eq!(preloaded_state.track_id, Some(a));
    assert_eq!(preloaded_state.state, TransportState::Playing);

    let next_response = engine.request(7, NEXT_METHOD, serde_json::json!({}));
    let next: ArmResponse = ok_payload(next_response);
    assert_eq!(next.mode, ArmMode::DefaultFade);
    assert_eq!(next.deck, 1);
    assert_eq!(next.track_id, b);
    assert_eq!(next.plan, None);
    assert!(next.mix_end > next.mix_point);
    assert_eq!(next.in_point, 0.0);
    assert_eq!(next.in_end, next.mix_end - next.mix_point);
    let warning = next.warning.expect("missing analysis warning");
    assert!(warning.contains("not been analysed"), "warning: {warning}");
    assert!(warning.contains("Default fade"), "warning: {warning}");
    let progress: TransitionProgressEvent = engine
        .wait_for_event(Duration::from_secs(10), |message| {
            matches!(
                message,
                Message::Event(event) if event.event == TRANSITION_PROGRESS_EVENT
            )
        })
        .pipe_payload(TRANSITION_PROGRESS_EVENT);
    assert_eq!(progress.from_track_id, Some(a));
    assert_eq!(progress.to_track_id, b);
    let finished: TransitionFinishedEvent = engine
        .wait_for_event(Duration::from_secs(15), |message| {
            matches!(
                message,
                Message::Event(event) if event.event == TRANSITION_FINISHED_EVENT
            )
        })
        .pipe_payload(TRANSITION_FINISHED_EVENT);
    assert_eq!(finished.from_track_id, Some(a));
    assert_eq!(finished.to_track_id, b);
    let now_playing = engine.wait_for_state(Duration::from_secs(10), |s| {
        s.state == TransportState::Playing && s.track_id == Some(b)
    });
    assert_eq!(now_playing.deck, Some(1));

    let stop_response = engine.request(8, STOP_METHOD, serde_json::json!({}));
    let stopped: PlaybackStateEvent = ok_payload(stop_response);
    assert_eq!(stopped.state, TransportState::Stopped);
    assert_eq!(stopped.track_id, None);
    let played_again: PlayResponse = ok_payload(engine.play(9, a));
    assert_eq!(played_again.track_id, a);
    engine.wait_for_state(Duration::from_secs(10), |s| {
        s.state == TransportState::Playing && s.track_id == Some(a)
    });
    let stop_again = engine.request(10, STOP_METHOD, serde_json::json!({}));
    let stopped_again: PlaybackStateEvent = ok_payload(stop_again);
    assert_eq!(stopped_again.state, TransportState::Stopped);
    let output = engine.finish();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}

#[test]
fn master_gain_and_level_events_stream_over_protocol() {
    let temp = TempDir::new("master");
    let root = temp.path();
    let track_a = root.join("a.wav");
    write_wav(&track_a, 8.0);
    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import_ok(1, &[&track_a]);
    let a = imported.tracks[0].track_id;
    let _: PlayResponse = ok_payload(engine.play(2, a));
    engine.wait_for_state(Duration::from_secs(5), |s| {
        s.state == TransportState::Playing && s.track_id == Some(a)
    });

    let params = serde_json::to_value(autodj_protocol::MasterGainRequest { gain: 0.8 })
        .expect("encode gain");
    let response = engine.request(3, SET_MASTER_GAIN_METHOD, params);
    let applied: MasterGainResponse = ok_payload(response);
    assert!((applied.gain - 0.8).abs() < 1e-9);

    let invalid = engine.request(
        4,
        SET_MASTER_GAIN_METHOD,
        serde_json::json!({"gain": 1.5}),
    );
    assert_eq!(
        invalid.error.expect("invalid gain error").code,
        "invalid_request"
    );

    let levels = |message: &Message| {
        matches!(message, Message::Event(event) if event.event == MASTER_LEVELS_EVENT)
    };
    let first: MasterLevelsEvent = engine
        .wait_for_event(Duration::from_secs(3), levels)
        .pipe_payload(MASTER_LEVELS_EVENT);
    assert!((0.0..=1.0).contains(&first.left));
    assert!((0.0..=1.0).contains(&first.right));
    let started = Instant::now();
    let second: MasterLevelsEvent = engine
        .wait_for_event(Duration::from_secs(1), levels)
        .pipe_payload(MASTER_LEVELS_EVENT);
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "master level events should stream near 20 Hz, took {:?}",
        started.elapsed()
    );
    assert!((0.0..=1.0).contains(&second.left));
    assert!((0.0..=1.0).contains(&second.right));

    let stop_response = engine.request(5, STOP_METHOD, serde_json::json!({}));
    assert!(stop_response.error.is_none());
    let output = engine.finish();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}

#[test]
fn preload_does_not_interrupt_current_playback() {
    let temp = TempDir::new("preload");
    let root = temp.path();
    let track_a = root.join("a.wav");
    let track_b = root.join("b.wav");
    write_wav(&track_a, 8.0);
    write_wav(&track_b, 8.0);
    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import_ok(1, &[&track_a, &track_b]);
    let (a, b) = (imported.tracks[0].track_id, imported.tracks[1].track_id);
    let _: PlayResponse = ok_payload(engine.play(2, a));
    engine.wait_for_state(Duration::from_secs(5), |s| {
        s.state == TransportState::Playing && s.track_id == Some(a)
    });
    let before = engine
        .wait_for_event(Duration::from_secs(3), |message| {
            matches!(
                message,
                Message::Event(event) if event.event == PLAYBACK_POSITION_EVENT
            )
        })
        .pipe_payload::<PlaybackPositionEvent>(PLAYBACK_POSITION_EVENT);
    let preloaded: PreloadResponse = ok_payload(engine.preload(3, b));
    assert_eq!(preloaded.deck, 1);
    let after = engine
        .wait_for_event(Duration::from_secs(3), |message| {
            matches!(
                message,
                Message::Event(event) if event.event == PLAYBACK_POSITION_EVENT
                    && serde_json::from_value::<PlaybackPositionEvent>(event.data.clone())
                        .is_ok_and(|p| p.track_id == a && p.position > before.position)
            )
        })
        .pipe_payload::<PlaybackPositionEvent>(PLAYBACK_POSITION_EVENT);
    assert!(after.position > before.position);
    let stop_response = engine.request(4, STOP_METHOD, serde_json::json!({}));
    assert!(stop_response.error.is_none());
    let output = engine.finish();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}

#[test]
fn closing_stdin_fades_quickly_logs_reason_and_exits_cleanly() {
    let temp = TempDir::new("eof");
    let root = temp.path();
    let track_a = root.join("a.wav");
    write_wav(&track_a, 8.0);
    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import_ok(1, &[&track_a]);
    let a = imported.tracks[0].track_id;
    let _: PlayResponse = ok_payload(engine.play(2, a));
    engine.wait_for_state(Duration::from_secs(5), |s| {
        s.state == TransportState::Playing && s.track_id == Some(a)
    });
    let started = Instant::now();
    let output = engine.finish();
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "engine should quick-fade and exit promptly on EOF, took {:?}",
        started.elapsed()
    );
    assert!(output.status.success(), "stderr: {}", output.stderr);
    assert!(
        output.stderr.contains("link closed") || output.stderr.contains("EOF"),
        "stderr should log the link reason: {}",
        output.stderr
    );
    // stdout only carries protocol lines (events are fine, garbage is not).
}

#[test]
fn play_of_missing_track_reports_invalid_track_id() {
    let temp = TempDir::new("missing-id");
    let root = temp.path();
    let mut engine = EngineProcess::spawn(root);
    let response = engine.play(1, 999_999);
    assert!(response.ok.is_none());
    let error = response.error.expect("error response");
    assert_eq!(error.code, "track_not_found");
    assert!(
        error.message.contains("999999"),
        "message: {}",
        error.message
    );
    let output = engine.finish();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}

#[test]
fn failed_track_load_returns_error_and_reports_audio_error() {
    let temp = TempDir::new("load-error");
    let root = temp.path();
    let track_a = root.join("a.wav");
    write_wav(&track_a, 8.0);
    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import_ok(1, &[&track_a]);
    let a = imported.tracks[0].track_id;
    fs::remove_file(&track_a).expect("remove imported track");
    let response = engine.play(2, a);
    assert!(response.ok.is_none());
    let error = response.error.expect("error response");
    assert_eq!(error.code, "load_failed");
    let _audio_error = engine.wait_for_event(Duration::from_secs(3), |message| {
        matches!(
            message,
            Message::Event(event) if event.event == AUDIO_ERROR_EVENT
        )
    });
    let stopped = engine.wait_for_state(Duration::from_secs(3), |s| {
        s.state == TransportState::Stopped && s.track_id.is_none()
    });
    assert_eq!(stopped.preloaded_track_id, None);
    let output = engine.finish();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}

#[test]
fn track_finished_event_marks_transport_stopped() {
    let temp = TempDir::new("finished");
    let root = temp.path();
    let track_a = root.join("short.wav");
    write_wav(&track_a, 0.8);
    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import_ok(1, &[&track_a]);
    let a = imported.tracks[0].track_id;
    let _: PlayResponse = ok_payload(engine.play(2, a));
    let finished = engine.wait_for_event(Duration::from_secs(5), |message| {
        matches!(
            message,
            Message::Event(event) if event.event == TRACK_FINISHED_EVENT
        )
    });
    let _ = finished;
    let stopped = engine.wait_for_state(Duration::from_secs(3), |s| {
        s.state == TransportState::Stopped && s.track_id.is_none()
    });
    assert_eq!(stopped.state, TransportState::Stopped);
    let output = engine.finish();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}

#[test]
fn track_finished_clears_stale_preloaded_state() {
    let temp = TempDir::new("finished-preloaded");
    let root = temp.path();
    let track_a = root.join("short.wav");
    let track_b = root.join("long.wav");
    write_wav(&track_a, 0.8);
    write_wav(&track_b, 8.0);
    let mut engine = EngineProcess::spawn(root);
    let imported = engine.import_ok(1, &[&track_a, &track_b]);
    let (a, b) = (imported.tracks[0].track_id, imported.tracks[1].track_id);
    let _: PlayResponse = ok_payload(engine.play(2, a));
    let _: PreloadResponse = ok_payload(engine.preload(3, b));
    engine.wait_for_state(Duration::from_secs(3), |s| s.preloaded_track_id == Some(b));
    engine.wait_for_event(Duration::from_secs(5), |message| {
        matches!(
            message,
            Message::Event(event) if event.event == TRACK_FINISHED_EVENT
        )
    });
    let stopped = engine.wait_for_state(Duration::from_secs(3), |s| {
        s.state == TransportState::Stopped && s.track_id.is_none()
    });
    assert_eq!(stopped.preloaded_track_id, None);
    let next = engine.request(4, NEXT_METHOD, serde_json::json!({}));
    assert_eq!(
        next.error.expect("stale preloaded must not be usable").code,
        "nothing_preloaded"
    );
    let output = engine.finish();
    assert!(output.status.success(), "stderr: {}", output.stderr);
}

#[test]
fn failed_write_on_link_fades_quickly_and_exits_cleanly() {
    let temp = TempDir::new("write-fail");
    let root = temp.path();
    let track_a = root.join("a.wav");
    write_wav(&track_a, 8.0);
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
    let mut stdin = child.stdin.take().expect("piped stdin");
    let mut reader = BufReader::new(child.stdout.take().expect("piped stdout"));
    let mut stderr = child.stderr.take().expect("piped stderr");
    let send = |stdin: &mut ChildStdin, message: &Message| {
        stdin
            .write_all(message.to_json_line().as_bytes())
            .expect("write stdin");
        stdin.flush().expect("flush stdin");
    };
    let read = |reader: &mut BufReader<std::process::ChildStdout>| -> Message {
        let mut line = String::new();
        let read = reader.read_line(&mut line).expect("read stdout");
        assert!(read > 0, "engine closed stdout unexpectedly");
        Message::from_json_line(&line).expect("protocol line")
    };
    match read(&mut reader) {
        Message::Handshake(_) => {}
        other => panic!("expected handshake, got {other:?}"),
    }
    send(&mut stdin, &Message::handshake("test-client", "0.1.0"));
    let import_params = serde_json::to_value(ImportRequest {
        paths: vec![track_a.to_string_lossy().into_owned()],
    })
    .expect("import params");
    send(
        &mut stdin,
        &Message::request(1, IMPORT_METHOD, import_params),
    );
    let track_id = loop {
        match read(&mut reader) {
            Message::Response(response) if response.id == 1 => {
                let imported: ImportResponse =
                    serde_json::from_value(response.ok.expect("import ok")).expect("import");
                break imported.tracks[0].track_id;
            }
            Message::Event(_) => continue,
            other => panic!("unexpected message: {other:?}"),
        }
    };
    let play_params = serde_json::to_value(PlayRequest { track_id }).expect("play params");
    send(&mut stdin, &Message::request(2, PLAY_METHOD, play_params));
    loop {
        match read(&mut reader) {
            Message::Response(response) if response.id == 2 => {
                assert!(response.error.is_none());
                break;
            }
            Message::Event(_) => continue,
            other => panic!("unexpected message: {other:?}"),
        }
    }
    // Break the write side of the link by closing our read end of stdout.
    drop(reader);
    let seek_params = serde_json::to_value(SeekRequest { position: 1.0 }).expect("seek params");
    send(&mut stdin, &Message::request(3, SEEK_METHOD, seek_params));

    let started = Instant::now();
    let status = loop {
        match child.try_wait().expect("try wait") {
            Some(status) => break status,
            None if started.elapsed() > Duration::from_secs(2) => {
                let _ = child.kill();
                panic!("engine did not quick-fade and exit after a failed write");
            }
            None => thread::sleep(Duration::from_millis(10)),
        }
    };
    let mut stderr_text = String::new();
    {
        use std::io::Read;
        stderr
            .read_to_string(&mut stderr_text)
            .expect("read stderr");
    }
    assert!(status.success(), "stderr: {stderr_text}");
    assert!(
        stderr_text.contains("failed to write") || stderr_text.contains("link"),
        "stderr should log the failed write reason: {stderr_text}"
    );
}

trait MessagePipe {
    fn pipe_payload<T: serde::de::DeserializeOwned>(self, event_name: &str) -> T;
}

impl MessagePipe for Message {
    fn pipe_payload<T: serde::de::DeserializeOwned>(self, event_name: &str) -> T {
        match self {
            Message::Event(event) => {
                assert_eq!(event.event, event_name);
                serde_json::from_value(event.data).expect("event payload")
            }
            other => panic!("expected {event_name} event, got {other:?}"),
        }
    }
}
