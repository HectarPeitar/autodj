//! The dark openDJ-style shell rendered from the latest Session snapshot.

use autodj_protocol::{
    AnalysisStatus, ArmMode, Diagnostic, LibrarySnapshot, LibraryTrack, MixPlanFallbackReason,
    PreloadLock, SessionSnapshot, TrackFeatures, TransitionState, TransitionStatus, TransportState,
};
use rune::{
    Align, Color, Cx, El, FontWidth, GridTrack, ScrollSpec, TextCase, TextStyle, Tx, col, el, row,
    text, text_input,
};

use crate::model::{ConnectionState, LibrarySortColumn, NoticeKey, State};
use crate::theme::Kit;

const RAIL_WIDTH: f32 = 196.0;
const RAIL_PADDING: f32 = 8.0;
const ANALYSIS_CARD_PADDING: f32 = 8.0;

pub fn view(state: &State, _: &mut Cx<State>) -> El {
    let k = Kit::dark();
    if let ConnectionState::Failed { code, message } = &state.connection {
        return error_screen(&k, code, message, state.snapshot.log_directory.as_deref());
    }
    col()
        .key("app-shell")
        .w_full()
        .h_full()
        .fill(k.bg)
        .child(top_bar(&k, state))
        .child(waveform_area(&k, &state.snapshot))
        .child(deck_cards(&k, &state.snapshot))
        .child(transport_row(&k, &state.snapshot))
        .child(bottom_columns(&k, state))
}

fn top_bar(k: &Kit, state: &State) -> El {
    let k = *k;
    let wordmark = row()
        .items_center()
        .gap(7.0)
        .child(el().size(8.0, 8.0).radius(2.0).fill(k.accent))
        .child(
            text("autodj")
                .font(TextStyle::new(15.0, 700.0))
                .color(k.text),
        );

    let gear = el()
        .key("settings-button")
        .role("button")
        .label("Settings")
        .size(28.0, 28.0)
        .radius(4.0)
        .border(1.0, k.border_soft)
        .center()
        .child(
            el().size(13.0, 13.0)
                .radius(7.0)
                .border(2.0, k.muted)
                .center()
                .child(el().size(4.0, 4.0).radius(2.0).fill(k.muted)),
        );

    let status_dot = match state.connection {
        ConnectionState::Connecting => k.amber,
        ConnectionState::Connected => k.green,
        ConnectionState::Failed { .. } => k.red,
    };
    let status = row()
        .key("connection-status")
        .role("status")
        .label(format!("Connection: {}", state.connection.status_label()))
        .h(24.0)
        .px(8.0)
        .gap(6.0)
        .items_center()
        .radius(12.0)
        .fill(k.panel_deep)
        .border(1.0, k.border_soft)
        .child(el().size(6.0, 6.0).radius(3.0).fill(status_dot))
        .child(
            text(state.connection.status_label())
                .font(k.tiny())
                .color(k.muted),
        );

    let gain_fill = el().w(70.0).h(4.0).radius(2.0).fill(k.dim);
    let master = row()
        .key("master-controls")
        .label("Master placeholder")
        .aria_disabled(true)
        .gap(8.0)
        .items_center()
        .child(section(k, "Master"))
        .child(
            el().w(88.0)
                .h(4.0)
                .radius(2.0)
                .fill(k.track)
                .child(gain_fill),
        )
        .child(
            text("—")
                .key("master-gain-value")
                .font(k.numeric_small())
                .color(k.dim),
        )
        .child(
            row()
                .key("master-placeholder")
                .h(17.0)
                .px(5.0)
                .items_center()
                .radius(2.0)
                .fill(k.panel_deep)
                .border(1.0, k.border)
                .child(
                    text("Placeholder")
                        .font(TextStyle::new(8.5, 600.0))
                        .color(k.muted),
                ),
        )
        .child(vu_placeholder(k));

    row()
        .key("top-bar")
        .role("banner")
        .label("Top bar")
        .h(44.0)
        .w_full()
        .px(14.0)
        .grid_columns(&[
            GridTrack::new(0.0, 1.0),
            GridTrack::auto(),
            GridTrack::new(0.0, 1.0),
        ])
        .items_center()
        .border_sides([0.0, 0.0, 1.0, 0.0], k.border_soft)
        .child(row().items_center().child(gear))
        .child(row().justify_center().items_center().child(wordmark))
        .child(
            row()
                .justify_end()
                .items_center()
                .gap(10.0)
                .child(status)
                .child(master),
        )
}

fn vu_placeholder(k: Kit) -> El {
    let channel = |name: &str| {
        let mut segments = row().gap(1.5).items_center();
        for _ in 0..8 {
            segments = segments.child(el().size(4.0, 5.0).radius(1.0).fill(k.border));
        }
        row()
            .gap(4.0)
            .items_center()
            .child(text(name).font(TextStyle::new(8.0, 600.0)).color(k.dim))
            .child(segments)
    };
    col()
        .key("master-vu")
        .label("Master stereo level placeholder")
        .gap(3.0)
        .child(channel("L"))
        .child(channel("R"))
}

fn waveform_area(k: &Kit, snapshot: &SessionSnapshot) -> El {
    let k = *k;
    let current = snapshot
        .current_track_id
        .and_then(|id| find_track(snapshot, id));
    let next = snapshot
        .next_track_id
        .and_then(|id| find_track(snapshot, id));
    col()
        .key("waveform-area")
        .role("region")
        .label("Waveform area")
        .w_full()
        .px(14.0)
        .pt(10.0)
        .pb(2.0)
        .gap(6.0)
        .child(waveform_strip(
            &k,
            "waveform-current",
            "Current",
            snapshot.current_track_id,
            current,
            true,
        ))
        .child(waveform_strip(
            &k,
            "waveform-next",
            "Next",
            snapshot.next_track_id,
            next,
            false,
        ))
}

fn waveform_strip(
    k: &Kit,
    key: &str,
    tag: &str,
    track_id: Option<usize>,
    track: Option<&TrackFeatures>,
    is_current: bool,
) -> El {
    let k = *k;
    let badge = if is_current {
        badge(tag, k.accent, k.current_badge_fg, k.accent)
    } else {
        badge(tag, k.panel_deep, k.muted, k.border)
    };
    let right_text = match track {
        Some(features) => format_time(features.duration),
        None => "—".to_string(),
    };
    let title = track_title(track_id, track, is_current);
    let overlay = row()
        .w_full()
        .justify_between()
        .items_center()
        .gap(8.0)
        .child(
            row().items_center().gap(7.0).child(badge).child(
                text(title)
                    .font(TextStyle::new(11.0, 500.0))
                    .color(k.text_soft)
                    .truncate(),
            ),
        )
        .child(text(right_text).font(k.numeric_small()).color(k.text_soft));

    let body = if track.is_some() {
        col()
            .w_full()
            .h_full()
            .justify_between()
            .px(8.0)
            .py(6.0)
            .child(overlay)
            .child(waveform_pending(k, format!("{key}-pending"), 40.0))
    } else {
        col()
            .w_full()
            .h_full()
            .justify_between()
            .px(8.0)
            .py(6.0)
            .child(overlay)
            .child(
                col().grow(1.0).center().child(
                    text(format!("{tag} track waveform"))
                        .font(k.small())
                        .color(k.dim),
                ),
            )
    };
    el().key(key)
        .h(64.0)
        .w_full()
        .radius(3.0)
        .fill(k.strip)
        .border(1.0, k.strip_border)
        .child(body)
}

