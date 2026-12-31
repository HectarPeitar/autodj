//! UI-owned state: the latest Session snapshot, the Brain link, and failure status.

use std::path::PathBuf;
use std::thread;

use autodj_protocol::{OrderMode, PreloadLock, SessionSnapshot, TransportState};
use rune::AppHandle;

use crate::brain::{BrainEvent, BrainLink};

#[derive(Debug, Clone, PartialEq)]
pub enum ConnectionState {
    Connecting,
    Connected,
    Failed { code: &'static str, message: String },
}

impl ConnectionState {
    pub fn status_label(&self) -> &'static str {
        match self {
            Self::Connecting => "Connecting…",
            Self::Connected => "Connected",
            Self::Failed { .. } => "Stopped",
        }
    }
}

pub struct State {
    pub connection: ConnectionState,
    pub snapshot: SessionSnapshot,
    pub(crate) link: Option<BrainLink>,
    pub(crate) fixture: bool,
    pub(crate) brain_path: Option<PathBuf>,
    spawning: bool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            connection: ConnectionState::Connecting,
            snapshot: empty_snapshot(),
            link: None,
            fixture: false,
            brain_path: None,
            spawning: false,
        }
    }
}

impl State {
    pub fn is_fixture(&self) -> bool {
        self.fixture
    }

    /// Starts the Brain link on a background thread and routes its events into `handle`.
    pub fn start_connection(&mut self, handle: AppHandle<State>) {
        if self.fixture || self.link.is_some() || self.spawning {
            return;
        }
        self.spawning = true;
        let brain_path = self.brain_path.clone();
        let spawn_handle = handle.clone();
        let spawned = thread::Builder::new()
            .name("brain-spawn".into())
            .spawn(move || {
                let sink_handle = spawn_handle.clone();
                let sink = Box::new(move |event: BrainEvent| {
                    let handle = sink_handle.clone();
                    handle.update(move |state, tx| {
                        if state.apply_event(event) {
                            tx.instant();
                        }
                    });
                });
                let result = match brain_path {
                    Some(path) => BrainLink::spawn_at(path, sink),
                    None => BrainLink::spawn(sink),
                };
                spawn_handle.update(move |state, tx| {
                    if state.apply_spawn(result) {
                        tx.instant();
                    }
                });
            });
        if let Err(error) = spawned {
            self.spawning = false;
            self.connection = ConnectionState::Failed {
                code: "link_error",
                message: format!("failed to start the Brain connector: {error}"),
            };
        }
    }

    fn apply_spawn(&mut self, result: Result<BrainLink, String>) -> bool {
        self.spawning = false;
        match result {
            Ok(link) => {
                if self.fixture || matches!(self.connection, ConnectionState::Failed { .. }) {
                    link.shutdown_in_background();
                    return false;
                }
                self.link = Some(link);
                false
            }
            Err(message) => {
                if matches!(self.connection, ConnectionState::Failed { .. }) {
                    return false;
                }
                self.connection = ConnectionState::Failed {
                    code: "link_error",
                    message,
                };
                true
            }
        }
    }

    /// Applies a Brain event; returns whether the view changed.
    pub fn apply_event(&mut self, event: BrainEvent) -> bool {
        match event {
            BrainEvent::Connected => match self.connection {
                ConnectionState::Connecting => {
                    self.connection = ConnectionState::Connected;
                    true
                }
                _ => false,
            },
            BrainEvent::Snapshot(snapshot) => {
                if matches!(self.connection, ConnectionState::Failed { .. }) {
                    return false;
                }
                self.snapshot = snapshot;
                if !matches!(self.connection, ConnectionState::Connected) {
                    self.connection = ConnectionState::Connected;
                }
                true
            }
            BrainEvent::Failed { code, message } => {
                if matches!(self.connection, ConnectionState::Failed { .. }) {
                    return false;
                }
                self.retire_link();
                self.connection = ConnectionState::Failed { code, message };
                true
            }
        }
    }

    fn retire_link(&mut self) {
        if let Some(link) = self.link.take() {
            link.shutdown_in_background();
        }
    }

    /// Ends the Session link and reaps the Brain on app close.
    pub fn shutdown(&mut self) {
        self.spawning = false;
        if let Some(mut link) = self.link.take() {
            link.shutdown();
        }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub fn empty_snapshot() -> SessionSnapshot {
    SessionSnapshot {
        pool: Vec::new(),
        queue: Vec::new(),
        pins: Vec::new(),
        track_features: Vec::new(),
        current_track_id: None,
        next_track_id: None,
        playback_state: TransportState::Stopped,
        order_mode: OrderMode::EnergyAware,
        planned_length_seconds: None,
        pass_number: 0,
        fresh_pass_active: false,
        preload_lock: PreloadLock {
            active: false,
            track_id: None,
        },
        transition: None,
        import_progress: None,
        analysis_progress: Vec::new(),
        warnings: Vec::new(),
        errors: Vec::new(),
        log_directory: None,
    }
}
