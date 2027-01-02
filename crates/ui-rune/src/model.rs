//! UI-owned state: the latest Session and Library snapshots, the Brain link,
//! local search/sort controls and failure status.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use autodj_protocol::{
    ADD_TO_CRATE_METHOD, ADD_TO_QUEUE_METHOD, AddToQueueRequest, AnalysisStatus,
    CREATE_CRATE_METHOD, CoverArt, Crate, CrateTracksRequest, CreateCrateRequest,
    DEFAULT_MASTER_GAIN, DELETE_CRATE_METHOD, DeleteCrateRequest, GET_TRACK_ART_METHOD,
    GET_TRACK_WAVEFORM_METHOD, IMPORT_LIBRARY_METHOD, ImportLibraryRequest, LibrarySnapshot,
    LibraryTrack, MOVE_QUEUE_ENTRY_METHOD, MasterGainRequest, MoveQueueEntryRequest, NEXT_METHOD,
    ORDER_QUEUE_METHOD, OrderMode, PAUSE_METHOD, PreloadLock, QUEUE_CRATE_METHOD,
    QueueCrateRequest, QueueEndBehavior, REANALYSE_TRACKS_METHOD, REMOVE_FROM_CRATE_METHOD,
    REMOVE_QUEUE_ENTRY_METHOD, RENAME_CRATE_METHOD, RESUME_METHOD, ReanalyseTracksRequest,
    RemoveQueueEntryRequest, RenameCrateRequest, RequestId, SET_MASTER_GAIN_METHOD,
    SET_PLANNED_LENGTH_METHOD, SET_QUEUE_END_BEHAVIOR_METHOD, START_METHOD, STOP_METHOD,
    SessionLiveEvent, SessionSnapshot, SetPlannedLengthRequest, SetQueueEndBehaviorRequest,
    TrackArtRequest, TrackArtResponse, TrackFeatures,
    TrackWaveformRequest, TrackWaveformResponse, TransitionState, TransitionStatus,
    TransportState,
};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use rune::{AppHandle, CloseResponse, FileDialogOptions, Mods, Pixels, TextEdit, Tx};

use crate::brain::{BrainEvent, BrainLink};
use crate::waveform::{CrossoverGeometry, WaveformSummary};

const NOTICE_LIFETIME: Duration = Duration::from_secs(5);
const NOT_ANALYSED_QUEUE_REASON: &str =
    "Songs need to be analysed before they can be added to the queue";
const ORDERING_DIALOG_MIN_VISIBLE_SECONDS: f64 = 0.5;
const CROSSOVER_BLEND_SECONDS: f64 = 0.4;
const START_EMPTY_QUEUE_WARNING: &str =
    "Queue is empty; open a Crate or add tracks to the Queue to start Automix";
const START_NEEDS_TWO_ANALYSED_WARNING: &str =
    "Add at least two analysed tracks to the Queue to start Automix";
