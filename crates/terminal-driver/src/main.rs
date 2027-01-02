use std::io::{self, BufRead};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use autodj_protocol::{
    ADD_TO_CRATE_METHOD, ADD_TO_QUEUE_METHOD, AddToQueueRequest, AnalysisStatus, ArmMode,
    ArmResponse, CREATE_CRATE_METHOD, Crate, CrateTracksRequest, CreateCrateRequest,
    DELETE_CRATE_METHOD, DeleteCrateRequest, Event, IMPORT_LIBRARY_METHOD, ImportLibraryRequest,
    MOVE_QUEUE_ENTRY_METHOD, MixPlanFallbackReason, MixPlanResponse, MixPlanStart,
    MoveQueueEntryRequest, NEXT_METHOD, ORDER_QUEUE_METHOD, OrderMode, PAUSE_METHOD,
    PhraseFeatures, QUEUE_CRATE_METHOD, QueueCrateRequest, QueueEndBehavior,
    REANALYSE_TRACKS_METHOD, REMOVE_FROM_CRATE_METHOD, REMOVE_QUEUE_ENTRY_METHOD,
    RENAME_CRATE_METHOD, RESUME_METHOD, ReanalyseTracksRequest, RemoveQueueEntryRequest,
    RenameCrateRequest, SESSION_SNAPSHOT_EVENT, SET_ORDER_MODE_METHOD, SET_PLANNED_LENGTH_METHOD,
    SET_QUEUE_END_BEHAVIOR_METHOD, START_METHOD, STOP_METHOD, SessionSnapshot, SetOrderModeRequest,
    SetPlannedLengthRequest, SetQueueEndBehaviorRequest, TransportState,
};
use autodj_terminal_driver::{AnalysisEvent, BrainClient, ClientError, EngineClient, EngineError};
use serde_json::{Value, json};

#[derive(Debug, Clone, PartialEq)]
enum Command {
    Import(Vec<String>),
    LibraryList,
    CrateCreate(String, Vec<usize>),
    CrateRename(usize, String),
    CrateDelete(usize),
    CrateAdd(usize, Vec<usize>),
    CrateRemove(usize, Vec<usize>),
    Analyse(Vec<usize>),
    Reanalyse(Vec<usize>),
    MixPlan(usize, usize),
    Arm(usize),
    ArmPlan(usize, usize),
    Play(usize),
    Preload(usize),
    Pause,
    Resume,
    Seek(f64),
    Next,
    Stop,
    Quit,
    Wait(u64),
}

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
        Some("brain-handshake") => brain_handshake().map_err(|error| error.to_string()),
        Some("session") => session().map_err(|error| error.to_string()),
        Some("brain") => brain_session().map_err(|error| error.to_string()),
        Some(_) => {
            let command = parse_args(&args)?;
            one_shot(command)
        }
    }
}

