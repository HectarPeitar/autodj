use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "autodj-terminal-import-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn write_wav(path: &Path) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create wav parent");
    }
    let samples = vec![0i16; 4_410];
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

fn printed_track_ids(stdout: &str) -> BTreeSet<u64> {
    stdout
        .lines()
        .filter_map(|line| line.strip_prefix("Imported track "))
        .map(|id| id.trim().parse().expect("printed track id is a number"))
        .collect()
}

fn run_driver(library: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_autodj-terminal-driver"))
        .env("AUTODJ_LIBRARY_PATH", library)
        .env_remove("OPENDJ_CONFIG")
        .env_remove("OPENDJ_MUSIC")
        .args(args)
        .output()
        .expect("run terminal driver")
}

#[test]
fn terminal_driver_imports_folder_and_files_and_prints_track_ids() {
    let temp = TempDir::new("ok");
    let root = temp.path();
    let folder = root.join("folder");
    write_wav(&folder.join("a.wav"));
    write_wav(&folder.join("b.wav"));
    let single = root.join("single.wav");
    write_wav(&single);
    let library = root.join("library.sqlite");

    let folder_arg = folder.to_string_lossy().into_owned();
    let single_arg = single.to_string_lossy().into_owned();
    let output = run_driver(&library, &["import", &folder_arg, &single_arg]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "stdout: {stdout}\nstderr: {stderr}"
    );
    assert!(!stdout.contains("Error"), "stdout: {stdout}");
    let first_ids = printed_track_ids(&stdout);
    assert_eq!(first_ids.len(), 3, "stdout: {stdout}");

    let second = run_driver(&library, &["import", &folder_arg, &single_arg]);
    let second_stdout = String::from_utf8_lossy(&second.stdout);
    assert!(
        second.status.success(),
        "stdout: {second_stdout}\nstderr: {}",
        String::from_utf8_lossy(&second.stderr)
    );
    assert_eq!(
        printed_track_ids(&second_stdout),
        first_ids,
        "re-import should print the same track ids: {second_stdout}"
    );
}

#[test]
fn terminal_driver_reports_import_errors_while_printing_imported_ids() {
    let temp = TempDir::new("errors");
    let root = temp.path();
    let valid = root.join("valid.wav");
    write_wav(&valid);
    let missing = root.join("missing.wav");
    let library = root.join("library.sqlite");

    let valid_arg = valid.to_string_lossy().into_owned();
    let missing_arg = missing.to_string_lossy().into_owned();
    let output = run_driver(&library, &["import", &valid_arg, &missing_arg]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert!(
        !output.status.success(),
        "partial import should exit non-zero"
    );
    assert_eq!(
        printed_track_ids(&stdout).len(),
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
