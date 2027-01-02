//! Builds the Rune application and wires the Brain link lifecycle.

use rune::{App, AppSpec, Tx, WindowPlacement};

use crate::fixtures;
use crate::model::State;
use crate::view;

const MIN_LAYOUT_SIZE: (f32, f32) = (1100.0, 720.0);
/// shortcut: temporary high-DPI boost until the full auto/manual UI scale lands.
const HIGH_DPI_ZOOM: f32 = 1.35;

/// Temporary resolution fix: high-DPI Windows screens still look small after
/// Rune's OS scaling, so add a modest boost that still fits the minimum layout.
pub(crate) fn ui_zoom_for_window(content: (f32, f32), window_scale: f64) -> f32 {
    if !(window_scale.is_finite() && window_scale > 1.0) {
        return 1.0;
    }
    let fit = ((content.0 - 1.0) / MIN_LAYOUT_SIZE.0)
        .min((content.1 - 1.0) / MIN_LAYOUT_SIZE.1);
    let fit = if fit.is_finite() { fit } else { 1.0 };
    HIGH_DPI_ZOOM.min(fit).max(1.0)
}

fn on_placement(state: &mut State, placement: WindowPlacement, tx: &mut Tx) -> bool {
    let zoom = ui_zoom_for_window(placement.logical_content_size(), placement.scale);
    if (state.ui_zoom - zoom).abs() < 0.0005 {
        return false;
    }
    state.ui_zoom = zoom;
    tx.set_window_size_limits(
        Some((MIN_LAYOUT_SIZE.0 * zoom, MIN_LAYOUT_SIZE.1 * zoom)),
        None,
    );
    true
}