fn parse_args(args: &[String]) -> Result<Command, String> {
    let Some(name) = args.first() else {
        return Err("usage: autodj-terminal-driver <command>".into());
    };
    let usage = |suffix: &str| format!("usage: autodj-terminal-driver {suffix}");
    match name.as_str() {
        "import" => {
            if args.len() < 2 {
                return Err(usage("import <path>..."));
            }
            Ok(Command::Import(args[1..].to_vec()))
        }
        "library_list" => {
            if args.len() != 1 {
                return Err(usage("library_list"));
            }
            Ok(Command::LibraryList)
        }
        "crate_create" => {
            if args.len() < 2 {
                return Err(usage("crate_create <name> [track-id...]"));
            }
            let track_ids = parse_ids("track id", &args[2..])?;
            Ok(Command::CrateCreate(args[1].clone(), track_ids))
        }
        "crate_rename" => {
            if args.len() != 3 {
                return Err(usage("crate_rename <crate-id> <name>"));
            }
            let crate_id = parse_id("crate id", &args[1])?;
            Ok(Command::CrateRename(crate_id, args[2].clone()))
        }
        "crate_delete" => {
            if args.len() != 2 {
                return Err(usage("crate_delete <crate-id>"));
            }
            Ok(Command::CrateDelete(parse_id("crate id", &args[1])?))
        }
        "crate_add" | "crate_remove" => {
            if args.len() < 3 {
                return Err(usage(if name == "crate_add" {
                    "crate_add <crate-id> <track-id>..."
                } else {
                    "crate_remove <crate-id> <track-id>..."
                }));
            }
            let crate_id = parse_id("crate id", &args[1])?;
            let track_ids = parse_ids("track id", &args[2..])?;
            Ok(if name == "crate_add" {
                Command::CrateAdd(crate_id, track_ids)
            } else {
                Command::CrateRemove(crate_id, track_ids)
            })
        }
        "analyse" | "reanalyse" => {
            if args.len() < 2 {
                return Err(usage(if name == "analyse" {
                    "analyse <track-id>..."
                } else {
                    "reanalyse <track-id>..."
                }));
            }
            let track_ids = args[1..]
                .iter()
                .map(|id| {
                    id.parse::<usize>()
                        .map_err(|error| format!("invalid track id {id:?}: {error}"))
                })
                .collect::<Result<Vec<_>, _>>()?;
            Ok(if name == "analyse" {
                Command::Analyse(track_ids)
            } else {
                Command::Reanalyse(track_ids)
            })
        }
        "mix_plan" => {
            if args.len() != 3 {
                return Err(usage("mix_plan <from-track-id> <to-track-id>"));
            }
            let from = args[1]
                .parse::<usize>()
                .map_err(|error| format!("invalid from track id {:?}: {error}", args[1]))?;
            let to = args[2]
                .parse::<usize>()
                .map_err(|error| format!("invalid to track id {:?}: {error}", args[2]))?;
            Ok(Command::MixPlan(from, to))
        }
        "arm" => {
            let id = parse_track_id(args).ok_or_else(|| usage("arm <track-id>"))?;
            Ok(Command::Arm(id))
        }
        "arm_plan" => {
            if args.len() != 3 {
                return Err(usage("arm_plan <from-track-id> <to-track-id>"));
            }
            let from = args[1]
                .parse::<usize>()
                .map_err(|error| format!("invalid from track id {:?}: {error}", args[1]))?;
            let to = args[2]
                .parse::<usize>()
                .map_err(|error| format!("invalid to track id {:?}: {error}", args[2]))?;
            Ok(Command::ArmPlan(from, to))
        }
        "play" => {
            let id = parse_track_id(args).ok_or_else(|| usage("play <track-id>"))?;
            Ok(Command::Play(id))
        }
        "preload" => {
            let id = parse_track_id(args).ok_or_else(|| usage("preload <track-id>"))?;
            Ok(Command::Preload(id))
        }
        "pause" => {
            if args.len() != 1 {
                return Err(usage("pause"));
            }
            Ok(Command::Pause)
        }
        "resume" => {
            if args.len() != 1 {
                return Err(usage("resume"));
            }
            Ok(Command::Resume)
        }
        "seek" => {
            if args.len() != 2 {
                return Err(usage("seek <seconds>"));
            }
            let position: f64 = args[1]
                .parse()
                .map_err(|_| format!("invalid seconds: {}", args[1]))?;
            Ok(Command::Seek(position))
        }
        "next" => {
            if args.len() != 1 {
                return Err(usage("next"));
            }
            Ok(Command::Next)
        }
        "stop" => {
            if args.len() != 1 {
                return Err(usage("stop"));
            }
            Ok(Command::Stop)
        }
        "quit" | "exit" => {
            if args.len() != 1 {
                return Err(usage("quit"));
            }
            Ok(Command::Quit)
        }
        "wait" => {
            if args.len() != 2 {
                return Err(usage("wait <milliseconds>"));
            }
            let millis: u64 = args[1]
                .parse()
                .map_err(|_| format!("invalid milliseconds: {}", args[1]))?;
            Ok(Command::Wait(millis))
        }
        other => Err(format!("unknown command: {other}")),
    }
}

