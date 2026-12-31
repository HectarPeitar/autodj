//! Builds the Rune application and wires the Brain link lifecycle.

use rune::{App, AppSpec, CloseResponse};

use crate::fixtures;
use crate::model::State;
use crate::view;

pub fn build() -> App<State> {
    let spec = AppSpec::<State> {
        min_size: Some((1100.0, 720.0)),
        scenes: fixtures::SCENES,
        ..AppSpec::new("autodj", (1280.0, 800.0), State::default, view::view)
    };
    let app = App::new(spec).srgb_blend(true);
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
    // shortcut: close confirmation while playing lands with the transport ticket; closing still ends the Brain link.
    .on_close_request(|_, _| CloseResponse::Close)
    .on_close(|state, _| state.shutdown())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ConnectionState, NoticeKey, State};
    use autodj_protocol::{Message, SESSION_SNAPSHOT_EVENT};
    use rune::Env;
    use std::fs;
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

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
        assert!(texts.contains("Playing"));
        assert!(texts.contains("Track 1000000 — artist-a"));
        assert!(rt.find("connection-status").is_some());
        let handshake = fs::read_to_string(&handshake_file).expect("client handshake");
        assert!(
            handshake.contains("autodj-ui-rune"),
            "handshake: {handshake:?}"
        );

        assert_eq!(rt.request_close(), CloseResponse::Close);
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
        assert_eq!(rt.request_close(), CloseResponse::Close);
    }
}
