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
    use crate::model::{ConnectionState, State};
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
}