fn deck_cards(k: &Kit, snapshot: &SessionSnapshot) -> El {
    let k = *k;
    el().key("deck-cards")
        .w_full()
        .px(14.0)
        .pt(4.0)
        .pb(8.0)
        .grid_columns(&[GridTrack::new(0.0, 1.0), GridTrack::new(0.0, 1.0)])
        .gaps(0.0, 8.0)
        .child(deck_card(
            &k,
            "deck-current",
            "Current",
            true,
            snapshot.current_track_id,
            snapshot,
        ))
        .child(deck_card(
            &k,
            "deck-next",
            "Next",
            false,
            snapshot.next_track_id,
            snapshot,
        ))
}

fn deck_card(
    k: &Kit,
    key: &str,
    tag: &str,
    is_current: bool,
    track_id: Option<usize>,
    snapshot: &SessionSnapshot,
) -> El {
    let k = *k;
    let track = track_id.and_then(|id| find_track(snapshot, id));
    let art = el()
        .size(84.0, 84.0)
        .radius(3.0)
        .fill(k.panel_deep)
        .border(1.0, k.border_soft)
        .center()
        .child(note_placeholder(k));
    let tag_badge = if is_current {
        badge(tag, k.accent_soft, k.accent, k.accent_line)
    } else {
        badge(tag, k.panel_3, k.muted, k.border)
    };
    let title_text = track_title(track_id, track, is_current);
    let time_text = track
        .map(|features| format_time(features.duration))
        .unwrap_or_else(|| "—".to_string());
    let head = row()
        .w_full()
        .items_center()
        .gap(8.0)
        .child(tag_badge)
        .child(
            text(title_text)
                .font(k.deck_title())
                .color(if track.is_some() { k.text } else { k.muted })
                .grow(1.0)
                .truncate(),
        )
        .child(
            text(time_text)
                .key(format!("{key}-time"))
                .font(k.deck_time())
                .color(if track.is_some() { k.text } else { k.dim }),
        );

    let meta_left = match track {
        Some(features) => track_facts(k, features),
        None => text(if is_current {
            "Stopped"
        } else {
            "Waiting for queue"
        })
        .font(k.tiny())
        .color(k.dim),
    };
    let meta = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(meta_left)
        .child(
            text(deck_transition_summary(snapshot.transition.as_ref()))
                .font(k.tiny())
                .color(k.dim)
                .truncate(),
        );

    let wave = if track.is_some() {
        waveform_pending(k, format!("{key}-pending"), 34.0)
    } else {
        el().h(34.0).w_full().center().child(
            text(if is_current {
                "Playback visuals appear when the Session starts"
            } else {
                "Queue tracks or open a Crate to start"
            })
            .font(TextStyle::new(10.0, 400.0))
            .color(k.dim),
        )
    };

    let body = col()
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .justify_between()
        .child(head)
        .child(meta)
        .child(wave);
    row()
        .key(key)
        .role("region")
        .label(if is_current {
            "Current deck"
        } else {
            "Next deck"
        })
        .h(104.0)
        .min_w(0.0)
        .px(10.0)
        .gap(12.0)
        .items_center()
        .radius(4.0)
        .fill(k.panel)
        .border(1.0, k.border_soft)
        .child(art)
        .child(body)
}

fn note_placeholder(k: Kit) -> El {
    col()
        .items_center()
        .gap(3.0)
        .child(
            el().size(18.0, 18.0)
                .radius(9.0)
                .border(2.0, k.dim)
                .center()
                .child(el().size(4.0, 4.0).radius(2.0).fill(k.dim)),
        )
        .child(el().w(12.0).h(2.0).radius(1.0).fill(k.dim))
}

fn transport_row(k: &Kit, snapshot: &SessionSnapshot) -> El {
    let k = *k;
    let is_playing = snapshot.playback_state == TransportState::Playing;
    let is_paused = snapshot.playback_state == TransportState::Paused;
    let active = is_playing || is_paused;

    let pause_label = if is_paused { "Resume" } else { "Pause" };
    let start_stop_label = if active { "Stop" } else { "Start Automix" };
    let center = row()
        .items_center()
        .gap(8.0)
        .child(button_placeholder(
            k,
            "transport-pause",
            pause_label,
            false,
            false,
            active,
        ))
        .child(button_placeholder(
            k,
            "transport-start-stop",
            start_stop_label,
            !active,
            active,
            true,
        ))
        .child(button_placeholder(
            k,
            "transport-next",
            "Next",
            false,
            false,
            is_playing,
        ));

    let planned = format_planned_length(snapshot.planned_length_seconds);
    let left = row()
        .items_center()
        .gap(8.0)
        .child(section(k, "Planned length"))
        .child(
            row()
                .key("planned-length")
                .role("combobox")
                .label("Planned set length")
                .h(28.0)
                .px(9.0)
                .items_center()
                .radius(3.0)
                .fill(k.panel_deep)
                .border(1.0, k.border)
                .child(text(planned).font(k.small()).color(k.text_soft)),
        );

    let runout = format_runout_placeholder();
    let right = row()
        .justify_end()
        .items_center()
        .gap(7.0)
        .child(section(k, "Queue ends in"))
        .child(text(runout).font(k.numeric()).color(k.text));

    let main = el()
        .w_full()
        .grid_columns(&[
            GridTrack::new(0.0, 1.0),
            GridTrack::auto(),
            GridTrack::new(0.0, 1.0),
        ])
        .items_center()
        .gap(12.0)
        .child(left)
        .child(center)
        .child(right);

    let playback = row()
        .items_center()
        .gap(6.0)
        .child(section(k, "Playback"))
        .child(
            text(transport_label(snapshot.playback_state))
                .key("playback-state")
                .font(TextStyle::new(10.5, 600.0))
                .color(if is_playing { k.accent } else { k.text_soft }),
        )
        .child(text("·").color(k.dim))
        .child(
            text(transition_summary(snapshot.transition.as_ref()))
                .key("transition-status")
                .font(k.small())
                .color(
                    if snapshot
                        .transition
                        .as_ref()
                        .and_then(|t| t.warning.as_ref())
                        .is_some()
                    {
                        k.amber
                    } else {
                        k.muted
                    },
                ),
        );

    let lock_text = preload_lock_summary(&snapshot.preload_lock);
    let lock_active = snapshot.preload_lock.active;
    let lock_chip = row()
        .key("preload-lock")
        .label(lock_text.clone())
        .gap(5.0)
        .items_center()
        .h(22.0)
        .px(8.0)
        .radius(11.0)
        .fill(if lock_active {
            k.accent_soft
        } else {
            Color::TRANSPARENT
        })
        .border(
            1.0,
            if lock_active {
                k.accent_line
            } else {
                k.border_soft
            },
        )
        .child(
            el().size(5.0, 5.0)
                .radius(2.5)
                .fill(if lock_active { k.accent } else { k.dim }),
        )
        .child(
            text(lock_text)
                .font(k.tiny())
                .color(if lock_active { k.accent } else { k.dim }),
        );

    let status = row()
        .w_full()
        .justify_between()
        .items_center()
        .gap(12.0)
        .pt(5.0)
        .pb(6.0)
        .child(playback)
        .child(lock_chip);

    col()
        .key("transport-row")
        .role("region")
        .label("Transport")
        .w_full()
        .px(14.0)
        .pt(2.0)
        .child(main)
        .child(status)
}

