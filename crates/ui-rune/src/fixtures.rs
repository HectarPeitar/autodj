//! Deterministic Session snapshots rendered by the headless fixture scenes.

use std::sync::OnceLock;

use autodj_protocol::{
    ArmMode, Diagnostic, ImportProgress, LIBRARY_SNAPSHOT_EVENT, LibrarySnapshot, Message,
    MixPlanFallbackReason, PreloadLock, SESSION_LIVE_EVENT, SESSION_SNAPSHOT_EVENT,
    SessionLiveEvent, SessionSnapshot, TransitionState, TransitionStatus, TransportState,
};
use rune::Pixels;

use crate::model::{ConnectionState, LibraryView, OrderingDialog, State, empty_snapshot};
use crate::waveform::WaveformSummary;

const PROTOCOL_FIXTURE: &str = include_str!("../../../fixtures/protocol/ui_brain.jsonl");

fn protocol_snapshots() -> &'static (
    SessionSnapshot,
    SessionSnapshot,
    LibrarySnapshot,
    SessionLiveEvent,
) {
    static SNAPSHOTS: OnceLock<(
        SessionSnapshot,
        SessionSnapshot,
        LibrarySnapshot,
        SessionLiveEvent,
    )> = OnceLock::new();
    SNAPSHOTS.get_or_init(|| {
        let mut sessions = Vec::new();
        let mut library = None;
        let mut live = None;
        for line in PROTOCOL_FIXTURE
            .lines()
            .filter(|line| !line.trim().is_empty())
        {
            let message = Message::from_json_line(line).expect("valid protocol fixture line");
            match message {
                Message::Event(event) if event.event == SESSION_SNAPSHOT_EVENT => {
                    sessions.push(
                        serde_json::from_value::<SessionSnapshot>(event.data)
                            .expect("valid Session snapshot fixture"),
                    );
                }
                Message::Event(event) if event.event == SESSION_LIVE_EVENT => {
                    live = Some(
                        serde_json::from_value::<SessionLiveEvent>(event.data)
                            .expect("valid Session live fixture"),
                    );
                }
                Message::Event(event) if event.event == LIBRARY_SNAPSHOT_EVENT => {
                    library = Some(
                        serde_json::from_value::<LibrarySnapshot>(event.data)
                            .expect("valid Library snapshot fixture"),
                    );
                }
                _ => {}
            }
        }
        let idle = sessions
            .iter()
            .find(|snapshot| snapshot.pool.is_empty() && snapshot.queue.is_empty())
            .cloned()
            .expect("idle Session snapshot fixture");
        let active = sessions
            .iter()
            .find(|snapshot| !snapshot.queue.is_empty())
            .cloned()
            .expect("active Session snapshot fixture");
        let library = library.expect("Library snapshot fixture");
        let live = live.expect("Session live fixture");
        (idle, active, library, live)
    })
}

pub fn idle_snapshot() -> SessionSnapshot {
    protocol_snapshots().0.clone()
}

pub fn active_snapshot() -> SessionSnapshot {
    protocol_snapshots().1.clone()
}

pub fn library_snapshot() -> LibrarySnapshot {
    protocol_snapshots().2.clone()
}

pub fn live_event() -> SessionLiveEvent {
    protocol_snapshots().3.clone()
}

pub const SCENES: &[(&str, fn(&mut State))] = &[
    ("idle", scene_idle),
    ("analysing", scene_analysing),
    ("unordered", scene_unordered),
    ("seeded", scene_seeded),
    ("ordered", scene_ordered),
    ("ordering", scene_ordering),
    ("playing", scene_playing),
    ("overview", scene_overview),
    ("phrase", scene_phrase),
    ("showcase", scene_showcase),
    ("phrase-pending", scene_phrase_pending),
    ("fade", scene_fade),
    ("fallback", scene_fallback),
    ("settings", scene_settings),
    ("error", scene_error),
];

fn scene_idle(state: &mut State) {
    state.fixture = true;
    state.connection = ConnectionState::Connected;
    state.brain_version = Some("0.1.0".to_string());
    state.snapshot = idle_snapshot();
    state.library = library_snapshot();
    state.shutdown();
}

