//! UI-owned state: the latest Session and Library snapshots, the Brain link,
//! local search/sort controls and failure status.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use autodj_protocol::{
    AnalysisStatus, IMPORT_LIBRARY_METHOD, ImportLibraryRequest, LibrarySnapshot, LibraryTrack,
    OrderMode, PreloadLock, REANALYSE_TRACKS_METHOD, ReanalyseTracksRequest, RequestId,
    SessionSnapshot, TransportState,
};
use rune::{AppHandle, FileDialogOptions, TextEdit, Tx};

use crate::brain::{BrainEvent, BrainLink};

const NOTICE_LIFETIME: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum NoticeKey {
    Message(String),
    Request(RequestId),
}

struct Notice {
    key: NoticeKey,
    expires_at: Instant,
    expired: bool,
}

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LibrarySortColumn {
    Title,
    Artist,
    Duration,
    Bpm,
    Key,
    Energy,
    Status,
}

impl LibrarySortColumn {
    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Title => "title",
            Self::Artist => "artist",
            Self::Duration => "length",
            Self::Bpm => "bpm",
            Self::Key => "key",
            Self::Energy => "energy",
            Self::Status => "status",
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Title => "Title",
            Self::Artist => "Artist",
            Self::Duration => "Length",
            Self::Bpm => "BPM",
            Self::Key => "Key",
            Self::Energy => "Energy",
            Self::Status => "Status",
        }
    }
}

pub struct State {
    pub connection: ConnectionState,
    pub snapshot: SessionSnapshot,
    pub library: LibrarySnapshot,
    pub(crate) search: TextEdit,
    pub(crate) sort_column: LibrarySortColumn,
    pub(crate) sort_ascending: bool,
    pub(crate) action_error: Option<String>,
    pub(crate) response_errors: BTreeMap<RequestId, String>,
    pub(crate) next_request_id: u64,
    pub(crate) link: Option<BrainLink>,
    pub(crate) fixture: bool,
    pub(crate) brain_path: Option<PathBuf>,
    spawning: bool,
    notices: Vec<Notice>,
    notice_timer: bool,
    handle: Option<AppHandle<State>>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            connection: ConnectionState::Connecting,
            snapshot: empty_snapshot(),
            library: LibrarySnapshot::default(),
            search: TextEdit::new(""),
            sort_column: LibrarySortColumn::Title,
            sort_ascending: true,
            action_error: None,
            response_errors: BTreeMap::new(),
            next_request_id: 1,
            link: None,
            fixture: false,
            brain_path: None,
            spawning: false,
            notices: Vec::new(),
            notice_timer: false,
            handle: None,
        }
    }
}

impl State {
    pub fn is_fixture(&self) -> bool {
        self.fixture
    }

    /// Whether a diagnostic is still inside its on-screen lifetime.
    pub(crate) fn notice_visible(&self, key: &NoticeKey) -> bool {
        if self.fixture {
            return true;
        }
        self.notices
            .iter()
            .find(|notice| notice.key == *key)
            .is_none_or(|notice| !notice.expired)
    }

    fn sync_notices(&mut self) {
        let mut keys: Vec<NoticeKey> = self
            .snapshot
            .warnings
            .iter()
            .map(|warning| NoticeKey::Message(warning.message.clone()))
            .collect();
        if let Some(warning) = self
            .snapshot
            .transition
            .as_ref()
            .and_then(|transition| transition.warning.as_ref())
            && !keys.contains(&NoticeKey::Message(warning.clone()))
        {
            keys.push(NoticeKey::Message(warning.clone()));
        }
        keys.extend(
            self.snapshot
                .errors
                .iter()
                .map(|error| NoticeKey::Message(error.message.clone())),
        );
        if let Some(error) = &self.action_error {
            keys.push(NoticeKey::Message(error.clone()));
        }
        keys.extend(
            self.response_errors
                .keys()
                .map(|id| NoticeKey::Request(*id)),
        );
        self.notices.retain(|notice| keys.contains(&notice.key));
        let mut added = false;
        for key in keys {
            if !self.notices.iter().any(|notice| notice.key == key) {
                self.notices.push(Notice {
                    key,
                    expires_at: Instant::now() + NOTICE_LIFETIME,
                    expired: false,
                });
                added = true;
            }
        }
        if added {
            let next = self
                .notices
                .iter()
                .filter(|notice| !notice.expired)
                .map(|notice| notice.expires_at)
                .min();
            if let Some(deadline) = next {
                self.schedule_notice_timer(deadline.saturating_duration_since(Instant::now()));
            }
        }
    }

