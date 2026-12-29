use autodj_terminal_driver::{AnalysisEvent, EngineClient, EngineError};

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
        Some("analyse") => {
            let raw = &args[1..];
            if raw.is_empty() {
                return Err("usage: autodj-terminal-driver analyse <track_id>...".into());
            }
            let track_ids = raw
                .iter()
                .map(|id| {
                    id.parse::<usize>()
                        .map_err(|error| format!("invalid track id {id:?}: {error}"))
                })
                .collect::<Result<Vec<_>, _>>()?;
            analyse(&track_ids).map_err(|error| error.to_string())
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

fn analyse(track_ids: &[usize]) -> Result<(), String> {
    let mut client = EngineClient::connect_sibling().map_err(|error| error.to_string())?;
    let run = client
        .analyse(track_ids)
        .map_err(|error| error.to_string())?;
    client.close();

    let mut failures = 0;
    for event in &run.events {
        match event {
            AnalysisEvent::Progress(progress) => println!(
                "Analysis progress track {}: {:.0}%",
                progress.track_id,
                progress.progress * 100.0
            ),
            AnalysisEvent::Finished(features) => {
                let energy = features
                    .energy_rating
                    .map_or_else(|| "unknown".to_string(), |rating| format!("{rating}/10"));
                println!(
                    "Analysed track {}: BPM {:.2}, key {}, energy {}, duration {:.2} s",
                    features.track_id, features.bpm, features.key, energy, features.duration
                );
                println!(
                    "  sound {:.2}..{:.2} s, mix in {:.2} s",
                    features.sound_start, features.sound_end, features.mix_in
                );
                println!(
                    "  grid: {} markers, {} beats/bar",
                    features.beat_grid.markers.len(),
                    features.beat_grid.beats_per_bar
                );
                println!(
                    "  phrases: {}, markers: {}, mix points: {}",
                    features.phrases.len(),
                    features.markers.len(),
                    features.mix_points.len()
                );
            }
            AnalysisEvent::Failed(failure) => {
                failures += 1;
                println!(
                    "Analysis failed track {}: {}: {}",
                    failure.track_id, failure.code, failure.message
                );
            }
        }
    }
    if failures == 0 {
        Ok(())
    } else {
        Err(format!("{failures} track(s) failed analysis"))
    }
}
