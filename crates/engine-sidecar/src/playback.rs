//! Headless playback on two openDJ decks driven through controls only.
//!
//! All real-time audio stays in openDJ's `AudioEngine`; this module owns the
//! control state machine (load/preload, fades, transitions and events) and is
//! ticked by the sidecar's control loop.

use std::sync::Arc;

use autodj_protocol::{
    ArmMode, ArmResponse, AudioErrorEvent, MasterLevelsEvent, PlaybackPositionEvent,
    PlaybackStateEvent, SeekResponse, TrackFinishedEvent, TransitionFinishedEvent,
    TransitionProgressEvent, TransportState,
};
use opendj_control::{ControlHandle, ControlRegistry};
use opendj_engine::{AudioEngine, AudioSetup, LoadedTracks, Track, deck_group, eq_group, loader};

use crate::transition::{DriverPhase, DriverTick, ResolvedArm, TransitionDriver};

/// Slight fade for pause and resume.
pub const PAUSE_FADE_SECONDS: f64 = 0.08;
/// Fade out when Stop ends the Session.
pub const STOP_FADE_SECONDS: f64 = 1.5;
/// Quick fade when the link to Brain closes or breaks.
pub const LINK_LOSS_FADE_SECONDS: f64 = 0.2;

const POSITION_EVENT_INTERVAL_SECONDS: f64 = 0.1;
const MASTER_LEVEL_EVENT_INTERVAL_SECONDS: f64 = 0.05;
const DURATION_TOLERANCE_SECONDS: f64 = 0.05;
const DECKS: usize = 2;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaybackError {
    pub code: &'static str,
    pub message: String,
}

impl PlaybackError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

fn transition_in_progress() -> PlaybackError {
    PlaybackError::new(
        "transition_in_progress",
        "a transition is already in progress",
    )
}

fn busy() -> PlaybackError {
    PlaybackError::new("busy", "another playback operation is still in progress")
}

fn not_playing() -> PlaybackError {
    PlaybackError::new("not_playing", "no track is playing to transition from")
}