fn bottom_columns(k: &Kit, state: &State) -> El {
    let k = *k;
    el().key("bottom-columns")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(14.0)
        .pb(12.0)
        .grid_columns(&[
            GridTrack::fixed(RAIL_WIDTH),
            GridTrack::new(0.0, 1.0),
            GridTrack::fixed(340.0),
        ])
        .gaps(0.0, 8.0)
        .child(library_rail(&k, state))
        .child(song_list(&k, state))
        .child(queue_panel(&k, &state.snapshot))
}

fn panel(k: Kit) -> El {
    col()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .radius(4.0)
        .fill(k.panel)
        .border(1.0, k.border_soft)
}

fn library_rail(k: &Kit, state: &State) -> El {
    let k = *k;
    let snapshot = &state.snapshot;
    let track_count = state.library.tracks.len();
    let all_tracks = row()
        .key("rail-all-tracks")
        .role("button")
        .label(format!("All tracks ({track_count})"))
        .h(28.0)
        .px(8.0)
        .gap(7.0)
        .items_center()
        .radius(3.0)
        .fill(k.accent_soft)
        .border(1.0, k.accent_line)
        .child(library_mark(k.accent))
        .child(text("All tracks").font(k.body()).color(k.text).grow(1.0))
        .child(
            text(track_count.to_string())
                .font(k.numeric_small())
                .color(k.accent),
        );

    let imports = row().mt(6.0).gap(5.0).children([
        small_action_button(k, "import-files", "+ Add songs", |s, tx| {
            s.pick_import_files(tx)
        }),
        small_action_button(k, "import-folder", "+ Add folder", |s, tx| {
            s.pick_import_folder(tx)
        }),
    ]);

    let mut rail_children: Vec<El> = vec![all_tracks, imports];
    for progress in progress_entries(snapshot, &state.library) {
        rail_children.push(analysis_card(k, progress));
    }
    rail_children.push(row().w_full().px(2.0).pt(12.0).child(section(k, "Crates")));
    rail_children.push(
        col().key("crate-list").w_full().gap(1.0).child(
            text("No crates yet")
                .font(TextStyle::new(10.5, 400.0))
                .color(k.dim)
                .px(2.0),
        ),
    );
    rail_children.push(
        row()
            .key("new-crate")
            .role("button")
            .label("New crate")
            .aria_disabled(true)
            .h(26.0)
            .px(7.0)
            .gap(5.0)
            .items_center()
            .radius(3.0)
            .border(1.0, k.border)
            .child(text("+ New crate").font(k.small()).color(k.muted)),
    );
    rail_children.push(el().grow(1.0).min_h(0.0));

    let diagnostics = collect_diagnostics(snapshot, state);
    let warning_count = diagnostics
        .iter()
        .filter(|entry| entry.severity == Severity::Warning)
        .count();
    let error_count = diagnostics
        .iter()
        .filter(|entry| entry.severity == Severity::Error)
        .count();
    let summary_text = format!(
        "{warning_count} {} · {error_count} {}",
        if warning_count == 1 {
            "warning"
        } else {
            "warnings"
        },
        if error_count == 1 { "error" } else { "errors" }
    );
    let summary_color = if error_count > 0 {
        k.red
    } else if warning_count > 0 {
        k.amber
    } else {
        k.dim
    };
    let diagnostics_summary = row()
        .key("diagnostics-summary")
        .gap(5.0)
        .items_center()
        .child(el().size(5.0, 5.0).radius(2.5).fill(summary_color))
        .child(
            text(summary_text)
                .font(TextStyle::new(10.0, 500.0))
                .color(summary_color),
        );

    let log_text = snapshot
        .log_directory
        .clone()
        .unwrap_or_else(|| "No session log yet".to_string());
    let log_line = row()
        .key("log-folder")
        .gap(5.0)
        .items_center()
        .child(folder_mark(k))
        .child(text(log_text).font(k.mono()).color(k.muted).truncate());

    let footer = col()
        .w_full()
        .mt(6.0)
        .pt(7.0)
        .gap(5.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], k.border_soft)
        .child(diagnostics_summary)
        .child(log_line);

    rail_children.push(footer);

    panel(k)
        .key("library-rail")
        .role("region")
        .label("Library rail")
        .px(RAIL_PADDING)
        .py(RAIL_PADDING)
        .children(rail_children)
}

struct ProgressEntry {
    key: &'static str,
    label: String,
    fraction: f32,
}

fn progress_entries(snapshot: &SessionSnapshot, library: &LibrarySnapshot) -> Vec<ProgressEntry> {
    let mut entries = Vec::new();
    if let Some(progress) = &snapshot.import_progress
        && progress.completed_paths < progress.total_paths
    {
        let fraction = if progress.total_paths == 0 {
            0.0
        } else {
            progress.completed_paths as f32 / progress.total_paths as f32
        };
        entries.push(ProgressEntry {
            key: "analysis-import",
            label: format!(
                "Importing {}/{} paths",
                progress.completed_paths, progress.total_paths
            ),
            fraction,
        });
    }
    let analysing: Vec<f64> = library
        .tracks
        .iter()
        .filter_map(|track| match &track.analysis_status {
            AnalysisStatus::Analysing { progress } => Some(progress.clamp(0.0, 1.0)),
            _ => None,
        })
        .collect();
    if !analysing.is_empty() {
        let count = analysing.len();
        let average = analysing.iter().sum::<f64>() / count as f64;
        entries.push(ProgressEntry {
            key: "analysis-tracks",
            label: format!(
                "Analysing {count} track{}",
                if count == 1 { "" } else { "s" }
            ),
            fraction: average as f32,
        });
    } else if !snapshot.analysis_progress.is_empty() {
        let count = snapshot.analysis_progress.len();
        let average = snapshot
            .analysis_progress
            .iter()
            .map(|progress| progress.progress.clamp(0.0, 1.0))
            .sum::<f64>()
            / count as f64;
        entries.push(ProgressEntry {
            key: "analysis-tracks",
            label: format!(
                "Analysing {count} track{}",
                if count == 1 { "" } else { "s" }
            ),
            fraction: average as f32,
        });
    }
    entries
}

fn analysis_card(k: Kit, entry: ProgressEntry) -> El {
    let pct = (entry.fraction * 100.0).round() as u32;
    let fill_width = (RAIL_WIDTH - 2.0 * (RAIL_PADDING + ANALYSIS_CARD_PADDING))
        * entry.fraction.clamp(0.0, 1.0);
    col()
        .key(entry.key)
        .w_full()
        .mt(8.0)
        .px(ANALYSIS_CARD_PADDING)
        .py(7.0)
        .gap(5.0)
        .radius(3.0)
        .fill(k.panel_deep)
        .border(1.0, k.border)
        .child(
            row()
                .w_full()
                .justify_between()
                .items_center()
                .child(
                    text(entry.label)
                        .font(TextStyle::new(10.0, 500.0))
                        .color(k.muted),
                )
                .child(
                    text(format!("{pct}%"))
                        .font(k.numeric_small())
                        .color(k.amber),
                ),
        )
        .child(
            el().w_full()
                .h(3.0)
                .radius(2.0)
                .fill(k.track)
                .child(el().w(fill_width.max(0.0)).h(3.0).radius(2.0).fill(k.amber)),
        )
}

