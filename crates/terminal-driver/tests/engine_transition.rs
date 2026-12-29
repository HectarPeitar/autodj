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
            "autodj-terminal-transition-{name}-{}",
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
    fs::write(path, bytes).expect("write fixture wav");
}

fn write_wav(path: &Path, seconds: f64) {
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

fn import_two(root: &Path, seconds: f64) -> (usize, usize, PathBuf, PathBuf) {
    let home = root.join("home");
    fs::create_dir_all(&home).expect("create home");
    let track_a = root.join("a.wav");
    let track_b = root.join("b.wav");
    write_wav(&track_a, seconds);
    write_wav(&track_b, seconds);
    let library = root.join("library.sqlite");
    let a_arg = track_a.to_string_lossy().into_owned();
    let b_arg = track_b.to_string_lossy().into_owned();
    let import = driver_command(&library, &home, &["import", &a_arg, &b_arg])
        .output()
        .expect("run terminal driver import");
    let stdout = String::from_utf8_lossy(&import.stdout);
    let stderr = String::from_utf8_lossy(&import.stderr);
    assert!(
        import.status.success(),
        "stdout: {stdout}\nstderr: {stderr}"
    );
    let ids: Vec<usize> = stdout
        .lines()
        .filter_map(|line| line.strip_prefix("Imported track "))
        .map(|id| id.trim().parse().expect("track id"))
        .collect();
    assert_eq!(ids.len(), 2, "stdout: {stdout}");
    (ids[0], ids[1], library, home)
}

fn run_session(library: &Path, home: &Path, script: &str) -> std::process::Output {
    let mut child = driver_command(library, home, &["session"])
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
    child.wait_with_output().expect("wait session")
}

#[test]
fn terminal_driver_arms_plan_and_watches_default_fade_fallback() {
    let temp = TempDir::new("arm-plan");
    let root = temp.path();
    let (a, b, library, home) = import_two(root, 2.0);

    let script = format!("play {a}\narm_plan {a} {b}\nwait 2600\nstop\n");
    let output = run_session(&library, &home, &script);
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
    let home = root.join("home");
    fs::create_dir_all(&home).expect("create home");
    let track_a = root.join("a.wav");
    let track_b = root.join("b.wav");
    write_fixture_wav(&track_a, 24);
    write_fixture_wav(&track_b, 24);
    let library = root.join("library.sqlite");
    let a_arg = track_a.to_string_lossy().into_owned();
    let b_arg = track_b.to_string_lossy().into_owned();
    let import = driver_command(&library, &home, &["import", &a_arg, &b_arg])
        .output()
        .expect("run terminal driver import");
    assert!(
        import.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&import.stderr)
    );
    let ids: Vec<usize> = String::from_utf8_lossy(&import.stdout)
        .lines()
        .filter_map(|line| line.strip_prefix("Imported track "))
        .map(|id| id.trim().parse().expect("track id"))
        .collect();
    assert_eq!(ids.len(), 2);
    let (a, b) = (ids[0], ids[1]);

    let script = format!("analyse {a} {b}\nplay {a}\npreload {b}\nnext\nwait 50\nstop\n");
    let output = run_session(&library, &home, &script);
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
    let (a, b, library, home) = import_two(root, 1.2);

    let script = format!("play {a}\narm {b}\nwait 1600\nstop\n");
    let output = run_session(&library, &home, &script);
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
