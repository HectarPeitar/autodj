use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "autodj-terminal-playback-{name}-{}",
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

fn write_wav(path: &Path, seconds: f64) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create wav parent");
    }
    let samples = vec![0i16; (44_100.0 * seconds) as usize];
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

fn driver_command(library: &Path, home: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_autodj-terminal-driver"));
    command
        .env("AUTODJ_LIBRARY_PATH", library)
        .env("OPENDJ_NO_AUDIO", "1")
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .env_remove("OPENDJ_CONFIG")
        .env_remove("OPENDJ_MUSIC")
        .args(args);
    command
}

fn printed_track_ids(stdout: &str) -> Vec<u64> {
    stdout
        .lines()
        .filter_map(|line| line.strip_prefix("Imported track "))
        .map(|id| id.trim().parse().expect("printed track id is a number"))
        .collect()
}

#[test]
fn terminal_driver_session_exercises_every_playback_control_and_events() {
    let temp = TempDir::new("session");
    let root = temp.path();
    let home = root.join("home");
    fs::create_dir_all(&home).expect("create home");
    let track_a = root.join("a.wav");
    let track_b = root.join("b.wav");
    write_wav(&track_a, 8.0);
    write_wav(&track_b, 8.0);
    let library = root.join("library.sqlite");

    let a_arg = track_a.to_string_lossy().into_owned();
    let b_arg = track_b.to_string_lossy().into_owned();
    let import = driver_command(&library, &home, &["import", &a_arg, &b_arg])
        .output()
        .expect("run terminal driver import");
    let import_stdout = String::from_utf8_lossy(&import.stdout);
    let import_stderr = String::from_utf8_lossy(&import.stderr);
    assert!(
        import.status.success(),
        "stdout: {import_stdout}\nstderr: {import_stderr}"
    );
    let ids = printed_track_ids(&import_stdout);
    assert_eq!(ids.len(), 2, "stdout: {import_stdout}");
    let (a, b) = (ids[0], ids[1]);

    let script = format!("play {a}\npreload {b}\nseek 1.0\npause\nresume\nnext\nwait 2600\nstop\n");
    let mut child = driver_command(&library, &home, &["session"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn terminal driver session");
    child
        .stdin
        .take()
        .expect("session stdin")
        .write_all(script.as_bytes())
        .expect("write session script");
    let output = child.wait_with_output().expect("wait session");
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