fn parse_track_id(args: &[String]) -> Option<usize> {
    if args.len() != 2 {
        return None;
    }
    args[1].parse().ok()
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

fn one_shot(command: Command) -> Result<(), String> {
    let mut client = EngineClient::connect_sibling().map_err(|error| error.to_string())?;
    let result = execute_command(&mut client, &command);
    while let Ok(Some(event)) = client.next_event(Duration::ZERO) {
        print_event(&event);
    }
    client.close();
    result.map(|_| ())
}

fn session() -> Result<(), EngineError> {
    let mut client = EngineClient::connect_sibling()?;
    let peer = client.peer().clone();
    println!(
        "Engine session: {} {} (protocol {})",
        peer.sender.name, peer.sender.version, peer.protocol_version
    );
    let command_rx = spawn_input_thread()?;

    let mut exit = false;
    while !exit {
        while let Some(event) = client.next_event(Duration::ZERO)? {
            print_event(&event);
        }
        match command_rx.recv_timeout(Duration::from_millis(20)) {
            Ok(line) => {
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                let tokens: Vec<String> = line.split_whitespace().map(str::to_owned).collect();
                match parse_args(&tokens) {
                    Ok(Command::Wait(millis)) => {
                        wait_with_events(&mut client, Duration::from_millis(millis))?;
                    }
                    Ok(command) => match execute_command(&mut client, &command) {
                        Ok(should_exit) => {
                            while let Ok(Some(event)) = client.next_event(Duration::ZERO) {
                                print_event(&event);
                            }
                            if should_exit {
                                exit = true;
                            }
                        }
                        Err(message) => eprintln!("session: {message}"),
                    },
                    Err(message) => eprintln!("session: {message}"),
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => exit = true,
        }
    }
    client.close();
    Ok(())
}

fn wait_with_events(client: &mut EngineClient, duration: Duration) -> Result<(), EngineError> {
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        let left = deadline
            .saturating_duration_since(Instant::now())
            .min(Duration::from_millis(50));
        if let Some(event) = client.next_event(left)? {
            print_event(&event);
        }
    }
    Ok(())
}

fn execute_command(client: &mut EngineClient, command: &Command) -> Result<bool, String> {
    match command {
        Command::Import(paths) => {
            let imported = client.import(paths).map_err(|error| error.to_string())?;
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
                Ok(false)
            } else {
                Err(format!(
                    "{} path(s) failed to import",
                    imported.errors.len()
                ))
            }
        }
        Command::LibraryList => {
            let listed = client.library_list().map_err(|error| error.to_string())?;
            for track in &listed.tracks {
                let status = match &track.analysis_status {
                    AnalysisStatus::Unanalysed => "unanalysed".to_string(),
                    AnalysisStatus::Analysing { progress } => {
                        format!("analysing {:.0}%", progress * 100.0)
                    }
                    AnalysisStatus::Analysed => "analysed".to_string(),
                    AnalysisStatus::Failed { message } => format!("failed: {message}"),
                };
                let artist = track.artist.as_deref().unwrap_or("unknown artist");
                println!(
                    "Library track {}: {} — {} [{}] (BPM {:.2}, key {}, energy {})",
                    track.track_id,
                    track.title,
                    artist,
                    status,
                    track.bpm,
                    track.key,
                    track
                        .energy_rating
                        .map_or_else(|| "unknown".to_string(), |rating| format!("{rating}/10"))
                );
            }
            for record in &listed.crates {
                print_crate("Library", record);
            }
            Ok(false)
        }
        Command::CrateCreate(name, track_ids) => {
            let record = client
                .create_crate(name, track_ids)
                .map_err(|error| error.to_string())?;
            print_crate("Created", &record);
            Ok(false)
        }
        Command::CrateRename(crate_id, name) => {
            let record = client
                .rename_crate(*crate_id, name)
                .map_err(|error| error.to_string())?;
            print_crate("Renamed", &record);
            Ok(false)
        }
        Command::CrateDelete(crate_id) => {
            client
                .delete_crate(*crate_id)
                .map_err(|error| error.to_string())?;
            println!("Deleted crate {crate_id}");
            Ok(false)
        }
        Command::CrateAdd(crate_id, track_ids) => {
            let record = client
                .add_to_crate(*crate_id, track_ids)
                .map_err(|error| error.to_string())?;
            print_crate("Updated", &record);
            Ok(false)
        }
        Command::CrateRemove(crate_id, track_ids) => {
            let record = client
                .remove_from_crate(*crate_id, track_ids)
                .map_err(|error| error.to_string())?;
            print_crate("Updated", &record);
            Ok(false)
        }
        Command::Analyse(track_ids) | Command::Reanalyse(track_ids) => {
            let run = if matches!(command, Command::Reanalyse(_)) {
                client.reanalyse(track_ids)
            } else {
                client.analyse(track_ids)
            }
            .map_err(|error| error.to_string())?;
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
                            features.track_id,
                            features.bpm,
                            features.key,
                            energy,
                            features.duration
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
                Ok(false)
            } else {
                Err(format!("{failures} track(s) failed analysis"))
            }
        }
        Command::MixPlan(from, to) => {
            let response = client
                .mix_plan(*from, *to)
                .map_err(|error| error.to_string())?;
            print_mix_plan(response);
            Ok(false)
        }
        Command::Arm(track_id) => {
            let response = client
                .arm(*track_id, None)
                .map_err(|error| error.to_string())?;
            print_arm_response(&response);
            Ok(false)
        }
        Command::ArmPlan(from, to) => {
            let response = client
                .mix_plan(*from, *to)
                .map_err(|error| error.to_string())?;
            let plan = match &response {
                MixPlanResponse::Planned { plan, .. } => Some(plan.clone()),
                MixPlanResponse::Fallback { .. } => None,
            };
            print_mix_plan(response);
            let armed = client.arm(*to, plan).map_err(|error| error.to_string())?;
            print_arm_response(&armed);
            Ok(false)
        }
        Command::Play(track_id) => {
            let response = client.play(*track_id).map_err(|error| error.to_string())?;
            println!(
                "Playing track {} on deck {}",
                response.track_id,
                response.deck + 1
            );
            Ok(false)
        }
        Command::Preload(track_id) => {
            let response = client
                .preload(*track_id)
                .map_err(|error| error.to_string())?;
            println!(
                "Preloaded track {} on deck {}",
                response.track_id,
                response.deck + 1
            );
            Ok(false)
        }
        Command::Pause => {
            let state = client.pause().map_err(|error| error.to_string())?;
            print_state("Paused", &state);
            Ok(false)
        }
        Command::Resume => {
            let state = client.resume().map_err(|error| error.to_string())?;
            print_state("Resumed", &state);
            Ok(false)
        }
        Command::Seek(position) => {
            let response = client.seek(*position).map_err(|error| error.to_string())?;
            println!(
                "Seeked track {} to {:.3} s on deck {}",
                response.track_id,
                response.position,
                response.deck + 1
            );
            Ok(false)
        }
        Command::Next => {
            let response = client.next_track().map_err(|error| error.to_string())?;
            print_transition_response("Next transition started:", &response);
            Ok(false)
        }
        Command::Stop => {
            let state = client.stop().map_err(|error| error.to_string())?;
            print_state("Stopped", &state);
            Ok(true)
        }
        Command::Quit => Ok(true),
        Command::Wait(_) => Ok(false),
    }
}

