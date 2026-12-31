use std::io::{self, BufRead, BufReader, BufWriter};
use std::path::PathBuf;
use std::process::ExitCode;

use autodj_protocol::Message;
use opendj_engine as _;
use opendj_library::Library;

mod control;
mod crates;
mod features;
mod import;
mod library;
mod mix_plan;
mod playback;
mod transition;
mod worker;

use features::FeatureStore;

const SENDER_NAME: &str = "autodj-engine-sidecar";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{SENDER_NAME}: {error}");
            ExitCode::from(1)
        }
    }
}

fn run() -> Result<(), String> {
    let library_path = library_path()?;
    let library = Library::open(&library_path).map_err(|error| {
        format!(
            "failed to open Library at {}: {error}",
            library_path.display()
        )
    })?;
    let features = FeatureStore::open(&library_path)?;
    eprintln!("{SENDER_NAME}: Library at {}", library_path.display());

    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = BufReader::new(stdin);
    let mut writer = BufWriter::new(stdout);

    Message::handshake(SENDER_NAME, env!("CARGO_PKG_VERSION"))
        .write_to(&mut writer)
        .map_err(|error| format!("failed to write handshake: {error}"))?;

    let line = read_line(&mut reader)?
        .ok_or_else(|| "expected peer handshake, got end of input".to_string())?;
    let handshake = match parse_line(&line)? {
        Message::Handshake(handshake) => handshake,
        _ => {
            return Err(format!(
                "unexpected message before handshake: {}",
                offending(&line)
            ));
        }
    };
    handshake
        .check_compatible()
        .map_err(|error| format!("{error}: {}", offending(&line)))?;
    eprintln!(
        "{SENDER_NAME}: handshake with {} {} (protocol {})",
        handshake.sender.name, handshake.sender.version, handshake.protocol_version
    );

    let input = control::spawn_reader(reader)?;
    control::run(input, writer, library, features)
}

fn library_path() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os("AUTODJ_LIBRARY_PATH").filter(|value| !value.is_empty()) {
        return Ok(PathBuf::from(path));
    }
    let base = opendj_engine::paths::config_base().ok_or_else(|| {
        "cannot determine the user config folder; set AUTODJ_LIBRARY_PATH".to_string()
    })?;
    Ok(opendj_library::default_path(&base.join("autodj")))
}

fn read_line(reader: &mut impl BufRead) -> Result<Option<String>, String> {
    let mut line = String::new();
    let read = reader
        .read_line(&mut line)
        .map_err(|error| format!("failed to read stdin: {error}"))?;
    if read == 0 { Ok(None) } else { Ok(Some(line)) }
}

fn parse_line(line: &str) -> Result<Message, String> {
    Message::from_json_line(line)
        .map_err(|error| format!("malformed message: {error}: {}", offending(line)))
}

pub(crate) fn offending(line: &str) -> String {
    format!("offending line {:?}", line.trim_end_matches(['\r', '\n']))
}