fn song_list(k: &Kit, state: &State) -> El {
    let k = *k;
    let snapshot = &state.snapshot;
    let visible = state.visible_library_tracks();
    let track_count = state.library.tracks.len();
    let search = text_input(&state.search, TextStyle::new(11.0, 400.0))
        .key("library-search")
        .role("searchbox")
        .label("Search title or artist")
        .single_line()
        .h(26.0)
        .w(174.0)
        .px(8.0)
        .align_y(Align::Center)
        .radius(3.0)
        .fill(k.panel_deep)
        .border(1.0, k.border)
        .color(k.text)
        .placeholder("Search title or artist", k.dim)
        .on_edit(|state: &mut State| &mut state.search);
    let header = row()
        .key("song-list-header")
        .w_full()
        .items_center()
        .gap(8.0)
        .px(10.0)
        .py(8.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], k.border_soft)
        .child(
            row()
                .items_center()
                .gap(7.0)
                .grow(1.0)
                .child(
                    text("All tracks")
                        .font(TextStyle::new(12.5, 600.0))
                        .color(k.text),
                )
                .child(
                    text(format!(
                        "{} track{}",
                        track_count,
                        if track_count == 1 { "" } else { "s" }
                    ))
                    .font(k.small())
                    .color(k.dim),
                ),
        )
        .child(search);

    let diagnostics = diagnostics_list(k, state);
    let col_head = row()
        .w_full()
        .px(10.0)
        .py(5.0)
        .gaps(0.0, 4.0)
        .items_center()
        .grid_columns(&song_columns())
        .child(column_title(k, state, LibrarySortColumn::Title, false))
        .child(column_title(k, state, LibrarySortColumn::Artist, false))
        .child(column_title(k, state, LibrarySortColumn::Duration, true))
        .child(column_title(k, state, LibrarySortColumn::Bpm, true))
        .child(column_title(k, state, LibrarySortColumn::Key, true))
        .child(column_title(k, state, LibrarySortColumn::Energy, false))
        .child(column_title(k, state, LibrarySortColumn::Status, false));

    let mut rows = col()
        .key("song-rows")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default());
    if visible.is_empty() {
        rows = rows.child(
            col().w_full().py(24.0).center().child(
                text(if state.library.tracks.is_empty() {
                    "No tracks in the Library yet"
                } else {
                    "No tracks match the search"
                })
                .font(k.small())
                .color(k.dim),
            ),
        );
    } else {
        for (index, track) in visible.iter().enumerate() {
            rows = rows.child(track_row(k, snapshot, track, index));
        }
    }

    panel(k)
        .key("song-list")
        .role("region")
        .label("Song list")
        .child(header)
        .children(diagnostics)
        .child(col_head)
        .child(rows)
}

