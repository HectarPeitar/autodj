use autodj_terminal_driver::{EngineClient, EngineError};

fn main() {
    if let Err(error) = run() {
        eprintln!("autodj-terminal-driver: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None | Some("handshake") => handshake().map_err(|error| error.to_string()),
        Some("import") => {
            let paths = &args[1..];
            if paths.is_empty() {
                return Err("usage: autodj-terminal-driver import <path>...".into());
            }
            import(paths).map_err(|error| error.to_string())
        }
        Some(command) => Err(format!("unknown command: {command}")),
    }
}

fn handshake() -> Result<(), EngineError> {
    let client = EngineClient::connect_sibling()?;
    let peer = client.peer();
    println!(
        "Engine handshake ok: {} {} (protocol {})",
        peer.sender.name, peer.sender.version, peer.protocol_version
    );
    client.close();
    Ok(())
}

fn import(paths: &[String]) -> Result<(), String> {
    let mut client = EngineClient::connect_sibling().map_err(|error| error.to_string())?;
    let imported = client.import(paths).map_err(|error| error.to_string())?;
    client.close();

    for track in &imported.tracks {
        println!("Imported track {}", track.track_id);
    }
    for error in &imported.errors {
        println!(
            "Error importing {}: {}: {}",
            error.path, error.code, error.message
        );
    }
    if imported.errors.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "{} path(s) failed to import",
            imported.errors.len()
        ))
    }
}