fn scene_analysing(state: &mut State) {
    state.fixture = true;
    state.connection = ConnectionState::Connected;
    state.brain_version = Some("0.1.0".to_string());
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
    snapshot.queue_ordered = false;
    snapshot.import_progress = Some(ImportProgress {
        completed_paths: 0,
        total_paths: 3,
    });
    state.snapshot = snapshot;
    state.library = library_snapshot();
    state.shutdown();
}

fn stopped_queue_scene(state: &mut State, ordered: bool) {
    state.fixture = true;
    state.connection = ConnectionState::Connected;
    state.brain_version = Some("0.1.0".to_string());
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
    snapshot.queue = vec![1_000_001, 1_000_000];
    snapshot.pins = Vec::new();
    snapshot.queue_ordered = ordered;
    state.snapshot = snapshot;
    state.library = library_snapshot();
    state.shutdown();
}

fn scene_unordered(state: &mut State) {
    stopped_queue_scene(state, false);
}

fn scene_seeded(state: &mut State) {
    stopped_queue_scene(state, false);
    state.snapshot.queue = vec![1_000_000, 1_000_001];
    state.snapshot.warnings.push(Diagnostic {
        code: "queue_skipped".to_string(),
        message: "Skipped 1 unanalysed tracks from crate Warm-up".to_string(),
        track_id: None,
        path: None,
    });
    state.library_view = LibraryView::Crate(7);
}

fn scene_ordered(state: &mut State) {
    stopped_queue_scene(state, true);
}

fn scene_ordering(state: &mut State) {
    stopped_queue_scene(state, false);
    state.ordering_dialog = Some(OrderingDialog {
        deadline: None,
        ordered: false,
        order_request: None,
    });
}

fn fixture_cover_pixels() -> Pixels {
    Pixels::from_rgba(
        2,
        2,
        vec![
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
        ],
    )
}

fn scene_playing(state: &mut State) {
    state.fixture = true;
    state.connection = ConnectionState::Connected;
    state.brain_version = Some("0.1.0".to_string());
    state.snapshot = active_snapshot();
    state.library = library_snapshot();
    state.live = Some(live_event());
    state.art.insert(1_000_000, Some(fixture_cover_pixels()));
    seed_waveforms(state);
    state.shutdown();
}

fn visual_scene_state(state: &mut State, transition: Option<TransitionStatus>) {
    state.fixture = true;
    state.connection = ConnectionState::Connected;
    state.brain_version = Some("0.1.0".to_string());
    let mut snapshot = active_snapshot();
    snapshot.playback_state = TransportState::Playing;
    snapshot.transition = transition;
    state.snapshot = snapshot;
    state.library = library_snapshot();
    state.live = Some(live_event());
    seed_waveforms(state);
    state.shutdown();
}

fn scene_overview(state: &mut State) {
    visual_scene_state(state, None);
}

fn scene_phrase(state: &mut State) {
    visual_scene_state(
        state,
        Some(TransitionStatus {
            from_track_id: Some(1_000_000),
            to_track_id: 1_000_001,
            mode: ArmMode::PhrasePlan,
            state: TransitionState::Armed,
            mix_point: 20.0,
            mix_end: 28.0,
            in_point: 8.0,
            in_end: 16.0,
            progress: 0.0,
            fallback_reason: None,
            warning: None,
        }),
    );
}