fn diagnostics_list(k: Kit, state: &State) -> Option<El> {
    let diagnostics: Vec<DiagnosticEntry> = collect_diagnostics(&state.snapshot, state)
        .into_iter()
        .filter(|entry| state.notice_visible(&entry.key))
        .collect();
    if diagnostics.is_empty() {
        return None;
    }
    let mut list = col()
        .key("song-list-diagnostics")
        .w_full()
        .px(10.0)
        .pt(6.0)
        .gap(4.0);
    for (index, entry) in diagnostics.into_iter().enumerate() {
        let is_error = entry.severity == Severity::Error;
        let color = if is_error { k.red } else { k.amber };
        let surface = if is_error {
            k.red_surface
        } else {
            k.warn_surface
        };
        list = list.child(
            row()
                .key(format!("diagnostic-{index}"))
                .w_full()
                .items_start()
                .gap(6.0)
                .px(7.0)
                .py(4.0)
                .radius(3.0)
                .fill(surface)
                .border(1.0, color.alpha(0.30))
                .child(el().size(5.0, 5.0).radius(2.5).fill(color).mt(4.0))
                .child(
                    text(entry.message)
                        .font(TextStyle::new(10.5, 500.0))
                        .color(color)
                        .grow(1.0)
                        .shrink()
                        .wrap(),
                ),
        );
    }
    Some(list)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Severity {
    Warning,
    Error,
}

struct DiagnosticEntry {
    key: NoticeKey,
    severity: Severity,
    message: String,
}

fn collect_diagnostics(snapshot: &SessionSnapshot, state: &State) -> Vec<DiagnosticEntry> {
    let mut out: Vec<DiagnosticEntry> = snapshot
        .warnings
        .iter()
        .map(|Diagnostic { message, .. }| DiagnosticEntry {
            key: NoticeKey::Message(message.clone()),
            severity: Severity::Warning,
            message: message.clone(),
        })
        .collect();
    if let Some(warning) = snapshot
        .transition
        .as_ref()
        .and_then(|transition| transition.warning.as_ref())
        && !out.iter().any(|entry| entry.message == *warning)
    {
        out.push(DiagnosticEntry {
            key: NoticeKey::Message(warning.clone()),
            severity: Severity::Warning,
            message: warning.clone(),
        });
    }
    for Diagnostic { message, .. } in &snapshot.errors {
        out.push(DiagnosticEntry {
            key: NoticeKey::Message(message.clone()),
            severity: Severity::Error,
            message: message.clone(),
        });
    }
    if let Some(message) = &state.action_error {
        out.push(DiagnosticEntry {
            key: NoticeKey::Message(message.clone()),
            severity: Severity::Error,
            message: message.clone(),
        });
    }
    for (id, message) in &state.response_errors {
        out.push(DiagnosticEntry {
            key: NoticeKey::Request(*id),
            severity: Severity::Error,
            message: message.clone(),
        });
    }
    out
}

fn track_row(k: Kit, snapshot: &SessionSnapshot, track: &LibraryTrack, index: usize) -> El {
    let queued = snapshot.queue.contains(&track.track_id);
    let row_bg = if index % 2 == 1 { k.row_alt } else { k.panel };
    let (status_text, status_color, can_reanalyse) = match &track.analysis_status {
        AnalysisStatus::Unanalysed => ("Unanalysed".to_string(), k.dim, true),
        AnalysisStatus::Analysing { progress } => (
            format!("Analysing {:.0}%", progress * 100.0),
            k.amber,
            false,
        ),
        AnalysisStatus::Analysed => ("Analysed".to_string(), k.green, false),
        AnalysisStatus::Failed { .. } => ("Failed".to_string(), k.red, true),
    };
    let mut status_cell = row()
        .items_center()
        .gap(5.0)
        .child(el().size(5.0, 5.0).radius(2.5).fill(status_color))
        .child(
            text(status_text)
                .font(TextStyle::new(10.0, 500.0))
                .color(status_color)
                .truncate(),
        );
    if can_reanalyse {
        let track_id = track.track_id;
        status_cell = status_cell.child(
            el().key(format!("reanalyse-track-{track_id}"))
                .role("button")
                .label(format!("Re-analyse track {track_id}"))
                .h(20.0)
                .px(6.0)
                .items_center()
                .justify_center()
                .radius(3.0)
                .fill(k.button)
                .border(1.0, k.button_border)
                .on_press(move |state: &mut State| state.request_reanalyse(track_id))
                .child(
                    text("Re-analyse")
                        .font(TextStyle::new(9.5, 600.0))
                        .color(k.text_soft),
                ),
        );
    }
    row()
        .key(format!("track-row-{}", track.track_id))
        .w_full()
        .px(10.0)
        .h(30.0)
        .gaps(0.0, 4.0)
        .items_center()
        .fill(row_bg)
        .grid_columns(&song_columns())
        .opacity(if queued { 0.55 } else { 1.0 })
        .child(
            text(track.title.clone())
                .font(TextStyle::new(11.5, 500.0))
                .color(k.text)
                .truncate(),
        )
        .child(
            text(track.artist.clone().unwrap_or_else(|| "—".to_string()))
                .font(k.small())
                .color(k.muted)
                .truncate(),
        )
        .child(table_value(k, format_time(track.duration), true))
        .child(table_value(k, format_bpm(track.bpm), true))
        .child(table_value(
            k,
            if track.key.is_empty() {
                "—".to_string()
            } else {
                track.key.clone()
            },
            true,
        ))
        .child(table_value(
            k,
            track
                .energy_rating
                .map_or_else(|| "—".to_string(), |rating| format!("E{rating}")),
            false,
        ))
        .child(status_cell)
}

fn song_columns() -> [GridTrack; 7] {
    [
        GridTrack::new(0.0, 1.3),
        GridTrack::new(0.0, 1.0),
        GridTrack::fixed(58.0),
        GridTrack::fixed(48.0),
        GridTrack::fixed(50.0),
        GridTrack::fixed(64.0),
        GridTrack::fixed(154.0),
    ]
}

fn column_title(k: Kit, state: &State, column: LibrarySortColumn, right: bool) -> El {
    let active = state.sort_column == column;
    let mut label = column.label().to_string();
    if active {
        label.push_str(if state.sort_ascending { " ▲" } else { " ▼" });
    }
    let mut t = text(label)
        .font(k.section())
        .color(if active { k.text } else { k.dim })
        .font_width(FontWidth::CONDENSED)
        .text_case(TextCase::Uppercase);
    if right {
        t = t.align(Align::End);
    }
    row()
        .key(format!("sort-{}", column.key()))
        .role("button")
        .label(format!("Sort by {}", column.label()))
        .items_center()
        .on_press(move |state: &mut State| state.toggle_sort(column))
        .child(t)
}

fn table_value(k: Kit, value: String, numeric: bool) -> El {
    let style = if numeric {
        k.numeric_small()
    } else {
        k.small()
    };
    text(value).font(style).color(k.text_soft).truncate()
}

fn queue_panel(k: &Kit, snapshot: &SessionSnapshot) -> El {
    let k = *k;
    let order_button = button_placeholder(
        k,
        "order-queue",
        "Order queue",
        false,
        false,
        snapshot.queue.len() >= 2,
    );
    let header = col()
        .w_full()
        .px(10.0)
        .pt(8.0)
        .pb(6.0)
        .gap(5.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], k.border_soft)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(7.0)
                .child(
                    text("Queue")
                        .font(TextStyle::new(12.5, 600.0))
                        .color(k.text),
                )
                .child(
                    row()
                        .key("queue-order-badge")
                        // Placeholder until the Phase 4 Session snapshot carries queue_ordered.
                        .label("Queue order state pending")
                        .h(18.0)
                        .px(5.0)
                        .items_center()
                        .radius(2.0)
                        .fill(k.panel_3)
                        .border(1.0, k.border)
                        .child(text("—").font(TextStyle::new(8.5, 700.0)).color(k.muted)),
                )
                .child(el().grow(1.0))
                .child(order_button),
        )
        .child(
            text(format!(
                "Ends in {} · {} track{}",
                format_runout_placeholder(),
                snapshot.queue.len(),
                if snapshot.queue.len() == 1 { "" } else { "s" }
            ))
            .key("queue-runout")
            .font(k.small())
            .color(k.muted),
        );

    let body = if snapshot.queue.is_empty() {
        col()
            .key("queue-empty")
            .grow(1.0)
            .min_h(0.0)
            .center()
            .px(24.0)
            .gap(6.0)
            .child(
                el().size(26.0, 26.0)
                    .radius(6.0)
                    .border(1.0, k.border)
                    .center()
                    .child(el().size(6.0, 6.0).radius(2.0).fill(k.dim)),
            )
            .child(
                text("Queue is empty")
                    .font(TextStyle::new(12.0, 600.0))
                    .color(k.text_soft),
            )
            .child(
                text("Press + Queue on a track, drag a Crate here, or press Start Automix with a Crate open.")
                    .font(TextStyle::new(10.5, 400.0))
                    .color(k.dim)
                    .wrap()
                    .align(Align::Center),
            )
    } else {
        let mut rows = col()
            .key("queue-rows")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec::default());
        for (index, track_id) in snapshot.queue.iter().copied().enumerate() {
            rows = rows.child(queue_row(k, snapshot, index, track_id));
        }
        rows
    };

    panel(k)
        .key("queue-panel")
        .role("region")
        .label("Queue panel")
        .child(header)
        .child(body)
}

fn queue_row(k: Kit, snapshot: &SessionSnapshot, index: usize, track_id: usize) -> El {
    let features = find_track(snapshot, track_id);
    let locked = snapshot.preload_lock.active && snapshot.preload_lock.track_id == Some(track_id);
    let pinned = snapshot.pins.contains(&index);
    let is_next = snapshot.next_track_id == Some(track_id);
    let title = format!("Track {track_id}");
    let sub = match features {
        Some(features) => format!(
            "{} · {} BPM · {} · E{}",
            features.artist.as_deref().unwrap_or("—"),
            format_bpm(features.bpm),
            if features.key.is_empty() {
                "—"
            } else {
                &features.key
            },
            features
                .energy_rating
                .map_or_else(|| "—".to_string(), |rating| rating.to_string()),
        ),
        None => "Not in Session features".to_string(),
    };
    let mut info = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(1.0)
        .child(
            row()
                .items_center()
                .gap(5.0)
                .child(
                    text(title)
                        .font(TextStyle::new(11.5, 500.0))
                        .color(if locked { k.text } else { k.text_soft })
                        .truncate(),
                )
                .children(is_next.then(|| badge("Next", k.panel_3, k.muted, k.border)))
                .children(pinned.then(|| badge("Pin", k.panel_3, k.accent, k.accent_line)))
                .children(locked.then(|| badge("Lock", k.accent_soft, k.accent, k.accent_line))),
        )
        .child(
            text(sub)
                .font(TextStyle::new(9.5, 400.0))
                .color(k.muted)
                .truncate(),
        );
    if locked {
        info = info.child(
            text("Locked by the Preload lock")
                .font(TextStyle::new(9.0, 500.0))
                .color(k.accent),
        );
    }
    let duration = features
        .map(|features| format_time(features.duration))
        .unwrap_or_else(|| "—".to_string());
    row()
        .key(format!("queue-row-{index}"))
        .w_full()
        .px(10.0)
        .py(7.0)
        .gap(8.0)
        .items_center()
        .border_sides([0.0, 0.0, 1.0, 0.0], k.border_soft)
        .fill(if locked {
            k.accent_soft
        } else {
            Color::TRANSPARENT
        })
        .child(
            text(format!("{}", index + 1))
                .font(k.numeric_small())
                .color(k.dim)
                .w(16.0),
        )
        .child(info)
        .child(text(duration).font(k.numeric_small()).color(k.muted))
}

