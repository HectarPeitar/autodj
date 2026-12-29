use std::collections::BTreeSet;

mod common;
use common::*;

#[test]
fn terminal_driver_imports_folder_and_files_and_prints_track_ids() {
    let temp = TempDir::new("ok");
    let root = temp.path();
    let folder = root.join("folder");
    write_wav(&folder.join("a.wav"), 0.1);
    write_wav(&folder.join("b.wav"), 0.1);
    let single = root.join("single.wav");
    write_wav(&single, 0.1);
    let library = root.join("library.sqlite");

    let folder_arg = folder.to_string_lossy().into_owned();
    let single_arg = single.to_string_lossy().into_owned();
    let output = run_driver(root, &library, &["import", &folder_arg, &single_arg]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "stdout: {stdout}\nstderr: {stderr}"
    );
    assert!(!stdout.contains("Error"), "stdout: {stdout}");
    let first_ids: BTreeSet<usize> = imported_track_ids(&stdout).into_iter().collect();
    assert_eq!(first_ids.len(), 3, "stdout: {stdout}");

    let second = run_driver(root, &library, &["import", &folder_arg, &single_arg]);
    let second_stdout = String::from_utf8_lossy(&second.stdout);
    assert!(
        second.status.success(),
        "stdout: {second_stdout}\nstderr: {}",
        String::from_utf8_lossy(&second.stderr)
    );
    assert_eq!(
        imported_track_ids(&second_stdout)
            .into_iter()
            .collect::<BTreeSet<_>>(),
        first_ids,
        "re-import should print the same track ids: {second_stdout}"
    );
}

#[test]
fn terminal_driver_reports_import_errors_while_printing_imported_ids() {
    let temp = TempDir::new("errors");
    let root = temp.path();
    let valid = root.join("valid.wav");
    write_wav(&valid, 0.1);
    let missing = root.join("missing.wav");
    let library = root.join("library.sqlite");

    let valid_arg = valid.to_string_lossy().into_owned();
    let missing_arg = missing.to_string_lossy().into_owned();
    let output = run_driver(root, &library, &["import", &valid_arg, &missing_arg]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert!(
        !output.status.success(),
        "partial import should exit non-zero"
    );
    assert_eq!(
        imported_track_ids(&stdout).len(),
        1,
        "stdout should print the valid track id: {stdout}"
    );
    assert!(
        stdout.contains(&missing_arg) && stdout.contains("not_found"),
        "stdout should report the missing path and error code: {stdout}"
    );
    assert!(
        stderr.contains("failed to import"),
        "stderr should summarize the failure: {stderr}"
    );
}