/// A request that finishes on a later tick and then gets its response.
#[derive(Debug, Clone, PartialEq)]
pub enum Completion {
    Play { deck: usize, track_id: usize },
    Preload { deck: usize, track_id: usize },
    Pause(PlaybackStateEvent),
    Resume(PlaybackStateEvent),
    Stop(PlaybackStateEvent),
    Arm(ArmResponse),
    LoadFailed { code: &'static str, message: String },
}

#[derive(Debug, Clone, PartialEq)]
pub enum PlaybackEvent {
    State(PlaybackStateEvent),
    Position(PlaybackPositionEvent),
    MasterLevels(MasterLevelsEvent),
    TrackFinished(TrackFinishedEvent),
    TransitionProgress(TransitionProgressEvent),
    TransitionFinished(TransitionFinishedEvent),
    AudioError(AudioErrorEvent),
    Completed(Completion),
}

struct Deck {
    play: ControlHandle,
    playposition: ControlHandle,
    duration: ControlHandle,
    track_loaded: ControlHandle,
    volume: ControlHandle,
    eject: ControlHandle,
    beatsync: ControlHandle,
    keylock: ControlHandle,
    rate: ControlHandle,
    rate_reset: ControlHandle,
    eq_low: ControlHandle,
}

impl Deck {
    fn new(registry: &ControlRegistry, index: usize) -> Result<Self, String> {
        let group = deck_group(index);
        let eq = eq_group(index);
        let get = |group: &str, key: &str| {
            registry
                .get(group, key)
                .ok_or_else(|| format!("missing engine control {group},{key}"))
        };
        Ok(Self {
            play: get(&group, "play")?,
            playposition: get(&group, "playposition")?,
            duration: get(&group, "duration")?,
            track_loaded: get(&group, "track_loaded")?,
            volume: get(&group, "volume")?,
            eject: get(&group, "eject")?,
            beatsync: get(&group, "beatsync")?,
            keylock: get(&group, "keylock")?,
            rate: get(&group, "rate")?,
            rate_reset: get(&group, "rate_reset")?,
            eq_low: get(&eq, "parameter1")?,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Transport {
    Stopped,
    Playing,
    Paused,
}

#[derive(Debug, Clone, Copy)]
struct ActiveTrack {
    deck: usize,
    track_id: usize,
    duration: f64,
}

#[derive(Debug, Clone, Copy)]
struct PreloadedTrack {
    deck: usize,
    track_id: usize,
    duration: f64,
}

/// The outgoing state a Next request resolves its phrase boundary from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NextOutgoing {
    pub track_id: usize,
    pub duration: f64,
    pub position: f64,
}

/// The preloaded track and outgoing state a Next request acts on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NextTarget {
    pub track_id: usize,
    pub outgoing: Option<NextOutgoing>,
}

#[derive(Debug, Clone, PartialEq)]
enum LoadPurpose {
    Play,
    Preload,
    Arm(Box<ResolvedArm>),
}

#[derive(Debug, Clone, Copy)]
enum LoadPhase {
    Ejecting,
    Loading { requested: bool },
}

struct LoadOp {
    purpose: LoadPurpose,
    deck: usize,
    track_id: usize,
    track: Option<Track>,
    phase: LoadPhase,
    last_alert: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RampPurpose {
    Pause,
    Resume,
}

struct VolumeRamp {
    deck: usize,
    purpose: RampPurpose,
    from: f64,
    to: f64,
    elapsed: f64,
    duration: f64,
}

struct AllRamp {
    from: [f64; DECKS],
    elapsed: f64,
    duration: f64,
}

struct ActiveTransition {
    driver: TransitionDriver,
    from: ActiveTrack,
    to: PreloadedTrack,
    from_x: f64,
    to_x: f64,
    saved_low: [f64; DECKS],
    swap_progress: Option<f64>,
}

/// The built-in deck/mixer controller around openDJ's `AudioEngine`.
pub struct Playback {
    engine: AudioEngine,
    loaded: LoadedTracks,
    decks: [Deck; DECKS],
    crossfader: ControlHandle,
    master_gain: ControlHandle,
    vu_left: ControlHandle,
    vu_right: ControlHandle,
    transport: Transport,
    active: Option<ActiveTrack>,
    preloaded: Option<PreloadedTrack>,
    load_op: Option<LoadOp>,
    pause_ramp: Option<VolumeRamp>,
    stop_fade: Option<AllRamp>,
    quick_fade: Option<AllRamp>,
    link_loss_active: bool,
    link_loss_done: bool,
    transition: Option<ActiveTransition>,
    armed: Option<TransitionDriver>,
    events: Vec<PlaybackEvent>,
    clock: f64,
    last_position_emit: f64,
    last_level_emit: f64,
}

impl Playback {
    pub fn start() -> Result<Self, String> {
        let registry = ControlRegistry::new();
        let setup = AudioSetup::default();
        let engine = AudioEngine::start(registry.clone(), &setup);
        let status = engine.status();
        if !status.is_empty() {
            eprintln!("autodj-engine-sidecar: audio output: {status}");
        }
        if let Some(enabled) = registry.get("[Mixer]", "crossfader_enabled") {
            enabled.set_bool(true);
        }
        let crossfader = registry
            .get("[Master]", "crossfader")
            .ok_or_else(|| "missing engine control [Master],crossfader".to_string())?;
        let master_gain = registry
            .get("[Master]", "gain")
            .ok_or_else(|| "missing engine control [Master],gain".to_string())?;
        let vu_left = registry
            .get("[Master]", "VuMeterL")
            .ok_or_else(|| "missing engine control [Master],VuMeterL".to_string())?;
        let vu_right = registry
            .get("[Master]", "VuMeterR")
            .ok_or_else(|| "missing engine control [Master],VuMeterR".to_string())?;
        let loaded = engine.loaded_tracks();
        let decks = [Deck::new(&registry, 0)?, Deck::new(&registry, 1)?];
        // Keylock stays on for both decks, so tempo changes never shift the key.
        for deck in &decks {
            deck.keylock.set_bool(true);
        }
        let playback = Self {
            engine,
            loaded,
            decks,
            crossfader,
            master_gain,
            vu_left,
            vu_right,
            transport: Transport::Stopped,
            active: None,
            preloaded: None,
            load_op: None,
            pause_ramp: None,
            stop_fade: None,
            quick_fade: None,
            link_loss_active: false,
            link_loss_done: false,
            transition: None,
            armed: None,
            events: Vec::new(),
            clock: 0.0,
            last_position_emit: 0.0,
            last_level_emit: 0.0,
        };
        playback.crossfader.force(crossfader_side(0));
        Ok(playback)
    }

    pub fn take_events(&mut self) -> Vec<PlaybackEvent> {
        std::mem::take(&mut self.events)
    }

    /// Sets openDJ's `[Master] gain` control (linear 0..1) and returns the applied value.
    pub fn set_master_gain(&mut self, gain: f64) -> Result<f64, PlaybackError> {
        if !gain.is_finite() || !(0.0..=1.0).contains(&gain) {
            return Err(PlaybackError::new(
                "invalid_request",
                "master gain must be a finite number between 0 and 1",
            ));
        }
        self.master_gain.set(gain);
        Ok(self.master_gain.get())
    }

    /// The track currently on air and its duration in seconds.
    pub fn active_track(&self) -> Option<(usize, f64)> {
        let active = self.active?;
        let duration = active
            .duration
            .max(self.decks[active.deck].duration.get())
            .max(0.0);
        Some((active.track_id, duration))
    }

    pub fn play(&mut self, track: Track) -> Result<(), PlaybackError> {
        if self.load_op.is_some() {
            return Err(busy());
        }
        self.clear_transition();
        self.armed = None;
        self.pause_ramp = None;
        self.stop_fade = None;
        for deck in &self.decks {
            deck.play.set_bool(false);
        }
        self.crossfader.force(crossfader_side(0));
        self.transport = Transport::Stopped;
        self.active = None;
        self.preloaded = None;
        self.begin_load(LoadPurpose::Play, 0, track);
        Ok(())
    }

    pub fn preload(&mut self, track: Track) -> Result<(), PlaybackError> {
        if self.load_op.is_some() {
            return Err(busy());
        }
        if self.transition.is_some() {
            return Err(transition_in_progress());
        }
        self.armed = None;
        let deck = match self.active {
            Some(active) => 1 - active.deck,
            None => self.preloaded.map_or(0, |pre| pre.deck),
        };
        self.preloaded = None;
        self.begin_load(LoadPurpose::Preload, deck, track);
        Ok(())
    }

    /// Preloads `track` on the idle deck and arms its transition plan.
    pub fn arm(&mut self, track: Track, resolved: ResolvedArm) -> Result<(), PlaybackError> {
        if self.load_op.is_some() {
            return Err(busy());
        }
        if self.transition.is_some() {
            return Err(transition_in_progress());
        }
        let Some(active) = self.active else {
            return Err(not_playing());
        };
        let deck = 1 - active.deck;
        if self
            .preloaded
            .is_some_and(|pre| pre.deck == deck && pre.track_id == track.id)
        {
            let driver =
                TransitionDriver::new(Some(active.track_id), track.id, resolved.plan.clone());
            self.armed = Some(driver);
            let response = arm_response(deck, track.id, resolved);
            self.events
                .push(PlaybackEvent::Completed(Completion::Arm(response)));
            return Ok(());
        }
        self.armed = None;
        self.preloaded = None;
        self.begin_load(LoadPurpose::Arm(Box::new(resolved)), deck, track);
        Ok(())
    }

    /// Cancels the preloaded next track and its armed transition without stopping playback.
    pub fn disarm(&mut self) -> Result<PlaybackStateEvent, PlaybackError> {
        if let Some(op) = self.load_op.as_ref() {
            match op.purpose {
                LoadPurpose::Preload | LoadPurpose::Arm(_) => {}
                LoadPurpose::Play => return Err(busy()),
            }
        }
        if matches!(
            self.load_op.as_ref().map(|op| &op.purpose),
            Some(LoadPurpose::Preload | LoadPurpose::Arm(_))
        ) {
            self.load_op = None;
        }
        if let Some(transition) = self.transition.take() {
            self.restore_eq_low(transition.saved_low);
            self.decks[transition.to.deck].play.set_bool(false);
            self.decks[transition.to.deck].beatsync.set(0.0);
            self.decks[transition.to.deck].volume.set(1.0);
            self.crossfader.force(crossfader_side(transition.from.deck));
        }
        self.armed = None;
        self.preloaded = None;
        Ok(self.snapshot())
    }

    pub fn pause(&mut self) -> Result<(), PlaybackError> {
        if self.stop_fade.is_some() || self.pause_ramp.is_some() {
            return Err(busy());
        }
        match self.transport {
            Transport::Stopped => Err(PlaybackError::new("not_playing", "nothing is playing")),
            Transport::Paused => {
                let snapshot = self.snapshot();
                self.events
                    .push(PlaybackEvent::Completed(Completion::Pause(snapshot)));
                Ok(())
            }
            Transport::Playing => {
                if self.transition.is_some() {
                    return Err(transition_in_progress());
                }
                let Some(active) = self.active else {
                    return Err(PlaybackError::new("not_playing", "nothing is playing"));
                };
                let from = self.decks[active.deck].volume.get();
                self.pause_ramp = Some(VolumeRamp {
                    deck: active.deck,
                    purpose: RampPurpose::Pause,
                    from,
                    to: 0.0,
                    elapsed: 0.0,
                    duration: PAUSE_FADE_SECONDS,
                });
                Ok(())
            }
        }
    }

    pub fn resume(&mut self) -> Result<(), PlaybackError> {
        if self.stop_fade.is_some() || self.pause_ramp.is_some() {
            return Err(busy());
        }
        match self.transport {
            Transport::Stopped => Err(PlaybackError::new("not_paused", "nothing is paused")),
            Transport::Playing => {
                let snapshot = self.snapshot();
                self.events
                    .push(PlaybackEvent::Completed(Completion::Resume(snapshot)));
                Ok(())
            }
            Transport::Paused => {
                let Some(active) = self.active else {
                    return Err(PlaybackError::new("not_paused", "nothing is paused"));
                };
                if self.transition.is_some() {
                    return Err(transition_in_progress());
                }
                let from = self.decks[active.deck].volume.get();
                self.decks[active.deck].play.set_bool(true);
                self.transport = Transport::Playing;
                self.pause_ramp = Some(VolumeRamp {
                    deck: active.deck,
                    purpose: RampPurpose::Resume,
                    from,
                    to: 1.0,
                    elapsed: 0.0,
                    duration: PAUSE_FADE_SECONDS,
                });
                Ok(())
            }
        }
    }

    pub fn seek(&mut self, position: f64) -> Result<SeekResponse, PlaybackError> {
        if !position.is_finite() || position < 0.0 {
            return Err(PlaybackError::new(
                "invalid_request",
                "seek position must be a non-negative number",
            ));
        }
        if self.transition.is_some() {
            return Err(transition_in_progress());
        }
        let Some(active) = self.active else {
            return Err(PlaybackError::new(
                "no_track",
                "no track is loaded for playback",
            ));
        };
        if active.duration <= 0.0 {
            return Err(PlaybackError::new(
                "no_track",
                "the active track has no duration",
            ));
        }
        let target = position.min(active.duration);
        self.decks[active.deck]
            .playposition
            .set((target / active.duration).clamp(0.0, 1.0));
        self.last_position_emit = self.clock - POSITION_EVENT_INTERVAL_SECONDS;
        Ok(SeekResponse {
            deck: active.deck,
            track_id: active.track_id,
            position: target,
        })
    }

    /// Validates a Next request and reports what it acts on without changing state.
    pub fn next_target(&self) -> Result<NextTarget, PlaybackError> {
        let (pre, outgoing) = self.next_parts()?;
        let outgoing = outgoing.map(|active| NextOutgoing {
            track_id: active.track_id,
            duration: active
                .duration
                .max(self.decks[active.deck].duration.get())
                .max(0.0),
            position: self.deck_position(active),
        });
        Ok(NextTarget {
            track_id: pre.track_id,
            outgoing,
        })
    }

    /// Starts a fresh transition to the preloaded track at the resolved plan's
    /// mix point, or switches over immediately when nothing is playing.
    pub fn next(&mut self, resolved: Option<ResolvedArm>) -> Result<ArmResponse, PlaybackError> {
        let (pre, outgoing) = self.next_parts()?;
        let from_track_id = self.active.map(|active| active.track_id);
        self.armed = None;
        if let Some(outgoing) = outgoing {
            let resolved = resolved.ok_or_else(|| {
                PlaybackError::new("internal_error", "Next was not resolved before starting")
            })?;
            let plan = resolved.plan.clone();
            let response = arm_response(pre.deck, pre.track_id, resolved);
            let position = self.deck_position(outgoing);
            let mut driver = TransitionDriver::new(Some(outgoing.track_id), pre.track_id, plan);
            let tick = driver.update(position, true, 0.0);
            if tick.started {
                self.preloaded.take();
                self.begin_mix(driver, outgoing, pre, tick);
                if self.transition.is_some() {
                    let snapshot = self.snapshot();
                    self.events.push(PlaybackEvent::State(snapshot));
                }
            } else {
                self.armed = Some(driver);
            }
            return Ok(response);
        }
        self.preloaded = None;
        let incoming = pre.deck;
        self.decks[incoming].volume.set(1.0);
        self.decks[incoming].playposition.set(0.0);
        self.decks[incoming].play.set_bool(true);
        if let Some(active) = self.active
            && active.deck != incoming
        {
            self.decks[active.deck].play.set_bool(false);
        }
        self.crossfader.force(crossfader_side(incoming));
        self.active = Some(ActiveTrack {
            deck: incoming,
            track_id: pre.track_id,
            duration: pre.duration,
        });
        self.transport = Transport::Playing;
        self.last_position_emit = self.clock - POSITION_EVENT_INTERVAL_SECONDS;
        self.events
            .push(PlaybackEvent::TransitionProgress(TransitionProgressEvent {
                from_track_id,
                to_track_id: pre.track_id,
                progress: 1.0,
            }));
        self.events
            .push(PlaybackEvent::TransitionFinished(TransitionFinishedEvent {
                from_track_id,
                to_track_id: pre.track_id,
            }));
        let snapshot = self.snapshot();
        self.events.push(PlaybackEvent::State(snapshot));
        Ok(ArmResponse {
            deck: pre.deck,
            track_id: pre.track_id,
            mode: ArmMode::DefaultFade,
            mix_point: 0.0,
            mix_end: 0.0,
            in_point: 0.0,
            in_end: 0.0,
            plan: None,
            warning: None,
            fallback_reason: None,
        })
    }

    fn next_parts(&self) -> Result<(PreloadedTrack, Option<ActiveTrack>), PlaybackError> {
        if self.load_op.is_some() {
            return Err(busy());
        }
        if self.transition.is_some() {
            return Err(transition_in_progress());
        }
        let Some(pre) = self.preloaded else {
            return Err(PlaybackError::new(
                "nothing_preloaded",
                "no track is preloaded",
            ));
        };
        let outgoing = self.active.filter(|active| {
            active.deck != pre.deck
                && self.transport == Transport::Playing
                && self.decks[active.deck].play.get_bool()
        });
        Ok((pre, outgoing))
    }

    pub fn stop(&mut self) -> Result<(), PlaybackError> {
        if self.load_op.is_some() {
            return Err(busy());
        }
        self.clear_transition();
        self.armed = None;
        self.pause_ramp = None;
        let from = [self.decks[0].volume.get(), self.decks[1].volume.get()];
        let audible =
            self.active.is_some() && (0..DECKS).any(|deck| self.decks[deck].play.get_bool());
        let duration = if audible { STOP_FADE_SECONDS } else { 0.0 };
        self.stop_fade = Some(AllRamp {
            from,
            elapsed: 0.0,
            duration,
        });
        Ok(())
    }

    /// Starts the quick fade used when the link to Brain closes or breaks.
    pub fn start_link_loss_fade(&mut self) {
        self.link_loss_active = true;
        self.link_loss_done = false;
        self.clear_transition();
        self.armed = None;
        self.pause_ramp = None;
        self.stop_fade = None;
        self.load_op = None;
        let from = [self.decks[0].volume.get(), self.decks[1].volume.get()];
        let audible = (0..DECKS).any(|deck| self.decks[deck].play.get_bool());
        let duration = if audible { LINK_LOSS_FADE_SECONDS } else { 0.0 };
        self.quick_fade = Some(AllRamp {
            from,
            elapsed: 0.0,
            duration,
        });
    }

    pub fn link_loss_done(&self) -> bool {
        self.link_loss_done
    }

    pub fn shutdown(&mut self) {
        self.engine.close_devices();
    }

    pub fn tick(&mut self, dt: f64) {
        let dt = dt.max(0.0);
        self.clock += dt;
        if self.link_loss_active {
            if let Some(mut fade) = self.quick_fade.take() {
                let done = advance_all_ramp(&mut fade, &self.decks, dt);
                if done {
                    stop_all(&self.decks);
                    self.link_loss_done = true;
                } else {
                    self.quick_fade = Some(fade);
                }
            } else {
                stop_all(&self.decks);
                self.link_loss_done = true;
            }
            return;
        }

        for alert in self.engine.take_alerts() {
            eprintln!("audio error: {alert}");
            if let Some(op) = self.load_op.as_mut() {
                op.last_alert = Some(alert.clone());
            }
            self.events.push(PlaybackEvent::AudioError(AudioErrorEvent {
                message: alert,
            }));
        }

        self.advance_pause_ramp(dt);
        self.advance_stop_fade(dt);
        self.advance_transition(dt);
        self.advance_armed(dt);
        self.advance_load();
        self.detect_track_finished();
        self.emit_position_if_due();
        self.emit_levels_if_due();
    }

    fn begin_load(&mut self, purpose: LoadPurpose, deck: usize, track: Track) {
        let occupied =
            self.loaded.read().unwrap()[deck].is_some() || self.decks[deck].track_loaded.get_bool();
        let phase = if occupied {
            self.decks[deck].play.set_bool(false);
            self.decks[deck].eject.set(1.0);
            LoadPhase::Ejecting
        } else {
            LoadPhase::Loading { requested: false }
        };
        self.load_op = Some(LoadOp {
            purpose,
            deck,
            track_id: track.id,
            track: Some(track),
            phase,
            last_alert: None,
        });
    }

    fn advance_load(&mut self) {
        let Some(mut op) = self.load_op.take() else {
            return;
        };
        match op.phase {
            LoadPhase::Ejecting => {
                let cleared = self.loaded.read().unwrap()[op.deck].is_none()
                    && !self.decks[op.deck].track_loaded.get_bool();
                if !cleared {
                    self.load_op = Some(op);
                    return;
                }
                self.decks[op.deck].eject.set(0.0);
                op.phase = LoadPhase::Loading { requested: false };
                self.load_op = Some(op);
                self.advance_load();
            }
            LoadPhase::Loading { requested: false } => {
                let track = op.track.take().expect("track waiting to load");
                if !self.engine.load_track(op.deck, Arc::new(track)) {
                    self.fail_load(op, "the audio engine refused the track load".into());
                    return;
                }
                op.phase = LoadPhase::Loading { requested: true };
                self.load_op = Some(op);
            }
            LoadPhase::Loading { requested: true } => {
                let loaded = self.loaded.read().unwrap()[op.deck].clone();
                if let Some(track) = loaded.filter(|track| track.id == op.track_id) {
                    let control_duration = self.decks[op.deck].duration.get();
                    if self.decks[op.deck].track_loaded.get_bool()
                        && (control_duration - track.duration).abs() <= DURATION_TOLERANCE_SECONDS
                    {
                        self.finish_load(op, track.duration);
                        return;
                    }
                    self.load_op = Some(op);
                    return;
                }
                if loader::asked(op.deck).is_none() {
                    let message = op
                        .last_alert
                        .clone()
                        .unwrap_or_else(|| format!("could not load track {}", op.track_id));
                    self.fail_load(op, message);
                    return;
                }
                self.load_op = Some(op);
            }
        }
    }

    fn finish_load(&mut self, op: LoadOp, duration: f64) {
        let deck = op.deck;
        let track_id = op.track_id;
        self.last_level_emit = self.clock - MASTER_LEVEL_EVENT_INTERVAL_SECONDS;
        self.decks[deck].volume.set(1.0);
        self.decks[deck].playposition.set(0.0);
        // A new track starts at its own tempo with no leftover tempo reset.
        self.decks[deck].rate_reset.set_bool(false);
        self.decks[deck].rate.set(0.0);
        self.decks[deck].beatsync.set_bool(false);
        match op.purpose {
            LoadPurpose::Play => {
                self.decks[deck].play.set_bool(true);
                self.active = Some(ActiveTrack {
                    deck,
                    track_id,
                    duration,
                });
                self.transport = Transport::Playing;
                self.preloaded = None;
                self.last_position_emit = self.clock - POSITION_EVENT_INTERVAL_SECONDS;
                let snapshot = self.snapshot();
                self.events.push(PlaybackEvent::State(snapshot));
                self.events.push(PlaybackEvent::Completed(Completion::Play {
                    deck,
                    track_id,
                }));
            }
            LoadPurpose::Preload => {
                self.decks[deck].play.set_bool(false);
                self.preloaded = Some(PreloadedTrack {
                    deck,
                    track_id,
                    duration,
                });
                let snapshot = self.snapshot();
                self.events.push(PlaybackEvent::State(snapshot));
                self.events
                    .push(PlaybackEvent::Completed(Completion::Preload {
                        deck,
                        track_id,
                    }));
            }
            LoadPurpose::Arm(resolved) => {
                self.decks[deck].play.set_bool(false);
                self.preloaded = Some(PreloadedTrack {
                    deck,
                    track_id,
                    duration,
                });
                let from_track_id = self.active.map(|active| active.track_id);
                self.armed = Some(TransitionDriver::new(
                    from_track_id,
                    track_id,
                    resolved.plan.clone(),
                ));
                let response = arm_response(deck, track_id, *resolved);
                let snapshot = self.snapshot();
                self.events.push(PlaybackEvent::State(snapshot));
                self.events
                    .push(PlaybackEvent::Completed(Completion::Arm(response)));
            }
        }
    }

    fn fail_load(&mut self, op: LoadOp, message: String) {
        if matches!(&op.purpose, LoadPurpose::Play) {
            self.transport = Transport::Stopped;
            self.active = None;
            self.preloaded = None;
            let snapshot = self.snapshot();
            self.events.push(PlaybackEvent::State(snapshot));
        }
        self.events
            .push(PlaybackEvent::Completed(Completion::LoadFailed {
                code: "load_failed",
                message,
            }));
    }

    fn advance_pause_ramp(&mut self, dt: f64) {
        let Some(mut ramp) = self.pause_ramp.take() else {
            return;
        };
        ramp.elapsed += dt;
        let progress = ramp_progress(ramp.elapsed, ramp.duration);
        let value = ramp_value(ramp.from, ramp.to, progress);
        self.decks[ramp.deck].volume.set(value);
        if progress >= 1.0 {
            self.decks[ramp.deck].volume.set(ramp.to);
            match ramp.purpose {
                RampPurpose::Pause => {
                    self.decks[ramp.deck].play.set_bool(false);
                    self.transport = Transport::Paused;
                    let snapshot = self.snapshot();
                    self.events.push(PlaybackEvent::State(snapshot.clone()));
                    self.events
                        .push(PlaybackEvent::Completed(Completion::Pause(snapshot)));
                }
                RampPurpose::Resume => {
                    self.transport = Transport::Playing;
                    self.last_position_emit = self.clock - POSITION_EVENT_INTERVAL_SECONDS;
                    let snapshot = self.snapshot();
                    self.events.push(PlaybackEvent::State(snapshot.clone()));
                    self.events
                        .push(PlaybackEvent::Completed(Completion::Resume(snapshot)));
                }
            }
        } else {
            self.pause_ramp = Some(ramp);
        }
    }

    fn advance_stop_fade(&mut self, dt: f64) {
        let Some(mut fade) = self.stop_fade.take() else {
            return;
        };
        if advance_all_ramp(&mut fade, &self.decks, dt) {
            stop_all(&self.decks);
            self.transport = Transport::Stopped;
            self.active = None;
            self.preloaded = None;
            let snapshot = self.snapshot();
            self.events.push(PlaybackEvent::State(snapshot.clone()));
            self.events
                .push(PlaybackEvent::Completed(Completion::Stop(snapshot)));
        } else {
            self.stop_fade = Some(fade);
        }
    }

    fn deck_position(&self, active: ActiveTrack) -> f64 {
        position_seconds(
            self.decks[active.deck].playposition.get(),
            active.duration.max(0.0),
        )
    }

    fn clear_transition(&mut self) {
        if let Some(transition) = self.transition.take() {
            self.restore_eq_low(transition.saved_low);
        }
    }

    fn apply_bass_swap(
        &self,
        from: usize,
        to: usize,
        saved_low: [f64; DECKS],
        swap_progress: Option<f64>,
        progress: f64,
    ) {
        let Some(swap_progress) = swap_progress else {
            return;
        };
        let k = ramp_progress(progress - (swap_progress - 0.05), 0.1);
        self.decks[from]
            .eq_low
            .set(ramp_value(saved_low[from], 0.0, k));
        self.decks[to].eq_low.set(ramp_value(0.0, saved_low[to], k));
    }

    fn restore_eq_low(&self, saved_low: [f64; DECKS]) {
        for (deck, value) in self.decks.iter().zip(saved_low) {
            deck.eq_low.set(value);
        }
    }

    fn begin_mix(
        &mut self,
        driver: TransitionDriver,
        from: ActiveTrack,
        to: PreloadedTrack,
        tick: DriverTick,
    ) {
        let in_point = driver.plan().in_point;
        let beat_match = driver.plan().beat_match;
        let to_duration = to.duration.max(0.0);
        let cue = if to_duration > 0.0 {
            (in_point / to_duration).clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.decks[to.deck].volume.set(1.0);
        self.decks[to.deck].playposition.set(cue);
        self.decks[to.deck].rate_reset.set_bool(false);
        self.decks[to.deck].play.set_bool(true);
        self.decks[to.deck].beatsync.set_bool(false);
        if beat_match {
            self.decks[to.deck].beatsync.set_bool(true);
        }
        let from_x = self.crossfader.get();
        let to_x = crossfader_side(to.deck);
        self.crossfader
            .force(ramp_value(from_x, to_x, tick.progress));
        let saved_low = [self.decks[0].eq_low.get(), self.decks[1].eq_low.get()];
        let swap_progress = swap_progress(driver.plan());
        self.apply_bass_swap(from.deck, to.deck, saved_low, swap_progress, tick.progress);
        if tick.emit_progress && !tick.finished {
            self.events
                .push(PlaybackEvent::TransitionProgress(TransitionProgressEvent {
                    from_track_id: driver.outgoing_track_id().or(Some(from.track_id)),
                    to_track_id: driver.incoming_track_id(),
                    progress: tick.progress,
                }));
        }
        let transition = ActiveTransition {
            driver,
            from,
            to,
            from_x,
            to_x,
            saved_low,
            swap_progress,
        };
        if tick.finished {
            self.finish_transition(transition);
        } else {
            self.transition = Some(transition);
        }
    }

    fn advance_armed(&mut self, dt: f64) {
        if self.transition.is_some() {
            return;
        }
        let Some(active) = self.active else {
            self.armed = None;
            return;
        };
        let Some(pre) = self.preloaded else {
            self.armed = None;
            return;
        };
        if active.deck == pre.deck {
            self.armed = None;
            return;
        }
        let position = self.deck_position(active);
        let playing = self.transport == Transport::Playing;
        let Some(driver) = self.armed.as_mut() else {
            return;
        };
        let tick = driver.update(position, playing, dt);
        if driver.phase() == DriverPhase::Waiting || !tick.started {
            return;
        }
        let driver = self.armed.take().expect("armed transition driver");
        let to = self.preloaded.take().expect("preloaded transition track");
        self.begin_mix(driver, active, to, tick);
        if self.transition.is_some() {
            let snapshot = self.snapshot();
            self.events.push(PlaybackEvent::State(snapshot));
        }
    }

    fn advance_transition(&mut self, dt: f64) {
        let Some(mut transition) = self.transition.take() else {
            return;
        };
        let outgoing = transition.from;
        let position = self.deck_position(outgoing);
        let playing = self.decks[outgoing.deck].play.get_bool();
        let tick = transition.driver.update(position, playing, dt);
        let x = ramp_value(transition.from_x, transition.to_x, tick.progress);
        self.crossfader.force(x);
        self.apply_bass_swap(
            transition.from.deck,
            transition.to.deck,
            transition.saved_low,
            transition.swap_progress,
            tick.progress,
        );
        if tick.emit_progress && !tick.finished {
            self.events
                .push(PlaybackEvent::TransitionProgress(TransitionProgressEvent {
                    from_track_id: transition
                        .driver
                        .outgoing_track_id()
                        .or(Some(outgoing.track_id)),
                    to_track_id: transition.driver.incoming_track_id(),
                    progress: tick.progress,
                }));
        }
        if tick.finished {
            self.finish_transition(transition);
            return;
        }
        self.transition = Some(transition);
    }

    fn finish_transition(&mut self, transition: ActiveTransition) {
        self.crossfader.force(transition.to_x);
        self.restore_eq_low(transition.saved_low);
        self.decks[transition.from.deck].play.set_bool(false);
        self.decks[transition.to.deck].beatsync.set_bool(false);
        self.decks[transition.to.deck].rate_reset.set_bool(true);
        let from_track_id = transition
            .driver
            .outgoing_track_id()
            .or(Some(transition.from.track_id));
        let to_track_id = transition.driver.incoming_track_id();
        self.events
            .push(PlaybackEvent::TransitionProgress(TransitionProgressEvent {
                from_track_id,
                to_track_id,
                progress: 1.0,
            }));
        self.events
            .push(PlaybackEvent::TransitionFinished(TransitionFinishedEvent {
                from_track_id,
                to_track_id,
            }));
        self.active = Some(ActiveTrack {
            deck: transition.to.deck,
            track_id: transition.to.track_id,
            duration: transition.to.duration,
        });
        self.transport = Transport::Playing;
        self.preloaded = None;
        self.armed = None;
        self.last_position_emit = self.clock - POSITION_EVENT_INTERVAL_SECONDS;
        let snapshot = self.snapshot();
        self.events.push(PlaybackEvent::State(snapshot));
    }

    fn detect_track_finished(&mut self) {
        if self.transport != Transport::Playing
            || self.stop_fade.is_some()
            || self.pause_ramp.is_some()
            || self.transition.is_some()
        {
            return;
        }
        let Some(active) = self.active else {
            return;
        };
        if self.decks[active.deck].play.get_bool() {
            return;
        }
        let duration = active
            .duration
            .max(self.decks[active.deck].duration.get())
            .max(0.0);
        self.transport = Transport::Stopped;
        self.active = None;
        self.armed = None;
        self.preloaded = None;
        self.events
            .push(PlaybackEvent::TrackFinished(TrackFinishedEvent {
                deck: active.deck,
                track_id: active.track_id,
                position: duration,
                duration,
            }));
        let snapshot = self.snapshot();
        self.events.push(PlaybackEvent::State(snapshot));
    }

    fn emit_levels_if_due(&mut self) {
        if self.active.is_none() && self.stop_fade.is_none() {
            return;
        }
        if self.clock - self.last_level_emit < MASTER_LEVEL_EVENT_INTERVAL_SECONDS {
            return;
        }
        let left = meter_level(self.vu_left.get());
        let right = meter_level(self.vu_right.get());
        self.last_level_emit = self.clock;
        self.events
            .push(PlaybackEvent::MasterLevels(MasterLevelsEvent { left, right }));
    }

    fn emit_position_if_due(&mut self) {
        if self.transport != Transport::Playing {
            return;
        }
        if self.clock - self.last_position_emit < POSITION_EVENT_INTERVAL_SECONDS {
            return;
        }
        let Some(active) = self.active else {
            return;
        };
        let duration = active
            .duration
            .max(self.decks[active.deck].duration.get())
            .max(0.0);
        let position = position_seconds(self.decks[active.deck].playposition.get(), duration);
        self.last_position_emit = self.clock;
        self.events
            .push(PlaybackEvent::Position(PlaybackPositionEvent {
                deck: active.deck,
                track_id: active.track_id,
                position,
                duration,
            }));
    }

    fn snapshot(&self) -> PlaybackStateEvent {
        let state = match self.transport {
            Transport::Stopped => TransportState::Stopped,
            Transport::Playing => TransportState::Playing,
            Transport::Paused => TransportState::Paused,
        };
        let (deck, track_id, duration, position) = match self.active {
            Some(active) => {
                let duration = active.duration.max(0.0);
                let position =
                    position_seconds(self.decks[active.deck].playposition.get(), duration);
                (Some(active.deck), Some(active.track_id), duration, position)
            }
            None => (None, None, 0.0, 0.0),
        };
        PlaybackStateEvent {
            state,
            deck,
            track_id,
            position,
            duration,
            preloaded_track_id: self.preloaded.map(|pre| pre.track_id),
        }
    }
}

fn arm_response(deck: usize, track_id: usize, resolved: ResolvedArm) -> ArmResponse {
    ArmResponse {
        deck,
        track_id,
        mode: resolved.plan.mode,
        mix_point: resolved.plan.start,
        mix_end: resolved.plan.end,
        in_point: resolved.plan.in_point,
        in_end: resolved.plan.in_point + (resolved.plan.end - resolved.plan.start),
        plan: resolved.mix_plan,
        warning: resolved.warning,
        fallback_reason: resolved.fallback_reason,
    }
}

fn meter_level(value: f64) -> f64 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn crossfader_side(deck: usize) -> f64 {
    if deck == 0 { -1.0 } else { 1.0 }
}

fn position_seconds(playposition: f64, duration: f64) -> f64 {
    let duration = duration.max(0.0);
    (playposition.clamp(0.0, 1.0) * duration).clamp(0.0, duration)
}

fn ramp_progress(elapsed: f64, duration: f64) -> f64 {
    if duration <= 0.0 {
        1.0
    } else {
        (elapsed / duration).clamp(0.0, 1.0)
    }
}

fn ramp_value(from: f64, to: f64, progress: f64) -> f64 {
    from + (to - from) * progress
}

fn swap_progress(plan: &crate::transition::TransitionPlan) -> Option<f64> {
    let swap = plan.swap?;
    Some(((swap - plan.start) / (plan.end - plan.start).max(1e-3)).clamp(0.1, 0.9))
}

fn advance_all_ramp(ramp: &mut AllRamp, decks: &[Deck; DECKS], dt: f64) -> bool {
    ramp.elapsed += dt;
    let progress = ramp_progress(ramp.elapsed, ramp.duration);
    for (index, deck) in decks.iter().enumerate() {
        deck.volume.set(ramp_value(ramp.from[index], 0.0, progress));
    }
    progress >= 1.0
}

fn stop_all(decks: &[Deck; DECKS]) {
    for deck in decks {
        deck.play.set_bool(false);
        deck.volume.set(0.0);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Once;

    use autodj_protocol::ArmMode;

    use super::*;
    use crate::transition::TransitionPlan;

    fn with_headless_playback(test: impl FnOnce(&mut Playback) + Send + 'static) {
        static NO_AUDIO: Once = Once::new();
        // openDJ's engine needs more stack than a test thread's default, and
        // tests only: keep it from opening a real output device.
        std::thread::Builder::new()
            .stack_size(32 * 1024 * 1024)
            .spawn(move || {
                NO_AUDIO.call_once(|| unsafe { std::env::set_var("OPENDJ_NO_AUDIO", "1") });
                let mut playback = Playback::start().expect("headless playback starts");
                test(&mut playback);
                playback.shutdown();
            })
            .expect("spawn headless playback test thread")
            .join()
            .unwrap_or_else(|error| std::panic::resume_unwind(error));
    }

    fn phrase_plan(start: f64, end: f64, swap: Option<f64>) -> ResolvedArm {
        ResolvedArm {
            plan: TransitionPlan {
                mode: ArmMode::PhrasePlan,
                start,
                end,
                swap,
                in_point: 0.0,
                beat_match: false,
            },
            mix_plan: None,
            warning: None,
            fallback_reason: None,
        }
    }

    fn load_op(purpose: LoadPurpose, deck: usize, track_id: usize) -> LoadOp {
        LoadOp {
            purpose,
            deck,
            track_id,
            track: None,
            phase: LoadPhase::Loading { requested: true },
            last_alert: None,
        }
    }

    fn completed_transition(to_deck: usize, beat_match: bool) -> ActiveTransition {
        let from_deck = 1 - to_deck;
        ActiveTransition {
            driver: TransitionDriver::new(
                Some(1),
                2,
                TransitionPlan {
                    mode: ArmMode::PhrasePlan,
                    start: 2.0,
                    end: 6.0,
                    swap: None,
                    in_point: 0.0,
                    beat_match,
                },
            ),
            from: ActiveTrack {
                deck: from_deck,
                track_id: 1,
                duration: 10.0,
            },
            to: PreloadedTrack {
                deck: to_deck,
                track_id: 2,
                duration: 10.0,
            },
            from_x: crossfader_side(from_deck),
            to_x: crossfader_side(to_deck),
            saved_low: [1.0, 1.0],
            swap_progress: None,
        }
    }

    #[test]
    fn keylock_is_on_both_decks_at_startup_and_through_load_and_transition() {
        with_headless_playback(|playback| {
            assert!(playback.decks[0].keylock.get_bool());
            assert!(playback.decks[1].keylock.get_bool());
            playback.finish_load(load_op(LoadPurpose::Play, 0, 1), 10.0);
            playback.finish_transition(completed_transition(1, true));
            assert!(playback.decks[0].keylock.get_bool());
            assert!(playback.decks[1].keylock.get_bool());
        });
    }

    #[test]
    fn transition_completion_starts_tempo_reset_on_the_incoming_deck() {
        with_headless_playback(|playback| {
            playback.decks[0].rate.set(0.2);
            playback.decks[0].rate_reset.set_bool(false);
            playback.decks[1].rate.set(0.05);
            playback.decks[1].rate_reset.set_bool(false);
            playback.finish_transition(completed_transition(1, true));
            assert!(!playback.decks[0].rate_reset.get_bool());
            assert_eq!(playback.decks[0].rate.get(), 0.2);
            assert!(playback.decks[1].rate_reset.get_bool());
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            while playback.decks[1].rate.get() != 0.0 || playback.decks[1].rate_reset.get_bool() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "tempo reset did not return to 0%: rate={}",
                    playback.decks[1].rate.get()
                );
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert!(!playback.decks[1].rate_reset.get_bool());
        });
    }

    #[test]
    fn loading_a_track_resets_the_decks_rate_to_zero() {
        with_headless_playback(|playback| {
            let purposes = [
                LoadPurpose::Play,
                LoadPurpose::Preload,
                LoadPurpose::Arm(Box::new(phrase_plan(2.0, 6.0, None))),
            ];
            for (index, purpose) in purposes.into_iter().enumerate() {
                let deck = index % 2;
                playback.decks[deck].rate.set(0.5);
                playback.decks[deck].rate_reset.set_bool(true);
                playback.decks[deck].beatsync.set_bool(true);
                playback.finish_load(load_op(purpose, deck, 1 + index), 10.0);
                assert_eq!(playback.decks[deck].rate.get(), 0.0);
                assert!(!playback.decks[deck].rate_reset.get_bool());
                assert!(!playback.decks[deck].beatsync.get_bool());
            }
        });
    }

    #[test]
    fn beat_match_clears_tempo_reset_and_releases_beatsync_afterwards() {
        with_headless_playback(|playback| {
            playback.decks[1].rate.set(0.05);
            playback.decks[1].rate_reset.set_bool(true);
            playback.decks[1].beatsync.set_bool(true);
            let plan = ResolvedArm {
                plan: TransitionPlan {
                    mode: ArmMode::PhrasePlan,
                    start: 2.0,
                    end: 6.0,
                    swap: None,
                    in_point: 0.0,
                    beat_match: true,
                },
                mix_plan: None,
                warning: None,
                fallback_reason: None,
            };
            let mut driver = TransitionDriver::new(Some(1), 2, plan.plan);
            let tick = driver.update(2.0, true, 0.0);
            playback.begin_mix(
                driver,
                ActiveTrack {
                    deck: 0,
                    track_id: 1,
                    duration: 10.0,
                },
                PreloadedTrack {
                    deck: 1,
                    track_id: 2,
                    duration: 10.0,
                },
                tick,
            );
            assert!(!playback.decks[1].rate_reset.get_bool());
            assert!(playback.decks[1].beatsync.get_bool());
            let transition = playback.transition.take().expect("transition running");
            playback.finish_transition(transition);
            assert!(!playback.decks[1].beatsync.get_bool());
            assert!(playback.decks[1].rate_reset.get_bool());
        });
    }

    #[test]
    fn non_beat_matched_pair_never_inherits_a_previous_rate() {
        with_headless_playback(|playback| {
            playback.decks[1].rate.set(0.5);
            playback.decks[1].rate_reset.set_bool(true);
            playback.finish_load(load_op(LoadPurpose::Preload, 1, 2), 10.0);
            let plan = ResolvedArm {
                plan: TransitionPlan {
                    mode: ArmMode::DefaultFade,
                    start: 2.0,
                    end: 4.0,
                    swap: None,
                    in_point: 0.0,
                    beat_match: false,
                },
                mix_plan: None,
                warning: None,
                fallback_reason: None,
            };
            let mut driver = TransitionDriver::new(Some(1), 2, plan.plan);
            let tick = driver.update(2.0, true, 0.0);
            playback.begin_mix(
                driver,
                ActiveTrack {
                    deck: 0,
                    track_id: 1,
                    duration: 10.0,
                },
                PreloadedTrack {
                    deck: 1,
                    track_id: 2,
                    duration: 10.0,
                },
                tick,
            );
            assert_eq!(playback.decks[1].rate.get(), 0.0);
            assert!(!playback.decks[1].rate_reset.get_bool());
            assert!(!playback.decks[1].beatsync.get_bool());
        });
    }

    #[test]
    fn deck_sides_match_open_dj_crossfader_orientation() {
        assert_eq!(crossfader_side(0), -1.0);
        assert_eq!(crossfader_side(1), 1.0);
    }

    #[test]
    fn master_gain_and_levels_use_open_dj_controls() {
        with_headless_playback(|playback| {
            assert!((playback.set_master_gain(0.8).expect("gain applied") - 0.8).abs() < 1e-9);
            assert!((playback.master_gain.get() - 0.8).abs() < 1e-9);
            let error = playback.set_master_gain(1.5).expect_err("out of range");
            assert_eq!(error.code, "invalid_request");
            playback.transport = Transport::Playing;
            playback.active = Some(ActiveTrack {
                deck: 0,
                track_id: 1,
                duration: 10.0,
            });
            playback.decks[0].play.set_bool(true);
            let expected = MasterLevelsEvent {
                left: 0.62,
                right: 0.48,
            };
            // The openDJ engine thread can refresh the VU controls while this
            // test forces them, so retry until a read lands on the forced pair.
            let mut levels = None;
            for _ in 0..100 {
                playback.vu_left.force(expected.left);
                playback.vu_right.force(expected.right);
                playback.clock += MASTER_LEVEL_EVENT_INTERVAL_SECONDS + 0.01;
                playback.emit_levels_if_due();
                levels = playback.take_events().into_iter().find_map(|event| match event {
                    PlaybackEvent::MasterLevels(levels) => Some(levels),
                    _ => None,
                });
                if levels == Some(expected) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            assert_eq!(levels.expect("master levels event"), expected);
            playback.tick(0.01);
            assert!(playback.take_events().iter().all(|event| !matches!(
                event,
                PlaybackEvent::MasterLevels(_)
            )));
        });
    }

    #[test]
    fn ramp_progress_clamps_at_its_endpoints() {
        assert_eq!(ramp_progress(0.0, 1.0), 0.0);
        assert_eq!(ramp_progress(0.5, 1.0), 0.5);
        assert_eq!(ramp_progress(2.0, 1.0), 1.0);
        assert_eq!(ramp_progress(0.0, 0.0), 1.0);
        assert_eq!(ramp_value(1.0, 0.0, 0.25), 0.75);
        assert_eq!(position_seconds(0.5, 10.0), 5.0);
        assert_eq!(position_seconds(-1.0, 10.0), 0.0);
        assert_eq!(position_seconds(2.0, 10.0), 10.0);
    }

    #[test]
    fn pause_fade_ramps_volume_through_the_production_path() {
        with_headless_playback(|playback| {
            playback.transport = Transport::Playing;
            playback.active = Some(ActiveTrack {
                deck: 0,
                track_id: 1,
                duration: 10.0,
            });
            playback.decks[0].play.set_bool(true);
            playback.decks[0].volume.set(1.0);
            playback.pause().expect("pause starts a fade");

            playback.tick(PAUSE_FADE_SECONDS / 2.0);
            assert!((playback.decks[0].volume.get() - 0.5).abs() < 1e-9);
            assert_eq!(playback.transport, Transport::Playing);

            playback.tick(PAUSE_FADE_SECONDS);
            assert_eq!(playback.decks[0].volume.get(), 0.0);
            assert_eq!(playback.transport, Transport::Paused);
            assert!(!playback.decks[0].play.get_bool());
        });
    }

    #[test]
    fn disarm_clears_the_armed_preloaded_transition_before_it_fires() {
        with_headless_playback(|playback| {
            let plan = phrase_plan(2.0, 6.0, None);
            playback.transport = Transport::Playing;
            playback.active = Some(ActiveTrack {
                deck: 0,
                track_id: 1,
                duration: 10.0,
            });
            playback.preloaded = Some(PreloadedTrack {
                deck: 1,
                track_id: 2,
                duration: 10.0,
            });
            playback.armed = Some(TransitionDriver::new(Some(1), 2, plan.plan));
            playback.decks[0].play.set_bool(true);
            playback.decks[0].playposition.set(0.5);

            let state = playback.disarm().expect("disarm succeeds");
            assert_eq!(state.preloaded_track_id, None);
            assert_eq!(state.track_id, Some(1));
            assert!(playback.armed.is_none());
            assert!(playback.preloaded.is_none());

            playback.tick(0.01);
            assert!(playback.transition.is_none());
            assert!(playback
                .take_events()
                .iter()
                .all(|event| !matches!(
                    event,
                    PlaybackEvent::TransitionProgress(_) | PlaybackEvent::TransitionFinished(_)
                )));
        });
    }

    #[test]
    fn bass_swap_kills_incoming_low_ramps_over_and_restores_both_decks() {
        with_headless_playback(|playback| {
            let plan = phrase_plan(2.0, 6.0, Some(4.0));
            playback.transport = Transport::Playing;
            playback.active = Some(ActiveTrack {
                deck: 0,
                track_id: 1,
                duration: 10.0,
            });
            playback.preloaded = Some(PreloadedTrack {
                deck: 1,
                track_id: 2,
                duration: 10.0,
            });
            playback.decks[0].play.set_bool(true);
            playback.armed = Some(TransitionDriver::new(Some(1), 2, plan.plan));
            let low = |playback: &Playback, deck: usize| playback.decks[deck].eq_low.get();
            assert_eq!((low(playback, 0), low(playback, 1)), (1.0, 1.0));

            // Mix starts: outgoing keeps its bass, incoming low is killed.
            playback.decks[0].playposition.set(2.0 / 10.0);
            playback.tick(0.01);
            assert_eq!(low(playback, 0), 1.0);
            assert_eq!(low(playback, 1), 0.0);

            // Halfway through the swap ramp: both lows at half.
            playback.decks[0].playposition.set(4.0 / 10.0);
            playback.tick(0.01);
            assert!((low(playback, 0) - 0.5).abs() < 1e-9);
            assert!((low(playback, 1) - 0.5).abs() < 1e-9);

            // After the swap: bass is fully on the incoming deck.
            playback.decks[0].playposition.set(5.0 / 10.0);
            playback.tick(0.01);
            assert_eq!(low(playback, 0), 0.0);
            assert_eq!(low(playback, 1), 1.0);

            // Mix ends: both EQs restored to their saved values.
            playback.decks[0].playposition.set(6.0 / 10.0);
            playback.tick(0.01);
            assert_eq!(low(playback, 0), 1.0);
            assert_eq!(low(playback, 1), 1.0);
        });
    }
}