fn error_screen(k: &Kit, code: &str, message: &str, log_directory: Option<&str>) -> El {
    let k = *k;
    let wordmark = row()
        .items_center()
        .gap(7.0)
        .child(el().size(7.0, 7.0).radius(2.0).fill(k.accent))
        .child(
            text("autodj")
                .font(TextStyle::new(13.0, 700.0))
                .color(k.text_soft),
        );
    let meta = match log_directory {
        Some(directory) => format!("{code} · ui ↔ brain · {directory}"),
        None => format!("{code} · ui ↔ brain"),
    };
    col()
        .key("error-screen")
        .role("region")
        .label("Music stopped")
        .w_full()
        .h_full()
        .fill(k.bg)
        .px(40.0)
        .py(40.0)
        .items_center()
        .justify_center()
        .gap(16.0)
        .child(wordmark)
        .child(
            col()
                .key("error-card")
                .role("alert")
                .label("Music stopped")
                .max_w(460.0)
                .items_center()
                .gap(8.0)
                .child(
                    el().size(46.0, 46.0)
                        .radius(23.0)
                        .fill(k.red_surface)
                        .border(1.0, k.red.alpha(0.35))
                        .center()
                        .child(
                            text("!")
                                .font(TextStyle::new(20.0, 700.0))
                                .color(k.red),
                        ),
                )
                .child(
                    text("Music stopped")
                        .key("error-title")
                        .font(k.error_title())
                        .color(k.text),
                )
                .child(
                    text(message)
                        .key("error-message")
                        .font(TextStyle::new(13.0, 400.0))
                        .color(k.text_soft)
                        .wrap()
                        .align(Align::Center),
                )
                .child(
                    text(
                        "autodj does not reconnect or keep playing without the Brain — relaunch the app to start a new session.",
                    )
                    .key("error-detail")
                    .font(TextStyle::new(11.5, 400.0))
                    .color(k.muted)
                    .wrap()
                    .align(Align::Center),
                )
                .child(
                    row()
                        .key("error-meta")
                        .mt(12.0)
                        .px(10.0)
                        .py(5.0)
                        .radius(3.0)
                        .fill(k.panel_deep)
                        .border(1.0, k.border_soft)
                        .child(text(meta).font(k.mono()).color(k.dim)),
                ),
        )
}

fn section(k: Kit, label: &str) -> El {
    text(label)
        .font(k.section())
        .color(k.dim)
        .font_width(FontWidth::CONDENSED)
        .text_case(TextCase::Uppercase)
}

fn badge(label: &str, bg: Color, fg: Color, border: Color) -> El {
    row()
        .h(17.0)
        .px(5.0)
        .items_center()
        .radius(2.0)
        .fill(bg)
        .border(1.0, border)
        .child(
            text(label)
                .font(TextStyle::new(8.5, 700.0))
                .color(fg)
                .text_case(TextCase::Uppercase),
        )
}

fn small_action_button(
    k: Kit,
    key: &'static str,
    label: &str,
    on_press: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    row()
        .key(key)
        .role("button")
        .label(label)
        .h(25.0)
        .grow(1.0)
        .justify_center()
        .items_center()
        .radius(3.0)
        .fill(k.button)
        .border(1.0, k.button_border)
        .on_press(on_press)
        .child(text(label).font(k.small()).color(k.text_soft))
}

fn button_placeholder(
    k: Kit,
    key: &str,
    label: &str,
    primary: bool,
    danger: bool,
    enabled: bool,
) -> El {
    let (bg, border, fg) = if !enabled {
        (k.panel_deep, k.border_soft, k.muted)
    } else if primary {
        (k.accent, k.accent_strong, k.current_badge_fg)
    } else if danger {
        (Color::srgb(0xd94c4f), Color::srgb(0xe26669), Color::WHITE)
    } else {
        (k.button, k.button_border, k.text)
    };
    row()
        .key(key)
        .role("button")
        .label(label)
        .aria_disabled(!enabled)
        .h(30.0)
        .px(13.0)
        .items_center()
        .justify_center()
        .radius(3.0)
        .fill(bg)
        .border(1.0, border)
        .child(text(label).font(TextStyle::new(11.5, 600.0)).color(fg))
}

fn library_mark(color: Color) -> El {
    col().w(12.0).gap(2.0).center().children([
        el().w(11.0).h(1.5).radius(0.75).fill(color),
        el().w(11.0).h(1.5).radius(0.75).fill(color),
        el().w(7.0).h(1.5).radius(0.75).fill(color),
    ])
}

fn folder_mark(k: Kit) -> El {
    el().size(10.0, 8.0).radius(1.5).border(1.5, k.muted)
}

fn track_facts(k: Kit, features: &TrackFeatures) -> El {
    row()
        .items_center()
        .gap(5.0)
        .child(
            text(format_bpm(features.bpm))
                .font(k.numeric_small())
                .color(k.text),
        )
        .child(text("BPM").font(k.tiny()).color(k.dim))
        .child(text("·").font(k.tiny()).color(k.dim))
        .child(
            text(if features.key.is_empty() {
                "—".to_string()
            } else {
                features.key.clone()
            })
            .font(k.numeric_small())
            .color(k.text),
        )
        .child(text("·").font(k.tiny()).color(k.dim))
        .child(
            text(format!(
                "Energy {}",
                features
                    .energy_rating
                    .map_or_else(|| "—".to_string(), |rating| rating.to_string())
            ))
            .font(k.tiny())
            .color(k.muted),
        )
}

fn waveform_pending(k: Kit, key: String, height: f32) -> El {
    row()
        .key(key)
        .w_full()
        .h(height)
        .items_center()
        .justify_center()
        .gap(5.0)
        .child(el().size(6.0, 6.0).radius(3.0).border(1.5, k.dim))
        .child(text("Waveform pending").font(k.tiny()).color(k.dim))
}

fn find_track(snapshot: &SessionSnapshot, id: usize) -> Option<&TrackFeatures> {
    snapshot
        .track_features
        .iter()
        .find(|features| features.track_id == id)
}

fn track_title(track_id: Option<usize>, track: Option<&TrackFeatures>, is_current: bool) -> String {
    match (track_id, track) {
        (Some(id), Some(features)) => track_label(id, features),
        _ if is_current => "No track playing".to_string(),
        _ => "No next track".to_string(),
    }
}

fn track_label(id: usize, features: &TrackFeatures) -> String {
    let base = features
        .title
        .as_deref()
        .filter(|title| !title.trim().is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("Track {id}"));
    match features.artist.as_deref() {
        Some(artist) if !artist.is_empty() => format!("{base} — {artist}"),
        _ => base,
    }
}

