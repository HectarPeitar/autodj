//! Headless playback on two openDJ decks driven through controls only.
//!
//! All real-time audio stays in openDJ's `AudioEngine`; this module owns the
//! control state machine (load/preload, fades, transitions and events) and is
//! ticked by the sidecar's control loop.

use std::sync::Arc;

use autodj_protocol::{
    ArmMode, ArmResponse, AudioErrorEvent, PlaybackPositionEvent, PlaybackStateEvent, SeekResponse,
    TrackFinishedEvent, TransitionFinishedEvent, TransitionProgressEvent, TransportState,
};
use opendj_control::{ControlHandle, ControlRegistry};
use opendj_engine::{AudioEngine, AudioSetup, LoadedTracks, Track, deck_group, loader};

use crate::transition::{DriverPhase, DriverTick, ResolvedArm, TransitionDriver};

/// Slight fade for pause and resume.
pub const PAUSE_FADE_SECONDS: f64 = 0.08;
/// Fade out when Stop ends the Session.
pub const STOP_FADE_SECONDS: f64 = 1.5;
/// Quick fade when the link to Brain closes or breaks.
pub const LINK_LOSS_FADE_SECONDS: f64 = 0.2;

const POSITION_EVENT_INTERVAL_SECONDS: f64 = 0.1;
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
}

impl Deck {
    fn new(registry: &ControlRegistry, index: usize) -> Result<Self, String> {
        let group = deck_group(index);
        let get = |key: &str| {
            registry
                .get(&group, key)
                .ok_or_else(|| format!("missing engine control {group},{key}"))
        };
        Ok(Self {
            play: get("play")?,
            playposition: get("playposition")?,
            duration: get("duration")?,
            track_loaded: get("track_loaded")?,
            volume: get("volume")?,
            eject: get("eject")?,
            beatsync: get("beatsync")?,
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
}

/// The built-in deck/mixer controller around openDJ's `AudioEngine`.
pub struct Playback {
    engine: AudioEngine,
    loaded: LoadedTracks,
    decks: [Deck; DECKS],
    crossfader: ControlHandle,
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
        let loaded = engine.loaded_tracks();
        let decks = [Deck::new(&registry, 0)?, Deck::new(&registry, 1)?];
        let playback = Self {
            engine,
            loaded,
            decks,
            crossfader,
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
        };
        playback.crossfader.force(side(0));
        Ok(playback)
    }

    pub fn take_events(&mut self) -> Vec<PlaybackEvent> {
        std::mem::take(&mut self.events)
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
        self.transition = None;
        self.armed = None;
        self.pause_ramp = None;
        self.stop_fade = None;
        for deck in &self.decks {
            deck.play.set_bool(false);
        }
        self.crossfader.force(side(0));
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
        self.crossfader.force(side(incoming));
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
            plan: None,
            warning: None,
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
        self.transition = None;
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
        self.transition = None;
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
        self.decks[deck].volume.set(1.0);
        self.decks[deck].playposition.set(0.0);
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
        let progress = if ramp.duration <= 0.0 {
            1.0
        } else {
            (ramp.elapsed / ramp.duration).clamp(0.0, 1.0)
        };
        let value = ramp.from + (ramp.to - ramp.from) * progress;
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
        let duration = active.duration.max(0.0);
        (self.decks[active.deck].playposition.get().clamp(0.0, 1.0) * duration).clamp(0.0, duration)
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
        self.decks[to.deck].play.set_bool(true);
        if beat_match {
            self.decks[to.deck].beatsync.set(1.0);
        }
        let from_x = self.crossfader.get();
        let to_x = side(to.deck);
        self.crossfader
            .force(from_x + (to_x - from_x) * tick.progress);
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
        let x = transition.from_x + (transition.to_x - transition.from_x) * tick.progress;
        self.crossfader.force(x);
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
        self.decks[transition.from.deck].play.set_bool(false);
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
        let position = (self.decks[active.deck].playposition.get().clamp(0.0, 1.0) * duration)
            .clamp(0.0, duration);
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
                let position = (self.decks[active.deck].playposition.get().clamp(0.0, 1.0)
                    * duration)
                    .clamp(0.0, duration);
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
        plan: resolved.mix_plan,
        warning: resolved.warning,
    }
}

fn side(deck: usize) -> f64 {
    if deck == 0 { -1.0 } else { 1.0 }
}

fn advance_all_ramp(ramp: &mut AllRamp, decks: &[Deck; DECKS], dt: f64) -> bool {
    ramp.elapsed += dt;
    let progress = if ramp.duration <= 0.0 {
        1.0
    } else {
        (ramp.elapsed / ramp.duration).clamp(0.0, 1.0)
    };
    for (index, deck) in decks.iter().enumerate() {
        deck.volume.set(ramp.from[index] * (1.0 - progress));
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
    use super::*;

    #[test]
    fn deck_sides_match_open_dj_crossfader_orientation() {
        assert_eq!(side(0), -1.0);
        assert_eq!(side(1), 1.0);
    }

    #[test]
    fn ramps_clamp_at_their_endpoints() {
        let clamp = |from: f64, to: f64, elapsed: f64, duration: f64| {
            let p = if duration <= 0.0 {
                1.0
            } else {
                (elapsed / duration).clamp(0.0, 1.0)
            };
            from + (to - from) * p
        };
        assert_eq!(clamp(1.0, 0.0, 0.0, 1.0), 1.0);
        assert_eq!(clamp(1.0, 0.0, 0.5, 1.0), 0.5);
        assert_eq!(clamp(1.0, 0.0, 2.0, 1.0), 0.0);
        assert_eq!(clamp(0.0, 1.0, 0.0, 0.0), 1.0);
    }
}
