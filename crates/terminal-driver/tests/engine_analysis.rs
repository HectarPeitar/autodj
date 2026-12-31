use std::fs;
use std::path::Path;

mod common;
use common::*;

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

#[test]
fn terminal_driver_analyses_track_and_prints_progress_and_features() {
    let temp = TempDir::new("analyse");
    let root = temp.path();
    let wav = root.join("pulse.wav");
    write_pulse_wav(&wav);
    let library = root.join("library.sqlite");

    let wav_arg = wav.to_string_lossy().into_owned();
    let imported = run_driver(root, &library, &["import", &wav_arg]);
    assert!(
        imported.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&imported.stderr)
    );
    let imported_stdout = String::from_utf8_lossy(&imported.stdout);
    let track_id = imported_track_ids(&imported_stdout)[0];
    let id_arg = track_id.to_string();

    let analysed = run_driver(root, &library, &["analyse", &id_arg]);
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
    let output = run_driver(root, &library, &["analyse", "999999999"]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("track_not_found"), "stderr: {stderr}");
}

#[test]
fn terminal_driver_lists_library_and_reanalyses_a_track() {
    let temp = TempDir::new("library-list");
    let root = temp.path();
    let wav = root.join("listed.wav");
    write_pulse_wav(&wav);
    let library = root.join("library.sqlite");

    let wav_arg = wav.to_string_lossy().into_owned();
    let imported = run_driver(root, &library, &["import", &wav_arg]);
    assert!(
        imported.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&imported.stderr)
    );
    let track_id = imported_track_ids(&String::from_utf8_lossy(&imported.stdout))[0];
    let id_arg = track_id.to_string();

    let listed = run_driver(root, &library, &["library_list"]);
    let stdout = String::from_utf8_lossy(&listed.stdout);
    assert!(listed.status.success(), "stdout: {stdout}");
    assert!(
        stdout.contains(&format!("Library track {track_id}: listed")),
        "stdout: {stdout}"
    );
    assert!(stdout.contains("[unanalysed]"), "stdout: {stdout}");

    let analysed = run_driver(root, &library, &["analyse", &id_arg]);
    assert!(
        analysed.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&analysed.stderr)
    );
    let reanalysed = run_driver(root, &library, &["reanalyse", &id_arg]);
    let stdout = String::from_utf8_lossy(&reanalysed.stdout);
    assert!(
        reanalysed.status.success(),
        "stdout: {stdout}\nstderr: {}",
        String::from_utf8_lossy(&reanalysed.stderr)
    );
    assert!(
        stdout.contains(&format!("Analysis progress track {track_id}:")),
        "reanalyse should report progress: {stdout}"
    );
    assert!(
        stdout.contains(&format!("Analysed track {track_id}:")),
        "stdout: {stdout}"
    );

    let listed = run_driver(root, &library, &["library_list"]);
    let stdout = String::from_utf8_lossy(&listed.stdout);
    assert!(stdout.contains("[analysed]"), "stdout: {stdout}");
}
