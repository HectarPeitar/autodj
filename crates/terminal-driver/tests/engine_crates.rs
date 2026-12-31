use std::fs;

mod common;
use common::*;

#[test]
fn terminal_driver_creates_updates_and_persists_crates() {
    let temp = TempDir::new("crates");
    let root = temp.path();
    let first = root.join("first.wav");
    let second = root.join("second.wav");
    write_wav(&first, 0.1);
    write_wav(&second, 0.1);
    let library = root.join("library.sqlite");

    let imported = run_driver(
        root,
        &library,
        &[
            "import",
            &first.to_string_lossy(),
            &second.to_string_lossy(),
        ],
    );
    assert!(
        imported.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&imported.stderr)
    );
    let ids = imported_track_ids(&String::from_utf8_lossy(&imported.stdout));
    assert_eq!(ids.len(), 2);
    let first_arg = ids[0].to_string();
    let second_arg = ids[1].to_string();

    let printed_crate_id = |stdout: &str, prefix: &str| -> String {
        stdout
            .lines()
            .find_map(|line| line.strip_prefix(prefix))
            .and_then(|rest| rest.split(':').next())
            .unwrap_or_else(|| panic!("missing {prefix:?} in stdout: {stdout}"))
            .trim()
            .to_string()
    };

    let created = run_driver(root, &library, &["crate_create", "Warm-up", &first_arg]);
    let stdout = String::from_utf8_lossy(&created.stdout);
    assert!(
        created.status.success(),
        "stdout: {stdout}\nstderr: {}",
        String::from_utf8_lossy(&created.stderr)
    );
    let crate_id = printed_crate_id(&stdout, "Created crate ");
    assert!(stdout.contains(": Warm-up"), "stdout: {stdout}");
    assert!(stdout.contains(&first_arg), "stdout: {stdout}");

    let added = run_driver(
        root,
        &library,
        &["crate_add", &crate_id, &second_arg, &first_arg],
    );
    let stdout = String::from_utf8_lossy(&added.stdout);
    assert!(
        added.status.success(),
        "stdout: {stdout}\nstderr: {}",
        String::from_utf8_lossy(&added.stderr)
    );
    assert!(
        stdout.contains("Updated crate") && stdout.contains(": Warm-up (2 tracks:"),
        "stdout: {stdout}"
    );

    let renamed = run_driver(root, &library, &["crate_rename", &crate_id, "Warm up"]);
    let stdout = String::from_utf8_lossy(&renamed.stdout);
    assert!(renamed.status.success(), "stdout: {stdout}");
    assert!(
        stdout.contains("Renamed crate") && stdout.contains(": Warm up"),
        "stdout: {stdout}"
    );

    let removed = run_driver(root, &library, &["crate_remove", &crate_id, &first_arg]);
    let stdout = String::from_utf8_lossy(&removed.stdout);
    assert!(removed.status.success(), "stdout: {stdout}");
    assert!(
        stdout.contains("Updated crate") && stdout.contains(": Warm up (1 track:"),
        "stdout: {stdout}"
    );

    let listed = run_driver(root, &library, &["library_list"]);
    let stdout = String::from_utf8_lossy(&listed.stdout);
    assert!(listed.status.success(), "stdout: {stdout}");
    assert!(
        stdout.contains("Library crate") && stdout.contains(": Warm up (1 track:"),
        "stdout: {stdout}"
    );
    assert!(stdout.contains(&second_arg), "stdout: {stdout}");

    let created_empty = run_driver(root, &library, &["crate_create", "Empty"]);
    let stdout = String::from_utf8_lossy(&created_empty.stdout);
    assert!(created_empty.status.success(), "stdout: {stdout}");
    let empty_id = printed_crate_id(&stdout, "Created crate ");
    assert!(stdout.contains(": Empty (0 tracks:"), "stdout: {stdout}");

    let deleted = run_driver(root, &library, &["crate_delete", &empty_id]);
    let stdout = String::from_utf8_lossy(&deleted.stdout);
    assert!(deleted.status.success(), "stdout: {stdout}");
    assert!(
        stdout.contains(&format!("Deleted crate {empty_id}")),
        "stdout: {stdout}"
    );

    let listed = run_driver(root, &library, &["library_list"]);
    let stdout = String::from_utf8_lossy(&listed.stdout);
    assert!(
        stdout.contains(&format!("Library crate {crate_id}: Warm up")),
        "stdout: {stdout}"
    );
    assert!(
        !stdout.contains(&format!("Library crate {empty_id}:")),
        "stdout: {stdout}"
    );
    assert!(
        fs::metadata(&library).is_ok(),
        "library database remains after restarting clients"
    );
}
