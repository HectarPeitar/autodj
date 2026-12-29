use std::io::{self, BufRead};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use autodj_protocol::{
    ArmMode, ArmResponse, Event, MixPlanFallbackReason, MixPlanResponse, MixPlanStart,
    PhraseFeatures, TransportState,
};
use autodj_terminal_driver::{AnalysisEvent, EngineClient, EngineError};

#[derive(Debug, Clone, PartialEq)]
enum Command {
    Import(Vec<String>),
    Analyse(Vec<usize>),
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
        Some("session") => session().map_err(|error| error.to_string()),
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
        "analyse" => {
            if args.len() < 2 {
                return Err(usage("analyse <track-id>..."));
            }
            let track_ids = args[1..]
                .iter()
                .map(|id| {
                    id.parse::<usize>()
                        .map_err(|error| format!("invalid track id {id:?}: {error}"))
                })
                .collect::<Result<Vec<_>, _>>()?;
            Ok(Command::Analyse(track_ids))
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
    let (command_tx, command_rx) = mpsc::channel::<String>();
    thread::Builder::new()
        .name("session-input".into())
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
        .map_err(|source| EngineError::Io {
            context: "failed to start session input thread".into(),
            source,
        })?;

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
        Command::Analyse(track_ids) => {
            let run = client
                .analyse(track_ids)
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
