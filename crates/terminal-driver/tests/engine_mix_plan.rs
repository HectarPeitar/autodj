mod common;
use common::*;

#[test]
fn terminal_driver_prints_mix_plan_and_fallback_reason() {
    let temp = TempDir::new("flow");
    let root = temp.path();
    let a_path = root.join("a.wav");
    let b_path = root.join("b.wav");
    let c_path = root.join("c.wav");
    write_fixture_wav(&a_path, 24);
    write_fixture_wav(&b_path, 24);
    write_fixture_wav(&c_path, 24);
    let library = root.join("library.sqlite");

    let a_arg = a_path.to_string_lossy().into_owned();
    let b_arg = b_path.to_string_lossy().into_owned();
    let c_arg = c_path.to_string_lossy().into_owned();
    let imported = run_driver(root, &library, &["import", &a_arg, &b_arg, &c_arg]);
    let stdout = String::from_utf8_lossy(&imported.stdout);
    let stderr = String::from_utf8_lossy(&imported.stderr);
    assert!(
        imported.status.success(),
        "stdout: {stdout}\nstderr: {stderr}"
    );
    let ids = imported_track_ids(&stdout);
    assert_eq!(ids.len(), 3, "stdout: {stdout}");
    let (a, b, c) = (ids[0], ids[1], ids[2]);

    let a_arg = a.to_string();
    let b_arg = b.to_string();
    let c_arg = c.to_string();
    let analysed = run_driver(root, &library, &["analyse", &a_arg, &b_arg]);
    let stdout = String::from_utf8_lossy(&analysed.stdout);
    let stderr = String::from_utf8_lossy(&analysed.stderr);
    assert!(
        analysed.status.success(),
        "stdout: {stdout}\nstderr: {stderr}"
    );

    let planned = run_driver(root, &library, &["mix_plan", &a_arg, &b_arg]);
    let stdout = String::from_utf8_lossy(&planned.stdout);
    let stderr = String::from_utf8_lossy(&planned.stderr);
    assert!(
        planned.status.success(),
        "stdout: {stdout}\nstderr: {stderr}"
    );
    assert!(
        stdout.contains(&format!("Mix plan {a} -> {b}:")),
        "stdout: {stdout}"
    );
    for expected in [
        "start ",
        "end ",
        "in point ",
        "outgoing phrase ",
        "incoming phrase ",
    ] {
        assert!(
            stdout.contains(expected),
            "stdout should contain {expected:?}: {stdout}"
        );
    }

    let fallback = run_driver(root, &library, &["mix_plan", &a_arg, &c_arg]);
    let stdout = String::from_utf8_lossy(&fallback.stdout);
    let stderr = String::from_utf8_lossy(&fallback.stderr);
    assert!(
        fallback.status.success(),
        "stdout: {stdout}\nstderr: {stderr}"
    );
    assert!(
        stdout.contains(&format!("No mix plan {a} -> {c}:")),
        "stdout: {stdout}"
    );
    assert!(stdout.contains("missing_features"), "stdout: {stdout}");
    assert!(
        stdout.contains(&c.to_string()),
        "fallback message should name the track: {stdout}"
    );
}