pub fn build() -> App<State> {
    let spec = AppSpec::<State> {
        min_size: Some(MIN_LAYOUT_SIZE),
        scenes: fixtures::SCENES,
        poll: Some(crate::model::poll),
        ..AppSpec::new("autodj", (1280.0, 800.0), State::default, view::view)
    };
    let app = App::new(spec).srgb_blend(true).maximized(true).on_placement(on_placement);
    let handle = app.handle();
    let ready_handle = handle.clone();
    app.on_ready(move |_| {
        let notify = ready_handle.clone();
        ready_handle.update(move |state, tx| {
            if !state.is_fixture() {
                state.start_connection(notify);
                tx.instant();
            }
        });
    })
    .on_close_request(|state, _| state.request_window_close())
    .on_close(|state, _| state.shutdown())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ConnectionState, NoticeKey, State};
    use autodj_protocol::{
        AnalysisStatus, Diagnostic, LIBRARY_SNAPSHOT_EVENT, Message, PreloadLock,
        SESSION_SNAPSHOT_EVENT, SessionSnapshot, TransportState,
    };
    use rune::{CloseResponse, Env, Key, KeyEvent, Mods, PhysicalInput};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    #[test]
    fn ui_zoom_boosts_high_dpi_only_and_stays_inside_min_layout() {
        assert_eq!(ui_zoom_for_window((1920.0, 1000.0), 1.0), 1.0);
        let laptop = ui_zoom_for_window((1646.0, 960.0), 1.75);
        assert!(laptop > 1.3 && laptop <= HIGH_DPI_ZOOM, "zoom {laptop}");
        assert_eq!(ui_zoom_for_window((1920.0, 1000.0), 2.0), HIGH_DPI_ZOOM);
        assert_eq!(ui_zoom_for_window((1280.0, 720.0), 1.75), 1.0);
    }

    fn temp_dir(name: &str) -> PathBuf {
        let unique = format!(
            "autodj-ui-app-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock after epoch")
                .as_nanos()
        );
        let dir = std::env::temp_dir().join(unique);
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[cfg(unix)]
    fn stopped_session(ordered: bool, queue: Vec<usize>) -> SessionSnapshot {
        let mut session = fixtures::active_snapshot();
        session.playback_state = TransportState::Stopped;
        session.transition = None;
        session.current_track_id = None;
        session.next_track_id = None;
        session.preload_lock = PreloadLock {
            active: false,
            track_id: None,
        };
        session.planned_length_seconds = None;
        session.queue = queue;
        session.pins = Vec::new();
        session.queue_ordered = ordered;
        session
    }

    #[cfg(unix)]
    fn snapshot_line(snapshot: &SessionSnapshot) -> String {
        Message::event(
            SESSION_SNAPSHOT_EVENT,
            serde_json::to_value(snapshot).expect("snapshot JSON"),
        )
        .to_json_line()
    }

    #[cfg(unix)]
    fn fake_start_brain(
        dir: &Path,
        startup: &[String],
        queue_crate_reply: &[String],
        order_reply: &[String],
        start_reply: &[String],
    ) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;

        let intents = dir.join("intents.jsonl");
        let mut script = String::from(
            "#!/bin/sh\nprintf '%s\\n' '{\"type\":\"handshake\",\"protocol_version\":1,\"sender\":{\"name\":\"autodj-brain\",\"version\":\"0.1.0\"}}'\n",
        );
        for line in startup {
            script.push_str(&format!("printf '%s\\n' '{}'\n", line.trim_end()));
        }
        script.push_str(&format!(
            "IFS= read -r line\nwhile IFS= read -r line; do\n  printf '%s\\n' \"$line\" >> '{}'\n  case \"$line\" in\n",
            intents.display()
        ));
        script.push_str("    *queue_crate*)\n");
        script.push_str(
            "      id=$(printf '%s' \"$line\" | sed -n 's/.*\"id\":\\([0-9]*\\).*/\\1/p')\n",
        );
        script.push_str("      printf '{\"type\":\"response\",\"id\":%s,\"ok\":{}}\\n' \"$id\"\n");
        for line in queue_crate_reply {
            script.push_str(&format!("      printf '%s\\n' '{}'\n", line.trim_end()));
        }
        script.push_str("      ;;\n    *order_queue*)\n");
        for line in order_reply {
            script.push_str(&format!("      printf '%s\\n' '{}'\n", line.trim_end()));
        }
        script.push_str("      ;;\n    *start*)\n");
        for line in start_reply {
            script.push_str(&format!("      printf '%s\\n' '{}'\n", line.trim_end()));
        }
        script.push_str("      ;;\n  esac\ndone\n");
        let brain = dir.join("brain");
        fs::write(&brain, script).expect("write fake Brain");
        fs::set_permissions(&brain, fs::Permissions::from_mode(0o755)).expect("chmod fake Brain");
        brain
    }

    #[cfg(unix)]
    fn connect_start_brain(brain: PathBuf, expected_queue: Vec<usize>) -> rune::Runtime<State> {
        let mut state = State::default();
        state.brain_path = Some(brain);
        let app = build().init(move || state);
        let mut rt = app.headless_runtime_with_on_ready((1280.0, 800.0), Env::new(true, 1.0));
        rt.frame(0.0);
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            rt.frame(1.0 / 60.0);
            if rt.state.connection == ConnectionState::Connected
                && rt.state.library.tracks.len() == 5
                && rt.state.snapshot.queue == expected_queue
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(rt.state.library.tracks.len(), 5);
        assert_eq!(rt.state.snapshot.queue, expected_queue);
        rt
    }

    #[cfg(unix)]
    fn click_element(rt: &mut rune::Runtime<State>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
    }

    #[cfg(unix)]
    fn close_after_test(rt: &mut rune::Runtime<State>) {
        if rt.request_close() == CloseResponse::Defer {
            rt.frame(1.0 / 60.0);
            click_element(rt, "close-confirm");
            rt.frame(1.0 / 60.0);
        }
    }

    #[cfg(unix)]
    fn wait_for_intent(intents: &Path, needle: &str) -> String {
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut captured = String::new();
        while Instant::now() < deadline {
            captured = fs::read_to_string(intents).unwrap_or_default();
            if captured.contains(needle) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        captured
    }

    #[cfg(unix)]
    #[test]
    fn on_ready_spawns_brain_receives_snapshot_and_cleans_up_on_close() {
        use std::os::unix::fs::PermissionsExt;

        let dir = temp_dir("live");
        let handshake_file = dir.join("client_handshake");
        let exited_file = dir.join("exited");
        let snapshot_file = dir.join("snapshot.jsonl");
        let snapshot_event = Message::event(
            SESSION_SNAPSHOT_EVENT,
            serde_json::to_value(fixtures::active_snapshot()).expect("snapshot JSON"),
        )
        .to_json_line();
        fs::write(&snapshot_file, snapshot_event).expect("write snapshot event");
        let brain = dir.join("brain");
        fs::write(
            &brain,
            format!(
                "#!/bin/sh\n\
                 printf '%s\\n' '{{\"type\":\"handshake\",\"protocol_version\":1,\"sender\":{{\"name\":\"autodj-brain\",\"version\":\"0.1.0\"}}}}'\n\
                 IFS= read -r line\n\
                 printf '%s\\n' \"$line\" > '{}'\n\
                 cat '{}'\n\
                 while IFS= read -r line; do :; done\n\
                 printf 'exited\\n' > '{}'",
                handshake_file.display(),
                snapshot_file.display(),
                exited_file.display()
            ),
        )
        .expect("write fake Brain");
        fs::set_permissions(&brain, fs::Permissions::from_mode(0o755)).expect("chmod fake Brain");

        let mut state = State::default();
        state.brain_path = Some(brain);
        let app = build().init(move || state);
        let mut rt = app.headless_runtime_with_on_ready((1280.0, 800.0), Env::new(true, 1.0));
        rt.frame(0.0);
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            rt.frame(1.0 / 60.0);
            if rt.state.connection == ConnectionState::Connected
                && rt.state.snapshot.queue == vec![1_000_001]
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(rt.state.connection, ConnectionState::Connected);
        assert_eq!(rt.state.snapshot.queue, vec![1_000_001]);
        let texts = rt
            .elements()
            .into_iter()
            .filter_map(|element| element.text)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(texts.contains("Track 1000000 — artist-a"));
        assert!(rt.find("connection-status").is_none());
        assert!(rt.find("playback-state").is_none());
        let handshake = fs::read_to_string(&handshake_file).expect("client handshake");
        assert!(
            handshake.contains("autodj-ui-rune"),
            "handshake: {handshake:?}"
        );

        assert_eq!(rt.request_close(), CloseResponse::Defer);
        rt.frame(1.0 / 60.0);
        assert!(
            rt.find("close-dialog").is_some(),
            "close confirmation should open"
        );
        click_element(&mut rt, "close-confirm");
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && rt.state.link.is_some() {
            rt.frame(1.0 / 60.0);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            exited_file.exists(),
            "fake Brain should exit when the window closes"
        );
        assert!(rt.state.link.is_none(), "closing takes down the Brain link");
    }

    #[test]
    fn failed_brain_spawn_shows_error_screen_instead_of_shell() {
        let missing = temp_dir("missing").join("missing-brain");
        let mut state = State::default();
        state.brain_path = Some(missing);
        let app = build().init(move || state);
        let mut rt = app.headless_runtime_with_on_ready((1280.0, 800.0), Env::new(true, 1.0));
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);
        rt.frame(1.0 / 60.0);
        assert!(matches!(
            rt.state.connection,
            ConnectionState::Failed {
                code: "link_error",
                ..
            }
        ));
        let texts = rt
            .elements()
            .into_iter()
            .filter_map(|element| element.text)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(texts.contains("Music stopped"));
        assert!(texts.contains("failed to spawn Brain"));
        assert!(rt.find("error-screen").is_some());
        assert!(rt.find("app-shell").is_none());
    }
    #[cfg(unix)]
    #[test]
    fn out_of_order_brain_responses_keep_errors_keyed_by_request() {
        use std::os::unix::fs::PermissionsExt;

        let dir = temp_dir("responses");
        let brain = dir.join("brain");
        fs::write(
            &brain,
            "#!/bin/sh\n\
             printf '%s\\n' '{\"type\":\"handshake\",\"protocol_version\":1,\"sender\":{\"name\":\"autodj-brain\",\"version\":\"0.1.0\"}}'\n\
             IFS= read -r line\n\
             IFS= read -r line\n\
             IFS= read -r line\n\
             IFS= read -r line\n\
             printf '%s\\n' '{\"type\":\"response\",\"id\":2,\"error\":{\"code\":\"invalid_request\",\"message\":\"second failed\"}}'\n\
             printf '%s\\n' '{\"type\":\"response\",\"id\":1,\"error\":{\"code\":\"invalid_request\",\"message\":\"first failed\"}}'\n\
             printf '%s\\n' '{\"type\":\"response\",\"id\":3,\"ok\":{}}'\n\
             printf '%s\\n' '{\"type\":\"response\",\"id\":2,\"ok\":{}}'\n\
             while IFS= read -r line; do :; done",
        )
        .expect("write fake Brain");
        fs::set_permissions(&brain, fs::Permissions::from_mode(0o755)).expect("chmod fake Brain");

        let mut state = State::default();
        state.brain_path = Some(brain);
        let app = build().init(move || state);
        let mut rt = app.headless_runtime_with_on_ready((1280.0, 800.0), Env::new(true, 1.0));
        rt.frame(0.0);
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            rt.frame(1.0 / 60.0);
            if rt.state.connection == ConnectionState::Connected && rt.state.link.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(rt.state.link.is_some(), "Brain link not ready");

        rt.update(|state, tx| {
            state.request_reanalyse(1_000_002);
            state.request_reanalyse(1_000_003);
            state.request_reanalyse(1_000_004);
            tx.instant();
        });
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            rt.frame(1.0 / 60.0);
            // Wait for the id-1 error to arrive and the later id-2 ok to clear id 2.
            if rt.state.response_errors.contains_key(&1)
                && !rt.state.response_errors.contains_key(&2)
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            rt.state.response_errors.len(),
            1,
            "response errors: {:?}",
            rt.state.response_errors
        );
        assert_eq!(
            rt.state.response_errors.get(&1).map(String::as_str),
            Some("invalid_request: first failed")
        );
        assert!(rt.state.notice_visible(&NoticeKey::Request(1)));
        let texts = rt
            .elements()
            .into_iter()
            .filter_map(|element| element.text)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            texts.contains("invalid_request: first failed"),
            "texts: {texts}"
        );
        assert!(!texts.contains("second failed"), "texts: {texts}");
    }

    #[cfg(unix)]
    #[test]
    fn import_buttons_and_reanalyse_rows_send_library_intents_to_the_brain() {
        use std::os::unix::fs::PermissionsExt;

        use autodj_protocol::LIBRARY_SNAPSHOT_EVENT;

        let dir = temp_dir("intents");
        let intents_file = dir.join("intents.jsonl");
        let snapshot = Message::event(
            SESSION_SNAPSHOT_EVENT,
            serde_json::to_value(fixtures::idle_snapshot()).expect("snapshot JSON"),
        )
        .to_json_line();
        let library = Message::event(
            LIBRARY_SNAPSHOT_EVENT,
            serde_json::to_value(fixtures::library_snapshot()).expect("library JSON"),
        )
        .to_json_line();
        let brain = dir.join("brain");
        fs::write(
            &brain,
            format!(
                "#!/bin/sh\n\
                 printf '%s\\n' '{{\"type\":\"handshake\",\"protocol_version\":1,\"sender\":{{\"name\":\"autodj-brain\",\"version\":\"0.1.0\"}}}}'\n\
                 IFS= read -r line\n\
                 printf '%s\\n' '{}'\n\
                 printf '%s\\n' '{}'\n\
                 while IFS= read -r line; do printf '%s\\n' \"$line\" >> '{}'; done",
                snapshot.trim_end(),
                library.trim_end(),
                intents_file.display()
            ),
        )
        .expect("write fake Brain");
        fs::set_permissions(&brain, fs::Permissions::from_mode(0o755)).expect("chmod fake Brain");

        let mut state = State::default();
        state.brain_path = Some(brain);
        let app = build().init(move || state);
        let mut rt = app.headless_runtime_with_on_ready((1280.0, 800.0), Env::new(true, 1.0));
        rt.frame(0.0);
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            rt.frame(1.0 / 60.0);
            if rt.state.connection == ConnectionState::Connected
                && rt.state.library.tracks.len() == 5
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(rt.state.library.tracks.len(), 5);

        let (x, y) = rt.find("import-files").expect("import files button");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
        assert!(
            rt.file_dialog().is_some(),
            "import button should open a file dialog"
        );
        rt.resolve_file_dialog_files(Some(vec![PathBuf::from("/music/set.wav")]))
            .expect("resolve file dialog");
        rt.frame(2.0 / 60.0);
        rt.frame(3.0 / 60.0);

        let (x, y) = rt
            .find("reanalyse-track-1000002")
            .expect("reanalyse failed track button");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(4.0 / 60.0);

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut captured = String::new();
        while Instant::now() < deadline {
            captured = fs::read_to_string(&intents_file).unwrap_or_default();
            if captured.contains("import_library") && captured.contains("reanalyse_tracks") {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            captured.contains("\"method\":\"import_library\"")
                && captured.contains("/music/set.wav"),
            "captured intents: {captured}"
        );
        assert!(
            captured.contains("\"method\":\"reanalyse_tracks\"") && captured.contains("1000002"),
            "captured intents: {captured}"
        );
        close_after_test(&mut rt);
    }

    #[cfg(unix)]
    #[test]
    fn queue_controls_send_add_queue_crate_drag_remove_and_double_click_intents() {
        use std::os::unix::fs::PermissionsExt;

        use autodj_protocol::LIBRARY_SNAPSHOT_EVENT;

        let dir = temp_dir("queue-intents");
        let intents_file = dir.join("intents.jsonl");
        let mut session = fixtures::active_snapshot();
        session.queue = vec![1_000_001, 1_000_004];
        session.queue_ordered = false;
        let snapshot = Message::event(
            SESSION_SNAPSHOT_EVENT,
            serde_json::to_value(session).expect("snapshot JSON"),
        )
        .to_json_line();
        let mut library_snapshot = fixtures::library_snapshot();
        for track_id in [1_000_002, 1_000_004] {
            let track = library_snapshot
                .tracks
                .iter_mut()
                .find(|track| track.track_id == track_id)
                .expect("fixture track");
            track.analysis_status = AnalysisStatus::Analysed;
        }
        let library = Message::event(
            LIBRARY_SNAPSHOT_EVENT,
            serde_json::to_value(library_snapshot).expect("library JSON"),
        )
        .to_json_line();
        let brain = dir.join("brain");
        fs::write(
            &brain,
            format!(
                "#!/bin/sh\n\
                 printf '%s\\n' '{{\"type\":\"handshake\",\"protocol_version\":1,\"sender\":{{\"name\":\"autodj-brain\",\"version\":\"0.1.0\"}}}}'\n\
                 IFS= read -r line\n\
                 printf '%s\\n' '{}'\n\
                 printf '%s\\n' '{}'\n\
                 while IFS= read -r line; do printf '%s\\n' \"$line\" >> '{}'; done",
                snapshot.trim_end(),
                library.trim_end(),
                intents_file.display()
            ),
        )
        .expect("write fake Brain");
        fs::set_permissions(&brain, fs::Permissions::from_mode(0o755)).expect("chmod fake Brain");

        let mut state = State::default();
        state.brain_path = Some(brain);
        let app = build().init(move || state);
        let mut rt = app.headless_runtime_with_on_ready((1280.0, 800.0), Env::new(true, 1.0));
        rt.frame(0.0);
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            rt.frame(1.0 / 60.0);
            if rt.state.connection == ConnectionState::Connected
                && rt.state.library.tracks.len() == 5
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(rt.state.library.tracks.len(), 5);

        let click_at = |rt: &mut rune::Runtime<State>, key: &str| {
            let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
            rt.pointer_move(x, y);
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(1.0 / 60.0);
        };
        click_at(&mut rt, "queue-track-1000000");
        click_at(&mut rt, "queue-remove-0");
        let (track_x, track_y) = rt.find("track-row-1000002").expect("track row");
        let (queue_x, queue_y) = rt.find("queue-panel").expect("queue panel");
        rt.pointer_move(track_x, track_y);
        rt.pointer_down(track_x, track_y);
        rt.pointer_move(track_x + 12.0, track_y + 2.0);
        rt.frame(1.0 / 60.0);
        assert!(rt.is_app_dragging(), "track drag should start");
        rt.pointer_move(queue_x, queue_y);
        rt.frame(2.0 / 60.0);
        assert_eq!(rt.app_drag_hovered().as_deref(), Some("queue-panel"));
        assert!(rt.state.queue_drop_hover, "queue panel should highlight for a track drag");
        rt.pointer_up(queue_x, queue_y);
        rt.frame(3.0 / 60.0);
        click_at(&mut rt, "crate-row-7");
        rt.frame(1.0 / 60.0);
        click_at(&mut rt, "queue-crate");
        click_at(&mut rt, "order-queue");
        let (from_x, from_y) = rt.find("crate-row-7").expect("crate row");
        let (to_x, to_y) = rt.find("queue-panel").expect("queue panel");
        rt.pointer_move(from_x, from_y);
        rt.pointer_down(from_x, from_y);
        rt.pointer_move(from_x + 12.0, from_y + 2.0);
        rt.frame(1.0 / 60.0);
        assert!(rt.is_app_dragging(), "crate drag should start");
        rt.pointer_move(to_x, to_y);
        rt.frame(2.0 / 60.0);
        rt.pointer_up(to_x, to_y);
        rt.frame(3.0 / 60.0);

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut captured = String::new();
        while Instant::now() < deadline {
            captured = fs::read_to_string(&intents_file).unwrap_or_default();
            if captured.matches("\"method\":\"add_to_queue\"").count() >= 2
                && captured.contains("queue_crate")
                && captured.contains("remove_queue_entry")
                && captured.contains("order_queue")
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let requests: Vec<serde_json::Value> = captured
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        let by_method = |method: &str| -> Vec<&serde_json::Value> {
            requests
                .iter()
                .filter(|request| request["method"] == method)
                .collect()
        };
        assert_eq!(by_method("add_to_queue").len(), 2, "captured: {captured}");
        let queued: Vec<&serde_json::Value> = by_method("add_to_queue")
            .iter()
            .map(|request| &request["params"])
            .collect();
        assert_eq!(
            queued,
            vec![
                &serde_json::json!({"track_id": 1_000_000}),
                &serde_json::json!({"track_id": 1_000_002}),
            ]
        );
        assert_eq!(by_method("queue_crate").len(), 2, "captured: {captured}");
        for request in by_method("queue_crate") {
            assert_eq!(request["params"], serde_json::json!({"crate_id": 7}));
        }
        assert_eq!(by_method("order_queue").len(), 1, "captured: {captured}");
        assert_eq!(
            by_method("order_queue")[0]["params"],
            serde_json::json!({})
        );
        assert_eq!(by_method("remove_queue_entry").len(), 1, "captured: {captured}");
        assert_eq!(
            by_method("remove_queue_entry")[0]["params"],
            serde_json::json!({"position": 0})
        );
        close_after_test(&mut rt);
    }

    #[cfg(unix)]
    #[test]
    fn queue_row_drag_sends_move_queue_entry_intent() {
        use std::os::unix::fs::PermissionsExt;

        use autodj_protocol::LIBRARY_SNAPSHOT_EVENT;

        let dir = temp_dir("queue-drag");
        let intents_file = dir.join("intents.jsonl");
        let mut session = fixtures::active_snapshot();
        session.playback_state = autodj_protocol::TransportState::Stopped;
        session.current_track_id = None;
        session.next_track_id = None;
        session.transition = None;
        session.preload_lock = autodj_protocol::PreloadLock {
            active: false,
            track_id: None,
        };
        session.queue = vec![1_000_001, 1_000_003, 1_000_004];
        session.pins = vec![0];
        let snapshot = Message::event(
            SESSION_SNAPSHOT_EVENT,
            serde_json::to_value(session).expect("snapshot JSON"),
        )
        .to_json_line();
        let library = Message::event(
            LIBRARY_SNAPSHOT_EVENT,
            serde_json::to_value(fixtures::library_snapshot()).expect("library JSON"),
        )
        .to_json_line();
        let brain = dir.join("brain");
        fs::write(
            &brain,
            format!(
                "#!/bin/sh\n\
                 printf '%s\\n' '{{\"type\":\"handshake\",\"protocol_version\":1,\"sender\":{{\"name\":\"autodj-brain\",\"version\":\"0.1.0\"}}}}'\n\
                 IFS= read -r line\n\
                 printf '%s\\n' '{}'\n\
                 printf '%s\\n' '{}'\n\
                 while IFS= read -r line; do printf '%s\\n' \"$line\" >> '{}'; done",
                snapshot.trim_end(),
                library.trim_end(),
                intents_file.display()
            ),
        )
        .expect("write fake Brain");
        fs::set_permissions(&brain, fs::Permissions::from_mode(0o755)).expect("chmod fake Brain");

        let mut state = State::default();
        state.brain_path = Some(brain);
        let app = build().init(move || state);
        let mut rt = app.headless_runtime_with_on_ready((1280.0, 800.0), Env::new(true, 1.0));
        rt.frame(0.0);
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            rt.frame(1.0 / 60.0);
            if rt.state.connection == ConnectionState::Connected
                && rt.state.library.tracks.len() == 5
                && rt.state.snapshot.queue.len() == 3
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(rt.state.snapshot.queue, vec![1_000_001, 1_000_003, 1_000_004]);

        let (source, _) = rt.presented("queue-row-2").expect("source Queue row");
        let (target, _) = rt.presented("queue-row-0").expect("target Queue row");
        let from = (source[0] + source[2] * 0.5, source[1] + source[3] * 0.5);
        let to = (target[0] + target[2] * 0.5, target[1] + target[3] * 0.2);
        rt.pointer_move(from.0, from.1);
        rt.pointer_down(from.0, from.1);
        rt.pointer_move(from.0 + 12.0, from.1 + 2.0);
        rt.frame(1.0 / 60.0);
        assert!(rt.is_app_dragging(), "Queue row drag should start");
        rt.pointer_move(to.0, to.1);
        rt.frame(2.0 / 60.0);
        assert_eq!(rt.state.queue_drop_hint, Some((1_000_001, false)));
        rt.pointer_up(to.0, to.1);
        rt.frame(3.0 / 60.0);

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut captured = String::new();
        while Instant::now() < deadline {
            captured = fs::read_to_string(&intents_file).unwrap_or_default();
            if captured.contains("move_queue_entry") {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let requests: Vec<serde_json::Value> = captured
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        let moves: Vec<&serde_json::Value> = requests
            .iter()
            .filter(|request| request["method"] == "move_queue_entry")
            .collect();
        assert_eq!(moves.len(), 1, "captured: {captured}");
        assert_eq!(
            moves[0]["params"],
            serde_json::json!({"from_position": 2, "to_position": 0})
        );
        close_after_test(&mut rt);
    }

    #[cfg(unix)]
    #[test]
    fn double_click_queues_an_analysed_track() {
        use std::os::unix::fs::PermissionsExt;

        use autodj_protocol::LIBRARY_SNAPSHOT_EVENT;

        let dir = temp_dir("double-click");
        let intents_file = dir.join("intents.jsonl");
        let snapshot = Message::event(
            SESSION_SNAPSHOT_EVENT,
            serde_json::to_value(fixtures::idle_snapshot()).expect("snapshot JSON"),
        )
        .to_json_line();
        let library = Message::event(
            LIBRARY_SNAPSHOT_EVENT,
            serde_json::to_value(fixtures::library_snapshot()).expect("library JSON"),
        )
        .to_json_line();
        let brain = dir.join("brain");
        fs::write(
            &brain,
            format!(
                "#!/bin/sh\n\
                 printf '%s\\n' '{{\"type\":\"handshake\",\"protocol_version\":1,\"sender\":{{\"name\":\"autodj-brain\",\"version\":\"0.1.0\"}}}}'\n\
                 IFS= read -r line\n\
                 printf '%s\\n' '{}'\n\
                 printf '%s\\n' '{}'\n\
                 while IFS= read -r line; do printf '%s\\n' \"$line\" >> '{}'; done",
                snapshot.trim_end(),
                library.trim_end(),
                intents_file.display()
            ),
        )
        .expect("write fake Brain");
        fs::set_permissions(&brain, fs::Permissions::from_mode(0o755)).expect("chmod fake Brain");

        let mut state = State::default();
        state.brain_path = Some(brain);
        let app = build().init(move || state);
        let mut rt = app.headless_runtime_with_on_ready((1280.0, 800.0), Env::new(true, 1.0));
        rt.frame(0.0);
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            rt.frame(1.0 / 60.0);
            if rt.state.connection == ConnectionState::Connected
                && rt.state.library.tracks.len() == 5
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let (x, y) = rt.find("track-row-1000000").expect("track row");
        for _ in 0..2 {
            rt.pointer_move(x, y);
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(1.0 / 30.0);
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut captured = String::new();
        while Instant::now() < deadline {
            captured = fs::read_to_string(&intents_file).unwrap_or_default();
            if captured.contains("add_to_queue") {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            captured.contains("\"method\":\"add_to_queue\"")
                && captured.contains("1000000"),
            "double-click should queue the track: {captured}"
        );
        close_after_test(&mut rt);
    }

    #[cfg(unix)]
    #[test]
    fn crate_management_controls_send_create_rename_delete_and_membership_intents() {
        use std::os::unix::fs::PermissionsExt;

        use autodj_protocol::LIBRARY_SNAPSHOT_EVENT;

        fn click_at(rt: &mut rune::Runtime<State>, key: &str, mods: Mods) {
            let (x, y) = rt
                .find(key)
                .unwrap_or_else(|| panic!("missing element {key}"));
            rt.physical_input(PhysicalInput::Modifiers(mods));
            rt.pointer_move(x, y);
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(1.0 / 60.0);
            rt.physical_input(PhysicalInput::Modifiers(Mods::NONE));
        }

        fn type_text(rt: &mut rune::Runtime<State>, text: &str) {
            for ch in text.chars() {
                rt.key(KeyEvent {
                    key: Key::Text(ch.to_string()),
                    mods: Mods::NONE,
                });
            }
            rt.frame(1.0 / 60.0);
        }

        let dir = temp_dir("crate-intents");
        let intents_file = dir.join("intents.jsonl");
        let snapshot = Message::event(
            SESSION_SNAPSHOT_EVENT,
            serde_json::to_value(fixtures::idle_snapshot()).expect("snapshot JSON"),
        )
        .to_json_line();
        let library = Message::event(
            LIBRARY_SNAPSHOT_EVENT,
            serde_json::to_value(fixtures::library_snapshot()).expect("library JSON"),
        )
        .to_json_line();
        let brain = dir.join("brain");
        fs::write(
            &brain,
            format!(
                "#!/bin/sh\n\
                 printf '%s\\n' '{{\"type\":\"handshake\",\"protocol_version\":1,\"sender\":{{\"name\":\"autodj-brain\",\"version\":\"0.1.0\"}}}}'\n\
                 IFS= read -r line\n\
                 printf '%s\\n' '{}'\n\
                 printf '%s\\n' '{}'\n\
                 while IFS= read -r line; do printf '%s\\n' \"$line\" >> '{}'; done",
                snapshot.trim_end(),
                library.trim_end(),
                intents_file.display()
            ),
        )
        .expect("write fake Brain");
        fs::set_permissions(&brain, fs::Permissions::from_mode(0o755)).expect("chmod fake Brain");

        let mut state = State::default();
        state.brain_path = Some(brain);
        let app = build().init(move || state);
        let mut rt = app.headless_runtime_with_on_ready((1280.0, 800.0), Env::new(true, 1.0));
        rt.frame(0.0);
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            rt.frame(1.0 / 60.0);
            if rt.state.connection == ConnectionState::Connected
                && rt.state.library.tracks.len() == 5
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(rt.state.library.tracks.len(), 5);

        click_at(&mut rt, "new-crate", Mods::NONE);
        click_at(&mut rt, "crate-name-input", Mods::NONE);
        type_text(&mut rt, "Night");
        click_at(&mut rt, "crate-dialog-confirm", Mods::NONE);

        click_at(&mut rt, "track-row-1000000", Mods::NONE);
        click_at(&mut rt, "track-row-1000001", Mods::CMD);
        click_at(&mut rt, "add-selected-new-crate", Mods::NONE);
        click_at(&mut rt, "crate-name-input", Mods::NONE);
        type_text(&mut rt, "Peak");
        click_at(&mut rt, "crate-dialog-confirm", Mods::NONE);

        let (from_x, from_y) = rt.find("track-row-1000000").expect("selected track row");
        let (to_x, to_y) = rt.find("crate-row-7").expect("crate rail row");
        rt.pointer_move(from_x, from_y);
        rt.pointer_down(from_x, from_y);
        rt.pointer_move(from_x + 12.0, from_y + 2.0);
        rt.frame(1.0 / 60.0);
        assert!(rt.is_app_dragging(), "drag should start from selected rows");
        rt.pointer_move(to_x, to_y);
        rt.frame(2.0 / 60.0);
        rt.pointer_up(to_x, to_y);
        rt.frame(3.0 / 60.0);

        click_at(&mut rt, "add-to-crate-menu", Mods::NONE);
        rt.frame(2.0 / 60.0);
        assert!(rt.state.crate_menu_open, "menu should open after clicking");
        assert!(
            rt.find("crate-menu-item-8").is_some(),
            "menu item should render"
        );
        let before_menu_click = rt.state.selected_tracks.clone();
        click_at(&mut rt, "crate-menu-item-8", Mods::NONE);
        assert!(!rt.state.crate_menu_open, "menu should close after picking");
        assert_eq!(
            rt.state.selected_tracks, before_menu_click,
            "menu click must not change selection"
        );

        click_at(&mut rt, "crate-row-7", Mods::NONE);
        click_at(&mut rt, "track-row-1000000", Mods::NONE);
        click_at(&mut rt, "remove-selected-from-crate", Mods::NONE);
        click_at(&mut rt, "crate-remove-track-1000001", Mods::NONE);

        click_at(&mut rt, "crate-rename-7", Mods::NONE);
        rt.update(|state, tx| {
            state.dialog_name = rune::TextEdit::new("Warm up");
            tx.instant();
        });
        rt.frame(4.0 / 60.0);
        click_at(&mut rt, "crate-dialog-confirm", Mods::NONE);

        click_at(&mut rt, "crate-delete-7", Mods::NONE);
        click_at(&mut rt, "crate-dialog-confirm", Mods::NONE);

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut captured = String::new();
        while Instant::now() < deadline {
            captured = fs::read_to_string(&intents_file).unwrap_or_default();
            if captured.lines().count() >= 8
                && captured.contains("delete_crate")
                && captured.contains("rename_crate")
                && captured.contains("remove_from_crate")
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let requests: Vec<serde_json::Value> = captured
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        let by_method = |method: &str| -> Vec<&serde_json::Value> {
            requests
                .iter()
                .filter(|request| request["method"] == method)
                .collect()
        };
        assert_eq!(by_method("create_crate").len(), 2, "captured: {captured}");
        assert_eq!(by_method("create_crate")[0]["params"]["name"], "Night");
        assert_eq!(
            by_method("create_crate")[0]["params"]["track_ids"],
            serde_json::json!([])
        );
        assert_eq!(by_method("create_crate")[1]["params"]["name"], "Peak");
        assert_eq!(
            by_method("create_crate")[1]["params"]["track_ids"],
            serde_json::json!([1_000_000, 1_000_001])
        );
        let adds = by_method("add_to_crate");
        assert_eq!(adds.len(), 2, "captured: {captured}");
        assert_eq!(adds[0]["params"]["crate_id"], 7);
        assert_eq!(
            adds[0]["params"]["track_ids"],
            serde_json::json!([1_000_000, 1_000_001])
        );
        assert_eq!(adds[1]["params"]["crate_id"], 8);
        assert_eq!(
            adds[1]["params"]["track_ids"],
            serde_json::json!([1_000_000, 1_000_001])
        );
        let removes = by_method("remove_from_crate");
        assert_eq!(removes.len(), 2, "captured: {captured}");
        assert_eq!(removes[0]["params"]["crate_id"], 7);
        assert_eq!(
            removes[0]["params"]["track_ids"],
            serde_json::json!([1_000_000])
        );
        assert_eq!(
            removes[1]["params"]["track_ids"],
            serde_json::json!([1_000_001])
        );
        let renames = by_method("rename_crate");
        assert_eq!(renames.len(), 1, "captured: {captured}");
        assert_eq!(renames[0]["params"]["crate_id"], 7);
        assert_eq!(renames[0]["params"]["name"], "Warm up");
        let deletes = by_method("delete_crate");
        assert_eq!(deletes.len(), 1, "captured: {captured}");
        assert_eq!(deletes[0]["params"]["crate_id"], 7);
        close_after_test(&mut rt);
    }

    #[cfg(unix)]
    #[test]
    fn start_with_an_ordered_queue_sends_start_immediately() {
        let dir = temp_dir("start-ordered");
        let intents = dir.join("intents.jsonl");
        let startup = vec![
            snapshot_line(&stopped_session(true, vec![1_000_001, 1_000_000])),
            Message::event(
                LIBRARY_SNAPSHOT_EVENT,
                serde_json::to_value(fixtures::library_snapshot()).expect("library JSON"),
            )
            .to_json_line(),
        ];
        let brain = fake_start_brain(&dir, &startup, &[], &[], &[]);
        let mut rt = connect_start_brain(brain, vec![1_000_001, 1_000_000]);
        click_element(&mut rt, "transport-start-stop");
        assert!(
            rt.find("ordering-dialog").is_none(),
            "an ordered Queue starts without the ordering dialog"
        );
        let captured = wait_for_intent(&intents, "\"method\":\"start\"");
        assert!(
            captured.contains("\"method\":\"start\""),
            "captured: {captured}"
        );
        assert!(!captured.contains("order_queue"), "captured: {captured}");
        let requests: Vec<serde_json::Value> = captured
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        let start = requests
            .iter()
            .find(|request| request["method"] == "start")
            .unwrap_or_else(|| panic!("missing start intent: {captured}"));
        assert_eq!(start["params"], serde_json::json!({}));
        close_after_test(&mut rt);
    }

    #[cfg(unix)]
    #[test]
    fn start_with_an_unordered_queue_shows_ordering_dialog_and_starts_after_completion() {
        let dir = temp_dir("start-unordered");
        let intents = dir.join("intents.jsonl");
        let ordered_line = snapshot_line(&stopped_session(true, vec![1_000_001, 1_000_000]));
        let startup = vec![
            snapshot_line(&stopped_session(false, vec![1_000_001, 1_000_000])),
            Message::event(
                LIBRARY_SNAPSHOT_EVENT,
                serde_json::to_value(fixtures::library_snapshot()).expect("library JSON"),
            )
            .to_json_line(),
        ];
        let brain = fake_start_brain(&dir, &startup, &[], &[ordered_line], &[]);
        let mut rt = connect_start_brain(brain, vec![1_000_001, 1_000_000]);
        click_element(&mut rt, "transport-start-stop");
        let click_clock = rt.clock();
        assert!(
            rt.find("ordering-dialog").is_some(),
            "unordered Start shows the ordering dialog"
        );
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && !rt.state.snapshot.queue_ordered {
            rt.frame(0.0);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(rt.state.snapshot.queue_ordered);
        assert!(
            rt.find("ordering-dialog").is_some(),
            "dialog must stay visible for at least 0.5 s"
        );
        let captured: String = fs::read_to_string(&intents).unwrap_or_default();
        assert!(
            captured.contains("\"method\":\"order_queue\""),
            "captured: {captured}"
        );
        assert!(
            !captured.contains("\"method\":\"start\""),
            "captured: {captured}"
        );

        let now = rt.clock();
        rt.frame((click_clock + 0.45 - now).max(0.0));
        assert!(
            rt.find("ordering-dialog").is_some(),
            "dialog still visible before 0.5 s"
        );
        assert!(
            !fs::read_to_string(&intents)
                .unwrap_or_default()
                .contains("\"method\":\"start\"")
        );
        let now = rt.clock();
        rt.frame((click_clock + 0.55 - now).max(0.01));
        let captured = wait_for_intent(&intents, "\"method\":\"start\"");
        assert!(
            captured.contains("\"method\":\"start\""),
            "captured: {captured}"
        );
        assert!(
            rt.find("ordering-dialog").is_none(),
            "dialog closes when ordering completes and playback starts"
        );
        close_after_test(&mut rt);
    }

    #[cfg(unix)]
    #[test]
    fn cancel_ordering_dialog_leaves_the_session_stopped() {
        let dir = temp_dir("start-cancel");
        let intents = dir.join("intents.jsonl");
        let ordered_line = snapshot_line(&stopped_session(true, vec![1_000_001, 1_000_000]));
        let startup = vec![
            snapshot_line(&stopped_session(false, vec![1_000_001, 1_000_000])),
            Message::event(
                LIBRARY_SNAPSHOT_EVENT,
                serde_json::to_value(fixtures::library_snapshot()).expect("library JSON"),
            )
            .to_json_line(),
        ];
        let brain = fake_start_brain(&dir, &startup, &[], &[ordered_line], &[]);
        let mut rt = connect_start_brain(brain, vec![1_000_001, 1_000_000]);
        click_element(&mut rt, "transport-start-stop");
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && !rt.state.snapshot.queue_ordered {
            rt.frame(0.0);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(rt.find("ordering-dialog").is_some());
        click_element(&mut rt, "ordering-cancel");
        assert!(rt.find("ordering-dialog").is_none());
        rt.frame(0.7);
        let captured = fs::read_to_string(&intents).unwrap_or_default();
        assert!(
            captured.contains("\"method\":\"order_queue\""),
            "captured: {captured}"
        );
        assert!(
            !captured.contains("\"method\":\"start\""),
            "captured: {captured}"
        );
        assert_eq!(
            rt.state.snapshot.playback_state,
            TransportState::Stopped,
            "Cancel leaves the Session stopped"
        );
        close_after_test(&mut rt);
    }

    #[cfg(unix)]
    #[test]
    fn transport_pause_next_and_confirmed_stop_send_intents() {
        let dir = temp_dir("transport-intents");
        let intents = dir.join("intents.jsonl");
        let startup = vec![
            snapshot_line(&fixtures::active_snapshot()),
            Message::event(
                LIBRARY_SNAPSHOT_EVENT,
                serde_json::to_value(fixtures::library_snapshot()).expect("library JSON"),
            )
            .to_json_line(),
        ];
        let brain = fake_start_brain(&dir, &startup, &[], &[], &[]);
        let mut rt = connect_start_brain(brain, vec![1_000_001]);

        click_element(&mut rt, "transport-pause");
        wait_for_intent(&intents, "\"method\":\"pause\"");
        click_element(&mut rt, "transport-next");
        wait_for_intent(&intents, "\"method\":\"next\"");

        click_element(&mut rt, "transport-start-stop");
        assert!(
            rt.find("stop-dialog").is_some(),
            "Stop asks for confirmation"
        );
        click_element(&mut rt, "stop-cancel");
        assert!(rt.find("stop-dialog").is_none());
        assert!(!rt.state.stop_confirmation);
        assert_eq!(rt.state.snapshot.playback_state, TransportState::Playing);
        let captured = fs::read_to_string(&intents).unwrap_or_default();
        assert!(
            !captured.contains("\"method\":\"stop\""),
            "cancelling must not send stop: {captured}"
        );

        click_element(&mut rt, "transport-start-stop");
        click_element(&mut rt, "stop-confirm");
        let captured = wait_for_intent(&intents, "\"method\":\"stop\"");
        let requests: Vec<serde_json::Value> = captured
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .collect();
        let transport: Vec<&serde_json::Value> = requests
            .iter()
            .filter(|request| {
                request["method"] != "get_track_waveform"
                    && request["method"] != "get_track_art"
            })
            .collect();
        let methods: Vec<&str> = transport
            .iter()
            .filter_map(|request| request["method"].as_str())
            .collect();
        assert_eq!(
            methods,
            vec!["pause", "next", "stop"],
            "captured: {captured}"
        );
        for request in transport {
            assert_eq!(request["params"], serde_json::json!({}));
        }
        let art_tracks: Vec<u64> = requests
            .iter()
            .filter(|request| request["method"] == "get_track_art")
            .filter_map(|request| request["params"]["track_id"].as_u64())
            .collect();
        assert_eq!(
            art_tracks,
            vec![1_000_000, 1_000_001],
            "lazy art fetches only current and next: {captured}"
        );
        close_after_test(&mut rt);
    }

    #[cfg(unix)]
    #[test]
    fn paused_transport_offers_resume_and_sends_resume_intent() {
        let dir = temp_dir("resume-intent");
        let intents = dir.join("intents.jsonl");
        let mut paused = fixtures::active_snapshot();
        paused.playback_state = TransportState::Paused;
        paused.transition = None;
        let startup = vec![
            snapshot_line(&paused),
            Message::event(
                LIBRARY_SNAPSHOT_EVENT,
                serde_json::to_value(fixtures::library_snapshot()).expect("library JSON"),
            )
            .to_json_line(),
        ];
        let brain = fake_start_brain(&dir, &startup, &[], &[], &[]);
        let mut rt = connect_start_brain(brain, vec![1_000_001]);
        let texts = rt
            .elements()
            .into_iter()
            .filter_map(|element| element.text)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(texts.contains("Resume"), "texts: {texts}");
        assert!(!texts.contains("Paused"), "playback label should be removed: {texts}");

        click_element(&mut rt, "transport-pause");
        let captured = wait_for_intent(&intents, "\"method\":\"resume\"");
        assert!(
            captured.contains("\"method\":\"resume\""),
            "captured: {captured}"
        );
        assert!(
            !captured.contains("\"method\":\"pause\""),
            "captured: {captured}"
        );
        close_after_test(&mut rt);
    }

    #[cfg(unix)]
    #[test]
    fn planned_length_menu_sends_each_option_and_custom_minutes() {
        let dir = temp_dir("planned-intents");
        let intents = dir.join("intents.jsonl");
        let startup = vec![
            snapshot_line(&fixtures::active_snapshot()),
            Message::event(
                LIBRARY_SNAPSHOT_EVENT,
                serde_json::to_value(fixtures::library_snapshot()).expect("library JSON"),
            )
            .to_json_line(),
        ];
        let brain = fake_start_brain(&dir, &startup, &[], &[], &[]);
        let mut rt = connect_start_brain(brain, vec![1_000_001]);

        for key in [
            "planned-length-30m",
            "planned-length-1h",
            "planned-length-90m",
            "planned-length-2h",
            "planned-length-off",
        ] {
            click_element(&mut rt, "planned-length");
            assert!(rt.find("planned-length-menu").is_some());
            click_element(&mut rt, key);
            assert!(rt.find("planned-length-menu").is_none());
        }

        click_element(&mut rt, "planned-length");
        click_element(&mut rt, "planned-length-custom");
        assert!(rt.find("planned-length-dialog").is_some());
        click_element(&mut rt, "planned-length-input");
        for ch in "45".chars() {
            rt.key(KeyEvent {
                key: Key::Text(ch.to_string()),
                mods: Mods::NONE,
            });
        }
        rt.frame(2.0 / 60.0);
        click_element(&mut rt, "planned-length-confirm");
        assert!(rt.find("planned-length-dialog").is_none());

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut captured = String::new();
        while Instant::now() < deadline {
            captured = fs::read_to_string(&intents).unwrap_or_default();
            if captured.lines().count() >= 6 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let requests: Vec<serde_json::Value> = captured
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter(|request| request["method"] == "set_planned_length")
            .collect();
        let lengths: Vec<serde_json::Value> = requests
            .iter()
            .map(|request| request["params"]["planned_length_seconds"].clone())
            .collect();
        assert_eq!(
            lengths,
            vec![
                serde_json::json!(1800.0),
                serde_json::json!(3600.0),
                serde_json::json!(5400.0),
                serde_json::json!(7200.0),
                serde_json::Value::Null,
                serde_json::json!(2700.0),
            ],
            "captured: {captured}"
        );
        close_after_test(&mut rt);
    }
    #[cfg(unix)]
    #[test]
    fn settings_dialog_sends_queue_end_behavior_intents() {
        let dir = temp_dir("queue-end-intents");
        let intents = dir.join("intents.jsonl");
        let startup = vec![
            snapshot_line(&fixtures::active_snapshot()),
            Message::event(
                LIBRARY_SNAPSHOT_EVENT,
                serde_json::to_value(fixtures::library_snapshot()).expect("library JSON"),
            )
            .to_json_line(),
        ];
        let brain = fake_start_brain(&dir, &startup, &[], &[], &[]);
        let mut rt = connect_start_brain(brain, vec![1_000_001]);

        click_element(&mut rt, "settings-button");
        assert!(rt.find("settings-dialog").is_some());
        click_element(&mut rt, "queue-end-stop");
        let captured = wait_for_intent(&intents, "\"queue_end_behavior\":\"stop\"");
        assert!(
            captured.contains("\"method\":\"set_queue_end_behavior\""),
            "captured: {captured}"
        );
        click_element(&mut rt, "queue-end-repeat");
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut captured = String::new();
        while Instant::now() < deadline {
            captured = fs::read_to_string(&intents).unwrap_or_default();
            let count = captured
                .lines()
                .filter(|line| line.contains("\"method\":\"set_queue_end_behavior\""))
                .count();
            if count >= 2 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let requests: Vec<&str> = captured
            .lines()
            .filter(|line| line.contains("\"method\":\"set_queue_end_behavior\""))
            .collect();
        assert_eq!(requests.len(), 2, "captured: {captured}");
        assert!(requests[0].contains("\"queue_end_behavior\":\"stop\""));
        assert!(requests[1].contains("\"queue_end_behavior\":\"repeat\""));
        click_element(&mut rt, "settings-done");
        assert!(rt.find("settings-dialog").is_none());
        close_after_test(&mut rt);
    }

    #[cfg(unix)]
    #[test]
    fn playing_queue_edits_send_intents_without_the_ordering_dialog_and_apply_reordered_next() {
        use std::os::unix::fs::PermissionsExt;

        let dir = temp_dir("playing-queue-edits");
        let intents_file = dir.join("intents.jsonl");
        let mut session = fixtures::active_snapshot();
        session.playback_state = TransportState::Playing;
        session.current_track_id = Some(1_000_000);
        session.next_track_id = Some(1_000_001);
        session.queue = vec![1_000_001, 1_000_003];
        session.pins = Vec::new();
        session.queue_ordered = true;
        session.transition = None;
        session.preload_lock = PreloadLock {
            active: false,
            track_id: None,
        };
        let mut reordered = session.clone();
        reordered.queue = vec![1_000_004, 1_000_001, 1_000_003];
        reordered.next_track_id = Some(1_000_004);
        let mut library = fixtures::library_snapshot();
        let track = library
            .tracks
            .iter_mut()
            .find(|track| track.track_id == 1_000_004)
            .expect("track 1000004");
        track.analysis_status = AnalysisStatus::Analysed;
        let snapshot = snapshot_line(&session);
        let reordered_line = snapshot_line(&reordered);
        let library_line = Message::event(
            LIBRARY_SNAPSHOT_EVENT,
            serde_json::to_value(&library).expect("library JSON"),
        )
        .to_json_line();
        let brain = dir.join("brain");
        fs::write(
            &brain,
            format!(
                "#!/bin/sh\n\
                 printf '%s\\n' '{{\"type\":\"handshake\",\"protocol_version\":1,\"sender\":{{\"name\":\"autodj-brain\",\"version\":\"0.1.0\"}}}}'\n\
                 IFS= read -r line\n\
                 printf '%s\\n' '{}'\n\
                 printf '%s\\n' '{}'\n\
                 while IFS= read -r line; do\n\
                   printf '%s\\n' \"$line\" >> '{}'\n\
                   case \"$line\" in\n\
                     *add_to_queue*) printf '%s\\n' '{}';;\n\
                   esac\n\
                 done",
                snapshot.trim_end(),
                library_line.trim_end(),
                intents_file.display(),
                reordered_line.trim_end()
            ),
        )
        .expect("write fake Brain");
        fs::set_permissions(&brain, fs::Permissions::from_mode(0o755)).expect("chmod fake Brain");

        let mut state = State::default();
        state.brain_path = Some(brain);
        let app = build().init(move || state);
        let mut rt = app.headless_runtime_with_on_ready((1280.0, 800.0), Env::new(true, 1.0));
        rt.frame(0.0);
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            rt.frame(1.0 / 60.0);
            if rt.state.connection == ConnectionState::Connected
                && rt.state.library.tracks.len() == 5
                && rt.state.snapshot.queue == vec![1_000_001, 1_000_003]
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(rt.state.snapshot.queue, vec![1_000_001, 1_000_003]);

        let click_at = |rt: &mut rune::Runtime<State>, key: &str| {
            let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
            rt.pointer_move(x, y);
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(1.0 / 60.0);
        };

        click_at(&mut rt, "crate-row-7");
        rt.frame(1.0 / 60.0);
        click_at(&mut rt, "queue-crate");
        assert!(rt.find("ordering-dialog").is_none());
        click_at(&mut rt, "queue-remove-1");
        assert!(rt.find("ordering-dialog").is_none());

        let (source, _) = rt.presented("queue-row-1").expect("source Queue row");
        let (target, _) = rt.presented("queue-row-0").expect("target Queue row");
        let from = (source[0] + source[2] * 0.5, source[1] + source[3] * 0.5);
        let to = (target[0] + target[2] * 0.5, target[1] + target[3] * 0.2);
        rt.pointer_move(from.0, from.1);
        rt.pointer_down(from.0, from.1);
        rt.pointer_move(from.0 + 12.0, from.1 + 2.0);
        rt.frame(1.0 / 60.0);
        assert!(rt.is_app_dragging(), "Queue row drag should start");
        rt.pointer_move(to.0, to.1);
        rt.frame(2.0 / 60.0);
        rt.pointer_up(to.0, to.1);
        rt.frame(3.0 / 60.0);
        assert!(rt.find("ordering-dialog").is_none());

        click_at(&mut rt, "rail-all-tracks");
        rt.frame(1.0 / 60.0);
        click_at(&mut rt, "queue-track-1000004");

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut captured = String::new();
        while Instant::now() < deadline {
            captured = fs::read_to_string(&intents_file).unwrap_or_default();
            if captured.contains("add_to_queue")
                && captured.contains("queue_crate")
                && captured.contains("remove_queue_entry")
                && captured.contains("move_queue_entry")
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let requests: Vec<serde_json::Value> = captured
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        let methods: Vec<&str> = requests
            .iter()
            .filter_map(|request| request["method"].as_str())
            .collect();
        for method in [
            "add_to_queue",
            "queue_crate",
            "remove_queue_entry",
            "move_queue_entry",
        ] {
            assert!(methods.contains(&method), "missing {method}: {captured}");
        }
        assert!(!methods.contains(&"order_queue"), "captured: {captured}");
        assert!(!methods.contains(&"start"), "captured: {captured}");
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && rt.state.snapshot.queue[0] != 1_000_004 {
            rt.frame(1.0 / 60.0);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(rt.state.snapshot.queue, vec![1_000_004, 1_000_001, 1_000_003]);
        assert_eq!(rt.state.snapshot.next_track_id, Some(1_000_004));
        assert_eq!(rt.state.snapshot.next_track_id, rt.state.snapshot.queue.first().copied());
        assert!(rt.state.ordering_dialog.is_none());
        assert!(rt.find("ordering-dialog").is_none());
        close_after_test(&mut rt);
    }

    #[cfg(unix)]
    #[test]
    fn empty_queue_in_a_crate_view_seeds_reports_skips_and_orders_before_starting() {
        let dir = temp_dir("start-seed");
        let intents = dir.join("intents.jsonl");
        let mut seeded = stopped_session(false, vec![1_000_000, 1_000_001]);
        seeded.pool = vec![1_000_000, 1_000_001];
        seeded.track_features = fixtures::active_snapshot().track_features;
        seeded.warnings = vec![Diagnostic {
            code: "queue_skipped".into(),
            message: "Skipped 1 unanalysed tracks from crate Warm-up".into(),
            track_id: None,
            path: None,
        }];
        let mut ordered = seeded.clone();
        ordered.queue_ordered = true;
        let startup = vec![
            snapshot_line(&stopped_session(false, vec![])),
            Message::event(
                LIBRARY_SNAPSHOT_EVENT,
                serde_json::to_value(fixtures::library_snapshot()).expect("library JSON"),
            )
            .to_json_line(),
        ];
        let brain = fake_start_brain(
            &dir,
            &startup,
            &[snapshot_line(&seeded)],
            &[snapshot_line(&ordered)],
            &[],
        );
        let mut rt = connect_start_brain(brain, vec![]);
        click_element(&mut rt, "crate-row-7");
        click_element(&mut rt, "transport-start-stop");
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline
            && !(rt.state.snapshot.queue_ordered
                && rt.state.snapshot.queue == vec![1_000_000, 1_000_001]
                && rt.find("ordering-dialog").is_some())
        {
            rt.frame(0.0);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(rt.state.snapshot.queue, vec![1_000_000, 1_000_001]);
        assert!(rt.state.snapshot.pins.is_empty());
        assert!(
            rt.find("ordering-dialog").is_some(),
            "seeded Start must proceed through the ordering dialog"
        );
        let texts = rt
            .elements()
            .into_iter()
            .filter_map(|element| element.text)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            texts.contains("Skipped 1 unanalysed tracks from crate Warm-up"),
            "texts: {texts}"
        );
        let captured = fs::read_to_string(&intents).unwrap_or_default();
        let requests: Vec<serde_json::Value> = captured
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        let methods: Vec<&str> = requests
            .iter()
            .filter_map(|request| request["method"].as_str())
            .collect();
        let queue_crate_index = methods
            .iter()
            .position(|method| *method == "queue_crate")
            .unwrap_or_else(|| panic!("missing queue_crate: {captured}"));
        let order_index = methods
            .iter()
            .position(|method| *method == "order_queue")
            .unwrap_or_else(|| panic!("missing order_queue: {captured}"));
        assert!(
            queue_crate_index < order_index,
            "seeding must precede ordering: {captured}"
        );
        assert_eq!(
            requests[queue_crate_index]["params"],
            serde_json::json!({"crate_id": 7})
        );
        assert!(!methods.contains(&"add_to_queue"), "captured: {captured}");
        assert!(!methods.contains(&"start"), "captured: {captured}");

        rt.frame(0.45);
        assert!(
            rt.find("ordering-dialog").is_some(),
            "dialog stays visible for at least 0.5 s"
        );
        assert!(
            !fs::read_to_string(&intents)
                .unwrap_or_default()
                .contains("\"method\":\"start\"")
        );
        rt.frame(0.1);
        let captured = wait_for_intent(&intents, "\"method\":\"start\"");
        let queue_crate_pos = captured.find("\"method\":\"queue_crate\"").expect("queue_crate");
        let order_pos = captured.find("\"method\":\"order_queue\"").expect("order_queue");
        let start_pos = captured.find("\"method\":\"start\"").expect("start");
        assert!(
            queue_crate_pos < order_pos && order_pos < start_pos,
            "captured: {captured}"
        );
        rt.frame(0.0);
        assert!(
            rt.find("ordering-dialog").is_none(),
            "dialog closes when ordering completes and playback starts"
        );
        close_after_test(&mut rt);
    }

    #[cfg(unix)]
    #[test]
    fn existing_queue_in_a_crate_view_never_seeds_from_the_crate() {
        let dir = temp_dir("start-existing-crate");
        let intents = dir.join("intents.jsonl");
        let queue = vec![1_000_000, 1_000_001];
        let ordered_line = snapshot_line(&stopped_session(true, queue.clone()));
        let startup = vec![
            snapshot_line(&stopped_session(false, queue.clone())),
            Message::event(
                LIBRARY_SNAPSHOT_EVENT,
                serde_json::to_value(fixtures::library_snapshot()).expect("library JSON"),
            )
            .to_json_line(),
        ];
        let brain = fake_start_brain(&dir, &startup, &[], &[ordered_line], &[]);
        let mut rt = connect_start_brain(brain, queue.clone());
        click_element(&mut rt, "crate-row-7");
        click_element(&mut rt, "transport-start-stop");
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && !rt.state.snapshot.queue_ordered {
            rt.frame(0.0);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(rt.find("ordering-dialog").is_some());
        click_element(&mut rt, "ordering-cancel");
        rt.frame(0.7);
        let captured = fs::read_to_string(&intents).unwrap_or_default();
        assert!(
            captured.contains("\"method\":\"order_queue\""),
            "captured: {captured}"
        );
        assert!(!captured.contains("queue_crate"), "captured: {captured}");
        assert!(!captured.contains("add_to_queue"), "captured: {captured}");
        assert!(!captured.contains("\"method\":\"start\""), "captured: {captured}");
        assert_eq!(rt.state.snapshot.queue, queue);
        close_after_test(&mut rt);
    }

    #[cfg(unix)]
    #[test]
    fn empty_queue_crate_seed_with_one_analysed_track_refuses_start_with_skipped_warning() {
        let dir = temp_dir("start-seed-short");
        let intents = dir.join("intents.jsonl");
        let mut seeded = stopped_session(false, vec![1_000_000]);
        seeded.pool = vec![1_000_000];
        seeded.warnings = vec![Diagnostic {
            code: "queue_skipped".into(),
            message: "Skipped 2 unanalysed tracks from crate Warm-up".into(),
            track_id: None,
            path: None,
        }];
        let startup = vec![
            snapshot_line(&stopped_session(false, vec![])),
            Message::event(
                LIBRARY_SNAPSHOT_EVENT,
                serde_json::to_value(fixtures::library_snapshot()).expect("library JSON"),
            )
            .to_json_line(),
        ];
        let brain = fake_start_brain(&dir, &startup, &[snapshot_line(&seeded)], &[], &[]);
        let mut rt = connect_start_brain(brain, vec![]);
        click_element(&mut rt, "crate-row-7");
        click_element(&mut rt, "transport-start-stop");
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && rt.state.snapshot.queue != vec![1_000_000] {
            rt.frame(0.0);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(rt.state.snapshot.queue, vec![1_000_000]);
        assert!(rt.find("ordering-dialog").is_none());
        let texts = rt
            .elements()
            .into_iter()
            .filter_map(|element| element.text)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            texts.contains("Skipped 2 unanalysed tracks from crate Warm-up"),
            "texts: {texts}"
        );
        assert!(
            rt.state.start_gating_warning().is_some(),
            "Start stays gated after a short crate seed"
        );
        let captured = fs::read_to_string(&intents).unwrap_or_default();
        assert!(
            captured.contains("\"method\":\"queue_crate\""),
            "captured: {captured}"
        );
        assert!(!captured.contains("order_queue"), "captured: {captured}");
        assert!(!captured.contains("\"method\":\"start\""), "captured: {captured}");
        close_after_test(&mut rt);
    }

    #[cfg(unix)]
    #[test]
    fn locked_next_track_remove_sends_intent_and_surfaces_refusal() {
        use std::os::unix::fs::PermissionsExt;

        let dir = temp_dir("locked-remove");
        let intents = dir.join("intents.jsonl");
        let mut session = fixtures::active_snapshot();
        session.queue = vec![1_000_001, 1_000_000];
        session.pins = vec![0];
        session.queue_ordered = true;
        let snapshot = snapshot_line(&session);
        let library = Message::event(
            LIBRARY_SNAPSHOT_EVENT,
            serde_json::to_value(fixtures::library_snapshot()).expect("library JSON"),
        )
        .to_json_line();
        let brain = dir.join("brain");
        fs::write(
            &brain,
            format!(
                "#!/bin/sh\n\
                 printf '%s\\n' '{{\"type\":\"handshake\",\"protocol_version\":1,\"sender\":{{\"name\":\"autodj-brain\",\"version\":\"0.1.0\"}}}}'\n\
                 IFS= read -r line\n\
                 printf '%s\\n' '{}'\n\
                 printf '%s\\n' '{}'\n\
                 while IFS= read -r line; do\n\
                   printf '%s\\n' \"$line\" >> '{}'\n\
                   id=$(printf '%s' \"$line\" | sed -n 's/.*\"id\":\\([0-9]*\\).*/\\1/p')\n\
                   printf '{{\"type\":\"response\",\"id\":%s,\"error\":{{\"code\":\"preload_lock\",\"message\":\"next track is locked by the Preload lock\"}}}}\\n' \"$id\"\n\
                 done",
                snapshot.trim_end(),
                library.trim_end(),
                intents.display()
            ),
        )
        .expect("write fake Brain");
        fs::set_permissions(&brain, fs::Permissions::from_mode(0o755)).expect("chmod fake Brain");

        let mut state = State::default();
        state.brain_path = Some(brain);
        let app = build().init(move || state);
        let mut rt = app.headless_runtime_with_on_ready((1280.0, 800.0), Env::new(true, 1.0));
        rt.frame(0.0);
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            rt.frame(1.0 / 60.0);
            if rt.state.connection == ConnectionState::Connected
                && rt.state.library.tracks.len() == 5
                && rt.state.snapshot.queue.len() == 2
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            rt.find("queue-lock-0").is_some(),
            "locked row should show its lock marker"
        );
        click_element(&mut rt, "queue-remove-0");
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && rt.state.response_errors.is_empty() {
            rt.frame(1.0 / 60.0);
            std::thread::sleep(Duration::from_millis(10));
        }
        let captured = fs::read_to_string(&intents).unwrap_or_default();
        let requests: Vec<serde_json::Value> = captured
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        assert_eq!(
            requests
                .iter()
                .find(|request| request["method"] == "remove_queue_entry")
                .map(|request| request["params"].clone()),
            Some(serde_json::json!({"position": 0})),
            "captured: {captured}"
        );
        let texts = rt
            .elements()
            .into_iter()
            .filter_map(|element| element.text)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            texts.contains("preload_lock: next track is locked by the Preload lock"),
            "refusal should be visible: {texts}"
        );
        assert_eq!(
            rt.state.snapshot.queue,
            vec![1_000_001, 1_000_000],
            "refused removal leaves the locked next track in place"
        );
        assert!(rt.state.snapshot.preload_lock.active);
        close_after_test(&mut rt);
    }

    #[test]
    fn close_while_playing_asks_confirmation_and_cancel_keeps_playing() {
        let state = fixtures::scene_state("playing");
        let app = build().init(move || state);
        let mut rt = app.headless_runtime((1280.0, 800.0), Env::new(true, 1.0));
        rt.frame(0.0);
        assert_eq!(rt.state.snapshot.playback_state, TransportState::Playing);

        assert_eq!(rt.request_close(), CloseResponse::Defer);
        rt.frame(1.0 / 60.0);
        assert!(rt.find("close-dialog").is_some());
        let texts = rt
            .elements()
            .into_iter()
            .filter_map(|element| element.text)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(texts.contains("Stop music and close?"), "texts: {texts}");
        assert!(rt.take_shell_request().is_none());

        click_element(&mut rt, "close-cancel");
        assert!(rt.find("close-dialog").is_none());
        assert!(!rt.state.close_confirmation);
        assert_eq!(rt.state.snapshot.playback_state, TransportState::Playing);
        assert!(rt.take_shell_request().is_none());
        assert!(!rt.window_closed());

        assert_eq!(rt.request_close(), CloseResponse::Defer);
        rt.frame(1.0 / 60.0);
        click_element(&mut rt, "close-confirm");
        rt.frame(1.0 / 60.0);
        assert!(!rt.state.close_confirmation);
        assert_eq!(rt.take_shell_request(), Some(rune::Shell::Close));
    }

    #[test]
    fn close_while_stopped_skips_confirmation() {
        let state = fixtures::scene_state("ordered");
        let app = build().init(move || state);
        let mut rt = app.headless_runtime((1280.0, 800.0), Env::new(true, 1.0));
        rt.frame(0.0);
        assert_eq!(rt.state.snapshot.playback_state, TransportState::Stopped);
        assert_eq!(rt.request_close(), CloseResponse::Close);
        rt.frame(1.0 / 60.0);
        assert!(rt.find("close-dialog").is_none());
        assert!(rt.window_closed());
    }

    #[test]
    fn close_after_brain_link_failure_is_not_trapped_by_active_session() {
        let mut state = fixtures::scene_state("playing");
        state.connection = ConnectionState::Failed {
            code: "link_error",
            message: "The link to the Brain closed unexpectedly.".into(),
        };
        let app = build().init(move || state);
        let mut rt = app.headless_runtime((1280.0, 800.0), Env::new(true, 1.0));
        rt.frame(0.0);
        assert!(rt.find("error-screen").is_some());
        assert!(rt.state.session_active());
        assert_eq!(rt.request_close(), CloseResponse::Close);
        rt.frame(1.0 / 60.0);
        assert!(rt.window_closed());
    }

    #[cfg(unix)]
    #[test]
    fn normal_session_end_stays_in_stopped_shell_instead_of_closing() {
        use std::os::unix::fs::PermissionsExt;

        let dir = temp_dir("normal-end");
        let active = snapshot_line(&fixtures::active_snapshot());
        let stopped = snapshot_line(&stopped_session(false, vec![1_000_001, 1_000_000]));
        let brain = dir.join("brain");
        fs::write(
            &brain,
            format!(
                "#!/bin/sh\n\
                 printf '%s\\n' '{{\"type\":\"handshake\",\"protocol_version\":1,\"sender\":{{\"name\":\"autodj-brain\",\"version\":\"0.1.0\"}}}}'\n\
                 IFS= read -r line\n\
                 printf '%s\\n' '{}'\n\
                 printf '%s\\n' '{}'\n\
                 while IFS= read -r line; do :; done",
                active.trim_end(),
                stopped.trim_end()
            ),
        )
        .expect("write fake Brain");
        fs::set_permissions(&brain, fs::Permissions::from_mode(0o755)).expect("chmod fake Brain");

        let mut state = State::default();
        state.brain_path = Some(brain);
        let app = build().init(move || state);
        let mut rt = app.headless_runtime_with_on_ready((1280.0, 800.0), Env::new(true, 1.0));
        rt.frame(0.0);
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut shell = None;
        while Instant::now() < deadline {
            rt.frame(1.0 / 60.0);
            if let Some(request) = rt.take_shell_request() {
                shell = Some(request);
            }
            if rt.state.snapshot.playback_state == TransportState::Stopped
                && rt.state.link.is_some()
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(shell, None, "session end must leave the window open");
        assert!(!matches!(rt.state.connection, ConnectionState::Failed { .. }));
        assert!(rt.find("error-screen").is_none());
        assert_eq!(rt.state.snapshot.playback_state, TransportState::Stopped);
        assert!(rt.state.link.is_some());
        rt.state.shutdown();
    }

    #[test]
    fn ordering_progress_bar_advances_while_the_dialog_is_open() {
        let state = fixtures::scene_state("ordering");
        let app = build().init(move || state);
        let mut rt = app.headless_runtime((1280.0, 800.0), Env::new(true, 1.0));
        rt.frame(0.0);
        let (first, _) = rt
            .presented("ordering-progress-chunk")
            .expect("progress chunk");
        rt.frame(0.25);
        let (second, _) = rt
            .presented("ordering-progress-chunk")
            .expect("progress chunk");
        assert!(
            second[0] > first[0] + 1.0,
            "progress chunk should advance: {first:?} -> {second:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn stale_ordered_start_retries_through_the_ordering_dialog() {
        use std::os::unix::fs::PermissionsExt;

        let dir = temp_dir("start-stale");
        let intents_file = dir.join("intents.jsonl");
        let ordered = snapshot_line(&stopped_session(true, vec![1_000_001, 1_000_000]));
        let unordered = snapshot_line(&stopped_session(false, vec![1_000_001, 1_000_000]));
        let reordered = snapshot_line(&stopped_session(true, vec![1_000_000, 1_000_001]));
        let library = Message::event(
            LIBRARY_SNAPSHOT_EVENT,
            serde_json::to_value(fixtures::library_snapshot()).expect("library JSON"),
        )
        .to_json_line();
        let brain = dir.join("brain");
        fs::write(
            &brain,
            format!(
                "#!/bin/sh\n\
                 printf '%s\\n' '{{\"type\":\"handshake\",\"protocol_version\":1,\"sender\":{{\"name\":\"autodj-brain\",\"version\":\"0.1.0\"}}}}'\n\
                 IFS= read -r line\n\
                 printf '%s\\n' '{}'\n\
                 printf '%s\\n' '{}'\n\
                 while IFS= read -r line; do\n\
                   printf '%s\\n' \"$line\" >> '{}'\n\
                   id=$(printf '%s' \"$line\" | sed -n 's/.*\"id\":\\([0-9]*\\).*/\\1/p')\n\
                   case \"$line\" in\n\
                     *order_queue*)\n\
                       printf '{{\"type\":\"response\",\"id\":%s,\"ok\":{{}}}}\\n' \"$id\"\n\
                       printf '%s\\n' '{}'\n\
                       ;;\n\
                     *start*)\n\
                       printf '{{\"type\":\"response\",\"id\":%s,\"error\":{{\"code\":\"not_ordered\",\"message\":\"Start needs an ordered Queue; order the queue first\"}}}}\\n' \"$id\"\n\
                       printf '%s\\n' '{}'\n\
                       ;;\n\
                   esac\n\
                 done",
                ordered.trim_end(),
                library.trim_end(),
                intents_file.display(),
                reordered.trim_end(),
                unordered.trim_end()
            ),
        )
        .expect("write fake Brain");
        fs::set_permissions(&brain, fs::Permissions::from_mode(0o755)).expect("chmod fake Brain");

        let mut rt = connect_start_brain(brain, vec![1_000_001, 1_000_000]);
        click_element(&mut rt, "transport-start-stop");
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && rt.find("ordering-dialog").is_none() {
            rt.frame(0.0);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            rt.find("ordering-dialog").is_some(),
            "stale ordered Start should retry through the ordering dialog"
        );
        let captured = fs::read_to_string(&intents_file).unwrap_or_default();
        let methods: Vec<String> = captured
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter_map(|request| request["method"].as_str().map(str::to_string))
            .filter(|method| method != "get_track_art" && method != "get_track_waveform")
            .collect();
        assert_eq!(
            methods.first().map(String::as_str),
            Some("start"),
            "captured: {captured}"
        );
        assert!(
            methods.iter().any(|method| method == "order_queue"),
            "captured: {captured}"
        );
        assert!(
            !rt.state
                .response_errors
                .values()
                .any(|message| message.contains("not_ordered")),
            "stale not_ordered refusal is retried instead of surfaced"
        );
        close_after_test(&mut rt);
    }

    #[cfg(unix)]
    #[test]
    fn playing_session_lazily_fetches_and_renders_deck_cover_art() {
        use std::os::unix::fs::PermissionsExt;

        let dir = temp_dir("lazy-art");
        let intents_file = dir.join("intents.jsonl");
        let mut session = fixtures::active_snapshot();
        session.queue = vec![1_000_001, 1_000_003];
        let snapshot = snapshot_line(&session);
        let library = Message::event(
            LIBRARY_SNAPSHOT_EVENT,
            serde_json::to_value(fixtures::library_snapshot()).expect("library JSON"),
        )
        .to_json_line();
        let brain = dir.join("brain");
        fs::write(
            &brain,
            format!(
                "#!/bin/sh\n\
                 printf '%s\\n' '{{\"type\":\"handshake\",\"protocol_version\":1,\"sender\":{{\"name\":\"autodj-brain\",\"version\":\"0.1.0\"}}}}'\n\
                 IFS= read -r line\n\
                 printf '%s\\n' '{}'\n\
                 printf '%s\\n' '{}'\n\
                 while IFS= read -r line; do\n\
                   printf '%s\\n' \"$line\" >> '{}'\n\
                   id=$(printf '%s' \"$line\" | sed -n 's/.*\"id\":\\([0-9]*\\).*/\\1/p')\n\
                   case \"$line\" in\n\
                     *'\"method\":\"get_track_art\"'*)\n\
                       tid=$(printf '%s' \"$line\" | sed -n 's/.*\"track_id\":\\([0-9]*\\).*/\\1/p')\n\
                       if [ \"$tid\" = \"1000000\" ]; then\n\
                         printf '{{\"type\":\"response\",\"id\":%s,\"ok\":{{\"track_id\":1000000,\"art\":{{\"width\":2,\"height\":2,\"rgba_base64\":\"/wAA/wD/AP8AAP///////w==\"}}}}}}\\n' \"$id\"\n\
                       else\n\
                         printf '{{\"type\":\"response\",\"id\":%s,\"ok\":{{\"track_id\":1000001,\"art\":null}}}}\\n' \"$id\"\n\
                       fi\n\
                       ;;\n\
                   esac\n\
                 done",
                snapshot.trim_end(),
                library.trim_end(),
                intents_file.display()
            ),
        )
        .expect("write fake Brain");
        fs::set_permissions(&brain, fs::Permissions::from_mode(0o755)).expect("chmod fake Brain");

        let mut state = State::default();
        state.brain_path = Some(brain);
        let app = build().init(move || state);
        let mut rt = app.headless_runtime_with_on_ready((1280.0, 800.0), Env::new(true, 1.0));
        rt.frame(0.0);
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            rt.frame(1.0 / 60.0);
            if rt.state.connection == ConnectionState::Connected
                && rt.state.art.contains_key(&1_000_000)
                && rt.state.art.contains_key(&1_000_001)
                && rt.state.pending_art.is_empty()
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        rt.frame(1.0 / 60.0);
        assert!(
            rt.state.art[&1_000_000].is_some(),
            "current cover art decoded"
        );
        assert!(
            rt.state.art[&1_000_001].is_none(),
            "next track has no cover"
        );
        assert!(
            !rt.state.art.contains_key(&1_000_003),
            "queue tracks are not prefetched"
        );
        assert!(rt.state.pending_art.is_empty());
        assert!(rt.state.response_errors.is_empty());
        assert!(
            rt.find("deck-left-art-image").is_some(),
            "deck current should render cover art"
        );
        assert!(
            rt.find("deck-right-art-placeholder").is_some(),
            "deck next should keep the placeholder without a cover"
        );

        let captured = fs::read_to_string(&intents_file).unwrap_or_default();
        let art_tracks: Vec<u64> = captured
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter(|request| request["method"] == "get_track_art")
            .filter_map(|request| request["params"]["track_id"].as_u64())
            .collect();
        assert_eq!(
            art_tracks,
            vec![1_000_000, 1_000_001],
            "only current and next art are requested: {captured}"
        );
        close_after_test(&mut rt);
    }


    #[cfg(unix)]
    #[test]
    fn snapshot_lazily_fetches_and_caches_current_and_next_waveforms() {
        use std::os::unix::fs::PermissionsExt;

        let dir = temp_dir("lazy-waveforms");
        let intents_file = dir.join("intents.jsonl");
        let snapshot = snapshot_line(&fixtures::active_snapshot());
        let brain = dir.join("brain");
        fs::write(
            &brain,
            format!(
                "#!/bin/sh\n\
                 printf '%s\\n' '{{\"type\":\"handshake\",\"protocol_version\":1,\"sender\":{{\"name\":\"autodj-brain\",\"version\":\"0.1.0\"}}}}'\n\
                 IFS= read -r line\n\
                 printf '%s\\n' '{}'\n\
                 while IFS= read -r line; do\n\
                   printf '%s\\n' \"$line\" >> '{}'\n\
                   id=$(printf '%s' \"$line\" | sed -n 's/.*\"id\":\\([0-9]*\\).*/\\1/p')\n\
                   tid=$(printf '%s' \"$line\" | sed -n 's/.*\"track_id\":\\([0-9]*\\).*/\\1/p')\n\
                   case \"$line\" in\n\
                     *get_track_waveform*)\n\
                       printf '{{\"type\":\"response\",\"id\":%s,\"ok\":{{\"track_id\":%s,\"slices\":[[200,160,120,200,150,110,80,150],[120,100,80,120,90,70,50,90]]}}}}\\n' \"$id\" \"$tid\"\n\
                       ;;\n\
                   esac\n\
                 done",
                snapshot.trim_end(),
                intents_file.display()
            ),
        )
        .expect("write fake Brain");
        fs::set_permissions(&brain, fs::Permissions::from_mode(0o755)).expect("chmod fake Brain");

        let mut state = State::default();
        state.brain_path = Some(brain);
        let app = build().init(move || state);
        let mut rt = app.headless_runtime_with_on_ready((1280.0, 800.0), Env::new(true, 1.0));
        rt.frame(0.0);
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            rt.frame(1.0 / 60.0);
            if rt.state.waveforms.len() == 2 && rt.find("deck-left-waveform").is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(rt.state.waveforms.contains_key(&1_000_000));
        assert!(rt.state.waveforms.contains_key(&1_000_001));
        assert!(
            rt.find("deck-left-waveform").is_some(),
            "cached current waveform should render"
        );
        assert!(
            rt.find("deck-right-waveform").is_some(),
            "cached next waveform should render"
        );
        assert!(
            rt.find("deck-left-pending").is_none(),
            "deck placeholder should be replaced"
        );
        let captured = fs::read_to_string(&intents_file).unwrap_or_default();
        let requests: Vec<serde_json::Value> = captured
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        let waveform_requests: Vec<&serde_json::Value> = requests
            .iter()
            .filter(|request| request["method"] == "get_track_waveform")
            .collect();
        assert_eq!(waveform_requests.len(), 2, "captured: {captured}");
        assert_eq!(
            waveform_requests[0]["params"],
            serde_json::json!({"track_id": 1_000_000})
        );
        assert_eq!(
            waveform_requests[1]["params"],
            serde_json::json!({"track_id": 1_000_001})
        );
        rt.state.shutdown();
    }


    #[cfg(unix)]
    #[test]
    fn master_gain_slider_sends_set_master_gain_and_live_events_update_state() {
        use std::os::unix::fs::PermissionsExt;

        let dir = temp_dir("master-live");
        let intents_file = dir.join("intents.jsonl");
        let snapshot = snapshot_line(&fixtures::active_snapshot());
        let live = Message::event(
            autodj_protocol::SESSION_LIVE_EVENT,
            serde_json::to_value(fixtures::live_event()).expect("live JSON"),
        )
        .to_json_line();
        let brain = dir.join("brain");
        fs::write(
            &brain,
            format!(
                "#!/bin/sh\n\
                 printf '%s\\n' '{{\"type\":\"handshake\",\"protocol_version\":1,\"sender\":{{\"name\":\"autodj-brain\",\"version\":\"0.1.0\"}}}}'\n\
                 IFS= read -r line\n\
                 printf '%s\\n' '{}'\n\
                 printf '%s\\n' '{}'\n\
                 while IFS= read -r line; do printf '%s\\n' \"$line\" >> '{}'; done",
                snapshot.trim_end(),
                live.trim_end(),
                intents_file.display()
            ),
        )
        .expect("write fake Brain");
        fs::set_permissions(&brain, fs::Permissions::from_mode(0o755)).expect("chmod fake Brain");

        let mut state = State::default();
        state.brain_path = Some(brain);
        let app = build().init(move || state);
        let mut rt = app.headless_runtime_with_on_ready((1280.0, 800.0), Env::new(true, 1.0));
        rt.frame(0.0);
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            rt.frame(1.0 / 60.0);
            if rt.state.connection == ConnectionState::Connected
                && rt.state.live.is_some()
                && !rt.state.snapshot.queue.is_empty()
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let live = rt.state.live.clone().expect("session_live event reached the UI");
        assert_eq!(live.position, 12.5);
        assert_eq!(live.runout_seconds, 287.0);
        assert_eq!(live.planned_remaining_seconds, Some(5387.5));
        assert_eq!(live.master_left, 0.62);
        assert_eq!(live.master_right, 0.48);

        let (rect, _) = rt
            .presented("master-gain-slider")
            .expect("master gain slider");
        let x = rect[0] + rect[2] * 0.25;
        let y = rect[1] + rect[3] / 2.0;
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut captured = String::new();
        while Instant::now() < deadline {
            captured = fs::read_to_string(&intents_file).unwrap_or_default();
            if captured.contains("set_master_gain") {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let request = captured
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .find(|request| request["method"] == "set_master_gain")
            .unwrap_or_else(|| panic!("missing set_master_gain intent: {captured}"));
        let gain = request["params"]["gain"].as_f64().expect("numeric gain");
        assert!(
            (gain - 0.25).abs() < 0.05,
            "gain should track slider pointer position: {gain}"
        );
        close_after_test(&mut rt);
    }
}