fn format_time(seconds: f64) -> String {
    let total = if seconds.is_finite() {
        seconds.max(0.0).round() as u64
    } else {
        0
    };
    format!("{}:{:02}", total / 60, total % 60)
}

fn format_bpm(bpm: f64) -> String {
    if !bpm.is_finite() {
        "—".to_string()
    } else if (bpm.fract()).abs() < 0.05 {
        format!("{bpm:.0}")
    } else {
        format!("{bpm:.1}")
    }
}

fn format_planned_length(seconds: Option<f64>) -> String {
    match seconds {
        None => "Off".to_string(),
        Some(seconds) if !seconds.is_finite() => "Off".to_string(),
        Some(seconds) if seconds <= 0.0 => "Off".to_string(),
        Some(seconds) => {
            let minutes = (seconds / 60.0).round() as u64;
            if minutes < 60 {
                format!("{minutes} min")
            } else if minutes % 60 == 0 {
                format!("{} h", minutes / 60)
            } else if minutes % 30 == 0 {
                format!("{:.1} h", minutes as f64 / 60.0)
            } else {
                format!("{minutes} min")
            }
        }
    }
}

fn format_runout_placeholder() -> String {
    // Placeholder until the Brain sends the live runout estimate.
    "~—".to_string()
}

fn transport_label(state: TransportState) -> &'static str {
    match state {
        TransportState::Stopped => "Stopped",
        TransportState::Playing => "Playing",
        TransportState::Paused => "Paused",
    }
}

fn arm_mode_label(mode: ArmMode) -> &'static str {
    match mode {
        ArmMode::PhrasePlan => "Phrase plan",
        ArmMode::DefaultFade => "Default fade",
    }
}

fn transition_state_label(state: TransitionState) -> &'static str {
    match state {
        TransitionState::Armed => "Armed",
        TransitionState::InProgress => "In progress",
    }
}

fn transition_summary(transition: Option<&TransitionStatus>) -> String {
    let Some(transition) = transition else {
        return "No transition armed".to_string();
    };
    let mode = arm_mode_label(transition.mode);
    let state = transition_state_label(transition.state);
    let mut summary = format!(
        "{mode} · {state} · {}–{} · {:.0}%",
        format_time(transition.mix_point),
        format_time(transition.mix_end),
        transition.progress.clamp(0.0, 1.0) * 100.0
    );
    if let Some(reason) = &transition.fallback_reason {
        summary.push_str(" · fallback: ");
        summary.push_str(fallback_reason_label(reason));
    }
    if let Some(warning) = &transition.warning {
        summary.push_str(" · ");
        summary.push_str(warning);
    }
    summary
}

fn deck_transition_summary(transition: Option<&TransitionStatus>) -> String {
    match transition {
        None => "No transition armed".to_string(),
        Some(transition) => format!(
            "{} · {}",
            arm_mode_label(transition.mode),
            transition_state_label(transition.state)
        ),
    }
}

fn fallback_reason_label(reason: &MixPlanFallbackReason) -> &'static str {
    match reason {
        MixPlanFallbackReason::MissingFeatures => "missing features",
        MixPlanFallbackReason::NoUsablePlan => "no usable plan",
    }
}

