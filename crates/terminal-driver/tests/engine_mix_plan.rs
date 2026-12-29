use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "autodj-terminal-mix-plan-{name}-{}",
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

/// Writes openDJ's deterministic 4/4 synthetic fixture as a Pcm16 WAV.
fn write_fixture_wav(path: &Path, bars: usize) {
    let fixture = opendj_engine::fixtures::odd_meter(4, 120.0, bars);
    let mut samples = Vec::new();
    for chunk in fixture.audio.decoded_chunks() {
        for frame in chunk {
            for channel in *frame {
                let s = (channel.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16;
                samples.extend_from_slice(&s.to_le_bytes());
            }
        }
    }
    let channels = 2u16;
    let rate = fixture.audio.sample_rate;
    let block = channels * 2;
    let data_len = samples.len() as u32;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&channels.to_le_bytes());
    bytes.extend_from_slice(&rate.to_le_bytes());
    bytes.extend_from_slice(&(rate * u32::from(block)).to_le_bytes());
    bytes.extend_from_slice(&block.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    bytes.extend_from_slice(&samples);
    fs::write(path, bytes).expect("write wav");
}

fn run_driver(root: &Path, library: &Path, args: &[&str]) -> Output {
    let home = root.join("home");
    fs::create_dir_all(&home).expect("create home");
    Command::new(env!("CARGO_BIN_EXE_autodj-terminal-driver"))
        .env("AUTODJ_LIBRARY_PATH", library)
        .env("OPENDJ_NO_AUDIO", "1")
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_CACHE_HOME", root.join("cache"))
        .env_remove("OPENDJ_CONFIG")
        .env_remove("OPENDJ_MUSIC")
        .args(args)
        .output()
        .expect("run terminal driver")
}

fn imported_track_ids(stdout: &str) -> Vec<usize> {
    stdout
        .lines()
        .filter_map(|line| line.strip_prefix("Imported track "))
        .map(|id| id.trim().parse().expect("printed track id is a number"))
        .collect()
}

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
