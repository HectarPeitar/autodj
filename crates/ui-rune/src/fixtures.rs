//! Deterministic Session snapshots rendered by the headless fixture scenes.

use std::sync::OnceLock;

use autodj_protocol::{
    ImportProgress, Message, PreloadLock, SESSION_SNAPSHOT_EVENT, SessionSnapshot, TransportState,
};

use crate::model::{ConnectionState, State, empty_snapshot};

const PROTOCOL_FIXTURE: &str = include_str!("../../../fixtures/protocol/ui_brain.jsonl");

fn protocol_snapshots() -> &'static (SessionSnapshot, SessionSnapshot) {
    static SNAPSHOTS: OnceLock<(SessionSnapshot, SessionSnapshot)> = OnceLock::new();
    SNAPSHOTS.get_or_init(|| {
        let snapshots = PROTOCOL_FIXTURE
            .lines()
            .filter(|line| !line.trim().is_empty())
            .filter_map(|line| {
                let message = Message::from_json_line(line).expect("valid protocol fixture line");
                match message {
                    Message::Event(event) if event.event == SESSION_SNAPSHOT_EVENT => Some(
                        serde_json::from_value::<SessionSnapshot>(event.data)
                            .expect("valid Session snapshot fixture"),
                    ),
                    _ => None,
                }
            })
            .collect::<Vec<_>>();
        let idle = snapshots
            .iter()
            .find(|snapshot| snapshot.pool.is_empty() && snapshot.queue.is_empty())
            .cloned()
            .expect("idle Session snapshot fixture");
        let active = snapshots
            .iter()
            .find(|snapshot| !snapshot.queue.is_empty())
            .cloned()
            .expect("active Session snapshot fixture");
        (idle, active)
    })
}

pub fn idle_snapshot() -> SessionSnapshot {
    protocol_snapshots().0.clone()
}

pub fn active_snapshot() -> SessionSnapshot {
    protocol_snapshots().1.clone()
}

pub const SCENES: &[(&str, fn(&mut State))] = &[
    ("idle", scene_idle),
    ("analysing", scene_analysing),
    ("playing", scene_playing),
    ("error", scene_error),
];

fn scene_idle(state: &mut State) {
    state.fixture = true;
    state.connection = ConnectionState::Connected;
    state.snapshot = idle_snapshot();
    state.shutdown();
}

fn scene_analysing(state: &mut State) {
    state.fixture = true;
    state.connection = ConnectionState::Connected;
    let mut snapshot = active_snapshot();
    snapshot.playback_state = TransportState::Stopped;
    snapshot.transition = None;
    snapshot.current_track_id = None;
    snapshot.next_track_id = None;
    snapshot.preload_lock = PreloadLock {
        active: false,
        track_id: None,
    };
    snapshot.planned_length_seconds = None;
    snapshot.import_progress = Some(ImportProgress {
        completed_paths: 0,
        total_paths: 3,
    });
    state.snapshot = snapshot;
    state.shutdown();
}

fn scene_playing(state: &mut State) {
    state.fixture = true;
    state.connection = ConnectionState::Connected;
    state.snapshot = active_snapshot();
    state.shutdown();
}

fn scene_error(state: &mut State) {
    state.fixture = true;
    state.connection = ConnectionState::Failed {
        code: "link_error",
        message: "The link to the Brain closed unexpectedly.".to_string(),
    };
    state.snapshot = empty_snapshot();
    state.shutdown();
}

#[cfg(test)]
pub(crate) fn scene_state(name: &str) -> State {
    let mut state = State::default();
    let scene = SCENES
        .iter()
        .find(|(scene_name, _)| *scene_name == name)
        .map(|(_, apply)| *apply)
        .unwrap_or_else(|| panic!("unknown fixture scene {name}"));
    scene(&mut state);
    state
}