fn print_crate(label: &str, record: &Crate) {
    println!(
        "{label} crate {}: {} ({} track{}: {})",
        record.crate_id,
        record.name,
        record.track_ids.len(),
        if record.track_ids.len() == 1 { "" } else { "s" },
        record
            .track_ids
            .iter()
            .map(usize::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    );
}

fn print_mix_plan(response: MixPlanResponse) {
    match response {
        MixPlanResponse::Planned {
            from_track_id,
            to_track_id,
            plan,
        } => {
            println!(
                "Mix plan {from_track_id} -> {to_track_id}: start {:.2} s, end {:.2} s ({}), in point {:.2} s, swap {}",
                plan.start,
                plan.end,
                mix_plan_start_name(plan.from),
                plan.in_point,
                plan.swap
                    .map_or_else(|| "none".to_string(), |s| format!("{s:.2} s")),
            );
            print_plan_phrase("outgoing", plan.from_phrase.as_ref());
            print_plan_phrase("incoming", plan.to_phrase.as_ref());
        }
        MixPlanResponse::Fallback {
            from_track_id,
            to_track_id,
            reason,
            message,
        } => {
            println!(
                "No mix plan {from_track_id} -> {to_track_id}: {} ({message})",
                mix_plan_fallback_name(reason)
            );
        }
    }
}

fn print_arm_response(response: &ArmResponse) {
    print_transition_response("Armed", response);
}

fn print_transition_response(label: &str, response: &ArmResponse) {
    let mode = match response.mode {
        ArmMode::PhrasePlan => "phrase plan",
        ArmMode::DefaultFade => "default fade",
    };
    println!(
        "{label} track {} on deck {}: {} {:.3}..{:.3} s",
        response.track_id,
        response.deck + 1,
        mode,
        response.mix_point,
        response.mix_end
    );
    if let Some(plan) = &response.plan {
        print_plan_phrase("outgoing", plan.from_phrase.as_ref());
        print_plan_phrase("incoming", plan.to_phrase.as_ref());
    }
    if let Some(warning) = &response.warning {
        println!("Warning: {warning}");
    }
}

fn print_plan_phrase(label: &str, phrase: Option<&PhraseFeatures>) {
    match phrase {
        Some(phrase) => println!(
            "  {label} phrase {} {:.2}..{:.2} s (energy {})",
            phrase.kind, phrase.start, phrase.end, phrase.energy
        ),
        None => println!("  {label} phrase: none"),
    }
}

fn mix_plan_start_name(start: MixPlanStart) -> &'static str {
    match start {
        MixPlanStart::Outro => "outro",
        MixPlanStart::Phrase => "phrase",
        MixPlanStart::Imported => "imported",
        MixPlanStart::Paired => "paired",
        MixPlanStart::Bars => "bars",
        MixPlanStart::Seconds => "seconds",
    }
}