    fn schedule_notice_timer(&mut self, wait: Duration) {
        if self.notice_timer {
            return;
        }
        let Some(handle) = self.handle.clone() else {
            return;
        };
        self.notice_timer = true;
        let spawned = thread::Builder::new()
            .name("notice-timer".into())
            .spawn(move || {
                thread::sleep(wait);
                handle.update(|state: &mut State, tx: &mut Tx| {
                    state.notice_timer = false;
                    let changed = state.expire_notices_at(Instant::now());
                    if changed {
                        tx.instant();
                    }
                    let next = state
                        .notices
                        .iter()
                        .filter(|notice| !notice.expired)
                        .map(|notice| notice.expires_at)
                        .min();
                    if let Some(deadline) = next {
                        state.schedule_notice_timer(
                            deadline.saturating_duration_since(Instant::now()),
                        );
                    }
                });
            });
        if spawned.is_err() {
            self.notice_timer = false;
        }
    }

    fn expire_notices_at(&mut self, now: Instant) -> bool {
        let mut changed = false;
        for notice in &mut self.notices {
            if !notice.expired && notice.expires_at <= now {
                notice.expired = true;
                changed = true;
            }
        }
        changed
    }

    #[allow(dead_code)] // Test helper for exercising the search filter headlessly.
    pub fn set_search(&mut self, query: &str) {
        self.search = TextEdit::new(query);
    }

    pub fn toggle_sort(&mut self, column: LibrarySortColumn) {
        if self.sort_column == column {
            self.sort_ascending = !self.sort_ascending;
        } else {
            self.sort_column = column;
            self.sort_ascending = true;
        }
    }

    /// Library tracks after the title/artist search filter, in header sort order.
    pub fn visible_library_tracks(&self) -> Vec<&LibraryTrack> {
        let query = self.search.text.trim().to_lowercase();
        let mut tracks: Vec<&LibraryTrack> = self
            .library
            .tracks
            .iter()
            .filter(|track| {
                query.is_empty()
                    || track.title.to_lowercase().contains(&query)
                    || track
                        .artist
                        .as_deref()
                        .is_some_and(|artist| artist.to_lowercase().contains(&query))
            })
            .collect();
        let ascending = self.sort_ascending;
        tracks.sort_by(|a, b| {
            let ordering = match self.sort_column {
                LibrarySortColumn::Title => a.title.to_lowercase().cmp(&b.title.to_lowercase()),
                LibrarySortColumn::Artist => a
                    .artist
                    .as_deref()
                    .unwrap_or("")
                    .to_lowercase()
                    .cmp(&b.artist.as_deref().unwrap_or("").to_lowercase()),
                LibrarySortColumn::Duration => a.duration.total_cmp(&b.duration),
                LibrarySortColumn::Bpm => a.bpm.total_cmp(&b.bpm),
                LibrarySortColumn::Key => a.key.cmp(&b.key),
                LibrarySortColumn::Energy => {
                    energy_rank(a.energy_rating).cmp(&energy_rank(b.energy_rating))
                }
                LibrarySortColumn::Status => {
                    status_rank(&a.analysis_status).cmp(&status_rank(&b.analysis_status))
                }
            };
            if ascending {
                ordering
            } else {
                ordering.reverse()
            }
        });
        tracks
    }

    pub(crate) fn send_intent(&mut self, method: &str, params: serde_json::Value) {
        if self.fixture {
            return;
        }
        let Some(link) = self.link.as_mut() else {
            return;
        };
        let id = self.next_request_id;
        self.next_request_id += 1;
        if let Err(error) = link.send_request(id, method, params) {
            self.action_error = Some(error);
            self.sync_notices();
        }
    }

    pub fn import_paths(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        let paths: Vec<String> = paths
            .into_iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        let params = serde_json::to_value(ImportLibraryRequest { paths })
            .expect("import_library params serialize");
        self.send_intent(IMPORT_LIBRARY_METHOD, params);
    }

    pub(crate) fn pick_import_files(&mut self, tx: &mut Tx) {
        let options = FileDialogOptions {
            title: "Add songs".into(),
            ..Default::default()
        }
        .filter(
            "Audio and playlists",
            &[
                "mp3", "wav", "flac", "ogg", "m4a", "aac", "opus", "m3u", "m3u8",
            ],
        );
        tx.open_files(options, |state: &mut State, result, _| match result {
            Ok(Some(paths)) => state.import_paths(paths),
            Ok(None) => {}
            Err(error) => {
                state.action_error = Some(format!("File dialog unavailable: {error}"));
                state.sync_notices();
            }
        });
    }

    pub(crate) fn pick_import_folder(&mut self, tx: &mut Tx) {
        let options = FileDialogOptions {
            title: "Add folder".into(),
            ..Default::default()
        };
        tx.open_folder(options, |state: &mut State, result, _| match result {
            Ok(Some(path)) => state.import_paths(vec![path]),
            Ok(None) => {}
            Err(error) => {
                state.action_error = Some(format!("Folder dialog unavailable: {error}"));
                state.sync_notices();
            }
        });
    }