const ORDER_NEEDS_TWO_ANALYSED_REASON: &str =
    "Order queue needs at least two analysed queued tracks";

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LibraryView {
    All,
    Crate(usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CrateDialog {
    Create { track_ids: Vec<usize> },
    Rename { crate_id: usize },
    Delete { crate_id: usize },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LibraryDrag {
    pub ids: Vec<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CrateDrag {
    pub crate_id: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct QueueDrag {
    pub track_id: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct OrderingDialog {
    pub(crate) deadline: Option<f64>,
    pub(crate) ordered: bool,
    pub(crate) order_request: Option<RequestId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StartSeed {
    pub(crate) request: RequestId,
    pub(crate) response_ok: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LingeringCrossover {
    pub(crate) transition: TransitionStatus,
    pub(crate) outgoing_id: usize,
    pub(crate) incoming_id: usize,
    pub(crate) outgoing_slot: usize,
    pub(crate) outgoing: TrackFeatures,
    pub(crate) incoming: TrackFeatures,
    pub(crate) geometry: CrossoverGeometry,
    pub(crate) playhead_u: f64,
    pub(crate) blend_started: Option<f64>,
    pub(crate) blend_progress: f32,
}

/// Tracks the current analysis batch across Library snapshots so the rail
/// shows cumulative progress instead of resetting on every track.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct AnalysisBatch {
    total: usize,
    done: usize,
    active: usize,
}

impl AnalysisBatch {
    pub(crate) fn observe(&mut self, active: usize) {
        if active == 0 {
            *self = Self::default();
        } else if self.active == 0 {
            self.total = active;
            self.done = 0;
            self.active = active;
        } else if active < self.active {
            self.done += self.active - active;
            self.active = active;
        } else if active > self.active {
            self.total += active - self.active;
            self.active = active;
        }
    }

    pub(crate) fn fraction(&self, active_progress_sum: f64, active_count: usize) -> f64 {
        if active_count == 0 {
            return 0.0;
        }
        let fraction = if self.total == 0 {
            active_progress_sum / active_count as f64
        } else {
            (self.done as f64 + active_progress_sum) / self.total as f64
        };
        fraction.clamp(0.0, 1.0)
    }
}

pub struct State {
    pub connection: ConnectionState,
    pub brain_version: Option<String>,
    pub snapshot: SessionSnapshot,
    pub library: LibrarySnapshot,
    pub(crate) analysis_batch: AnalysisBatch,
    pub live: Option<SessionLiveEvent>,
    pub(crate) art: BTreeMap<usize, Option<Pixels>>,
    pub(crate) pending_art: BTreeMap<RequestId, usize>,
    pub(crate) search: TextEdit,
    pub(crate) sort_column: LibrarySortColumn,
    pub(crate) sort_ascending: bool,
    pub(crate) selected_tracks: Vec<usize>,
    pub(crate) selection_anchor: Option<usize>,
    pub(crate) library_view: LibraryView,
    pub(crate) crate_menu_open: bool,
    pub(crate) crate_drop_hover: Option<usize>,
    pub(crate) queue_drop_hover: bool,
    pub(crate) queue_drop_hint: Option<(usize, bool)>,
    pub(crate) crate_dialog: Option<CrateDialog>,
    pub(crate) ordering_dialog: Option<OrderingDialog>,
    pub(crate) stop_confirmation: bool,
    pub(crate) close_confirmation: bool,
    pub(crate) settings_open: bool,
    pub(crate) ui_zoom: f32,
    pub(crate) planned_length_menu_open: bool,
    pub(crate) planned_length_dialog_open: bool,
    pub(crate) planned_length_input: TextEdit,
    pub(crate) start_seed: Option<StartSeed>,
    pub(crate) dialog_name: TextEdit,
    pub(crate) ordering_progress_phase: f32,
    pub(crate) start_request: Option<RequestId>,
    pub(crate) retry_start_after_snapshot: bool,
    pub(crate) action_error: Option<String>,
    pub(crate) response_errors: BTreeMap<RequestId, String>,
    pub(crate) waveforms: BTreeMap<usize, Option<WaveformSummary>>,
    pub(crate) pending_waveforms: BTreeMap<RequestId, usize>,
    pub(crate) lingering_crossover: Option<LingeringCrossover>,
    deck_lanes: [Option<usize>; 2],
    cancelled_lazy: BTreeSet<RequestId>,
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
            brain_version: None,
            snapshot: empty_snapshot(),
            library: LibrarySnapshot::default(),
            analysis_batch: AnalysisBatch::default(),
            live: None,
            art: BTreeMap::new(),
            pending_art: BTreeMap::new(),
            search: TextEdit::new(""),
            sort_column: LibrarySortColumn::Title,
            sort_ascending: true,
            selected_tracks: Vec::new(),
            selection_anchor: None,
            library_view: LibraryView::All,
            crate_menu_open: false,
            crate_drop_hover: None,
            queue_drop_hover: false,
            queue_drop_hint: None,
            crate_dialog: None,
            ordering_dialog: None,
            stop_confirmation: false,
            close_confirmation: false,
            settings_open: false,
            ui_zoom: 1.0,
            planned_length_menu_open: false,
            planned_length_dialog_open: false,
            planned_length_input: TextEdit::new(""),
            start_seed: None,
            dialog_name: TextEdit::new(""),
            ordering_progress_phase: 0.0,
            start_request: None,
            retry_start_after_snapshot: false,
            action_error: None,
            response_errors: BTreeMap::new(),
            waveforms: BTreeMap::new(),
            pending_waveforms: BTreeMap::new(),
            lingering_crossover: None,
            deck_lanes: [None, None],
            cancelled_lazy: BTreeSet::new(),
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

    /// Fixed left/top and right/bottom deck lanes, falling back to current/next
    /// slot order when a fixture or direct state setup did not track lanes yet.
    pub(crate) fn deck_slots(&self) -> [Option<usize>; 2] {
        let snapshot = &self.snapshot;
        if snapshot.current_track_id.is_none()
            && snapshot.next_track_id.is_none()
            && snapshot.playback_state == TransportState::Stopped
        {
            return [
                snapshot.queue.first().copied(),
                snapshot.queue.get(1).copied(),
            ];
        }
        let current = snapshot.current_track_id;
        let next = snapshot.next_track_id;
        if slots_match(self.deck_lanes, current, next) {
            self.deck_lanes
        } else {
            [current, next]
        }
    }

    pub(crate) fn slot_of(&self, track_id: usize) -> Option<usize> {
        self.deck_slots()
            .iter()
            .position(|slot| *slot == Some(track_id))
    }

    fn sync_deck_slots(&mut self, next_snapshot: &SessionSnapshot) {
        let old = self.deck_slots();
        let current = next_snapshot.current_track_id;
        let next = next_snapshot.next_track_id;
        if current.is_none() && next.is_none() {
            self.deck_lanes = [None, None];
            return;
        }
        if current == next && current.is_some() {
            self.deck_lanes = [current, next];
            return;
        }
        let cur_pos = current.and_then(|id| old.iter().position(|slot| *slot == Some(id)));
        let next_pos = next.and_then(|id| old.iter().position(|slot| *slot == Some(id)));
        let current_slot = match cur_pos {
            Some(slot) => slot,
            None => match next_pos {
                Some(slot) => 1 - slot,
                None if old[0].is_none() => 0,
                None if old[1].is_none() => 1,
                None => 0,
            },
        };
        let mut lanes = [None, None];
        if let Some(id) = current {
            lanes[current_slot] = Some(id);
        }
        if let Some(id) = next {
            lanes[1 - current_slot] = Some(id);
        }
        self.deck_lanes = lanes;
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

    #[cfg(test)]
    pub(crate) fn expire_notices_for_test(&mut self) {
        let now = self
            .notices
            .iter()
            .map(|notice| notice.expires_at)
            .max()
            .unwrap_or_else(Instant::now);
        self.expire_notices_at(now);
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

    pub fn clear_search(&mut self) {
        self.search = TextEdit::new("");
    }

    pub fn toggle_sort(&mut self, column: LibrarySortColumn) {
        if self.sort_column == column {
            self.sort_ascending = !self.sort_ascending;
        } else {
            self.sort_column = column;
            self.sort_ascending = true;
        }
    }

    pub(crate) fn current_crate(&self) -> Option<&Crate> {
        match self.library_view {
            LibraryView::All => None,
            LibraryView::Crate(crate_id) => self
                .library
                .crates
                .iter()
                .find(|crate_record| crate_record.crate_id == crate_id),
        }
    }

    fn track_in_view(&self, track_id: usize) -> bool {
        match self.library_view {
            LibraryView::All => self
                .library
                .tracks
                .iter()
                .any(|track| track.track_id == track_id),
            LibraryView::Crate(_) => self
                .current_crate()
                .is_some_and(|crate_record| crate_record.track_ids.contains(&track_id)),
        }
    }

    pub(crate) fn view_track_count(&self) -> usize {
        self.library
            .tracks
            .iter()
            .filter(|track| self.track_in_view(track.track_id))
            .count()
    }

    pub(crate) fn view_total_duration(&self) -> f64 {
        self.library
            .tracks
            .iter()
            .filter(|track| self.track_in_view(track.track_id))
            .map(|track| track.duration)
            .sum()
    }

    /// Library tracks in the active view after the title/artist search filter, in header sort order.
    pub fn visible_library_tracks(&self) -> Vec<&LibraryTrack> {
        let query = self.search.text.trim().to_lowercase();
        let mut tracks: Vec<&LibraryTrack> = self
            .library
            .tracks
            .iter()
            .filter(|track| {
                self.track_in_view(track.track_id)
                    && (query.is_empty()
                        || track.title.to_lowercase().contains(&query)
                        || track
                            .artist
                            .as_deref()
                            .is_some_and(|artist| artist.to_lowercase().contains(&query)))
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

    pub(crate) fn visible_track_ids(&self) -> Vec<usize> {
        self.visible_library_tracks()
            .into_iter()
            .map(|track| track.track_id)
            .collect()
    }

    pub(crate) fn select_track(&mut self, track_id: usize, mods: Mods) {
        let visible = self.visible_track_ids();
        let Some(position) = visible.iter().position(|id| *id == track_id) else {
            return;
        };
        if mods.shift {
            if let Some(anchor_id) = self.selection_anchor
                && let Some(anchor_position) = visible.iter().position(|id| *id == anchor_id)
            {
                let (lo, hi) = if anchor_position <= position {
                    (anchor_position, position)
                } else {
                    (position, anchor_position)
                };
                self.selected_tracks = visible[lo..=hi].to_vec();
            } else {
                self.selected_tracks = vec![track_id];
                self.selection_anchor = Some(track_id);
            }
        } else if mods.cmd || mods.ctrl {
            if let Some(index) = self.selected_tracks.iter().position(|id| *id == track_id) {
                self.selected_tracks.remove(index);
            } else {
                let insert = self
                    .selected_tracks
                    .iter()
                    .position(|id| {
                        visible
                            .iter()
                            .position(|visible_id| visible_id == id)
                            .is_some_and(|other| other > position)
                    })
                    .unwrap_or(self.selected_tracks.len());
                self.selected_tracks.insert(insert, track_id);
            }
            self.selection_anchor = Some(track_id);
        } else {
            self.selected_tracks = vec![track_id];
            self.selection_anchor = Some(track_id);
        }
        self.crate_menu_open = false;
    }

    pub(crate) fn set_library_view(&mut self, view: LibraryView) {
        if self.library_view != view {
            self.library_view = view;
            self.selected_tracks.clear();
            self.selection_anchor = None;
        }
        self.crate_menu_open = false;
        self.crate_drop_hover = None;
    }

    pub(crate) fn drag_track_ids(&self, track_id: usize) -> Vec<usize> {
        if self.selected_tracks.contains(&track_id) {
            self.selected_tracks.clone()
        } else {
            vec![track_id]
        }
    }

    pub(crate) fn toggle_crate_menu(&mut self) {
        if self.selected_tracks.is_empty() {
            self.crate_menu_open = false;
        } else {
            self.crate_menu_open = !self.crate_menu_open;
        }
    }

    pub(crate) fn close_crate_menu(&mut self) {
        self.crate_menu_open = false;
    }

    pub(crate) fn set_crate_hover(&mut self, crate_id: Option<usize>) {
        self.crate_drop_hover = crate_id;
    }

    pub(crate) fn drop_selection_on_crate(&mut self, crate_id: usize, track_ids: &[usize]) {
        self.crate_drop_hover = None;
        if !track_ids.is_empty() {
            self.add_tracks_to_crate(crate_id, track_ids);
        }
    }

    pub(crate) fn add_selected_to_crate(&mut self, crate_id: usize) {
        let track_ids = self.selected_tracks.clone();
        self.crate_menu_open = false;
        if !track_ids.is_empty() {
            self.add_tracks_to_crate(crate_id, &track_ids);
        }
    }

    pub(crate) fn remove_selected_from_current_crate(&mut self) {
        let LibraryView::Crate(crate_id) = self.library_view else {
            return;
        };
        let track_ids = self.selected_tracks.clone();
        if !track_ids.is_empty() {
            self.remove_tracks_from_crate(crate_id, &track_ids);
        }
    }

    pub(crate) fn remove_track_from_current_crate(&mut self, track_id: usize) {
        let LibraryView::Crate(crate_id) = self.library_view else {
            return;
        };
        self.remove_tracks_from_crate(crate_id, &[track_id]);
    }

    pub(crate) fn open_new_crate_dialog(&mut self) {
        self.crate_dialog = Some(CrateDialog::Create {
            track_ids: Vec::new(),
        });
        self.dialog_name = TextEdit::new("");
        self.crate_menu_open = false;
    }

    pub(crate) fn open_new_crate_from_selection(&mut self) {
        if self.selected_tracks.is_empty() {
            return;
        }
        self.crate_dialog = Some(CrateDialog::Create {
            track_ids: self.selected_tracks.clone(),
        });
        self.dialog_name = TextEdit::new("");
        self.crate_menu_open = false;
    }

    pub(crate) fn open_rename_crate_dialog(&mut self, crate_id: usize) {
        let Some(crate_record) = self
            .library
            .crates
            .iter()
            .find(|crate_record| crate_record.crate_id == crate_id)
        else {
            return;
        };
        let name = crate_record.name.clone();
        self.crate_dialog = Some(CrateDialog::Rename { crate_id });
        self.dialog_name = TextEdit::new(name);
        self.crate_menu_open = false;
    }

    pub(crate) fn open_delete_crate_dialog(&mut self, crate_id: usize) {
        if !self
            .library
            .crates
            .iter()
            .any(|crate_record| crate_record.crate_id == crate_id)
        {
            return;
        }
        self.crate_dialog = Some(CrateDialog::Delete { crate_id });
        self.crate_menu_open = false;
    }

    pub(crate) fn cancel_crate_dialog(&mut self) {
        self.crate_dialog = None;
        self.dialog_name = TextEdit::new("");
    }

    pub(crate) fn confirm_crate_dialog(&mut self) {
        let Some(dialog) = self.crate_dialog.clone() else {
            return;
        };
        let name = self.dialog_name.text.trim().to_string();
        match dialog {
            CrateDialog::Create { track_ids } => {
                if name.is_empty() {
                    return;
                }
                self.create_crate(&name, track_ids);
            }
            CrateDialog::Rename { crate_id } => {
                if name.is_empty() {
                    return;
                }
                self.rename_crate(crate_id, &name);
            }
            CrateDialog::Delete { crate_id } => self.delete_crate(crate_id),
        }
        self.cancel_crate_dialog();
    }

    pub fn create_crate(&mut self, name: &str, track_ids: Vec<usize>) {
        let params = serde_json::to_value(CreateCrateRequest {
            name: name.to_string(),
            track_ids,
        })
        .expect("create_crate params serialize");
        self.send_intent(CREATE_CRATE_METHOD, params);
    }

    pub fn rename_crate(&mut self, crate_id: usize, name: &str) {
        let params = serde_json::to_value(RenameCrateRequest {
            crate_id,
            name: name.to_string(),
        })
        .expect("rename_crate params serialize");
        self.send_intent(RENAME_CRATE_METHOD, params);
    }

    pub fn delete_crate(&mut self, crate_id: usize) {
        let params = serde_json::to_value(DeleteCrateRequest { crate_id })
            .expect("delete_crate params serialize");
        self.send_intent(DELETE_CRATE_METHOD, params);
    }

    pub(crate) fn queue_disabled_reason(&self, track_id: usize) -> Option<&'static str> {
        let track = self
            .library
            .tracks
            .iter()
            .find(|track| track.track_id == track_id);
        if track.is_none_or(|track| !matches!(track.analysis_status, AnalysisStatus::Analysed)) {
            return Some(NOT_ANALYSED_QUEUE_REASON);
        }
        if self.snapshot.queue.contains(&track_id) {
            return Some("Already in the Queue");
        }
        None
    }

    pub fn queue_track(&mut self, track_id: usize) {
        if self.queue_disabled_reason(track_id).is_some() {
            return;
        }
        let params = serde_json::to_value(AddToQueueRequest { track_id })
            .expect("add_to_queue params serialize");
        self.send_intent(ADD_TO_QUEUE_METHOD, params);
    }

    pub(crate) fn order_queue_disabled_reason(&self) -> Option<&'static str> {
        if self.analysed_queued_count() < 2 {
            Some(ORDER_NEEDS_TWO_ANALYSED_REASON)
        } else {
            None
        }
    }

    pub fn order_queue(&mut self) {
        if self.order_queue_disabled_reason().is_some() {
            return;
        }
        self.send_intent(ORDER_QUEUE_METHOD, serde_json::json!({}));
    }

    /// Warning shown next to the transport while Start is gated.
    pub(crate) fn start_gating_warning(&self) -> Option<String> {
        if self.session_active() {
            return None;
        }
        if self.snapshot.queue.is_empty() {
            if matches!(self.library_view, LibraryView::Crate(_)) && self.current_crate().is_some()
            {
                return None;
            }
            return Some(START_EMPTY_QUEUE_WARNING.to_string());
        }
        if self.analysed_queued_count() < 2 {
            if let Some(warning) = self
                .snapshot
                .warnings
                .iter()
                .find(|warning| warning.code == "not_enough_tracks")
            {
                return Some(warning.message.clone());
            }
            return Some(START_NEEDS_TWO_ANALYSED_WARNING.to_string());
        }
        None
    }

    pub fn start_automix(&mut self) {
        if self.start_seed.is_some() {
            return;
        }
        if self.snapshot.queue.is_empty() {
            let LibraryView::Crate(crate_id) = self.library_view else {
                return;
            };
            if self.current_crate().is_none() {
                return;
            }
            let params = serde_json::to_value(QueueCrateRequest { crate_id })
                .expect("queue_crate params serialize");
            if let Some(request) = self.send_intent_with_id(QUEUE_CRATE_METHOD, params) {
                self.start_seed = Some(StartSeed {
                    request,
                    response_ok: false,
                });
            }
            return;
        }
        self.start_current_queue();
    }

    fn start_current_queue(&mut self) {
        if self.analysed_queued_count() < 2 {
            return;
        }
        if self.snapshot.queue_ordered {
            self.send_start();
            return;
        }
        let order_request = self.send_intent_with_id(ORDER_QUEUE_METHOD, serde_json::json!({}));
        self.ordering_dialog = Some(OrderingDialog {
            deadline: None,
            ordered: false,
            order_request,
        });
    }

    pub(crate) fn order_queue_in_progress(&self) -> bool {
        self.ordering_dialog.is_some()
    }

    pub fn cancel_start_ordering(&mut self) {
        self.ordering_dialog = None;
    }

    pub fn toggle_pause_resume(&mut self) {
        match self.snapshot.playback_state {
            TransportState::Playing => self.send_transport_intent(PAUSE_METHOD),
            TransportState::Paused => self.send_transport_intent(RESUME_METHOD),
            TransportState::Stopped => {}
        }
    }

    pub fn next_track(&mut self) {
        if self.snapshot.playback_state == TransportState::Playing {
            self.send_transport_intent(NEXT_METHOD);
        }
    }

    pub fn request_stop(&mut self) {
        if self.snapshot.playback_state != TransportState::Stopped {
            self.stop_confirmation = true;
            self.planned_length_menu_open = false;
        }
    }

    pub(crate) fn session_active(&self) -> bool {
        snapshot_session_active(&self.snapshot)
    }

    pub(crate) fn request_window_close(&mut self) -> CloseResponse {
        if self.session_active() && !matches!(self.connection, ConnectionState::Failed { .. }) {
            self.close_confirmation = true;
            CloseResponse::Defer
        } else {
            CloseResponse::Close
        }
    }

    pub fn cancel_close(&mut self) {
        self.close_confirmation = false;
    }

    pub fn confirm_close(&mut self, tx: &mut Tx) {
        self.close_confirmation = false;
        self.shutdown();
        tx.close_window();
    }

    pub fn cancel_stop(&mut self) {
        self.stop_confirmation = false;
    }

    pub fn confirm_stop(&mut self) {
        self.stop_confirmation = false;
        self.send_transport_intent(STOP_METHOD);
    }

    fn send_transport_intent(&mut self, method: &str) {
        self.send_intent(method, serde_json::json!({}));
    }

    pub fn toggle_planned_length_menu(&mut self) {
        self.planned_length_menu_open = !self.planned_length_menu_open;
    }

    pub fn close_planned_length_menu(&mut self) {
        self.planned_length_menu_open = false;
    }

    pub fn choose_planned_length(&mut self, seconds: Option<f64>) {
        self.planned_length_menu_open = false;
        self.set_planned_length(seconds);
    }

    pub fn open_custom_planned_length_dialog(&mut self) {
        self.planned_length_menu_open = false;
        self.planned_length_input = TextEdit::new("");
        self.planned_length_dialog_open = true;
    }

    pub fn cancel_custom_planned_length_dialog(&mut self) {
        self.planned_length_dialog_open = false;
        self.planned_length_input = TextEdit::new("");
    }

    pub fn confirm_custom_planned_length(&mut self) {
        let Some(seconds) = planned_length_minutes_to_seconds(&self.planned_length_input.text)
        else {
            return;
        };
        self.planned_length_dialog_open = false;
        self.planned_length_input = TextEdit::new("");
        self.set_planned_length(Some(seconds));
    }

    pub fn open_settings(&mut self) {
        self.settings_open = true;
        self.planned_length_menu_open = false;
    }

    pub fn close_settings(&mut self) {
        self.settings_open = false;
    }

    pub fn set_queue_end_behavior(&mut self, behavior: QueueEndBehavior) {
        let params = serde_json::to_value(SetQueueEndBehaviorRequest {
            queue_end_behavior: behavior,
        })
        .expect("set_queue_end_behavior params serialize");
        self.send_intent(SET_QUEUE_END_BEHAVIOR_METHOD, params);
    }

    pub fn open_log_folder(&mut self, tx: &mut Tx) {
        let Some(directory) = self.snapshot.log_directory.as_deref() else {
            return;
        };
        if let Err(error) = tx.open_path(directory) {
            self.action_error = Some(format!("Could not open log folder: {error}"));
            self.sync_notices();
        }
    }

    fn set_planned_length(&mut self, seconds: Option<f64>) {
        let params = serde_json::to_value(SetPlannedLengthRequest {
            planned_length_seconds: seconds,
        })
        .expect("set_planned_length params serialize");
        self.send_intent(SET_PLANNED_LENGTH_METHOD, params);
    }

    pub fn set_master_gain(&mut self, gain: f64) {
        if !gain.is_finite() {
            return;
        }
        let gain = gain.clamp(0.0, 1.0);
        let params = serde_json::to_value(MasterGainRequest { gain })
            .expect("set_master_gain params serialize");
        self.send_intent(SET_MASTER_GAIN_METHOD, params);
    }

    fn send_start(&mut self) {
        self.start_request = self.send_intent_with_id(START_METHOD, serde_json::json!({}));
    }

    fn analysed_queued_count(&self) -> usize {
        self.snapshot
            .queue
            .iter()
            .filter(|track_id| self.track_is_analysed(**track_id))
            .count()
    }

    fn track_is_analysed(&self, track_id: usize) -> bool {
        match self
            .library
            .tracks
            .iter()
            .find(|track| track.track_id == track_id)
        {
            Some(track) => matches!(track.analysis_status, AnalysisStatus::Analysed),
            None => self
                .snapshot
                .track_features
                .iter()
                .any(|features| features.track_id == track_id),
        }
    }

    pub fn queue_crate(&mut self, crate_id: usize) {
        if !self
            .library
            .crates
            .iter()
            .any(|crate_record| crate_record.crate_id == crate_id)
        {
            return;
        }
        let params = serde_json::to_value(QueueCrateRequest { crate_id })
            .expect("queue_crate params serialize");
        self.send_intent(QUEUE_CRATE_METHOD, params);
    }

    pub fn move_queue_entry(&mut self, from_position: usize, to_position: usize) {
        let params = serde_json::to_value(MoveQueueEntryRequest {
            from_position,
            to_position,
        })
        .expect("move_queue_entry params serialize");
        self.send_intent(MOVE_QUEUE_ENTRY_METHOD, params);
    }

    pub(crate) fn drop_queue_entry(&mut self, moved_id: usize, target_id: usize, after: bool) {
        self.queue_drop_hint = None;
        let Some(from) = self.snapshot.queue.iter().position(|id| *id == moved_id) else {
            return;
        };
        let Some(target) = self.snapshot.queue.iter().position(|id| *id == target_id) else {
            return;
        };
        if from == target {
            return;
        }
        let to = queue_reorder_position(from, target, after);
        if to != from {
            self.move_queue_entry(from, to);
        }
    }

    pub fn remove_queue_entry(&mut self, position: usize) {
        let params = serde_json::to_value(RemoveQueueEntryRequest { position })
            .expect("remove_queue_entry params serialize");
        self.send_intent(REMOVE_QUEUE_ENTRY_METHOD, params);
    }

    pub(crate) fn set_queue_hover(&mut self, hovered: bool) {
        self.queue_drop_hover = hovered;
    }

    pub(crate) fn drop_crate_on_queue(&mut self, crate_id: usize) {
        self.queue_drop_hover = false;
        self.queue_crate(crate_id);
    }

    pub(crate) fn drop_tracks_on_queue(&mut self, track_ids: &[usize]) {
        self.queue_drop_hover = false;
        for track_id in track_ids {
            self.queue_track(*track_id);
        }
    }

    pub fn add_tracks_to_crate(&mut self, crate_id: usize, track_ids: &[usize]) {
        let params = serde_json::to_value(CrateTracksRequest {
            crate_id,
            track_ids: track_ids.to_vec(),
        })
        .expect("add_to_crate params serialize");
        self.send_intent(ADD_TO_CRATE_METHOD, params);
    }

    pub fn remove_tracks_from_crate(&mut self, crate_id: usize, track_ids: &[usize]) {
        let params = serde_json::to_value(CrateTracksRequest {
            crate_id,
            track_ids: track_ids.to_vec(),
        })
        .expect("remove_from_crate params serialize");
        self.send_intent(REMOVE_FROM_CRATE_METHOD, params);
    }

    fn sanitize_library_view(&mut self) {
        if let LibraryView::Crate(crate_id) = self.library_view
            && !self
                .library
                .crates
                .iter()
                .any(|crate_record| crate_record.crate_id == crate_id)
        {
            self.library_view = LibraryView::All;
        }
        let kept: Vec<usize> = self
            .selected_tracks
            .iter()
            .copied()
            .filter(|track_id| self.track_in_view(*track_id))
            .collect();
        self.selected_tracks = kept;
        if self.selected_tracks.is_empty() {
            self.crate_menu_open = false;
        }
        if let Some(anchor) = self.selection_anchor
            && !self.track_in_view(anchor)
        {
            self.selection_anchor = None;
        }
        if let Some(crate_id) = self.crate_drop_hover
            && !self
                .library
                .crates
                .iter()
                .any(|crate_record| crate_record.crate_id == crate_id)
        {
            self.crate_drop_hover = None;
        }
    }

    pub(crate) fn send_intent(&mut self, method: &str, params: serde_json::Value) {
        let _ = self.send_intent_with_id(method, params);
    }

    fn send_intent_with_id(
        &mut self,
        method: &str,
        params: serde_json::Value,
    ) -> Option<RequestId> {
        if self.fixture {
            return None;
        }
        let link = self.link.as_mut()?;
        let id = self.next_request_id;
        self.next_request_id += 1;
        if let Err(error) = link.send_request(id, method, params) {
            self.action_error = Some(error);
            self.sync_notices();
            return None;
        }
        Some(id)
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

    pub(crate) fn waveform(&self, track_id: usize) -> Option<&WaveformSummary> {
        self.waveforms.get(&track_id).and_then(Option::as_ref)
    }

    pub fn request_reanalyse(&mut self, track_id: usize) {
        self.invalidate_lazy(track_id);
        let params = serde_json::to_value(ReanalyseTracksRequest {
            track_ids: vec![track_id],
        })
        .expect("reanalyse_tracks params serialize");
        self.send_intent(REANALYSE_TRACKS_METHOD, params);
    }

    fn invalidate_lazy(&mut self, track_id: usize) {
        self.art.remove(&track_id);
        cancel_pending_lazy(&mut self.pending_art, track_id, &mut self.cancelled_lazy);
        self.waveforms.remove(&track_id);
        cancel_pending_lazy(
            &mut self.pending_waveforms,
            track_id,
            &mut self.cancelled_lazy,
        );
    }

    fn lazy_media_track_ids<T>(
        &self,
        cache: &BTreeMap<usize, T>,
        pending: &BTreeMap<RequestId, usize>,
        include_queue: bool,
    ) -> Vec<usize> {
        let mut track_ids = Vec::new();
        let queue_ids: &[usize] = if include_queue {
            &self.snapshot.queue
        } else {
            &[]
        };
        for track_id in self
            .deck_slots()
            .into_iter()
            .flatten()
            .chain(queue_ids.iter().copied())
        {
            if track_ids.contains(&track_id)
                || !self.track_is_analysed(track_id)
                || cache.contains_key(&track_id)
                || pending.values().any(|pending| *pending == track_id)
            {
                continue;
            }
            track_ids.push(track_id);
        }
        track_ids
    }

    fn art_track_ids(&self) -> Vec<usize> {
        self.lazy_media_track_ids(&self.art, &self.pending_art, true)
    }

    fn deck_waveform_track_ids(&self) -> Vec<usize> {
        self.lazy_media_track_ids(&self.waveforms, &self.pending_waveforms, false)
    }

    /// Lazily requests cover art for the current/next decks and visible Queue rows.
    fn request_deck_art(&mut self) {
        if self.fixture {
            return;
        }
        for track_id in self.art_track_ids() {
            let params = serde_json::to_value(TrackArtRequest { track_id })
                .expect("get_track_art params serialize");
            if let Some(request) = self.send_intent_with_id(GET_TRACK_ART_METHOD, params) {
                self.pending_art.insert(request, track_id);
            }
        }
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
                    let animate = matches!(&event, BrainEvent::Live(_));
                    handle.update(move |state, tx| {
                        if state.apply_event(event) {
                            if animate {
                                tx.animated();
                            } else {
                                tx.instant();
                            }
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
                self.request_deck_art();
                self.request_current_waveforms();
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

    fn reconcile_lingering(&mut self) {
        let clear = match self.lingering_crossover.as_ref() {
            Some(linger) => {
                self.snapshot.playback_state != TransportState::Playing
                    || self.snapshot.current_track_id != Some(linger.incoming_id)
                    || transition_for_pair(&self.snapshot).is_some_and(|transition| {
                        transition.state == TransitionState::InProgress
                    })
            }
            None => false,
        };
        if clear {
            self.lingering_crossover = None;
        }
    }

    fn advance_lingering(&mut self, live: &SessionLiveEvent) {
        let next_started = transition_for_pair(&self.snapshot).is_some_and(|transition| {
            transition.state == TransitionState::InProgress
                || (live.position.is_finite() && live.position >= transition.mix_point)
        });
        if let Some(linger) = self.lingering_crossover.as_mut()
            && self.snapshot.current_track_id == Some(linger.incoming_id)
            && live.position.is_finite()
        {
            let u = linger.geometry.incoming_u(live.position);
            if u.is_finite() {
                linger.playhead_u = u;
            }
        }
        if next_started {
            self.lingering_crossover = None;
        }
    }

    fn request_current_waveforms(&mut self) {
        if self.fixture || self.link.is_none() {
            return;
        }
        for track_id in self.deck_waveform_track_ids() {
            let params = serde_json::to_value(TrackWaveformRequest { track_id })
                .expect("get_track_waveform params serialize");
            if let Some(request_id) =
                self.send_intent_with_id(GET_TRACK_WAVEFORM_METHOD, params)
            {
                self.pending_waveforms.insert(request_id, track_id);
            }
        }
    }

    /// Applies a Brain event; returns whether the view changed.
    pub fn apply_event(&mut self, event: BrainEvent) -> bool {
        match event {
            BrainEvent::Connected { version } => {
                self.brain_version = Some(version);
                match self.connection {
                    ConnectionState::Connecting => {
                        self.connection = ConnectionState::Connected;
                        true
                    }
                    _ => false,
                }
            },
            BrainEvent::Snapshot(snapshot) => {
                if matches!(self.connection, ConnectionState::Failed { .. }) {
                    return false;
                }
                let ordered = snapshot.queue_ordered;
                let playing = snapshot_session_active(&snapshot);
                let outgoing_slot = self.snapshot.current_track_id
                    .and_then(|id| self.slot_of(id))
                    .unwrap_or(0);
                let next_linger = lingering_from_transition(&self.snapshot, &snapshot, outgoing_slot);
                if snapshot.playback_state == TransportState::Stopped {
                    self.stop_confirmation = false;
                    self.close_confirmation = false;
                }
                if snapshot.playback_state == TransportState::Stopped
                    || self.snapshot.current_track_id != snapshot.current_track_id
                {
                    self.live = None;
                }
                self.sync_deck_slots(&snapshot);
                self.snapshot = snapshot;
                if next_linger.is_some() {
                    self.lingering_crossover = next_linger;
                } else {
                    self.reconcile_lingering();
                }
                self.request_current_waveforms();
                if playing {
                    self.ordering_dialog = None;
                    self.start_seed = None;
                } else if ordered && let Some(dialog) = self.ordering_dialog.as_mut() {
                    dialog.ordered = true;
                }
                let seeded = self.start_seed.is_some_and(|seed| seed.response_ok);
                let retry_start = self.retry_start_after_snapshot;
                self.retry_start_after_snapshot = false;
                self.sync_notices();
                if seeded {
                    self.start_seed = None;
                    self.start_current_queue();
                } else if retry_start && !self.session_active() && !ordered {
                    self.start_current_queue();
                }
                if !matches!(self.connection, ConnectionState::Connected) {
                    self.connection = ConnectionState::Connected;
                }
                self.request_deck_art();
                true
            }
            BrainEvent::Live(live) => {
                if matches!(self.connection, ConnectionState::Failed { .. }) {
                    return false;
                }
                self.advance_lingering(&live);
                self.live = Some(live);
                if !matches!(self.connection, ConnectionState::Connected) {
                    self.connection = ConnectionState::Connected;
                }
                true
            }
            BrainEvent::LibrarySnapshot(library) => {
                if matches!(self.connection, ConnectionState::Failed { .. }) {
                    return false;
                }
                let analysing = library
                    .tracks
                    .iter()
                    .filter(|track| {
                        matches!(track.analysis_status, AnalysisStatus::Analysing { .. })
                    })
                    .count();
                self.analysis_batch.observe(analysing);
                for track in &library.tracks {
                    if !matches!(track.analysis_status, AnalysisStatus::Analysed) {
                        self.invalidate_lazy(track.track_id);
                    }
                }
                self.library = library;
                self.sanitize_library_view();
                if !matches!(self.connection, ConnectionState::Connected) {
                    self.connection = ConnectionState::Connected;
                }
                self.request_deck_art();
                self.request_current_waveforms();
                true
            }
            BrainEvent::Response { id, result } => {
                if self.cancelled_lazy.remove(&id) {
                    return false;
                }
                if let Some(track_id) = self.pending_art.remove(&id) {
                    let pixels = match &result {
                        Ok(value) =>
                            serde_json::from_value::<TrackArtResponse>(value.clone())
                                .ok()
                                .filter(|response| response.track_id == track_id)
                                .and_then(|response| response.art)
                                .and_then(|art| decode_cover_pixels(&art)),
                        Err(_) => None,
                    };
                    self.art.insert(track_id, pixels);
                    return true;
                }
                if let Some(track_id) = self.pending_waveforms.remove(&id) {
                    let summary = match &result {
                        Ok(value) =>
                            serde_json::from_value::<TrackWaveformResponse>(value.clone())
                                .ok()
                                .filter(|response| response.track_id == track_id)
                                .map(|response| WaveformSummary::from_response(&response)),
                        Err(_) => None,
                    };
                    self.waveforms.insert(track_id, summary);
                    return true;
                }
                if self.start_seed.is_some_and(|seed| seed.request == id) {
                    if result.is_ok() {
                        // The Brain sends the seeded snapshot after the response.
                        if let Some(seed) = self.start_seed.as_mut() {
                            seed.response_ok = true;
                        }
                        return false;
                    }
                    self.start_seed = None;
                }
                if self.start_request == Some(id) {
                    self.start_request = None;
                    if let Err(error) = &result
                        && error.code == "not_ordered"
                    {
                        if self.snapshot.queue_ordered {
                            self.retry_start_after_snapshot = true;
                            return false;
                        }
                        self.start_current_queue();
                        self.sync_notices();
                        return true;
                    }
                }
                let cleared_local = self.action_error.take().is_some();
                let mut cancelled_dialog = false;
                let changed = match result {
                    Ok(_) => self.response_errors.remove(&id).is_some(),
                    Err(error) => {
                        if self
                            .ordering_dialog
                            .as_ref()
                            .is_some_and(|dialog| dialog.order_request == Some(id))
                        {
                            self.ordering_dialog = None;
                            cancelled_dialog = true;
                        }
                        self.response_errors
                            .insert(id, format!("{}: {}", error.code, error.message));
                        true
                    }
                };
                if changed || cleared_local || cancelled_dialog {
                    self.sync_notices();
                }
                changed || cleared_local || cancelled_dialog
            }
            BrainEvent::Failed { code, message } => {
                if matches!(self.connection, ConnectionState::Failed { .. }) {
                    return false;
                }
                self.retire_link();
                self.start_seed = None;
                self.start_request = None;
                self.retry_start_after_snapshot = false;
                self.ordering_dialog = None;
                self.settings_open = false;
                self.lingering_crossover = None;
                self.deck_lanes = [None, None];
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

pub fn poll(state: &mut State, now: f64, tx: &mut Tx) -> bool {
    let mut changed = false;
    let mut linger_done = false;
    if let Some(linger) = state.lingering_crossover.as_mut() {
        if linger.blend_started.is_none() && linger.playhead_u >= linger.geometry.u1 {
            linger.blend_started = Some(now);
            linger.blend_progress = 0.0;
            changed = true;
        }
        if let Some(started) = linger.blend_started {
            let progress = ((now - started) / CROSSOVER_BLEND_SECONDS).clamp(0.0, 1.0) as f32;
            if (progress - linger.blend_progress).abs() > 1e-4 {
                linger.blend_progress = progress;
                changed = true;
            }
            if progress >= 1.0 {
                linger_done = true;
            }
        }
        tx.wake_after(Duration::ZERO);
    }
    if linger_done {
        state.lingering_crossover = None;
        changed = true;
    }
    let Some(dialog) = state.ordering_dialog.as_mut() else {
        return changed;
    };
    let deadline = match dialog.deadline {
        Some(deadline) => deadline,
        None => {
            let deadline = now + ORDERING_DIALOG_MIN_VISIBLE_SECONDS;
            dialog.deadline = Some(deadline);
            deadline
        }
    };
    let ordered = dialog.ordered;
    let phase = ((now * 0.9) % 1.0) as f32;
    if (state.ordering_progress_phase - phase).abs() > 1e-4 {
        state.ordering_progress_phase = phase;
        changed = true;
    }
    tx.wake_after(Duration::ZERO);
    if !ordered {
        return changed;
    }
    if now < deadline {
        tx.wake_at(deadline);
        return changed;
    }
    state.ordering_dialog = None;
    state.send_start();
    true
}

fn cancel_pending_lazy(
    pending: &mut BTreeMap<RequestId, usize>,
    track_id: usize,
    cancelled: &mut BTreeSet<RequestId>,
) {
    pending.retain(|request, pending_track| {
        if *pending_track == track_id {
            cancelled.insert(*request);
            false
        } else {
            true
        }
    });
}

pub(crate) fn transition_matches_pair(
    transition: &TransitionStatus,
    outgoing_id: Option<usize>,
    incoming_id: Option<usize>,
) -> bool {
    let (Some(outgoing_id), Some(incoming_id)) = (outgoing_id, incoming_id) else {
        return false;
    };
    transition.to_track_id == incoming_id
        && transition
            .from_track_id
            .is_none_or(|from| from == outgoing_id)
}

pub(crate) fn transition_for_pair(snapshot: &SessionSnapshot) -> Option<&TransitionStatus> {
    let transition = snapshot.transition.as_ref()?;
    transition_matches_pair(
        transition,
        snapshot.current_track_id,
        snapshot.next_track_id,
    )
    .then_some(transition)
}

fn slots_match(lanes: [Option<usize>; 2], current: Option<usize>, next: Option<usize>) -> bool {
    if current == next {
        return lanes == [current, next];
    }
    if let Some(current_id) = current {
        let Some(slot) = lanes.iter().position(|id| *id == Some(current_id)) else {
            return false;
        };
        lanes[1 - slot] == next
    } else if let Some(next_id) = next {
        lanes[0].is_none() && lanes[1] == Some(next_id)
    } else {
        lanes == [None, None]
    }
}

fn lingering_from_transition(
    old: &SessionSnapshot,
    new: &SessionSnapshot,
    outgoing_slot: usize,
) -> Option<LingeringCrossover> {
    if old.playback_state != TransportState::Playing
        || new.playback_state != TransportState::Playing
    {
        return None;
    }
    let transition = transition_for_pair(old)?;
    if transition.state != TransitionState::InProgress {
        return None;
    }
    let outgoing_id = old.current_track_id?;
    let incoming_id = old.next_track_id?;
    if new.current_track_id != Some(incoming_id) {
        return None;
    }
    let outgoing = old
        .track_features
        .iter()
        .find(|features| features.track_id == outgoing_id)?
        .clone();
    let incoming = old
        .track_features
        .iter()
        .find(|features| features.track_id == incoming_id)?
        .clone();
    let geometry = CrossoverGeometry::from_transition(
        outgoing.bpm,
        outgoing.beat_grid.beats_per_bar,
        incoming.bpm,
        transition.mode,
        transition.mix_point,
        transition.mix_end,
        transition.in_point,
    );
    Some(LingeringCrossover {
        transition: transition.clone(),
        outgoing_id,
        incoming_id,
        outgoing_slot,
        outgoing,
        incoming,
        geometry,
        playhead_u: transition.mix_end,
        blend_started: None,
        blend_progress: 0.0,
    })
}

fn snapshot_session_active(snapshot: &SessionSnapshot) -> bool {
    snapshot.playback_state != TransportState::Stopped || snapshot.current_track_id.is_some()
}

pub(crate) fn planned_length_minutes_to_seconds(text: &str) -> Option<f64> {
    let minutes: f64 = text.trim().parse().ok()?;
    if !minutes.is_finite() || minutes <= 0.0 {
        return None;
    }
    Some(minutes * 60.0)
}

pub(crate) fn queue_reorder_position(from: usize, target: usize, after: bool) -> usize {
    if target < from {
        target + usize::from(after)
    } else if target > from {
        target - 1 + usize::from(after)
    } else {
        from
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

pub(crate) fn decode_cover_pixels(art: &CoverArt) -> Option<Pixels> {
    let bytes = BASE64_STANDARD.decode(art.rgba_base64.as_bytes()).ok()?;
    let expected = (art.width as usize)
        .checked_mul(art.height as usize)?
        .checked_mul(4)?;
    if expected == 0 || bytes.len() != expected {
        return None;
    }
    Some(Pixels::from_rgba(art.width, art.height, bytes))
}

pub fn empty_snapshot() -> SessionSnapshot {
    SessionSnapshot {
        pool: Vec::new(),
        queue: Vec::new(),
        pins: Vec::new(),
        queue_ordered: false,
        queue_end_behavior: QueueEndBehavior::Repeat,
        track_features: Vec::new(),
        current_track_id: None,
        next_track_id: None,
        playback_state: TransportState::Stopped,
        order_mode: OrderMode::EnergyAware,
        planned_length_seconds: None,
        master_gain: DEFAULT_MASTER_GAIN,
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
        engine_version: None,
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
    fn empty_snapshot_starts_at_eighty_percent_master_gain() {
        assert_eq!(empty_snapshot().master_gain, 0.8);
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
    fn custom_planned_length_minutes_accept_only_positive_finite_values() {
        assert_eq!(planned_length_minutes_to_seconds("45"), Some(2700.0));
        assert_eq!(planned_length_minutes_to_seconds(" 1.5 "), Some(90.0));
        assert_eq!(planned_length_minutes_to_seconds("0"), None);
        assert_eq!(planned_length_minutes_to_seconds("-5"), None);
        assert_eq!(planned_length_minutes_to_seconds(""), None);
        assert_eq!(planned_length_minutes_to_seconds("soon"), None);
        assert_eq!(planned_length_minutes_to_seconds("inf"), None);
    }

    #[test]
    fn queue_reorder_position_matches_remove_then_insert() {
        assert_eq!(queue_reorder_position(0, 3, true), 3);
        assert_eq!(queue_reorder_position(0, 2, false), 1);
        assert_eq!(queue_reorder_position(3, 0, true), 1);
        assert_eq!(queue_reorder_position(3, 1, false), 1);
        assert_eq!(queue_reorder_position(1, 2, true), 2);
        assert_eq!(queue_reorder_position(1, 0, false), 0);
        assert_eq!(queue_reorder_position(2, 2, false), 2);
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

    #[test]
    fn playing_snapshot_closes_the_ordering_dialog_and_applies_the_queue_head_as_next() {
        let mut state = State::default();
        state.ordering_dialog = Some(OrderingDialog {
            deadline: None,
            ordered: false,
            order_request: Some(7),
        });
        let mut snapshot = empty_snapshot();
        snapshot.playback_state = TransportState::Playing;
        snapshot.current_track_id = Some(10);
        snapshot.queue = vec![21, 20];
        snapshot.next_track_id = Some(21);
        snapshot.pins = vec![0];
        assert!(state.apply_event(BrainEvent::Snapshot(snapshot)));
        assert!(state.ordering_dialog.is_none());
        assert_eq!(state.snapshot.queue, vec![21, 20]);
        assert_eq!(state.snapshot.next_track_id, Some(21));
        assert_eq!(state.snapshot.pins, vec![0]);
    }

    #[test]
    fn crate_library_edits_never_change_the_existing_queue() {
        let mut state = State::default();
        let mut session = empty_snapshot();
        session.queue = vec![1_000_001, 1_000_000];
        session.pool = vec![1_000_000, 1_000_001];
        session.queue_ordered = true;
        state.apply_event(BrainEvent::Snapshot(session.clone()));
        let mut library = LibrarySnapshot::default();
        library.crates.push(Crate {
            crate_id: 7,
            name: "Warm-up".into(),
            track_ids: vec![1_000_002, 1_000_003],
        });
        state.apply_event(BrainEvent::LibrarySnapshot(library.clone()));
        library.crates[0].track_ids.push(1_000_004);
        state.apply_event(BrainEvent::LibrarySnapshot(library));
        assert_eq!(state.snapshot.queue, session.queue);
        assert_eq!(state.snapshot.pool, session.pool);
        assert!(state.snapshot.queue_ordered);
    }

    #[test]
    fn start_seed_error_clears_pending_seed_and_surfaces_notice() {
        let mut state = State::default();
        state.start_seed = Some(StartSeed {
            request: 7,
            response_ok: false,
        });
        assert!(state.apply_event(response_error(
            7,
            "busy",
            "a Crate is already being queued",
        )));
        assert!(state.start_seed.is_none());
        assert!(state.notice_visible(&NoticeKey::Request(7)));
    }

    #[test]
    fn ordering_dialog_closes_when_brain_rejects_order_queue() {
        let mut state = State::default();
        state.ordering_dialog = Some(OrderingDialog {
            deadline: None,
            ordered: false,
            order_request: Some(7),
        });
        assert!(state.apply_event(response_error(
            7,
            "not_enough_tracks",
            "Order queue needs at least two analysed queued tracks",
        )));
        assert!(state.ordering_dialog.is_none());
        assert!(state.notice_visible(&NoticeKey::Request(7)));
        assert!(
            state
                .response_errors
                .get(&7)
                .is_some_and(|message| message.contains("not_enough_tracks"))
        );
    }

    fn playing_snapshot() -> SessionSnapshot {
        let mut snapshot = empty_snapshot();
        snapshot.playback_state = TransportState::Playing;
        snapshot.current_track_id = Some(10);
        snapshot
    }

    fn stopped_snapshot() -> SessionSnapshot {
        let mut snapshot = empty_snapshot();
        snapshot.playback_state = TransportState::Stopped;
        snapshot.current_track_id = None;
        snapshot
    }

    fn link_closed() -> BrainEvent {
        BrainEvent::Failed {
            code: "link_error",
            message: "The link to the Brain closed unexpectedly.".into(),
        }
    }

    #[test]
    fn stopped_snapshot_after_playback_keeps_the_ui_connected() {
        let mut state = State::default();
        state.apply_event(BrainEvent::Connected {
            version: "0.1.0".into(),
        });
        state.apply_event(BrainEvent::Snapshot(playing_snapshot()));
        assert!(state.apply_event(BrainEvent::Snapshot(stopped_snapshot())));
        assert!(matches!(state.connection, ConnectionState::Connected));
        assert_eq!(state.snapshot.playback_state, TransportState::Stopped);
        assert!(!state.session_active());
    }

    #[test]
    fn link_close_while_playing_shows_link_error() {
        let mut state = State::default();
        state.apply_event(BrainEvent::Snapshot(playing_snapshot()));
        assert!(state.apply_event(link_closed()));
        assert!(matches!(state.connection, ConnectionState::Failed { .. }));
    }

    #[test]
    fn link_close_from_stopped_or_idle_shows_link_error() {
        let mut state = State::default();
        state.apply_event(BrainEvent::Snapshot(stopped_snapshot()));
        assert!(state.apply_event(link_closed()));
        assert!(matches!(state.connection, ConnectionState::Failed { .. }));
    }
    #[test]
    fn cover_art_bytes_decode_to_pixels_and_reject_malformed_payloads() {
        let art = CoverArt {
            width: 2,
            height: 2,
            rgba_base64: "/wAA/wD/AP8AAP///////w==".into(),
        };
        let pixels = decode_cover_pixels(&art).expect("valid 2x2 cover");
        assert_eq!(pixels.size(), (2, 2));
        assert_eq!(
            pixels.rgba(),
            vec![
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255
            ]
        );
        assert!(
            decode_cover_pixels(&CoverArt {
                width: 3,
                height: 2,
                ..art.clone()
            })
            .is_none(),
            "wrong byte length is rejected"
        );
        assert!(
            decode_cover_pixels(&CoverArt {
                rgba_base64: "not base64!".into(),
                ..art.clone()
            })
            .is_none(),
            "invalid base64 is rejected"
        );
        assert!(
            decode_cover_pixels(&CoverArt {
                width: 0,
                height: 0,
                rgba_base64: String::new(),
            })
            .is_none(),
            "empty art is rejected"
        );
    }

    #[test]
    fn lazy_art_responses_fill_the_cache_without_error_notices() {
        let mut state = State::default();
        state.pending_art.insert(7, 1_000_000);
        let payload = serde_json::to_value(TrackArtResponse {
            track_id: 1_000_000,
            art: Some(CoverArt {
                width: 2,
                height: 2,
                rgba_base64: "/wAA/wD/AP8AAP///////w==".into(),
            }),
        })
        .expect("encode art response");
        assert!(state.apply_event(BrainEvent::Response {
            id: 7,
            result: Ok(payload),
        }));
        assert!(state.art[&1_000_000].is_some());
        assert!(state.pending_art.is_empty());

        state.pending_art.insert(8, 1_000_001);
        assert!(
            state.apply_event(BrainEvent::Response {
                id: 8,
                result: Ok(serde_json::to_value(TrackArtResponse {
                    track_id: 1_000_001,
                    art: None,
                })
                .expect("encode null art response")),
            })
        );
        assert!(state.art[&1_000_001].is_none());

        state.pending_art.insert(9, 1_000_002);
        assert!(state.apply_event(response_error(9, "not_analysed", "missing features")));
        assert!(state.art[&1_000_002].is_none());
        assert!(state.pending_art.is_empty());
        assert!(state.response_errors.is_empty());
        assert!(state.notices.is_empty());

        state.pending_art.insert(10, 1_000_003);
        let wrong_track = serde_json::to_value(TrackArtResponse {
            track_id: 1_000_000,
            art: Some(CoverArt {
                width: 2,
                height: 2,
                rgba_base64: "/wAA/wD/AP8AAP///////w==".into(),
            }),
        })
        .expect("encode mismatched art response");
        assert!(state.apply_event(BrainEvent::Response {
            id: 10,
            result: Ok(wrong_track),
        }));
        assert!(state.art[&1_000_003].is_none());
    }

    fn cached_waveform() -> Option<WaveformSummary> {
        Some(WaveformSummary::from_slices(&[
            [200, 160, 120, 200, 150, 110, 80, 150],
        ]))
    }

    fn library_track(track_id: usize, title: &str, analysis_status: AnalysisStatus) -> LibraryTrack {
        LibraryTrack {
            track_id,
            title: title.into(),
            artist: None,
            album: None,
            duration: 0.0,
            bpm: 0.0,
            key: String::new(),
            energy_rating: None,
            analysis_status,
        }
    }

    #[test]
    fn reanalyse_and_unanalysed_library_status_invalidate_cached_art_and_waveforms() {
        let mut state = State::default();
        state.art.insert(1_000_000, None);
        state.pending_art.insert(11, 1_000_000);
        state.waveforms.insert(1_000_000, cached_waveform());
        state.pending_waveforms.insert(12, 1_000_000);
        state.request_reanalyse(1_000_000);
        assert!(!state.art.contains_key(&1_000_000));
        assert!(state.pending_art.is_empty());
        assert!(!state.waveforms.contains_key(&1_000_000));
        assert!(state.pending_waveforms.is_empty());

        let mut library = LibrarySnapshot::default();
        library.tracks.push(library_track(
            1_000_001,
            "Analysing",
            AnalysisStatus::Analysing { progress: 0.5 },
        ));
        state.art.insert(1_000_001, None);
        state.waveforms.insert(1_000_001, cached_waveform());
        state.pending_waveforms.insert(13, 1_000_001);
        state.apply_event(BrainEvent::LibrarySnapshot(library.clone()));
        assert!(!state.art.contains_key(&1_000_001));
        assert!(!state.waveforms.contains_key(&1_000_001));
        assert!(state.pending_waveforms.is_empty());

        state.art.insert(1_000_001, None);
        state.waveforms.insert(1_000_001, cached_waveform());
        library.tracks[0].analysis_status = AnalysisStatus::Analysed;
        state.apply_event(BrainEvent::LibrarySnapshot(library));
        assert!(state.art.contains_key(&1_000_001));
        assert!(state.waveforms.contains_key(&1_000_001));
    }

    #[test]
    fn cancelled_lazy_requests_ignore_late_success_and_error_replies() {
        let mut state = State::default();
        state.pending_art.insert(21, 1_000_000);
        state.pending_waveforms.insert(22, 1_000_000);
        state.request_reanalyse(1_000_000);
        assert!(!state.apply_event(response_error(21, "not_analysed", "missing features")));
        let payload = serde_json::to_value(TrackWaveformResponse {
            track_id: 1_000_000,
            slices: vec![[200, 160, 120, 200, 150, 110, 80, 150]],
        })
        .expect("encode waveform response");
        assert!(!state.apply_event(BrainEvent::Response {
            id: 22,
            result: Ok(payload),
        }));
        assert!(state.art.is_empty());
        assert!(state.waveforms.is_empty());
        assert!(state.response_errors.is_empty());
        assert!(state.notices.is_empty());

        let mut library = LibrarySnapshot::default();
        library.tracks.push(library_track(
            1_000_001,
            "Analysing",
            AnalysisStatus::Analysing { progress: 0.5 },
        ));
        state.pending_art.insert(23, 1_000_001);
        state.pending_waveforms.insert(24, 1_000_001);
        state.apply_event(BrainEvent::LibrarySnapshot(library));
        let payload = serde_json::to_value(TrackArtResponse {
            track_id: 1_000_001,
            art: None,
        })
        .expect("encode art response");
        assert!(!state.apply_event(BrainEvent::Response {
            id: 23,
            result: Ok(payload),
        }));
        assert!(!state.apply_event(response_error(
            24,
            "waveform_unavailable",
            "waveform summary for track 1000001 is unavailable",
        )));
        assert!(state.art.is_empty());
        assert!(state.waveforms.is_empty());
        assert!(state.response_errors.is_empty());
        assert!(state.notices.is_empty());
    }

    #[test]
    fn art_requests_include_queue_tracks_but_waveforms_stay_on_the_decks() {
        let mut state = State::default();
        state.snapshot.current_track_id = Some(1);
        state.snapshot.next_track_id = Some(2);
        state.snapshot.queue = vec![2, 3];
        let mut library = LibrarySnapshot::default();
        for track_id in 1..=3 {
            library.tracks.push(library_track(
                track_id,
                "Analysed",
                AnalysisStatus::Analysed,
            ));
        }
        state.library = library;
        assert_eq!(state.art_track_ids(), vec![1, 2, 3]);
        assert_eq!(state.deck_waveform_track_ids(), vec![1, 2]);

        state.art.insert(3, None);
        assert_eq!(state.art_track_ids(), vec![1, 2]);
    }

    #[test]
    fn stopped_queue_previews_the_first_two_tracks_on_the_decks_and_loads_their_waveforms() {
        let mut state = State::default();
        state.snapshot.playback_state = TransportState::Stopped;
        state.snapshot.queue = vec![3, 4, 5];
        let mut library = LibrarySnapshot::default();
        for track_id in 3..=5 {
            library.tracks.push(library_track(
                track_id,
                "Analysed",
                AnalysisStatus::Analysed,
            ));
        }
        state.library = library;
        assert_eq!(state.deck_slots(), [Some(3), Some(4)]);
        assert_eq!(state.deck_waveform_track_ids(), vec![3, 4]);

        state.snapshot.queue = vec![3];
        assert_eq!(state.deck_slots(), [Some(3), None]);
        assert_eq!(state.deck_waveform_track_ids(), vec![3]);

        state.snapshot.queue.clear();
        assert_eq!(state.deck_slots(), [None, None]);
        assert!(state.deck_waveform_track_ids().is_empty());
    }

    fn lingering_snapshot() -> SessionSnapshot {
        let mut snapshot = crate::fixtures::active_snapshot();
        let transition = snapshot
            .transition
            .as_mut()
            .expect("active fixture has a transition");
        transition.state = TransitionState::InProgress;
        transition.mix_point = 20.0;
        transition.mix_end = 28.0;
        transition.in_point = 8.0;
        transition.in_end = 16.0;
        transition.progress = 1.0;
        snapshot
    }

    fn finished_pair_snapshot(old: &SessionSnapshot) -> SessionSnapshot {
        let mut next = old.clone();
        next.current_track_id = Some(1_000_001);
        next.next_track_id = None;
        next.queue.clear();
        next.transition = None;
        next.preload_lock.active = false;
        next.preload_lock.track_id = None;
        next
    }

    fn live_at(position: f64) -> SessionLiveEvent {
        SessionLiveEvent {
            position,
            runout_seconds: 0.0,
            planned_remaining_seconds: None,
            master_left: 0.0,
            master_right: 0.0,
        }
    }

    #[test]
    fn transition_finish_lingers_the_old_pair_until_playhead_exits_and_clears_on_stop() {
        let mut state = State::default();
        let old = lingering_snapshot();
        state.apply_event(BrainEvent::Snapshot(old.clone()));
        let finished = finished_pair_snapshot(&old);
        state.apply_event(BrainEvent::Snapshot(finished));
        let linger = state
            .lingering_crossover
            .as_ref()
            .expect("transition finish should linger the old pair");
        assert_eq!(linger.outgoing_id, 1_000_000);
        assert_eq!(linger.incoming_id, 1_000_001);
        assert_eq!(linger.playhead_u, 28.0);
        assert!(linger.blend_started.is_none());

        state.apply_event(BrainEvent::Live(live_at(20.0)));
        assert_eq!(state.lingering_crossover.as_ref().unwrap().playhead_u, 32.6);
        state.apply_event(BrainEvent::Live(live_at(32.0)));
        assert_eq!(state.lingering_crossover.as_ref().unwrap().playhead_u, 45.2);

        state.apply_event(BrainEvent::Snapshot(stopped_snapshot()));
        assert!(state.lingering_crossover.is_none());
    }

    #[test]
    fn transition_finish_keeps_the_incoming_song_in_its_lane_and_swaps_roles() {
        let mut state = State::default();
        let old = lingering_snapshot();
        state.apply_event(BrainEvent::Snapshot(old.clone()));
        assert_eq!(state.deck_slots(), [Some(1_000_000), Some(1_000_001)]);

        let mut finished = finished_pair_snapshot(&old);
        finished.next_track_id = Some(1_000_002);
        finished.queue = vec![1_000_002];
        let mut third = old
            .track_features
            .iter()
            .find(|features| features.track_id == 1_000_001)
            .unwrap()
            .clone();
        third.track_id = 1_000_002;
        finished.track_features.push(third);
        state.apply_event(BrainEvent::Snapshot(finished));
        assert_eq!(
            state.deck_slots(),
            [Some(1_000_002), Some(1_000_001)],
            "incoming stays in the right lane; the new next takes the vacated left lane"
        );

        state.apply_event(BrainEvent::Live(live_at(32.0)));
        state.apply_event(BrainEvent::Snapshot(stopped_snapshot()));
        assert_eq!(state.deck_slots(), [None, None]);
    }

    #[test]
    fn lingering_requires_an_in_progress_transition_and_clears_when_the_next_mix_starts() {
        let mut state = State::default();
        let mut armed = lingering_snapshot();
        armed.transition.as_mut().unwrap().state = TransitionState::Armed;
        state.apply_event(BrainEvent::Snapshot(armed.clone()));
        state.apply_event(BrainEvent::Snapshot(finished_pair_snapshot(&armed)));
        assert!(state.lingering_crossover.is_none());

        let old = lingering_snapshot();
        let mut finished = finished_pair_snapshot(&old);
        let mut next_transition = old.transition.clone().unwrap();
        next_transition.from_track_id = Some(1_000_001);
        next_transition.to_track_id = 1_000_002;
        next_transition.mix_point = 60.0;
        next_transition.mix_end = 68.0;
        next_transition.state = TransitionState::Armed;
        finished.next_track_id = Some(1_000_002);
        let mut third = old
            .track_features
            .iter()
            .find(|features| features.track_id == 1_000_001)
            .unwrap()
            .clone();
        third.track_id = 1_000_002;
        finished.track_features.push(third);
        finished.transition = Some(next_transition);

        state.apply_event(BrainEvent::Snapshot(old));
        state.apply_event(BrainEvent::Snapshot(finished));
        assert!(state.lingering_crossover.is_some());
        state.apply_event(BrainEvent::Live(live_at(60.0)));
        assert!(
            state.lingering_crossover.is_none(),
            "lingering must clear when the next pair's Mix point arrives"
        );
    }

    #[test]
    fn deck_art_requests_skip_unanalysed_cached_and_pending_tracks() {
        let mut state = State::default();
        state.snapshot.current_track_id = Some(1);
        state.snapshot.next_track_id = Some(2);
        let mut library = LibrarySnapshot::default();
        library.tracks.push(library_track(
            1,
            "Analysing",
            AnalysisStatus::Analysing { progress: 0.5 },
        ));
        library.tracks.push(library_track(2, "Analysed", AnalysisStatus::Analysed));
        state.library = library.clone();
        assert_eq!(state.art_track_ids(), vec![2]);

        state.art.insert(2, None);
        assert!(state.art_track_ids().is_empty());
        state.art.clear();
        state.pending_art.insert(10, 2);
        assert!(state.art_track_ids().is_empty());
        state.pending_art.clear();

        library.tracks[0].analysis_status = AnalysisStatus::Analysed;
        state.library = library;
        assert_eq!(state.art_track_ids(), vec![1, 2]);
    }

    #[test]
    fn deck_waveform_requests_skip_unanalysed_cached_failed_and_pending_tracks() {
        let mut state = State::default();
        state.snapshot.current_track_id = Some(1);
        state.snapshot.next_track_id = Some(2);
        let mut library = LibrarySnapshot::default();
        library.tracks.push(library_track(
            1,
            "Analysing",
            AnalysisStatus::Analysing { progress: 0.5 },
        ));
        library.tracks.push(library_track(2, "Analysed", AnalysisStatus::Analysed));
        state.library = library.clone();
        assert_eq!(state.deck_waveform_track_ids(), vec![2]);

        state.waveforms.insert(2, cached_waveform());
        assert!(state.deck_waveform_track_ids().is_empty());
        state.waveforms.insert(2, None);
        assert!(state.deck_waveform_track_ids().is_empty());
        state.waveforms.clear();
        state.pending_waveforms.insert(10, 2);
        assert!(state.deck_waveform_track_ids().is_empty());
        state.pending_waveforms.clear();

        library.tracks[0].analysis_status = AnalysisStatus::Analysed;
        state.library = library;
        assert_eq!(state.deck_waveform_track_ids(), vec![1, 2]);
    }

    #[test]
    fn waveform_responses_cache_by_track_and_lazy_failures_stay_quiet() {
        let mut state = State::default();
        state.pending_waveforms.insert(7, 10);
        let payload = serde_json::to_value(TrackWaveformResponse {
            track_id: 10,
            slices: vec![
                [200, 160, 120, 200, 150, 110, 80, 150],
                [0, 0, 0, 0, 0, 0, 0, 0],
            ],
        })
        .expect("encode waveform response");
        assert!(state.apply_event(BrainEvent::Response {
            id: 7,
            result: Ok(payload),
        }));
        assert!(!state.pending_waveforms.contains_key(&7));
        let cached = state
            .waveform(10)
            .expect("cached waveform");
        assert_eq!(cached.bins.len(), 2);
        assert!(state.response_errors.is_empty());

        state.pending_waveforms.insert(8, 11);
        assert!(state.apply_event(response_error(
            8,
            "not_analysed",
            "track 11 has not been analysed",
        )));
        assert!(!state.pending_waveforms.contains_key(&8));
        assert!(matches!(state.waveforms.get(&11), Some(None)));
        state.pending_waveforms.insert(9, 12);
        assert!(state.apply_event(response_error(
            9,
            "waveform_unavailable",
            "waveform summary for track 12 is unavailable",
        )));
        assert!(matches!(state.waveforms.get(&12), Some(None)));
        assert!(
            state.response_errors.is_empty(),
            "lazy waveform failures must not surface as response errors"
        );
        assert!(
            state
                .notices
                .iter()
                .all(|notice| !matches!(notice.key, NoticeKey::Request(8) | NoticeKey::Request(9)))
        );
    }

    #[test]
    fn reanalysis_request_drops_cached_and_pending_waveforms() {
        let mut state = State::default();
        state.waveforms.insert(10, cached_waveform());
        state.pending_waveforms.insert(3, 10);
        state.request_reanalyse(10);
        assert!(!state.waveforms.contains_key(&10));
        assert!(state.pending_waveforms.is_empty());
    }
}
