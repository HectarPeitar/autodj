use autodj_terminal_driver::{EngineClient, EngineError};

fn main() {
    if let Err(error) = run() {
        eprintln!("autodj-terminal-driver: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    match std::env::args().nth(1).as_deref() {
        None | Some("handshake") => handshake().map_err(|error| error.to_string()),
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