    pub fn request_reanalyse(&mut self, track_id: usize) {
        let params = serde_json::to_value(ReanalyseTracksRequest {
            track_ids: vec![track_id],
        })
        .expect("reanalyse_tracks params serialize");
        self.send_intent(REANALYSE_TRACKS_METHOD, params);
    }

    /// Starts the Brain link on a background thread and routes its events into `handle`.
    pub fn start_connection(&mut self, handle: AppHandle<State>) {
        if self.fixture || self.link.is_some() || self.spawning {
            return;
        }
        self.spawning = true;
        self.handle = Some(handle.clone());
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
                self.sync_notices();
                if !matches!(self.connection, ConnectionState::Connected) {
                    self.connection = ConnectionState::Connected;
                }
                true
            }
            BrainEvent::LibrarySnapshot(library) => {
                if matches!(self.connection, ConnectionState::Failed { .. }) {
                    return false;
                }
                self.library = library;
                if !matches!(self.connection, ConnectionState::Connected) {
                    self.connection = ConnectionState::Connected;
                }
                true
            }
            BrainEvent::Response { id, result } => {
                let cleared_local = self.action_error.take().is_some();
                let changed = match result {
                    Ok(_) => self.response_errors.remove(&id).is_some(),
                    Err(error) => {
                        self.response_errors
                            .insert(id, format!("{}: {}", error.code, error.message));
                        true
                    }
                };
                if changed || cleared_local {
                    self.sync_notices();
                }
                changed || cleared_local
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

fn energy_rank(rating: Option<u8>) -> i16 {
    rating.map_or(-1, i16::from)
}

fn status_rank(status: &AnalysisStatus) -> u8 {
    match status {
        AnalysisStatus::Unanalysed => 0,
        AnalysisStatus::Analysing { .. } => 1,
        AnalysisStatus::Analysed => 2,
        AnalysisStatus::Failed { .. } => 3,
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

#[cfg(test)]
mod tests {
    use super::*;
    use autodj_protocol::{Diagnostic, ResponseError};

    fn warning(message: &str) -> Diagnostic {
        Diagnostic {
            code: "analysis_failed".into(),
            message: message.into(),
            track_id: None,
            path: None,
        }
    }

    fn response_error(id: RequestId, code: &str, message: &str) -> BrainEvent {
        BrainEvent::Response {
            id,
            result: Err(ResponseError {
                code: code.into(),
                message: message.into(),
            }),
        }
    }

    fn response_ok(id: RequestId) -> BrainEvent {
        BrainEvent::Response {
            id,
            result: Ok(serde_json::json!({})),
        }
    }

    #[test]
    fn diagnostics_hide_after_their_lifetime_and_return_when_readded() {
        let mut first = empty_snapshot();
        first.warnings.push(warning("bad import"));
        let mut state = State::default();
        state.apply_event(BrainEvent::Snapshot(first.clone()));
        assert!(state.notice_visible(&NoticeKey::Message("bad import".into())));
        let expires = state.notices[0].expires_at;
        assert!(!state.expire_notices_at(expires - Duration::from_millis(1)));
        assert!(state.notice_visible(&NoticeKey::Message("bad import".into())));
        assert!(state.expire_notices_at(expires));
        assert!(!state.notice_visible(&NoticeKey::Message("bad import".into())));

        state.apply_event(BrainEvent::Snapshot(empty_snapshot()));
        state.apply_event(BrainEvent::Snapshot(first));
        assert!(state.notice_visible(&NoticeKey::Message("bad import".into())));
    }

    #[test]
    fn out_of_order_responses_keep_errors_keyed_by_request() {
        let mut state = State::default();
        assert!(state.apply_event(response_error(
            1,
            "invalid_request",
            "queue position out of range",
        )));
        assert!(state.apply_event(response_error(2, "busy", "an import is already running")));
        assert!(state.notice_visible(&NoticeKey::Request(1)));
        assert!(state.notice_visible(&NoticeKey::Request(2)));

        assert!(state.apply_event(response_ok(2)));
        assert!(state.notice_visible(&NoticeKey::Request(1)));
        assert!(!state.response_errors.contains_key(&2));
        assert!(
            !state
                .notices
                .iter()
                .any(|notice| notice.key == NoticeKey::Request(2))
        );

        assert!(!state.apply_event(response_ok(99)));
        assert!(state.notice_visible(&NoticeKey::Request(1)));

        assert!(state.apply_event(response_ok(1)));
        assert!(state.response_errors.is_empty());
        assert!(
            !state
                .notices
                .iter()
                .any(|notice| notice.key == NoticeKey::Request(1))
        );
    }
}
