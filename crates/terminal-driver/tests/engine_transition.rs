use std::path::{Path, PathBuf};

mod common;
use common::*;

fn import_two(root: &Path, seconds: f64) -> (usize, usize, PathBuf) {
    let track_a = root.join("a.wav");
    let track_b = root.join("b.wav");
    write_wav(&track_a, seconds);
    write_wav(&track_b, seconds);
    let library = root.join("library.sqlite");
    let a_arg = track_a.to_string_lossy().into_owned();
    let b_arg = track_b.to_string_lossy().into_owned();
    let import = run_driver(root, &library, &["import", &a_arg, &b_arg]);
    let stdout = String::from_utf8_lossy(&import.stdout);
    let stderr = String::from_utf8_lossy(&import.stderr);
    assert!(
        import.status.success(),
        "stdout: {stdout}\nstderr: {stderr}"
    );
    let ids = imported_track_ids(&stdout);
    assert_eq!(ids.len(), 2, "stdout: {stdout}");
    (ids[0], ids[1], library)
}

#[test]
fn terminal_driver_arms_plan_and_watches_default_fade_fallback() {
    let temp = TempDir::new("arm-plan");
    let root = temp.path();
    let (a, b, library) = import_two(root, 2.0);

    let script = format!("play {a}\narm_plan {a} {b}\nwait 5000\nstop\n");
    let output = run_session(root, &library, &script);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "stdout: {stdout}\nstderr: {stderr}"
    );
    for expected in [
        "No mix plan",
        "missing_features",
        "Armed track",
        "default fade",
        "Warning:",
        "not been analysed",
        "Event transition_progress",
        "Event transition_finished",
        &format!("\"track_id\":{b}"),
        "Stopped: state=stopped",
    ] {
        assert!(
            stdout.contains(expected),
            "session stdout should contain {expected:?}: {stdout}\nstderr: {stderr}"
        );
    }
}

#[test]
fn terminal_driver_next_chooses_the_next_phrase_boundary() {
    let temp = TempDir::new("next-phrase");
    let root = temp.path();
    let track_a = root.join("a.wav");
    let track_b = root.join("b.wav");
    write_fixture_wav(&track_a, 24);
    write_fixture_wav(&track_b, 24);
    let library = root.join("library.sqlite");
    let a_arg = track_a.to_string_lossy().into_owned();
    let b_arg = track_b.to_string_lossy().into_owned();
    let import = run_driver(root, &library, &["import", &a_arg, &b_arg]);
    assert!(
        import.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&import.stderr)
    );
    let ids = imported_track_ids(&String::from_utf8_lossy(&import.stdout));
    assert_eq!(ids.len(), 2);
    let (a, b) = (ids[0], ids[1]);

    let script = format!("analyse {a} {b}\nplay {a}\npreload {b}\nnext\nwait 50\nstop\n");
    let output = run_session(root, &library, &script);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "stdout: {stdout}\nstderr: {stderr}"
    );
    for expected in [
        "Analysed track",
        "Playing track",
        "Preloaded track",
        &format!("Next transition started: track {b} on deck 2: phrase plan 16.004..32.004 s"),
        "outgoing phrase Drop",
        "incoming phrase Intro",
        "Stopped: state=stopped",
    ] {
        assert!(
            stdout.contains(expected),
            "session stdout should contain {expected:?}: {stdout}\nstderr: {stderr}"
        );
    }
    assert!(!stdout.contains("Warning:"), "stdout: {stdout}");
}

#[test]
fn terminal_driver_arms_default_fade_directly_and_watches_transition() {
    let temp = TempDir::new("arm-default");
    let root = temp.path();
    let (a, b, library) = import_two(root, 1.2);

    let script = format!("play {a}\narm {b}\nwait 5000\nstop\n");
    let output = run_session(root, &library, &script);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "stdout: {stdout}\nstderr: {stderr}"
    );
    for expected in [
        "Armed track",
        "default fade",
        "Event transition_progress",
        "Event transition_finished",
        &format!("\"track_id\":{b}"),
        "Stopped: state=stopped",
    ] {
        assert!(
            stdout.contains(expected),
            "session stdout should contain {expected:?}: {stdout}\nstderr: {stderr}"
        );
    }
}
