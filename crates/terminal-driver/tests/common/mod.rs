#![allow(dead_code)]

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub fn new(name: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("autodj-terminal-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

pub fn write_wav(path: &Path, seconds: f64) {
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

pub fn write_fixture_wav(path: &Path, bars: usize) {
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

pub fn driver_command(root: &Path, library: &Path, args: &[&str]) -> Command {
    let home = root.join("home");
    fs::create_dir_all(&home).expect("create home");
    let mut command = Command::new(env!("CARGO_BIN_EXE_autodj-terminal-driver"));
    command
        .env("AUTODJ_LIBRARY_PATH", library)
        .env("OPENDJ_NO_AUDIO", "1")
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .env("AUTODJ_LOG_DIR", root.join("logs"))
        .env_remove("OPENDJ_CONFIG")
        .env_remove("OPENDJ_MUSIC")
        .args(args);
    command
}

pub fn run_driver(root: &Path, library: &Path, args: &[&str]) -> Output {
    driver_command(root, library, args)
        .output()
        .expect("run terminal driver")
}

pub fn run_session(root: &Path, library: &Path, script: &str) -> Output {
    let mut child = driver_command(root, library, &["session"])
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

pub fn imported_track_ids(stdout: &str) -> Vec<usize> {
    stdout
        .lines()
        .filter_map(|line| line.strip_prefix("Imported track "))
        .map(|id| id.trim().parse().expect("printed track id is a number"))
        .collect()
}