fn scene_showcase(state: &mut State) {
    scene_phrase(state);
    state.snapshot.errors.clear();
    let extra = [
        (1_000_005, "artist-b", 205.0, 124.0, "10A", 7),
        (1_000_006, "artist-c", 192.0, 128.0, "11A", 8),
        (1_000_007, "artist-d", 224.0, 122.0, "9B", 6),
        (1_000_008, "artist-e", 198.0, 130.0, "12A", 9),
    ];
    let base_track = state
        .library
        .tracks
        .iter()
        .find(|track| track.track_id == 1_000_001)
        .cloned()
        .expect("analysed fixture track");
    let base_feature = state
        .snapshot
        .track_features
        .iter()
        .find(|feature| feature.track_id == 1_000_001)
        .cloned()
        .expect("fixture feature");
    for (id, artist, duration, bpm, key, energy) in extra {
        let mut track = base_track.clone();
        track.track_id = id;
        track.title = format!("Title {id}");
        track.artist = Some(artist.to_string());
        track.duration = duration;
        track.bpm = bpm;
        track.key = key.to_string();
        track.energy_rating = Some(energy);
        state.library.tracks.push(track);
        let mut feature = base_feature.clone();
        feature.track_id = id;
        feature.artist = Some(artist.to_string());
        feature.duration = duration;
        feature.bpm = bpm;
        feature.key = key.to_string();
        feature.energy_rating = Some(energy);
        state.snapshot.track_features.push(feature);
        state.snapshot.queue.push(id);
        state.snapshot.pool.push(id);
    }
    state.snapshot.queue = vec![1_000_001, 1_000_005, 1_000_006, 1_000_007, 1_000_008];
}

fn scene_phrase_pending(state: &mut State) {
    scene_phrase(state);
    state.waveforms.clear();
}

fn scene_fade(state: &mut State) {
    visual_scene_state(
        state,
        Some(TransitionStatus {
            from_track_id: Some(1_000_000),
            to_track_id: 1_000_001,
            mode: ArmMode::DefaultFade,
            state: TransitionState::Armed,
            mix_point: 30.0,
            mix_end: 32.0,
            in_point: 0.0,
            in_end: 2.0,
            progress: 0.0,
            fallback_reason: None,
            warning: None,
        }),
    );
}

fn seed_waveforms(state: &mut State) {
    let tracks = [
        (state.snapshot.current_track_id, 1.0f32),
        (state.snapshot.next_track_id, 2.0f32),
    ];
    for (track_id, seed) in tracks {
        let Some(track_id) = track_id else {
            continue;
        };
        let slices: Vec<[u8; 8]> = (0..512)
            .map(|index| {
                let phase = index as f32 / 512.0;
                let envelope = (0.35
                    + 0.55
                        * (phase * 19.0 + seed).sin().abs()
                        * (0.65 + 0.35 * (phase * 7.0 + seed).sin().abs()))
                .clamp(0.0, 1.0);
                let low = (envelope * 200.0).round() as u8;
                let mid = (envelope * (150.0 + 60.0 * (phase * 11.0 + seed).sin().abs())) as u8;
                let high =
                    (envelope * (90.0 + 50.0 * (phase * 13.0 + seed).cos().abs())) as u8;
                let all = lower_peak(low, mid, high);
                [
                    low,
                    mid,
                    high,
                    all,
                    (u16::from(low) * 4 / 5) as u8,
                    (u16::from(mid) * 4 / 5) as u8,
                    (u16::from(high) * 4 / 5) as u8,
                    (u16::from(all) * 4 / 5) as u8,
                ]
            })
            .collect();
        state
            .waveforms
            .insert(track_id, Some(WaveformSummary::from_slices(&slices)));
    }
}

fn lower_peak(low: u8, mid: u8, high: u8) -> u8 {
    low.max(mid).max(high)
}

fn scene_fallback(state: &mut State) {
    scene_playing(state);
    let transition = state
        .snapshot
        .transition
        .as_mut()
        .expect("active snapshot has a transition");
    transition.mode = ArmMode::DefaultFade;
    transition.state = TransitionState::Armed;
    transition.fallback_reason = Some(MixPlanFallbackReason::MissingFeatures);
    transition.warning = Some("track 1000001 has not been analysed; using Default fade".to_string());
    state.snapshot.warnings.push(Diagnostic {
        code: "transition_fallback".to_string(),
        message: "track 1000001 has not been analysed; using Default fade".to_string(),
        track_id: Some(1_000_001),
        path: None,
    });
}

fn scene_settings(state: &mut State) {
    scene_playing(state);
    state.settings_open = true;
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