fn preload_lock_summary(lock: &PreloadLock) -> String {
    match (lock.active, lock.track_id) {
        (true, Some(id)) => format!("Preload lock active · Track {id} locked"),
        (true, None) => "Preload lock active".to_string(),
        (false, _) => "Preload lock inactive".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brain::BrainEvent;
    use crate::fixtures::scene_state;
    use rune::Env;

    fn render(state: State) -> rune::Runtime<State> {
        let mut rt = rune::Runtime::new(state, view, (1280.0, 800.0), Env::new(true, 1.0));
        rt.frame(0.0);
        rt
    }

    fn all_text(rt: &rune::Runtime<State>) -> String {
        rt.elements()
            .into_iter()
            .filter_map(|element| element.text)
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn has_key(rt: &rune::Runtime<State>, key: &str) -> bool {
        rt.elements()
            .into_iter()
            .any(|element| element.key.as_deref() == Some(key) && !element.exiting)
    }

    fn assert_shell_regions(rt: &rune::Runtime<State>) {
        for key in [
            "top-bar",
            "waveform-area",
            "deck-current",
            "deck-next",
            "transport-row",
            "bottom-columns",
            "library-rail",
            "song-list",
            "queue-panel",
            "connection-status",
            "playback-state",
            "preload-lock",
        ] {
            assert!(has_key(rt, key), "missing shell region {key}");
            let (rect, _) = rt
                .presented(key)
                .unwrap_or_else(|| panic!("{key} not presented"));
            assert!(
                rect[2] > 0.0 && rect[3] > 0.0,
                "{key} has zero size: {rect:?}"
            );
        }
    }

    #[test]
    fn idle_fixture_renders_shell_with_connected_status() {
        let rt = render(scene_state("idle"));
        assert_shell_regions(&rt);
        let texts = all_text(&rt);
        assert!(texts.contains("autodj"), "wordmark missing: {texts}");
        assert!(
            texts.contains("Connected"),
            "connection state missing: {texts}"
        );
        assert!(texts.contains("Stopped"), "playback state missing: {texts}");
        assert!(
            texts.contains("Queue is empty"),
            "queue empty state missing"
        );
        assert!(
            texts.contains("0 warnings · 0 errors"),
            "diagnostics summary missing"
        );
        assert!(!has_key(&rt, "error-screen"));
    }

    #[test]
    fn playing_deck_cards_show_full_duration_until_live_position_exists() {
        let rt = render(scene_state("playing"));
        let elements = rt.elements();
        let time_for = |key: &str| {
            elements
                .iter()
                .find(|element| element.key.as_deref() == Some(key))
                .and_then(|element| element.text.clone())
                .unwrap_or_else(|| panic!("{key} missing"))
        };
        assert_eq!(time_for("deck-current-time"), "0:40");
        assert_eq!(time_for("deck-next-time"), "3:00");
    }

    #[test]
    fn track_waveforms_show_pending_placeholder_instead_of_synthetic_bars() {
        let rt = render(scene_state("playing"));
        for key in [
            "waveform-current-pending",
            "waveform-next-pending",
            "deck-current-pending",
            "deck-next-pending",
        ] {
            assert!(has_key(&rt, key), "missing pending waveform {key}");
        }
        let pending = all_text(&rt)
            .lines()
            .filter(|line| *line == "Waveform pending")
            .count();
        assert_eq!(pending, 4, "expected four pending waveforms");
    }

    #[test]
    fn master_gain_and_vu_are_disabled_and_marked_placeholder() {
        let rt = render(scene_state("playing"));
        let texts = all_text(&rt);
        assert!(
            texts.contains("Placeholder"),
            "master placeholder marker missing: {texts}"
        );
        assert!(!texts.contains("80%"), "hard-coded master gain still shown");
        let elements = rt.elements();
        let gain = elements
            .iter()
            .find(|element| element.key.as_deref() == Some("master-gain-value"))
            .and_then(|element| element.text.as_deref());
        assert_eq!(
            gain,
            Some("—"),
            "master gain should show a neutral placeholder"
        );
        let master = elements
            .iter()
            .find(|element| element.key.as_deref() == Some("master-controls"))
            .expect("master controls");
        assert!(master.disabled, "master controls should be disabled");
        let vu = elements
            .iter()
            .find(|element| element.key.as_deref() == Some("master-vu"))
            .expect("master VU");
        assert!(vu.disabled, "master VU should be disabled");
        assert!(
            vu.label
                .as_deref()
                .is_some_and(|label| label.to_lowercase().contains("placeholder")),
            "master VU label should mark the placeholder: {:?}",
            vu.label
        );
    }

    #[test]
    fn playing_fixture_shows_snapshot_state_warnings_and_errors() {
        let rt = render(scene_state("playing"));
        assert_shell_regions(&rt);
        let texts = all_text(&rt);
        assert!(texts.contains("Playing"));
        assert!(texts.contains("Track 1000000 — artist-a"));
        assert!(texts.contains("Track 1000001"));
        assert!(texts.contains("Phrase plan · In progress"));
        assert!(texts.contains("Preload lock active · Track 1000001 locked"));
        assert!(texts.contains("next track is locked by the Preload lock"));
        assert!(texts.contains("path does not exist"));
        assert!(texts.contains("Analysing 1 track"));
        assert!(texts.contains("75%"));
        assert!(texts.contains("1 warning · 1 error"));
        assert!(has_key(&rt, "queue-row-0"));
        assert!(has_key(&rt, "queue-order-badge"));
        assert!(has_key(&rt, "log-folder"));
        assert!(texts.contains("logs/session-1"));
    }

    #[test]
    fn analysing_fixture_shows_import_and_analysis_progress() {
        let rt = render(scene_state("analysing"));
        assert_shell_regions(&rt);
        let texts = all_text(&rt);
        assert!(texts.contains("Importing 0/3 paths"), "texts: {texts}");
        assert!(texts.contains("Analysing 1 track"));
        assert!(texts.contains("75%"));
        assert!(texts.contains("Stopped"));
    }

    #[test]
    fn error_fixture_renders_single_error_screen_without_reconnect() {
        let rt = render(scene_state("error"));
        assert!(has_key(&rt, "error-screen"));
        assert!(has_key(&rt, "error-message"));
        assert!(!has_key(&rt, "app-shell"));
        assert!(!has_key(&rt, "top-bar"));
        let texts = all_text(&rt);
        assert!(texts.contains("Music stopped"));
        assert!(texts.contains("The link to the Brain closed unexpectedly."));
        assert!(texts.contains("does not reconnect"));
        assert!(texts.contains("link_error · ui ↔ brain"));
    }

    #[test]
    fn snapshot_events_update_the_rendered_state() {
        let mut state = scene_state("idle");
        let active = crate::fixtures::active_snapshot();
        assert!(state.apply_event(BrainEvent::Snapshot(active.clone())));
        let mut rt = rune::Runtime::new(state, view, (1280.0, 800.0), Env::new(true, 1.0));
        rt.frame(0.0);
        let texts = all_text(&rt);
        assert!(texts.contains("Track 1000000 — artist-a"));
        assert!(texts.contains("Playing"));
        assert!(has_key(&rt, "queue-row-0"));

        let mut next = active.clone();
        next.playback_state = TransportState::Paused;
        next.transition = None;
        let mut changed = false;
        rt.update(|state, tx| {
            changed = state.apply_event(BrainEvent::Snapshot(next));
            tx.instant();
        });
        assert!(changed);
        rt.frame(1.0 / 60.0);
        let texts = all_text(&rt);
        assert!(texts.contains("Paused"));
        assert!(!texts.contains("Phrase plan · In progress"));
    }

    #[test]
    fn link_failure_event_switches_to_error_screen_without_shell() {
        let mut state = scene_state("playing");
        assert!(state.apply_event(BrainEvent::Failed {
            code: "protocol_error",
            message: "Malformed message from the Brain".to_string(),
        }));
        let rt = render(state);
        assert!(has_key(&rt, "error-screen"));
        assert!(!has_key(&rt, "app-shell"));
        let texts = all_text(&rt);
        assert!(texts.contains("Music stopped"));
        assert!(texts.contains("Malformed message from the Brain"));
        assert!(texts.contains("protocol_error · ui ↔ brain"));
    }
    #[test]
    fn library_list_shows_metadata_and_statuses_with_reanalyse_actions() {
        let rt = render(scene_state("playing"));
        let texts = all_text(&rt);
        for expected in [
            "Title 1000000",
            "Title 1000001",
            "Title 1000002",
            "Title 1000003",
            "Title 1000004",
            "Analysed",
            "Analysing 75%",
            "Failed",
            "Unanalysed",
            "5 tracks",
            "Re-analyse",
        ] {
            assert!(texts.contains(expected), "missing {expected:?}: {texts}");
        }
        assert!(has_key(&rt, "reanalyse-track-1000002"));
        assert!(has_key(&rt, "reanalyse-track-1000004"));
        assert!(!has_key(&rt, "reanalyse-track-1000000"));
        assert!(has_key(&rt, "library-search"));
        assert!(has_key(&rt, "sort-title"));
        assert!(has_key(&rt, "sort-bpm"));
    }

    #[test]
    fn search_filters_the_song_list_by_title_or_artist() {
        let mut state = scene_state("playing");
        let mut rt = rune::Runtime::new(state, view, (1280.0, 800.0), Env::new(true, 1.0));
        rt.frame(0.0);
        assert!(has_key(&rt, "track-row-1000000"));
        rt.update(|state, tx| {
            state.set_search("artist-b");
            tx.instant();
        });
        rt.frame(1.0 / 60.0);
        assert!(!has_key(&rt, "track-row-1000000"));
        assert!(has_key(&rt, "track-row-1000002"));
        rt.update(|state, tx| {
            state.set_search("1000004");
            tx.instant();
        });
        rt.frame(2.0 / 60.0);
        assert!(!has_key(&rt, "track-row-1000002"));
        assert!(has_key(&rt, "track-row-1000004"));
        rt.update(|state, tx| {
            state.set_search("no-such-track");
            tx.instant();
        });
        rt.frame(3.0 / 60.0);
        let texts = all_text(&rt);
        assert!(
            texts.contains("No tracks match the search"),
            "texts: {texts}"
        );
        state = rt.state;
        assert_eq!(state.library.tracks.len(), 5);
    }

    #[test]
    fn clicking_a_header_sorts_the_song_list() {
        let state = scene_state("playing");
        assert_eq!(
            state
                .visible_library_tracks()
                .iter()
                .map(|track| track.title.as_str())
                .collect::<Vec<_>>(),
            vec![
                "Title 1000000",
                "Title 1000001",
                "Title 1000002",
                "Title 1000003",
                "Title 1000004"
            ]
        );
        let mut rt = render(state);
        let (x, y) = rt.find("sort-title").expect("sort title header");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
        assert!(!rt.state.sort_ascending);
        assert_eq!(
            rt.state
                .visible_library_tracks()
                .iter()
                .map(|track| track.title.as_str())
                .collect::<Vec<_>>(),
            vec![
                "Title 1000004",
                "Title 1000003",
                "Title 1000002",
                "Title 1000001",
                "Title 1000000"
            ]
        );
    }
}
