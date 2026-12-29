use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "autodj-terminal-analysis-{name}-{}",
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

/// A 4-second 120 BPM kick pulse WAV, synthetic and generated on the fly.
fn write_pulse_wav(path: &Path) {
    let rate = 44_100u32;
    let frames = rate as usize * 4;
    let beat = rate as usize / 2;
    let mut samples = Vec::with_capacity(frames);
    for i in 0..frames {
        let t = (i % beat) as f32 / rate as f32;
        let kick = (std::f32::consts::TAU * 70.0 * t).sin() * (-t * 18.0).exp() * 0.8;
        let pad = (std::f32::consts::TAU * 220.0 * i as f32 / rate as f32).sin() * 0.08;
        let sample = ((kick + pad).clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16;
        samples.push(sample);
        samples.push(sample);
    }
    let data_len = (samples.len() * 2) as u32;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&rate.to_le_bytes());
    bytes.extend_from_slice(&(rate * 4).to_le_bytes());
    bytes.extend_from_slice(&4u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    for sample in samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    fs::write(path, bytes).expect("write wav");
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

fn imported_track_id(stdout: &str) -> usize {
    stdout
        .lines()
        .find_map(|line| line.strip_prefix("Imported track "))
        .expect("printed track id")
        .trim()
        .parse()
        .expect("numeric track id")
}

#[test]
fn terminal_driver_analyses_track_and_prints_progress_and_features() {
    let temp = TempDir::new("analyse");
    let root = temp.path();
    let wav = root.join("pulse.wav");
    write_pulse_wav(&wav);
    let library = root.join("library.sqlite");

    let wav_arg = wav.to_string_lossy().into_owned();
    let imported = run_driver(&library, &["import", &wav_arg]);
    assert!(
        imported.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&imported.stderr)
    );
    let track_id = imported_track_id(&String::from_utf8_lossy(&imported.stdout));
    let id_arg = track_id.to_string();

    let analysed = run_driver(&library, &["analyse", &id_arg]);
    let stdout = String::from_utf8_lossy(&analysed.stdout);
    let stderr = String::from_utf8_lossy(&analysed.stderr);
    assert!(
        analysed.status.success(),
        "stdout: {stdout}\nstderr: {stderr}"
    );
    assert!(
        stdout.contains(&format!("Analysis progress track {track_id}:")),
        "stdout: {stdout}"
    );
    assert!(
        stdout.contains(&format!("Analysed track {track_id}: BPM ")),
        "stdout: {stdout}"
    );
    assert!(stdout.contains("key "), "stdout: {stdout}");
    assert!(stdout.contains("energy "), "stdout: {stdout}");
    assert!(stdout.contains("duration "), "stdout: {stdout}");
    assert!(stdout.contains("sound "), "stdout: {stdout}");
    assert!(stdout.contains("grid: "), "stdout: {stdout}");
    assert!(stdout.contains("phrases: "), "stdout: {stdout}");
    assert!(stdout.contains("markers: "), "stdout: {stdout}");
    assert!(stdout.contains("mix points: "), "stdout: {stdout}");
}

#[test]
fn terminal_driver_analyse_unknown_track_reports_engine_error() {
    let temp = TempDir::new("unknown");
    let root = temp.path();
    let library = root.join("library.sqlite");
    let output = run_driver(&library, &["analyse", "999999999"]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("track_not_found"), "stderr: {stderr}");
}