fn mix_plan_fallback_name(reason: MixPlanFallbackReason) -> &'static str {
    match reason {
        MixPlanFallbackReason::MissingFeatures => "missing_features",
        MixPlanFallbackReason::NoUsablePlan => "no_usable_plan",
    }
}

fn print_state(label: &str, state: &autodj_protocol::PlaybackStateEvent) {
    println!(
        "{label}: state={} track_id={:?} position={:.3} duration={:.3} preloaded_track_id={:?}",
        state_name(state.state),
        state.track_id,
        state.position,
        state.duration,
        state.preloaded_track_id
    );
}

fn state_name(state: TransportState) -> &'static str {
    match state {
        TransportState::Stopped => "stopped",
        TransportState::Playing => "playing",
        TransportState::Paused => "paused",
    }
}

fn print_event(event: &Event) {
    let data = serde_json::to_string(&event.data).unwrap_or_else(|_| event.data.to_string());
    println!("Event {} {}", event.event, data);
}

fn spawn_input_thread() -> Result<mpsc::Receiver<String>, ClientError> {
    let (command_tx, command_rx) = mpsc::channel::<String>();
    thread::Builder::new()
        .name("input".into())
        .spawn(move || {
            let stdin = io::stdin();
            for line in stdin.lock().lines() {
                match line {
                    Ok(line) => {
                        if command_tx.send(line).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        })
        .map_err(|source| ClientError::Io {
            context: "failed to start input thread".into(),
            source,
        })?;
    Ok(command_rx)
}

#[derive(Debug)]
enum BrainCommand {
    Intent { method: String, params: Value },
    Wait(u64),
}

fn brain_handshake() -> Result<(), ClientError> {
    let client = BrainClient::connect_sibling()?;
    let peer = client.peer();
    println!(
        "Brain handshake ok: {} {} (protocol {})",
        peer.sender.name, peer.sender.version, peer.protocol_version
    );
    client.close();
    Ok(())
}

fn brain_session() -> Result<(), ClientError> {
    let mut client = BrainClient::connect_sibling()?;
    let peer = client.peer().clone();
    println!(
        "Brain session: {} {} (protocol {})",
        peer.sender.name, peer.sender.version, peer.protocol_version
    );
    match client.next_event(Duration::from_secs(10))? {
        Some(event) => {
            if event.event != SESSION_SNAPSHOT_EVENT {
                return Err(ClientError::Protocol(format!(
                    "expected the initial Session snapshot, got event {:?}",
                    event.event
                )));
            }
            let snapshot: SessionSnapshot =
                serde_json::from_value(event.data.clone()).map_err(|error| {
                    ClientError::Protocol(format!("invalid initial snapshot: {error}"))
                })?;
            print_event(&event);
            if let Some(directory) = &snapshot.log_directory {
                println!("Log directory: {directory}");
            }
        }
        None => {
            return Err(ClientError::Protocol(
                "timed out waiting for the initial Session snapshot".into(),
            ));
        }
    }
    let command_rx = spawn_input_thread()?;
    let mut exit = false;
    while !exit {
        while let Some(event) = client.next_event(Duration::ZERO)? {
            print_event(&event);
        }
        match command_rx.recv_timeout(Duration::from_millis(20)) {
            Ok(line) => {
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                let tokens: Vec<String> = line.split_whitespace().map(str::to_owned).collect();
                match parse_brain_args(&tokens) {
                    Ok(BrainCommand::Wait(millis)) => {
                        wait_brain_with_events(&mut client, Duration::from_millis(millis))?;
                    }
                    Ok(BrainCommand::Intent { method, params }) => {
                        let is_stop = method == STOP_METHOD;
                        let succeeded = execute_brain_intent(&mut client, &method, params)?;
                        if is_stop && succeeded {
                            exit = true;
                        }
                    }
                    Err(message) => eprintln!("session: {message}"),
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                let _ = execute_brain_intent(&mut client, STOP_METHOD, json!({}))?;
                exit = true;
            }
        }
    }
    client.close();
    Ok(())
}

fn wait_brain_with_events(client: &mut BrainClient, duration: Duration) -> Result<(), ClientError> {
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        let left = deadline
            .saturating_duration_since(Instant::now())
            .min(Duration::from_millis(50));
        if let Some(event) = client.next_event(left)? {
            print_event(&event);
        }
    }
    Ok(())
}

fn execute_brain_intent(
    client: &mut BrainClient,
    method: &str,
    params: Value,
) -> Result<bool, ClientError> {
    let result = client.request(method, params);
    match result {
        Ok(payload) => {
            drain_brain_events(client)?;
            let text = serde_json::to_string(&payload).unwrap_or_else(|_| payload.to_string());
            println!("Response {method} ok {text}");
            Ok(true)
        }
        Err(ClientError::Remote { code, message }) => {
            drain_brain_events(client)?;
            println!("Response {method} error {code}: {message}");
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

fn drain_brain_events(client: &mut BrainClient) -> Result<(), ClientError> {
    while let Some(event) = client.next_event(Duration::ZERO)? {
        print_event(&event);
    }
    Ok(())
}

fn parse_brain_args(args: &[String]) -> Result<BrainCommand, String> {
    let Some(name) = args.first() else {
        return Err("usage: autodj-terminal-driver brain".into());
    };
    let usage = |suffix: &str| format!("usage: autodj-terminal-driver brain: {suffix}");
    let no_params = |method: &str| BrainCommand::Intent {
        method: method.to_string(),
        params: json!({}),
    };
    let to_params = |method: &str, value: Value| BrainCommand::Intent {
        method: method.to_string(),
        params: value,
    };
    match name.as_str() {
        "stop" if args.len() == 1 => Ok(no_params(STOP_METHOD)),
        "start" if args.len() == 1 => Ok(no_params(START_METHOD)),
        "pause" if args.len() == 1 => Ok(no_params(PAUSE_METHOD)),
        "resume" if args.len() == 1 => Ok(no_params(RESUME_METHOD)),
        "next" if args.len() == 1 => Ok(no_params(NEXT_METHOD)),
        "import_library" if args.len() >= 2 => {
            let paths = args[1..].to_vec();
            let params = serde_json::to_value(ImportLibraryRequest { paths })
                .map_err(|error| format!("invalid import_library params: {error}"))?;
            Ok(to_params(IMPORT_LIBRARY_METHOD, params))
        }
        "reanalyse_tracks" if args.len() >= 2 => {
            let track_ids = args[1..]
                .iter()
                .map(|id| parse_id("track id", id))
                .collect::<Result<Vec<_>, _>>()?;
            let params = serde_json::to_value(ReanalyseTracksRequest { track_ids })
                .map_err(|error| format!("invalid reanalyse_tracks params: {error}"))?;
            Ok(to_params(REANALYSE_TRACKS_METHOD, params))
        }
        "create_crate" if args.len() >= 2 => {
            let name = args[1].clone();
            let track_ids = parse_ids("track id", &args[2..])?;
            let params = serde_json::to_value(CreateCrateRequest { name, track_ids })
                .map_err(|error| format!("invalid create_crate params: {error}"))?;
            Ok(to_params(CREATE_CRATE_METHOD, params))
        }
        "rename_crate" if args.len() == 3 => {
            let crate_id = parse_id("crate id", &args[1])?;
            let name = args[2].clone();
            let params = serde_json::to_value(RenameCrateRequest { crate_id, name })
                .map_err(|error| format!("invalid rename_crate params: {error}"))?;
            Ok(to_params(RENAME_CRATE_METHOD, params))
        }
        "delete_crate" if args.len() == 2 => {
            let crate_id = parse_id("crate id", &args[1])?;
            let params = serde_json::to_value(DeleteCrateRequest { crate_id })
                .map_err(|error| format!("invalid delete_crate params: {error}"))?;
            Ok(to_params(DELETE_CRATE_METHOD, params))
        }
        "add_to_crate" | "remove_from_crate" if args.len() >= 3 => {
            let crate_id = parse_id("crate id", &args[1])?;
            let track_ids = parse_ids("track id", &args[2..])?;
            let method = if name == "add_to_crate" {
                ADD_TO_CRATE_METHOD
            } else {
                REMOVE_FROM_CRATE_METHOD
            };
            let params = serde_json::to_value(CrateTracksRequest {
                crate_id,
                track_ids,
            })
            .map_err(|error| format!("invalid {name} params: {error}"))?;
            Ok(to_params(method, params))
        }
        "add_to_queue" if args.len() == 2 => {
            let track_id = parse_id("track id", &args[1])?;
            let params = serde_json::to_value(AddToQueueRequest { track_id })
                .map_err(|error| format!("invalid add_to_queue params: {error}"))?;
            Ok(to_params(ADD_TO_QUEUE_METHOD, params))
        }
        "queue_crate" if args.len() == 2 => {
            let crate_id = parse_id("crate id", &args[1])?;
            let params = serde_json::to_value(QueueCrateRequest { crate_id })
                .map_err(|error| format!("invalid queue_crate params: {error}"))?;
            Ok(to_params(QUEUE_CRATE_METHOD, params))
        }
        "order_queue" if args.len() == 1 => Ok(no_params(ORDER_QUEUE_METHOD)),
        "move_queue_entry" if args.len() == 3 => {
            let from_position = parse_id("from position", &args[1])?;
            let to_position = parse_id("to position", &args[2])?;
            let params = serde_json::to_value(MoveQueueEntryRequest {
                from_position,
                to_position,
            })
            .map_err(|error| format!("invalid move_queue_entry params: {error}"))?;
            Ok(to_params(MOVE_QUEUE_ENTRY_METHOD, params))
        }
        "remove_queue_entry" if args.len() == 2 => {
            let position = parse_id("queue position", &args[1])?;
            let params = serde_json::to_value(RemoveQueueEntryRequest { position })
                .map_err(|error| format!("invalid remove_queue_entry params: {error}"))?;
            Ok(to_params(REMOVE_QUEUE_ENTRY_METHOD, params))
        }
        "set_order_mode" if args.len() == 2 => {
            let order_mode: OrderMode = serde_json::from_value(json!(args[1]))
                .map_err(|error| format!("invalid order mode {:?}: {error}", args[1]))?;
            let params = serde_json::to_value(SetOrderModeRequest { order_mode })
                .map_err(|error| format!("invalid set_order_mode params: {error}"))?;
            Ok(to_params(SET_ORDER_MODE_METHOD, params))
        }
        "set_planned_length" if args.len() == 2 => {
            let planned_length_seconds = if args[1] == "none" || args[1] == "null" {
                None
            } else {
                Some(
                    args[1]
                        .parse::<f64>()
                        .map_err(|_| format!("invalid seconds: {}", args[1]))?,
                )
            };
            let params = serde_json::to_value(SetPlannedLengthRequest {
                planned_length_seconds,
            })
            .map_err(|error| format!("invalid set_planned_length params: {error}"))?;
            Ok(to_params(SET_PLANNED_LENGTH_METHOD, params))
        }
        "set_queue_end_behavior" if args.len() == 2 => {
            let queue_end_behavior: QueueEndBehavior = serde_json::from_value(json!(args[1]))
                .map_err(|error| format!("invalid queue end behaviour {:?}: {error}", args[1]))?;
            let params = serde_json::to_value(SetQueueEndBehaviorRequest { queue_end_behavior })
                .map_err(|error| format!("invalid set_queue_end_behavior params: {error}"))?;
            Ok(to_params(SET_QUEUE_END_BEHAVIOR_METHOD, params))
        }
        "wait" if args.len() == 2 => {
            let millis: u64 = args[1]
                .parse()
                .map_err(|_| format!("invalid milliseconds: {}", args[1]))?;
            Ok(BrainCommand::Wait(millis))
        }
        "stop" | "start" | "pause" | "resume" | "next" => {
            Err(usage("<command> takes no arguments"))
        }
        "import_library" => Err(usage("import_library <path>...")),
        "reanalyse_tracks" => Err(usage("reanalyse_tracks <track-id>...")),
        "create_crate" => Err(usage("create_crate <name> [track-id...]")),
        "rename_crate" => Err(usage("rename_crate <crate-id> <name>")),
        "delete_crate" => Err(usage("delete_crate <crate-id>")),
        "add_to_crate" => Err(usage("add_to_crate <crate-id> <track-id>...")),
        "remove_from_crate" => Err(usage("remove_from_crate <crate-id> <track-id>...")),
        "add_to_queue" => Err(usage("add_to_queue <track-id>")),
        "queue_crate" => Err(usage("queue_crate <crate-id>")),
        "order_queue" => Err(usage("order_queue")),
        "move_queue_entry" => Err(usage("move_queue_entry <from-position> <to-position>")),
        "remove_queue_entry" => Err(usage("remove_queue_entry <position>")),
        "set_order_mode" => Err(usage("set_order_mode <mode>")),
        "set_planned_length" => Err(usage("set_planned_length <seconds|none>")),
        "set_queue_end_behavior" => Err(usage("set_queue_end_behavior <repeat|stop>")),
        "wait" => Err(usage("wait <milliseconds>")),
        other => Err(format!("unknown command: {other}")),
    }
}

fn parse_id(label: &str, raw: &str) -> Result<usize, String> {
    raw.parse::<usize>()
        .map_err(|error| format!("invalid {label} {raw:?}: {error}"))
}

fn parse_ids(label: &str, raw: &[String]) -> Result<Vec<usize>, String> {
    raw.iter().map(|id| parse_id(label, id)).collect()
}
