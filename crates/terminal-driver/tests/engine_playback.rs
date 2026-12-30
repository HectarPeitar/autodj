mod common;
use common::*;

#[test]
fn terminal_driver_session_exercises_every_playback_control_and_events() {
    let temp = TempDir::new("session");
    let root = temp.path();
    let track_a = root.join("a.wav");
    let track_b = root.join("b.wav");
    write_wav(&track_a, 8.0);
    write_wav(&track_b, 8.0);
    let library = root.join("library.sqlite");

    let a_arg = track_a.to_string_lossy().into_owned();
    let b_arg = track_b.to_string_lossy().into_owned();
    let import = run_driver(root, &library, &["import", &a_arg, &b_arg]);
    let import_stdout = String::from_utf8_lossy(&import.stdout);
    let import_stderr = String::from_utf8_lossy(&import.stderr);
    assert!(
        import.status.success(),
        "stdout: {import_stdout}\nstderr: {import_stderr}"
    );
    let ids = imported_track_ids(&import_stdout);
    assert_eq!(ids.len(), 2, "stdout: {import_stdout}");
    let (a, b) = (ids[0], ids[1]);

    let script = format!("play {a}\npreload {b}\nseek 1.0\npause\nresume\nnext\nwait 6000\nstop\n");
    let output = run_session(root, &library, &script);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "stdout: {stdout}\nstderr: {stderr}"
    );

    let next_line = format!("Next transition started: track {b} on deck 2: default fade");
    for expected in [
        "Playing track",
        "Preloaded track",
        "Seeked track",
        "Paused: state=paused",
        "Resumed: state=playing",
        next_line.as_str(),
        "Warning:",
        "not been analysed",
        "Stopped: state=stopped",
        "Event playback_state",
        "Event playback_position",
        "Event transition_progress",
        "Event transition_finished",
    ] {
        assert!(
            stdout.contains(expected),
            "session stdout should contain {expected:?}: {stdout}\nstderr: {stderr}"
        );
    }
}
